use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    api::{
        AppState, backups,
        models::{
            CommandError, CommandResult, DataMovePlanApi, DataMoveResultApi, DataMoveScheduledApi,
            ScheduleDataMoveRequestApi,
        },
    },
    backup::{self, BackupLimits},
    db::Database,
    infra::is_symlink_or_reparse_point,
    restart_ops::{self, DATA_MOVE_DOMAIN, DATA_MOVE_RENAME_RETRY_DELAYS_MS, valid_sha256},
    restore::{
        inspect_pending_move_candidate, inspect_prepared_candidate, prepare_restore_candidate,
        verify_upgraded_target_matches_pre_migration,
    },
};

const STATE_VERSION: u32 = 1;
const PLAN_LIFETIME_MS: i64 = 30 * 60 * 1_000;
const PERSISTENT_COMPONENTS: [&str; 5] = ["database", "resources", "templates", "backup", "export"];

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DataMovePlanFile {
    version: u32,
    operation_id: String,
    move_token: String,
    created_at: i64,
    expires_at: i64,
    source_data_root: String,
    target_data_root: String,
    source_database_uuid: String,
    estimated_file_count: u64,
    estimated_byte_size: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocationRecord {
    version: u32,
    record_id: String,
    created_at: i64,
    operation_id: String,
    state: String,
    active_data_root: String,
    fallback_data_root: Option<String>,
    source_database_uuid: String,
    // v1 readers reject unknown fields in every location-*.json. Load this
    // from the paired identity file, never from the v1 record itself.
    #[serde(skip)]
    active_database_uuid: Option<String>,
    #[serde(default)]
    source_schema_version: Option<i64>,
    target_tree_sha256_hex: String,
    copied_file_count: u64,
    copied_byte_size: u64,
    duration_ms: i64,
    error_message: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocationIdentity {
    version: u32,
    record_id: String,
    operation_id: String,
    source_database_uuid: String,
    active_database_uuid: String,
}

#[derive(Clone, Debug)]
pub struct StartupDataRoot {
    pub selected_data_root: PathBuf,
    pending: Option<LocationRecord>,
    pub(crate) configured: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct TreeStats {
    file_count: u64,
    byte_size: u64,
}

struct OperationCleanup {
    path: PathBuf,
    active: bool,
}

impl Drop for OperationCleanup {
    fn drop(&mut self) {
        if self.active {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

struct FileCleanup {
    path: PathBuf,
}

impl Drop for FileCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub async fn prepare_data_move(
    state: &AppState,
    target_data_root: PathBuf,
) -> CommandResult<DataMovePlanApi> {
    let database = state.exclusive_database().await?;
    let source = canonical_real_directory(database.paths().data_root(), "当前数据目录")?;
    let target = validate_empty_target(&source, &target_data_root)?;
    let source_database_uuid = database
        .database_uuid()
        .await
        .map_err(CommandError::database)?;
    let stats = scan_persistent_components(&source, None)?;
    let operation_id = Uuid::now_v7().to_string();
    let operation_dir = create_operation_dir(&source, &operation_id)?;
    let mut cleanup = OperationCleanup {
        path: operation_dir.clone(),
        active: true,
    };
    let now = now_millis()?;
    let plan = DataMovePlanFile {
        version: STATE_VERSION,
        operation_id: operation_id.clone(),
        move_token: operation_id.clone(),
        created_at: now,
        expires_at: now.saturating_add(PLAN_LIFETIME_MS),
        source_data_root: path_text(&source, "当前数据目录")?,
        target_data_root: path_text(&target, "目标数据目录")?,
        source_database_uuid,
        estimated_file_count: stats.file_count,
        estimated_byte_size: stats.byte_size,
    };
    write_json_new(&operation_dir.join("plan.json"), &plan)?;
    cleanup.active = false;
    Ok(plan_api(&plan))
}

pub async fn cancel_data_move(
    state: &AppState,
    bootstrap_dir: &Path,
    move_token: &str,
) -> CommandResult<()> {
    state.ensure_location_confirmed()?;
    let operation_id = canonical_token(move_token)?;
    let _maintenance = state.exclusive_maintenance_lease().await;
    state.ensure_location_confirmed()?;
    let source = canonical_real_directory(state.data_root(), "当前数据目录")?;
    let root = existing_move_root(&source)?.ok_or_else(|| {
        CommandError::new("DATA_MOVE_PLAN_NOT_FOUND", "找不到待取消的数据迁移计划。")
    })?;
    let operation_dir = checked_operation_dir(&root, &operation_id)?;
    let committed = location_records(bootstrap_dir)?
        .iter()
        .any(|record| record.operation_id == operation_id);
    if committed {
        return Err(CommandError::new(
            "DATA_MOVE_ALREADY_SCHEDULED",
            "数据迁移已经进入重启切换阶段，不能再取消。",
        ));
    }
    if operation_dir.join("scheduled.json").exists() {
        // The process or bootstrap write stopped before the location switch was
        // committed. The old root is still active, so only the source-side plan
        // is removed; the verified target copy is deliberately retained.
    }
    let plan: DataMovePlanFile = read_json(&operation_dir.join("plan.json"))?;
    validate_plan(&plan, &operation_id)?;
    remove_owned_operation_dir(&root, &operation_dir)
}

pub async fn schedule_data_move(
    state: &AppState,
    bootstrap_dir: &Path,
    request: &ScheduleDataMoveRequestApi,
) -> CommandResult<DataMoveScheduledApi> {
    if !request.confirmed_keep_old_data {
        return Err(CommandError::validation(
            "必须明确确认迁移完成后保留旧数据目录。",
        ));
    }
    let operation_id = canonical_token(&request.move_token)?;
    let mut maintenance = state.restore_maintenance_lease().await;
    let database = maintenance.database().ok_or_else(|| {
        CommandError::new(
            "DATABASE_UNAVAILABLE",
            "当前数据库不可用，不能执行数据目录迁移。请先用备份救援或修复数据库。",
        )
    })?;
    let source = canonical_real_directory(database.paths().data_root(), "当前数据目录")?;
    let root = existing_move_root(&source)?
        .ok_or_else(|| CommandError::new("DATA_MOVE_PLAN_NOT_FOUND", "找不到数据迁移计划。"))?;
    let operation_dir = checked_operation_dir(&root, &operation_id)?;
    let plan: DataMovePlanFile = read_json(&operation_dir.join("plan.json"))?;
    validate_plan(&plan, &operation_id)?;
    if now_millis()? > plan.expires_at {
        return Err(CommandError::new(
            "DATA_MOVE_PLAN_EXPIRED",
            "数据迁移确认已过期，请重新选择目标目录。",
        ));
    }
    if request.expected_source_data_root != plan.source_data_root
        || request.expected_target_data_root != plan.target_data_root
    {
        return Err(CommandError::new(
            "DATA_MOVE_CONFIRMATION_MISMATCH",
            "数据迁移确认的源目录或目标目录与预检结果不一致。",
        ));
    }
    let current_uuid = database
        .database_uuid()
        .await
        .map_err(CommandError::database)?;
    if current_uuid != plan.source_database_uuid {
        return Err(CommandError::new(
            "DATA_MOVE_SOURCE_CHANGED",
            "当前题库身份与预检时不一致，已停止迁移。",
        ));
    }
    let target = validate_empty_target(&source, Path::new(&plan.target_data_root))?;
    let started_at = now_millis()?;
    let transfer_archive_name = format!(".data-move-{operation_id}.tqb");
    let transfer_archive = database.paths().backup_dir().join(&transfer_archive_name);
    let _archive_cleanup = FileCleanup {
        path: transfer_archive.clone(),
    };
    backups::create_data_move_backup(database, transfer_archive.clone(), state.app_version())
        .await?;

    let incoming = target.join(format!(".move-incoming-{operation_id}"));
    fs::create_dir(&incoming).map_err(|error| {
        CommandError::new(
            "DATA_MOVE_TARGET_CREATE_FAILED",
            format!("无法创建目标暂存目录：{error}"),
        )
    })?;
    let mut incoming_cleanup = OperationCleanup {
        path: incoming.clone(),
        active: true,
    };
    let archive_for_extract = transfer_archive.clone();
    let incoming_for_extract = incoming.clone();
    let extracted = tokio::task::spawn_blocking(move || {
        backup::extract_backup(
            &archive_for_extract,
            &incoming_for_extract,
            &BackupLimits::default(),
        )
    })
    .await
    .map_err(|error| {
        CommandError::new(
            "DATA_MOVE_EXTRACT_TASK_FAILED",
            format!("数据迁移解包任务未能正常完成：{error}"),
        )
    })?
    .map_err(backup_error)?;
    let summary = prepare_restore_candidate(&extracted, state.app_version()).await?;
    if summary.database_uuid != plan.source_database_uuid {
        return Err(CommandError::new(
            "DATA_MOVE_DATABASE_IDENTITY_MISMATCH",
            "目标暂存数据库身份与当前题库不一致。",
        ));
    }

    copy_tree_verified(
        &source.join("backup"),
        &incoming.join("backup"),
        Some(&transfer_archive_name),
    )?;
    copy_tree_verified(&source.join("export"), &incoming.join("export"), None)?;
    let incoming_name = incoming
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| CommandError::validation("暂存目录名称无效。"))?;
    require_only_named_children(&target, &[incoming_name])?;
    let staged_manifest = incoming.join("manifest.json");
    if let Ok(metadata) = fs::symlink_metadata(&staged_manifest) {
        if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() {
            return Err(CommandError::new(
                "DATA_MOVE_STAGING_CLEANUP_FAILED",
                "目标暂存目录中的清单文件类型无效。",
            ));
        }
        fs::remove_file(&staged_manifest).map_err(|error| {
            CommandError::new(
                "DATA_MOVE_STAGING_CLEANUP_FAILED",
                format!("无法清理目标暂存清单文件：{error}"),
            )
        })?;
    }
    inspect_prepared_candidate(&incoming, &plan.source_database_uuid).await?;
    let (target_tree_sha256_hex, copied) = hash_persistent_components(&incoming, None)?;
    let duration_ms = now_millis()?.saturating_sub(started_at);
    let pending = LocationRecord {
        version: STATE_VERSION,
        record_id: Uuid::now_v7().to_string(),
        created_at: next_location_timestamp(bootstrap_dir)?,
        operation_id: operation_id.clone(),
        state: "pending".to_owned(),
        active_data_root: path_text(&target, "目标数据目录")?,
        fallback_data_root: Some(path_text(&source, "原数据目录")?),
        source_database_uuid: plan.source_database_uuid.clone(),
        active_database_uuid: None,
        source_schema_version: Some(Database::current_schema_version()),
        target_tree_sha256_hex,
        copied_file_count: copied.file_count,
        copied_byte_size: copied.byte_size,
        duration_ms,
        error_message: None,
    };
    // 先将当前 SQLite 日志彻底刷盘并关闭连接池，确认无占用后再落盘重启切换标记。
    let closed_db = state
        .flush_and_close_for_maintenance(&mut maintenance)
        .await?;
    let scheduled = operation_dir.join("scheduled.json");
    let mut installed = Vec::new();
    let mut created_schedule = false;
    let commit = (|| {
        write_json_new(&scheduled, &pending)?;
        created_schedule = true;
        for name in PERSISTENT_COMPONENTS {
            let candidate = incoming.join(name);
            require_real_directory(&candidate, "目标候选目录")?;
            let destination = target.join(name);
            rename_with_retry(&candidate, &destination).map_err(|error| {
                CommandError::new(
                    "DATA_MOVE_TARGET_COMMIT_FAILED",
                    format!("无法提交目标目录组件“{name}”：{error}"),
                )
            })?;
            installed.push(name);
        }
        let mut allowed = PERSISTENT_COMPONENTS.to_vec();
        allowed.push(incoming_name);
        require_only_named_children(&target, &allowed)?;
        write_location_record(bootstrap_dir, &pending)
    })();
    if let Err(error) = commit {
        // Only take back the components this attempt actually moved.
        for name in installed.into_iter().rev() {
            if let Err(rollback) = rename_with_retry(&target.join(name), &incoming.join(name)) {
                incoming_cleanup.active = false;
                eprintln!("迁移暂存组件 {name} 保留在现场：{rollback}");
            }
        }
        if closed_db {
            state
                .reopen_after_maintenance_failure(&mut maintenance)
                .await;
        }
        if incoming_cleanup.active && created_schedule {
            let _ = fs::remove_file(&scheduled);
        }
        return Err(error);
    }
    incoming_cleanup.active = false;
    let _ = fs::remove_dir(&incoming);
    state
        .hold_restore_maintenance_until_restart(maintenance)
        .await;
    Ok(DataMoveScheduledApi {
        operation_id,
        source_data_root: plan.source_data_root,
        target_data_root: plan.target_data_root,
        copied_file_count: copied.file_count,
        copied_byte_size: copied.byte_size,
        requires_restart: true,
    })
}

pub fn resolve_startup_data_root(
    bootstrap_dir: &Path,
    default_data_root: PathBuf,
) -> CommandResult<StartupDataRoot> {
    let Some(record) = latest_location_record(bootstrap_dir)? else {
        return Ok(StartupDataRoot {
            selected_data_root: default_data_root,
            pending: None,
            configured: false,
        });
    };
    let selected = PathBuf::from(&record.active_data_root);
    if record.state == "pending" {
        return Ok(StartupDataRoot {
            selected_data_root: selected,
            pending: Some(record),
            configured: false,
        });
    }
    if !matches!(record.state.as_str(), "completed" | "rolled_back") {
        return Err(CommandError::new(
            "DATA_LOCATION_STATE_INVALID",
            "数据目录引导状态无效。",
        ));
    }
    validate_existing_data_root(&selected, true, true)?;
    Ok(StartupDataRoot {
        selected_data_root: selected,
        pending: None,
        configured: true,
    })
}

fn validate_existing_data_root(
    root: &Path,
    allow_missing_export: bool,
    allow_interrupted_restore: bool,
) -> CommandResult<()> {
    let root = canonical_real_directory(root, "已配置的数据目录")?;
    let retained = if allow_interrupted_restore {
        crate::restore::retained_original(&root)?
    } else {
        None
    };
    for component in PERSISTENT_COMPONENTS {
        let path = root.join(component);
        if matches!(fs::symlink_metadata(&path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
        {
            // DatabasePaths::prepare recreates only export. A switch in progress
            // must account for each absent live component in its own old/ tree.
            if component == "export" && allow_missing_export {
                continue;
            }
            if matches!(component, "database" | "resources" | "templates")
                && let Some(old) = &retained
            {
                require_real_directory(&old.join(component), "恢复保留的原题库子目录")?;
                continue;
            }
        }
        require_real_directory(&path, "已配置的数据子目录")?;
    }
    let mut database = fs::symlink_metadata(root.join("database/zhitiku.sqlite3"));
    // A switch may have installed the candidate directory but lost its
    // SQLite file. Only a verified, unfinished switch can use old/ here.
    // A link, directory or access error at the live path still blocks startup.
    let candidate_gap = match &database {
        Ok(meta) => meta.is_file() && !is_symlink_or_reparse_point(meta) && meta.len() == 0,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    };
    if candidate_gap && let Some(old) = retained {
        require_real_directory(&old.join("database"), "恢复保留的原数据库目录")?;
        database = fs::symlink_metadata(old.join("database/zhitiku.sqlite3"));
    }
    let metadata = database.map_err(|error| {
        CommandError::new(
            "DATA_LOCATION_DATABASE_MISSING",
            format!("已配置的数据目录缺少数据库文件：{error}"),
        )
    })?;
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() || metadata.len() == 0 {
        return Err(CommandError::new(
            "DATA_LOCATION_DATABASE_INVALID",
            "已配置的数据目录没有安全且非空的数据库文件；软件不会创建空题库覆盖该状态。",
        ));
    }
    Ok(())
}

fn persist_active_identity(
    bootstrap_dir: &Path,
    record: &mut LocationRecord,
    uuid: &str,
) -> CommandResult<()> {
    if record.active_database_uuid.as_deref() == Some(uuid) {
        return Ok(());
    }
    record.record_id = Uuid::now_v7().to_string();
    record.created_at = next_location_timestamp(bootstrap_dir)?;
    record.active_database_uuid = Some(uuid.to_owned());
    write_location_record(bootstrap_dir, record)
}

/// Used both at launch and on retry, before any writable SQLite open. Never
/// change the registered UUID until the restore has verified the live target.
pub(crate) async fn prepare_configured_root(
    app_local_root: &Path,
    root: &Path,
) -> CommandResult<String> {
    let bootstrap = app_local_root.join("bootstrap");
    let mut record = latest_location_record(&bootstrap)?
        .filter(|record| record.state != "pending" && Path::new(&record.active_data_root) == root)
        .ok_or_else(|| {
            CommandError::new("LOCATION_UNCONFIRMED", "题库位置登记已变化，请重启软件。")
        })?;
    validate_existing_data_root(root, true, true)?;
    let owned = crate::uninstall::verify_registered_root(app_local_root, root)
        .map_err(|message| CommandError::new("DATA_LOCATION_IDENTITY_MISMATCH", message))?;
    // A v1 client can restore another library after this registration without
    // knowing about its paired identity. Start any new chain at the last
    // confirmed UUID, never at an older migration source.
    let registered = record.active_database_uuid.as_deref();
    let previous = registered.unwrap_or(&record.source_database_uuid);
    let expected = crate::restore::legacy_restored_uuid(
        root,
        record.created_at,
        previous,
        owned,
        registered.map(|_| record.record_id.as_str()),
    )
    .await?
    .unwrap_or_else(|| previous.to_owned());
    let restored = crate::restore::apply_configured_restore(root, Some(&expected), |uuid| {
        persist_active_identity(&bootstrap, &mut record, uuid)
    })
    .await?;
    validate_existing_data_root(root, true, false)?;
    // The no-task path already verified the UUID before maintenance cleanup.
    // Reinspect only after a restore could have changed the live components.
    let actual = if let Some(result) = restored {
        let actual = crate::restore::existing_database_uuid(root).await?;
        let authorized = if result.outcome == "success" {
            record.active_database_uuid.as_deref()
        } else {
            Some(expected.as_str())
        };
        if Some(actual.as_str()) != authorized {
            return Err(CommandError::new(
                "DATA_LOCATION_IDENTITY_MISMATCH",
                "当前目录中的题库与登记的题库身份不符，请检查原磁盘及目录。",
            ));
        }
        actual
    } else {
        expected
    };
    persist_active_identity(&bootstrap, &mut record, &actual)?;
    Ok(actual)
}

pub async fn verified_fallback(
    startup: &StartupDataRoot,
) -> CommandResult<Option<(PathBuf, &str)>> {
    let Some(record) = &startup.pending else {
        return Ok(None);
    };
    let root = PathBuf::from(record.fallback_data_root.as_deref().ok_or_else(|| {
        CommandError::new("DATA_MOVE_FALLBACK_MISSING", "迁移记录缺少原题库位置。")
    })?);
    validate_existing_data_root(&root, false, false)?;
    inspect_pending_move_candidate(
        &root,
        &record.source_database_uuid,
        record.source_schema_version,
    )
    .await?;
    Ok(Some((root, &record.source_database_uuid)))
}

pub async fn validate_pending_target(startup: &StartupDataRoot) -> CommandResult<()> {
    let Some(record) = startup.pending.as_ref() else {
        return Ok(());
    };
    let target = canonical_real_directory(&startup.selected_data_root, "待启用的目标数据目录")?;
    let (tree_hash, stats) = hash_persistent_components(&target, None)?;
    let tree_matches = tree_hash == record.target_tree_sha256_hex
        && stats.file_count == record.copied_file_count
        && stats.byte_size == record.copied_byte_size;
    if !tree_matches {
        let current_schema = Database::current_schema_version();
        let may_have_upgraded_target = record
            .source_schema_version
            .is_none_or(|expected| expected < current_schema);
        if !may_have_upgraded_target {
            return Err(CommandError::new(
                "DATA_MOVE_TARGET_CHANGED",
                "目标数据目录在重启前发生变化，已拒绝切换。",
            ));
        }
        // 前一次跨版本启动可能已就地升级目标库（并在 backup/ 新增 zhitiku-pre-migration-*.sqlite3）
        // 后未能提交 pending 状态；老用户目录原本也可能已有多个历史预迁移备份。
        // 绝不能跳过整树校验，必须先在 backup/ 中找到与迁移记录逻辑树 SHA-256、文件数和字节数
        // 精确一致的升级前备份，再核验目标库已升级至 current_schema 且与试升级产物逐表 100% 一致。
        let (_pre_migration_name, pre_migration_path) =
            find_matching_pre_migration_backup(&target, record)?;
        inspect_pending_move_candidate(&target, &record.source_database_uuid, Some(current_schema))
            .await
            .map_err(|error| {
                if error.code == "RESTORE_DATABASE_SCHEMA_MISMATCH" {
                    CommandError::new(
                        "DATA_MOVE_TARGET_CHANGED",
                        "目标数据目录在重启前发生变化，已拒绝切换。",
                    )
                } else {
                    error
                }
            })?;
        let matches_pre_migration = verify_upgraded_target_matches_pre_migration(
            &target,
            &pre_migration_path,
            &record.source_database_uuid,
            record.source_schema_version,
        )
        .await
        .map_err(|error| {
            if error.code == "RESTORE_DATABASE_SCHEMA_MISMATCH" {
                CommandError::new(
                    "DATA_MOVE_TARGET_CHANGED",
                    "目标数据目录在重启前发生变化，已拒绝切换。",
                )
            } else {
                error
            }
        })?;
        if !matches_pre_migration {
            return Err(CommandError::new(
                "DATA_MOVE_TARGET_CHANGED",
                "目标数据目录在重启前发生变化，已拒绝切换。",
            ));
        }
        return Ok(());
    }
    inspect_pending_move_candidate(
        &target,
        &record.source_database_uuid,
        record.source_schema_version,
    )
    .await?;
    Ok(())
}

pub fn finalize_pending_startup(
    bootstrap_dir: &Path,
    startup: &StartupDataRoot,
    target_error: Option<String>,
) -> CommandResult<Option<DataMoveResultApi>> {
    let Some(pending) = startup.pending.as_ref() else {
        return Ok(None);
    };
    let (state, active, retained, error_message, warnings) = if let Some(error) = target_error {
        let fallback = pending.fallback_data_root.clone().ok_or_else(|| {
            CommandError::new(
                "DATA_MOVE_FALLBACK_MISSING",
                "数据迁移失败，但引导记录缺少原数据目录。",
            )
        })?;
        (
            "rolled_back",
            fallback,
            pending.active_data_root.clone(),
            Some(error),
            vec!["目标目录未被启用；软件继续使用原数据目录，目标副本原样保留。".to_owned()],
        )
    } else {
        (
            "completed",
            pending.active_data_root.clone(),
            pending.fallback_data_root.clone().unwrap_or_default(),
            None,
            vec!["原数据目录已完整保留，不会自动删除。".to_owned()],
        )
    };
    let terminal = LocationRecord {
        version: STATE_VERSION,
        record_id: Uuid::now_v7().to_string(),
        created_at: next_location_timestamp(bootstrap_dir)?,
        operation_id: pending.operation_id.clone(),
        state: state.to_owned(),
        active_data_root: active.clone(),
        fallback_data_root: None,
        source_database_uuid: pending.source_database_uuid.clone(),
        active_database_uuid: Some(pending.source_database_uuid.clone()),
        source_schema_version: pending.source_schema_version,
        target_tree_sha256_hex: pending.target_tree_sha256_hex.clone(),
        copied_file_count: pending.copied_file_count,
        copied_byte_size: pending.copied_byte_size,
        duration_ms: pending.duration_ms,
        error_message: error_message.clone(),
    };
    write_location_record(bootstrap_dir, &terminal)?;
    Ok(Some(DataMoveResultApi {
        operation_id: pending.operation_id.clone(),
        outcome: if state == "completed" {
            "success".to_owned()
        } else {
            "rolled_back".to_owned()
        },
        active_data_root: active,
        retained_data_root: retained,
        copied_file_count: pending.copied_file_count,
        copied_byte_size: pending.copied_byte_size,
        duration_ms: pending.duration_ms,
        warnings,
        error_message,
    }))
}

pub fn get_last_data_move_result(bootstrap_dir: &Path) -> CommandResult<Option<DataMoveResultApi>> {
    let Some(record) = latest_location_record(bootstrap_dir)? else {
        return Ok(None);
    };
    if !matches!(record.state.as_str(), "completed" | "rolled_back")
        || bootstrap_dir
            .join(format!("ack-data-move-{}", record.operation_id))
            .exists()
    {
        return Ok(None);
    }
    let retained = if record.state == "completed" {
        // The preceding pending record contains the original root.
        location_records(bootstrap_dir)?
            .into_iter()
            .rev()
            .find(|candidate| {
                candidate.operation_id == record.operation_id && candidate.state == "pending"
            })
            .and_then(|candidate| candidate.fallback_data_root)
            .unwrap_or_default()
    } else {
        location_records(bootstrap_dir)?
            .into_iter()
            .rev()
            .find(|candidate| {
                candidate.operation_id == record.operation_id && candidate.state == "pending"
            })
            .map(|candidate| candidate.active_data_root)
            .unwrap_or_default()
    };
    Ok(Some(DataMoveResultApi {
        operation_id: record.operation_id,
        outcome: if record.state == "completed" {
            "success".to_owned()
        } else {
            "rolled_back".to_owned()
        },
        active_data_root: record.active_data_root,
        retained_data_root: retained,
        copied_file_count: record.copied_file_count,
        copied_byte_size: record.copied_byte_size,
        duration_ms: record.duration_ms,
        warnings: if record.state == "completed" {
            vec!["原数据目录已完整保留，不会自动删除。".to_owned()]
        } else {
            vec!["目标目录未被启用，目标副本仍原样保留。".to_owned()]
        },
        error_message: record.error_message,
    }))
}

pub fn acknowledge_data_move_result(bootstrap_dir: &Path, operation_id: &str) -> CommandResult<()> {
    let operation_id = canonical_token(operation_id)?;
    let latest = latest_location_record(bootstrap_dir)?.ok_or_else(|| {
        CommandError::new("DATA_MOVE_RESULT_NOT_FOUND", "找不到可确认的数据迁移结果。")
    })?;
    if latest.operation_id != operation_id
        || !matches!(latest.state.as_str(), "completed" | "rolled_back")
    {
        return Err(CommandError::validation(
            "数据迁移结果身份与确认请求不一致。",
        ));
    }
    fs::create_dir_all(bootstrap_dir).map_err(io_error("无法创建数据目录引导位置"))?;
    let path = bootstrap_dir.join(format!("ack-data-move-{operation_id}"));
    if path.exists() {
        return Ok(());
    }
    let file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        // 并发重复确认时目标标记已被另一请求创建，按幂等成功折叠返回。
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(error) => return Err(io_error("无法确认数据迁移结果")(error)),
    };
    file.sync_all().map_err(io_error("无法保存数据迁移确认"))
}

fn plan_api(plan: &DataMovePlanFile) -> DataMovePlanApi {
    DataMovePlanApi {
        move_token: plan.move_token.clone(),
        expires_at: plan.expires_at,
        source_data_root: plan.source_data_root.clone(),
        target_data_root: plan.target_data_root.clone(),
        estimated_file_count: plan.estimated_file_count,
        estimated_byte_size: plan.estimated_byte_size,
        warnings: vec![
            "执行时会冻结写入，创建一致的数据库快照并逐文件校验。".to_owned(),
            "迁移成功后软件会自动重启；旧数据目录会原样保留。".to_owned(),
            "目标目录必须保持为空；复制失败时不会切换当前数据位置。".to_owned(),
        ],
        requires_restart: true,
    }
}

fn validate_empty_target(source: &Path, target: &Path) -> CommandResult<PathBuf> {
    if !target.is_absolute() {
        return Err(CommandError::validation("目标数据目录必须是绝对路径。"));
    }
    let target = canonical_real_directory(target, "目标数据目录")?;
    if target == source || target.starts_with(source) || source.starts_with(&target) {
        return Err(CommandError::validation(
            "目标目录不能与当前数据目录相同，也不能互为父子目录。",
        ));
    }
    let target_text = target.to_string_lossy();
    if target_text.starts_with(r"\\?\UNC\")
        || (target_text.starts_with(r"\\") && !target_text.starts_with(r"\\?\"))
    {
        return Err(CommandError::validation(
            "第一版暂不支持把数据目录迁移到网络共享路径。",
        ));
    }
    let mut entries = fs::read_dir(&target).map_err(io_error("无法读取目标数据目录"))?;
    if entries
        .next()
        .transpose()
        .map_err(io_error("无法检查目标数据目录"))?
        .is_some()
    {
        return Err(CommandError::validation(
            "目标目录必须为空，请新建一个空文件夹后再选择。",
        ));
    }
    let probe = target.join(format!(".zhitiku-write-probe-{}", Uuid::now_v7().simple()));
    // 在文件句柄作用域外先挂载 RAII 清理守卫，确保 sync_all 失败提前返回时
    // 先释放句柄再自动删除探测文件，不污染空目标目录。
    let probe_cleanup = FileCleanup {
        path: probe.clone(),
    };
    {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .map_err(io_error("目标数据目录不可写"))?;
        file.sync_all()
            .map_err(io_error("目标数据目录写入测试失败"))?;
    }
    fs::remove_file(&probe).map_err(io_error("无法清理目标目录写入测试文件"))?;
    drop(probe_cleanup);
    Ok(target)
}

fn require_only_named_children(root: &Path, allowed: &[&str]) -> CommandResult<()> {
    require_real_directory(root, "目标数据目录")?;
    for entry in fs::read_dir(root).map_err(io_error("无法复检目标数据目录"))? {
        let entry = entry.map_err(io_error("无法读取目标数据目录条目"))?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| {
            CommandError::new(
                "DATA_MOVE_PATH_INVALID",
                "目标数据目录包含无法安全记录的文件名。",
            )
        })?;
        if !allowed.contains(&name) {
            return Err(CommandError::new(
                "DATA_MOVE_TARGET_CHANGED",
                format!("目标目录在复制期间出现未预期条目“{name}”。"),
            ));
        }
    }
    Ok(())
}

fn create_operation_dir(source: &Path, operation_id: &str) -> CommandResult<PathBuf> {
    DATA_MOVE_DOMAIN.create_operation_dir(source, operation_id)
}

fn existing_move_root(source: &Path) -> CommandResult<Option<PathBuf>> {
    let root = source.join(".data-move");
    match fs::symlink_metadata(&root) {
        Ok(metadata) if metadata.is_dir() && !is_symlink_or_reparse_point(&metadata) => {
            Ok(Some(root))
        }
        Ok(_) => Err(CommandError::new(
            "DATA_MOVE_ROOT_INVALID",
            "数据迁移维护路径不是安全的真实目录。",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(CommandError::new(
            "DATA_MOVE_ROOT_INVALID",
            format!("无法检查数据迁移维护目录：{error}"),
        )),
    }
}

fn checked_operation_dir(root: &Path, operation_id: &str) -> CommandResult<PathBuf> {
    DATA_MOVE_DOMAIN.checked_operation_dir(root, operation_id)
}

fn remove_owned_operation_dir(root: &Path, operation: &Path) -> CommandResult<()> {
    let root = canonical_real_directory(root, "数据迁移维护目录")?;
    let operation = canonical_real_directory(operation, "数据迁移工作目录")?;
    if operation.parent() != Some(root.as_path()) {
        return Err(CommandError::new(
            "DATA_MOVE_OPERATION_PATH_INVALID",
            "拒绝删除受控数据迁移目录之外的路径。",
        ));
    }
    fs::remove_dir_all(operation).map_err(io_error("无法清理数据迁移计划"))
}

fn validate_plan(plan: &DataMovePlanFile, operation_id: &str) -> CommandResult<()> {
    if plan.version != STATE_VERSION
        || plan.operation_id != operation_id
        || plan.move_token != operation_id
    {
        return Err(CommandError::new(
            "DATA_MOVE_PLAN_INVALID",
            "数据迁移计划身份或版本无效。",
        ));
    }
    Ok(())
}

fn scan_persistent_components(
    root: &Path,
    skip_backup_file: Option<&str>,
) -> CommandResult<TreeStats> {
    let mut stats = TreeStats::default();
    for component in PERSISTENT_COMPONENTS {
        scan_tree(
            &root.join(component),
            if component == "backup" {
                skip_backup_file
            } else {
                None
            },
            &mut stats,
        )?;
    }
    Ok(stats)
}

fn scan_tree(root: &Path, skip_file: Option<&str>, stats: &mut TreeStats) -> CommandResult<()> {
    require_real_directory(root, "持久化数据目录")?;
    for entry in fs::read_dir(root).map_err(io_error("无法扫描持久化数据目录"))? {
        let entry = entry.map_err(io_error("无法读取持久化数据条目"))?;
        let name = entry.file_name();
        let name_text = name.to_str().ok_or_else(|| {
            CommandError::new(
                "DATA_MOVE_PATH_INVALID",
                "数据目录包含无法安全记录的文件名。",
            )
        })?;
        if skip_file == Some(name_text)
            || should_skip_transient(name_text)
            || is_transfer_archive(root, name_text)
        {
            continue;
        }
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(io_error("无法检查持久化数据"))?;
        if is_symlink_or_reparse_point(&metadata) {
            return Err(CommandError::new(
                "DATA_MOVE_SYMLINK_REJECTED",
                "数据目录包含符号链接或重解析路径，已停止迁移。",
            ));
        }
        if metadata.is_dir() {
            scan_tree(&path, skip_file, stats)?;
        } else if metadata.is_file() {
            stats.file_count = stats.file_count.saturating_add(1);
            stats.byte_size = stats.byte_size.saturating_add(metadata.len());
        } else {
            return Err(CommandError::new(
                "DATA_MOVE_FILE_TYPE_REJECTED",
                "数据目录包含不支持的文件类型。",
            ));
        }
    }
    Ok(())
}

fn copy_tree_verified(
    source: &Path,
    target: &Path,
    skip_file: Option<&str>,
) -> CommandResult<TreeStats> {
    require_real_directory(source, "待复制目录")?;
    if target.exists() {
        require_real_directory(target, "目标数据目录")?;
        if fs::read_dir(target)
            .map_err(io_error("无法读取目标数据目录"))?
            .next()
            .transpose()
            .map_err(io_error("无法检查目标数据目录"))?
            .is_some()
        {
            return Err(CommandError::new(
                "DATA_MOVE_TARGET_NOT_EMPTY",
                "目标候选子目录不是空目录，已停止复制。",
            ));
        }
    } else {
        fs::create_dir(target).map_err(io_error("无法创建目标数据目录"))?;
    }
    let mut stats = TreeStats::default();
    copy_tree_entries(source, target, skip_file, &mut stats)?;
    Ok(stats)
}

fn copy_tree_entries(
    source: &Path,
    target: &Path,
    skip_file: Option<&str>,
    stats: &mut TreeStats,
) -> CommandResult<()> {
    for entry in fs::read_dir(source).map_err(io_error("无法读取待复制目录"))? {
        let entry = entry.map_err(io_error("无法读取待复制条目"))?;
        let name = entry.file_name();
        let name_text = name.to_str().ok_or_else(|| {
            CommandError::new(
                "DATA_MOVE_PATH_INVALID",
                "数据目录包含无法安全记录的文件名。",
            )
        })?;
        if skip_file == Some(name_text)
            || should_skip_transient(name_text)
            || is_transfer_archive(source, name_text)
        {
            continue;
        }
        let source_path = entry.path();
        let target_path = target.join(&name);
        match fs::symlink_metadata(&target_path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(CommandError::new(
                    "DATA_MOVE_TARGET_COLLISION",
                    "目标目录在复制期间出现同名条目，已停止迁移。",
                ));
            }
            Err(error) => {
                return Err(CommandError::new(
                    "DATA_MOVE_TARGET_CHECK_FAILED",
                    format!("无法检查目标数据条目：{error}"),
                ));
            }
        }
        let metadata =
            fs::symlink_metadata(&source_path).map_err(io_error("无法检查待复制条目"))?;
        if is_symlink_or_reparse_point(&metadata) {
            return Err(CommandError::new(
                "DATA_MOVE_SYMLINK_REJECTED",
                "数据目录包含符号链接或重解析路径，已停止迁移。",
            ));
        }
        if metadata.is_dir() {
            fs::create_dir(&target_path).map_err(io_error("无法创建目标子目录"))?;
            copy_tree_entries(&source_path, &target_path, None, stats)?;
        } else if metadata.is_file() {
            let source_hash = hash_file_stable(&source_path)?;
            fs::copy(&source_path, &target_path).map_err(io_error("无法复制数据文件"))?;
            sync_file(&target_path)?;
            let target_hash = hash_file_stable(&target_path)?;
            let source_after = hash_file_stable(&source_path)?;
            if source_hash != target_hash || source_hash != source_after {
                return Err(CommandError::new(
                    "DATA_MOVE_FILE_CHANGED",
                    "数据文件在复制期间发生变化，已停止切换。",
                ));
            }
            stats.file_count = stats.file_count.saturating_add(1);
            stats.byte_size = stats.byte_size.saturating_add(metadata.len());
        } else {
            return Err(CommandError::new(
                "DATA_MOVE_FILE_TYPE_REJECTED",
                "数据目录包含不支持的文件类型。",
            ));
        }
    }
    Ok(())
}

/// 在 `target/backup/` 中筛选与迁移记录 `record` 升级前逻辑树摘要精确一致的
/// `zhitiku-pre-migration-*.sqlite3` 备份文件。
///
/// 兼容老用户源目录原本已存在多个历史 `zhitiku-pre-migration-*.sqlite3` 的场景：
/// 仅将当前候选映射到 `database/zhitiku.sqlite3`，其余历史预迁移备份（含同名子目录或 0 字节旧文件）
/// 均跳过候选并继续保留在 `backup/` 摘要内；仅符号链接立即拒收；
/// 任何事后伪造、注入、篡改或删除条目都会导致逻辑树文件数或 SHA-256 不一致而被拒收。
fn find_matching_pre_migration_backup(
    target: &Path,
    record: &LocationRecord,
) -> CommandResult<(String, PathBuf)> {
    let backup_dir = target.join("backup");
    require_real_directory(&backup_dir, "目标备份目录")?;
    let mut candidates = Vec::new();
    for entry in fs::read_dir(&backup_dir).map_err(io_error("无法读取目标备份目录"))? {
        let entry = entry.map_err(io_error("无法读取目标备份目录条目"))?;
        let name = entry.file_name();
        let Some(name_text) = name.to_str() else {
            continue;
        };
        if !(name_text.starts_with("zhitiku-pre-migration-") && name_text.ends_with(".sqlite3")) {
            continue;
        }
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(io_error("无法检查升级前备份文件"))?;
        if is_symlink_or_reparse_point(&metadata) {
            return Err(CommandError::new(
                "DATA_MOVE_TARGET_CHANGED",
                "目标数据目录在重启前发生变化，已拒绝切换。",
            ));
        }
        if !metadata.is_file() || metadata.len() == 0 {
            continue;
        }
        candidates.push((name_text.to_owned(), path));
    }
    if candidates.is_empty() {
        return Err(CommandError::new(
            "DATA_MOVE_TARGET_CHANGED",
            "目标数据目录在重启前发生变化，已拒绝切换。",
        ));
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0));

    let mut matched = Vec::new();
    for (name, path) in candidates {
        let (pre_upgrade_hash, pre_upgrade_stats) =
            hash_pre_upgrade_persistent_components(target, &name, &path)?;
        if pre_upgrade_hash == record.target_tree_sha256_hex
            && pre_upgrade_stats.file_count == record.copied_file_count
            && pre_upgrade_stats.byte_size == record.copied_byte_size
        {
            matched.push((name, path));
        }
    }
    if matched.is_empty() {
        return Err(CommandError::new(
            "DATA_MOVE_TARGET_CHANGED",
            "目标数据目录在重启前发生变化，已拒绝切换。",
        ));
    }
    if matched.len() > 1 {
        let baseline_hash = hash_file_stable(&matched[0].1)?;
        for (_, candidate_path) in matched.iter().skip(1) {
            if hash_file_stable(candidate_path)? != baseline_hash {
                return Err(CommandError::new(
                    "DATA_MOVE_TARGET_CHANGED",
                    "目标数据目录在重启前发生变化，已拒绝切换。",
                ));
            }
        }
    }
    Ok(matched.remove(0))
}

/// 构造与 `hash_persistent_components` 同构的“升级前逻辑树哈希”：
/// - 校核 `database/` 目录仅包含真实数据库及正常 SQLite 伴生文件（无注入文件或符号链接），
///   并以 `backup/` 中候选升级前备份文件作为 `database/zhitiku.sqlite3` 参与摘要计算；
/// - 完整哈希 `resources/`、`templates/`、`export/` 及排除该候选升级前备份文件后的 `backup/`。
fn hash_pre_upgrade_persistent_components(
    root: &Path,
    pre_migration_name: &str,
    pre_migration_path: &Path,
) -> CommandResult<(String, TreeStats)> {
    let database_dir = root.join("database");
    require_real_directory(&database_dir, "待校验数据库目录")?;
    for entry in fs::read_dir(&database_dir).map_err(io_error("无法读取待校验数据库目录"))?
    {
        let entry = entry.map_err(io_error("无法读取待校验数据库条目"))?;
        let name = entry.file_name();
        let name_text = name.to_str().ok_or_else(|| {
            CommandError::new(
                "DATA_MOVE_PATH_INVALID",
                "数据目录包含无法安全记录的文件名。",
            )
        })?;
        if should_skip_transient(name_text) {
            continue;
        }
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(io_error("无法检查待校验数据库条目"))?;
        if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() {
            return Err(CommandError::new(
                "DATA_MOVE_TARGET_CHANGED",
                "目标数据目录在重启前发生变化，已拒绝切换。",
            ));
        }
        if !matches!(
            name_text,
            "zhitiku.sqlite3"
                | "zhitiku.sqlite3-wal"
                | "zhitiku.sqlite3-shm"
                | "zhitiku.sqlite3-journal"
        ) {
            return Err(CommandError::new(
                "DATA_MOVE_TARGET_CHANGED",
                "目标数据目录在重启前发生变化，已拒绝切换。",
            ));
        }
    }

    let pre_meta =
        fs::symlink_metadata(pre_migration_path).map_err(io_error("无法检查升级前备份文件"))?;
    if is_symlink_or_reparse_point(&pre_meta) || !pre_meta.is_file() || pre_meta.len() == 0 {
        return Err(CommandError::new(
            "DATA_MOVE_TARGET_CHANGED",
            "目标数据目录在重启前发生变化，已拒绝切换。",
        ));
    }

    let mut hasher = Sha256::new();
    hasher.update(b"zhitiku-data-root-v1\0");
    let mut stats = TreeStats::default();
    for component in PERSISTENT_COMPONENTS {
        if component == "database" {
            let relative = Path::new("database").join("zhitiku.sqlite3");
            let relative_text = relative.to_str().ok_or_else(|| {
                CommandError::new("DATA_MOVE_PATH_INVALID", "数据路径包含无法安全记录的字符。")
            })?;
            hasher.update(b"F\0");
            hasher.update((relative_text.len() as u64).to_le_bytes());
            hasher.update(relative_text.as_bytes());
            hasher.update(pre_meta.len().to_le_bytes());
            hasher.update(hash_file_stable(pre_migration_path)?);
            stats.file_count = stats.file_count.saturating_add(1);
            stats.byte_size = stats.byte_size.saturating_add(pre_meta.len());
        } else {
            hash_tree_entries(
                root,
                &root.join(component),
                if component == "backup" {
                    Some(pre_migration_name)
                } else {
                    None
                },
                &mut hasher,
                &mut stats,
            )?;
        }
    }
    Ok((format!("{:x}", hasher.finalize()), stats))
}

fn hash_persistent_components(
    root: &Path,
    skip_backup_file: Option<&str>,
) -> CommandResult<(String, TreeStats)> {
    let mut hasher = Sha256::new();
    hasher.update(b"zhitiku-data-root-v1\0");
    let mut stats = TreeStats::default();
    for component in PERSISTENT_COMPONENTS {
        hash_tree_entries(
            root,
            &root.join(component),
            if component == "backup" {
                skip_backup_file
            } else {
                None
            },
            &mut hasher,
            &mut stats,
        )?;
    }
    Ok((format!("{:x}", hasher.finalize()), stats))
}

fn hash_tree_entries(
    root: &Path,
    directory: &Path,
    skip_file: Option<&str>,
    hasher: &mut Sha256,
    stats: &mut TreeStats,
) -> CommandResult<()> {
    require_real_directory(directory, "待校验数据目录")?;
    let mut entries = fs::read_dir(directory)
        .map_err(io_error("无法读取待校验数据目录"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(io_error("无法枚举待校验数据目录"))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name_text = name.to_str().ok_or_else(|| {
            CommandError::new(
                "DATA_MOVE_PATH_INVALID",
                "数据目录包含无法安全记录的文件名。",
            )
        })?;
        if skip_file == Some(name_text) || should_skip_transient(name_text) {
            continue;
        }
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(io_error("无法检查待校验条目"))?;
        if is_symlink_or_reparse_point(&metadata) {
            return Err(CommandError::new(
                "DATA_MOVE_SYMLINK_REJECTED",
                "数据目录包含符号链接或重解析路径。",
            ));
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| CommandError::new("DATA_MOVE_PATH_INVALID", "数据文件超出受控目录。"))?;
        let relative_text = relative.to_str().ok_or_else(|| {
            CommandError::new("DATA_MOVE_PATH_INVALID", "数据路径包含无法安全记录的字符。")
        })?;
        hasher.update(if metadata.is_dir() { b"D\0" } else { b"F\0" });
        hasher.update((relative_text.len() as u64).to_le_bytes());
        hasher.update(relative_text.as_bytes());
        if metadata.is_dir() {
            hash_tree_entries(root, &path, None, hasher, stats)?;
        } else if metadata.is_file() {
            hasher.update(metadata.len().to_le_bytes());
            hasher.update(hash_file_stable(&path)?);
            stats.file_count = stats.file_count.saturating_add(1);
            stats.byte_size = stats.byte_size.saturating_add(metadata.len());
        } else {
            return Err(CommandError::new(
                "DATA_MOVE_FILE_TYPE_REJECTED",
                "数据目录包含不支持的文件类型。",
            ));
        }
    }
    Ok(())
}

fn is_transfer_archive(parent: &Path, name: &str) -> bool {
    let Some(token) = name
        .strip_prefix(".data-move-")
        .and_then(|s| s.strip_suffix(".tqb"))
    else {
        return false;
    };
    if parent.file_name().and_then(|s| s.to_str()) != Some("backup")
        || canonical_token(token).is_err()
    {
        return false;
    }
    let Some(source) = parent.parent() else {
        return false;
    };
    let plan = existing_move_root(source)
        .ok()
        .flatten()
        .and_then(|root| checked_operation_dir(&root, token).ok())
        .and_then(|dir| read_json::<DataMovePlanFile>(&dir.join("plan.json")).ok());
    plan.is_some_and(|p| {
        validate_plan(&p, token).is_ok()
            && path_text(source, "原数据目录").is_ok_and(|path| path == p.source_data_root)
    })
}

fn should_skip_transient(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == ".staging"
        || lower.ends_with(".partial")
        || lower.ends_with(".partial.tqb")
        || lower.starts_with(".backup-snapshot-")
        || lower.starts_with(".restore-state-")
        || (lower.starts_with(".data-move-state-") && lower.ends_with(".tmp"))
        || (lower.starts_with(".zt-delete-") && lower.ends_with(".tombstone"))
        || (lower.starts_with('.')
            && (lower.ends_with(".importing") || lower.ends_with(".configuring")))
}

fn hash_file_stable(path: &Path) -> CommandResult<Vec<u8>> {
    let before = fs::symlink_metadata(path).map_err(io_error("无法检查数据文件"))?;
    if is_symlink_or_reparse_point(&before) || !before.is_file() {
        return Err(CommandError::new(
            "DATA_MOVE_FILE_INVALID",
            "待校验条目不是安全的普通文件。",
        ));
    }
    let mut file = File::open(path).map_err(io_error("无法读取数据文件"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 128 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(io_error("无法读取数据文件"))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let after = fs::symlink_metadata(path).map_err(io_error("无法复检数据文件"))?;
    if is_symlink_or_reparse_point(&after) || !after.is_file() || after.len() != before.len() {
        return Err(CommandError::new(
            "DATA_MOVE_FILE_CHANGED",
            "数据文件在生成摘要时发生变化。",
        ));
    }
    Ok(hasher.finalize().to_vec())
}

fn write_location_record(bootstrap_dir: &Path, record: &LocationRecord) -> CommandResult<()> {
    fs::create_dir_all(bootstrap_dir).map_err(io_error("无法创建数据目录引导位置"))?;
    require_real_directory(bootstrap_dir, "数据目录引导位置")?;
    validate_location_record(record)?;
    let stem = format!("location-{:020}-{}", record.created_at, record.record_id);
    let filename = if let Some(uuid) = &record.active_database_uuid {
        // Publish the v1 record last. An interrupted first write leaves an
        // unreferenced identity, never a location with an optional identity.
        let identity = LocationIdentity {
            version: STATE_VERSION,
            record_id: record.record_id.clone(),
            operation_id: record.operation_id.clone(),
            source_database_uuid: record.source_database_uuid.clone(),
            active_database_uuid: uuid.clone(),
        };
        write_json_new(
            &bootstrap_dir.join(format!("identity-{}.json", record.record_id)),
            &identity,
        )?;
        format!("{stem}.id.json")
    } else {
        format!("{stem}.json")
    };
    write_json_new(&bootstrap_dir.join(filename), record)
}

fn latest_location_record(bootstrap_dir: &Path) -> CommandResult<Option<LocationRecord>> {
    Ok(location_records(bootstrap_dir)?.into_iter().last())
}

fn next_location_timestamp(bootstrap_dir: &Path) -> CommandResult<i64> {
    let now = now_millis()?;
    Ok(latest_location_record(bootstrap_dir)?
        .map(|record| record.created_at.saturating_add(1).max(now))
        .unwrap_or(now))
}

fn location_records(bootstrap_dir: &Path) -> CommandResult<Vec<LocationRecord>> {
    if !bootstrap_dir.exists() {
        return Ok(Vec::new());
    }
    require_real_directory(bootstrap_dir, "数据目录引导位置")?;
    let mut records = Vec::new();
    for entry in fs::read_dir(bootstrap_dir).map_err(io_error("无法读取数据目录引导位置"))?
    {
        let entry = entry.map_err(io_error("无法读取数据目录引导记录"))?;
        let name = entry.file_name();
        let name = name.to_str().unwrap_or_default();
        if !name.starts_with("location-") || !name.ends_with(".json") {
            continue;
        }
        let mut record: LocationRecord = read_json(&entry.path())?;
        validate_location_record(&record)?;
        if name.ends_with(".id.json") {
            let identity: LocationIdentity = read_json(&bootstrap_dir.join(format!(
                "identity-{}.json",
                canonical_token(&record.record_id)?
            )))?;
            if name
                != format!(
                    "location-{:020}-{}.id.json",
                    record.created_at, record.record_id
                )
                || record.state == "pending"
                || identity.version != STATE_VERSION
                || identity.record_id != record.record_id
                || identity.operation_id != record.operation_id
                || identity.source_database_uuid != record.source_database_uuid
                || Uuid::parse_str(&identity.active_database_uuid).is_err()
            {
                return Err(CommandError::new(
                    "DATA_LOCATION_STATE_INVALID",
                    "题库身份记录与目录登记不一致。",
                ));
            }
            record.active_database_uuid = Some(identity.active_database_uuid);
        }
        records.push(record);
    }
    records.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.record_id.cmp(&right.record_id))
    });
    Ok(records)
}

fn validate_location_record(record: &LocationRecord) -> CommandResult<()> {
    if record.version != STATE_VERSION
        || Uuid::parse_str(&record.record_id).is_err()
        || Uuid::parse_str(&record.operation_id).is_err()
        || Uuid::parse_str(&record.source_database_uuid).is_err()
        || record
            .active_database_uuid
            .as_ref()
            .is_some_and(|uuid| Uuid::parse_str(uuid).is_err())
        || !matches!(
            record.state.as_str(),
            "pending" | "completed" | "rolled_back"
        )
        || !Path::new(&record.active_data_root).is_absolute()
        || !valid_sha256(&record.target_tree_sha256_hex)
        || record
            .source_schema_version
            .is_some_and(|version| version < 1)
    {
        return Err(CommandError::new(
            "DATA_LOCATION_STATE_INVALID",
            "数据目录引导记录无效。",
        ));
    }
    Ok(())
}

fn canonical_real_directory(path: &Path, label: &str) -> CommandResult<PathBuf> {
    DATA_MOVE_DOMAIN.canonical_real_directory(path, label)
}

fn require_real_directory(path: &Path, label: &str) -> CommandResult<()> {
    DATA_MOVE_DOMAIN.require_real_directory(path, label)
}

fn path_text(path: &Path, label: &str) -> CommandResult<String> {
    let value = path
        .to_str()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            CommandError::new(
                "DATA_MOVE_PATH_INVALID",
                format!("{label}包含当前系统无法安全记录的字符。"),
            )
        })?;
    #[cfg(windows)]
    {
        if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
            return Ok(format!(r"\\{rest}"));
        }
        if let Some(rest) = value.strip_prefix(r"\\?\") {
            return Ok(rest.to_owned());
        }
    }
    Ok(value)
}

fn canonical_token(value: &str) -> CommandResult<String> {
    DATA_MOVE_DOMAIN.canonical_token(value)
}

fn write_json_new<T: Serialize>(path: &Path, value: &T) -> CommandResult<()> {
    DATA_MOVE_DOMAIN.write_json_new(path, value)
}

/// 在 Windows 上遇到杀毒软件、索引器或刚释放句柄造成的短暂共享冲突时，按有界退避重试 `fs::rename`。
fn rename_with_retry(source: &Path, destination: &Path) -> std::io::Result<()> {
    restart_ops::rename_with_retry(source, destination, &DATA_MOVE_RENAME_RETRY_DELAYS_MS, true)
}

fn read_json<T: DeserializeOwned>(path: &Path) -> CommandResult<T> {
    DATA_MOVE_DOMAIN.read_json(path)
}

fn sync_file(path: &Path) -> CommandResult<()> {
    crate::infra::sync_file(path).map_err(io_error("无法将迁移文件安全写入磁盘"))
}

fn backup_error(error: backup::BackupError) -> CommandError {
    DATA_MOVE_DOMAIN.backup_error(error)
}

fn io_error(context: &'static str) -> impl FnOnce(std::io::Error) -> CommandError {
    DATA_MOVE_DOMAIN.io_error(context)
}

fn now_millis() -> CommandResult<i64> {
    DATA_MOVE_DOMAIN.now_millis()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_token_rejects_paths_and_uppercase() {
        assert!(canonical_token("018f4c1a-1234-7abc-8def-0123456789ab").is_ok());
        assert!(canonical_token("../data").is_err());
        assert!(canonical_token("018F4C1A-1234-7ABC-8DEF-0123456789AB").is_err());
    }

    #[test]
    fn transient_filter_covers_backup_and_template_work_files() {
        for transient in [
            ".staging",
            ".STAGING",
            ".daily.123.partial.tqb",
            ".zt-import-1.partial",
            ".zt-delete-1.tombstone",
            ".tpl.docx.123.importing",
            ".tpl.docx.123.configuring",
            ".data-move-state-123.tmp",
        ] {
            assert!(should_skip_transient(transient), "{transient}");
        }
        assert!(!should_skip_transient("zhitiku.sqlite3"));
        assert!(!should_skip_transient("template.docx"));
    }

    #[cfg(windows)]
    #[test]
    fn rename_with_retry_handles_windows_sharing_violations() {
        use std::{os::windows::fs::OpenOptionsExt, thread, time::Duration};

        use crate::restart_ops::is_retryable_rename_error;

        assert!(is_retryable_rename_error(
            &std::io::Error::from_raw_os_error(32)
        ));
        assert!(is_retryable_rename_error(
            &std::io::Error::from_raw_os_error(33)
        ));
        assert!(is_retryable_rename_error(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));
        assert!(!is_retryable_rename_error(&std::io::Error::from(
            std::io::ErrorKind::NotFound
        )));

        let scratch = tempfile::tempdir().unwrap();
        let src = scratch.path().join("locked.bin");
        let dst = scratch.path().join("moved.bin");
        let held = OpenOptions::new()
            .create_new(true)
            .write(true)
            .share_mode(0)
            .open(&src)
            .unwrap();
        let releaser = thread::spawn(move || {
            thread::sleep(Duration::from_millis(60));
            drop(held);
        });
        rename_with_retry(&src, &dst).unwrap();
        releaser.join().unwrap();
        assert!(!src.exists());
        assert!(dst.is_file());
    }

    #[test]
    fn acknowledge_data_move_result_is_idempotent_and_probe_leaves_empty_target_clean() {
        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("source");
        let target = scratch.path().join("target");
        let bootstrap = scratch.path().join("bootstrap");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();

        let canonical_source = canonical_real_directory(&source, "源目录").unwrap();
        let validated_target = validate_empty_target(&canonical_source, &target).unwrap();
        assert!(
            fs::read_dir(&validated_target).unwrap().next().is_none(),
            "写入探测完成后空目标目录不应残留任何探测文件"
        );

        let operation_id = Uuid::now_v7().to_string();
        let record = LocationRecord {
            version: STATE_VERSION,
            record_id: Uuid::now_v7().to_string(),
            created_at: 1_000,
            operation_id: operation_id.clone(),
            state: "completed".to_owned(),
            active_data_root: validated_target.to_string_lossy().into_owned(),
            fallback_data_root: Some(canonical_source.to_string_lossy().into_owned()),
            source_database_uuid: Uuid::now_v7().to_string(),
            active_database_uuid: None,
            source_schema_version: Some(1),
            target_tree_sha256_hex: "ab".repeat(32),
            copied_file_count: 1,
            copied_byte_size: 128,
            duration_ms: 10,
            error_message: None,
        };
        write_location_record(&bootstrap, &record).unwrap();

        acknowledge_data_move_result(&bootstrap, &operation_id).unwrap();
        acknowledge_data_move_result(&bootstrap, &operation_id).unwrap();
        assert!(
            bootstrap
                .join(format!("ack-data-move-{operation_id}"))
                .is_file()
        );
    }
}

#[cfg(test)]
mod migration_recovery_tests {
    use std::time::Duration;

    use super::*;
    use crate::startup::{StartupProgress, initialize};

    async fn close_scratch(scratch: tempfile::TempDir) {
        let path = scratch.path().to_path_buf();
        for delay in [20, 50, 100, 200, 400, 800, 1000, 1500, 2000, 0] {
            match tokio::fs::remove_dir_all(&path).await {
                Ok(()) => {
                    let _ = scratch.keep();
                    return;
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound
                        && matches!(path.try_exists(), Ok(false)) =>
                {
                    let _ = scratch.keep();
                    return;
                }
                Err(error)
                    if cfg!(windows)
                        && delay > 0
                        && matches!(error.raw_os_error(), Some(2 | 3 | 5 | 32 | 33 | 145)) =>
                {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
                Err(error) => {
                    panic!("无法清理测试临时目录 {}：{error}", path.display());
                }
            }
        }
    }

    fn request(plan: &DataMovePlanApi) -> ScheduleDataMoveRequestApi {
        ScheduleDataMoveRequestApi {
            move_token: plan.move_token.clone(),
            expected_source_data_root: plan.source_data_root.clone(),
            expected_target_data_root: plan.target_data_root.clone(),
            confirmed_keep_old_data: true,
        }
    }

    #[tokio::test]
    async fn completed_move_reopens_existing_library_after_empty_export_directory_is_removed() {
        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("source");
        let target = scratch.path().join("target");
        let local = scratch.path().join("local");
        let bootstrap = local.join("bootstrap");
        let app_version = env!("CARGO_PKG_VERSION").to_owned();
        fs::create_dir(&target).unwrap();

        let original = AppState::initialize(source.clone(), app_version.clone()).await;
        let subject_id = "00000000-0000-4000-8000-0000000000d1";
        let original_uuid = {
            let database = original.database().await.unwrap();
            sqlx::query(
                "INSERT INTO subjects(id,name,name_key,sort_order,created_at_ms,updated_at_ms) \
                 VALUES(?,'迁移核对科目','迁移核对科目',99,1,1)",
            )
            .bind(subject_id)
            .execute(database.pool())
            .await
            .unwrap();
            database.database_uuid().await.unwrap()
        };
        let plan = prepare_data_move(&original, target.clone()).await.unwrap();
        schedule_data_move(&original, &bootstrap, &request(&plan))
            .await
            .unwrap();
        drop(original);

        let progress = StartupProgress::default();
        let moved = initialize(
            source.clone(),
            local.clone(),
            app_version.clone(),
            &progress,
        )
        .await
        .unwrap();
        assert_eq!(
            latest_location_record(&bootstrap).unwrap().unwrap().state,
            "completed"
        );
        let database = moved.database().await.unwrap();
        sqlx::query("UPDATE subjects SET name='仅迁移后修改', name_key='仅迁移后修改' WHERE id=?")
            .bind(subject_id)
            .execute(database.pool())
            .await
            .unwrap();
        database.close().await;
        drop(database);
        drop(moved);

        let export_dir = target.join("export");
        fs::remove_dir(&export_dir).unwrap();
        let reopened = initialize(
            source.clone(),
            local.clone(),
            app_version.clone(),
            &progress,
        )
        .await
        .unwrap();
        assert_eq!(
            fs::canonicalize(reopened.data_root()).unwrap(),
            fs::canonicalize(&target).unwrap()
        );
        let database = reopened.database().await.unwrap();
        let reopened_uuid = database.database_uuid().await.unwrap();
        let subject_name: String = sqlx::query_scalar("SELECT name FROM subjects WHERE id = ?")
            .bind(subject_id)
            .fetch_one(database.pool())
            .await
            .unwrap();
        database.close().await;
        drop(database);
        drop(reopened);
        assert_eq!(reopened_uuid, original_uuid);
        assert_eq!(subject_name, "仅迁移后修改");
        assert!(export_dir.is_dir());

        // A missing generated directory is distinct from an unsafe existing path.
        fs::remove_dir(&export_dir).unwrap();
        fs::write(&export_dir, b"ordinary file").unwrap();
        assert!(resolve_startup_data_root(&bootstrap, source.clone()).is_err());
        fs::remove_file(&export_dir).unwrap();

        let database_file = target.join("database/zhitiku.sqlite3");
        rename_with_retry(&database_file, &target.join("database/retained.sqlite3")).unwrap();
        let missing_database = initialize(source, local, app_version, &progress)
            .await
            .is_err();
        let database_stayed_missing = !database_file.exists();
        drop(progress);
        close_scratch(scratch).await;
        assert!(missing_database);
        assert!(database_stayed_missing);
    }

    #[tokio::test]
    async fn terminal_move_rejects_another_library_at_the_same_path_before_writing() {
        for rolled_back in [false, true] {
            let scratch = tempfile::tempdir().unwrap();
            let source = scratch.path().join("source");
            let target = scratch.path().join("target");
            let local = scratch.path().join("local");
            let bootstrap = local.join("bootstrap");
            let version = env!("CARGO_PKG_VERSION");
            fs::create_dir(&target).unwrap();
            let state = AppState::initialize(source.clone(), version.into()).await;
            let expected = state
                .database()
                .await
                .unwrap()
                .database_uuid()
                .await
                .unwrap();
            let plan = prepare_data_move(&state, target.clone()).await.unwrap();
            let scheduled = schedule_data_move(&state, &bootstrap, &request(&plan))
                .await
                .unwrap();
            drop(state);
            if rolled_back {
                fs::rename(&target, scratch.path().join("offline")).unwrap();
            }
            let active = if rolled_back { &source } else { &target };
            let progress = StartupProgress::default();
            let start = || initialize(source.clone(), local.clone(), version.into(), &progress);
            let state = start().await.unwrap();
            assert_eq!(
                fs::canonicalize(state.data_root()).unwrap(),
                fs::canonicalize(active).unwrap()
            );
            state.take_offline_for_test().await;
            acknowledge_data_move_result(&bootstrap, &scheduled.operation_id).unwrap();
            let registration = local.join(crate::uninstall::UNINSTALL_DATA_ROOT_RECORD_FILENAME);
            let registered = fs::read(&registration).unwrap();
            let retained = scratch.path().join("retained");
            rename_with_retry(active, &retained).unwrap();
            let other = AppState::initialize(active.clone(), version.into()).await;
            let other_uuid = other
                .database()
                .await
                .unwrap()
                .database_uuid()
                .await
                .unwrap();
            assert_ne!(other_uuid, expected);
            other.take_offline_for_test().await;
            let database = active.join("database/zhitiku.sqlite3");
            let before = fs::read(&database).unwrap();
            assert!(start().await.is_err());
            fs::remove_dir(active.join("export")).unwrap();
            assert!(start().await.is_err());
            assert_eq!(fs::read(&registration).unwrap(), registered);
            // Early installations can lack a registration. UUID verification
            // must still prevent writing to a different library.
            fs::remove_file(&registration).unwrap();
            assert!(start().await.is_err());
            assert!(!registration.exists());
            assert!(!active.join("export").exists());
            assert_eq!(fs::read(database).unwrap(), before);
            rename_with_retry(active, &scratch.path().join("unrelated")).unwrap();
            rename_with_retry(&retained, active).unwrap();
            fs::remove_dir(active.join("export")).unwrap();
            for _ in 0..2 {
                let state = start().await.unwrap();
                let db = state.database().await.unwrap();
                assert_eq!(db.database_uuid().await.unwrap(), expected);
                db.verify_integrity().await.unwrap();
                db.close().await;
            }
            drop(progress);
            close_scratch(scratch).await;
        }
    }

    #[tokio::test]
    async fn alternate_healthy_library_during_rollback() {
        let scratch = tempfile::tempdir().unwrap();
        let src = scratch.path().join("source");
        let target = scratch.path().join("target");
        let local = scratch.path().join("local");
        fs::create_dir(&target).unwrap();
        let s = AppState::initialize(src.clone(), "0.1.107".into()).await;
        let a = s.database().await.unwrap().database_uuid().await.unwrap();
        let plan = prepare_data_move(&s, target.clone()).await.unwrap();
        schedule_data_move(&s, &local.join("bootstrap"), &request(&plan))
            .await
            .unwrap();
        drop(s);
        // Both relocations stay inside the private temp directory. Original A stays intact.
        fs::rename(&src, scratch.path().join("original-a")).unwrap();
        fs::rename(&target, scratch.path().join("offline-target")).unwrap();
        let b = AppState::initialize(src.clone(), "0.1.107".into()).await;
        let b_id = b.database().await.unwrap().database_uuid().await.unwrap();
        b.database().await.unwrap().close().await;
        drop(b);
        let progress = StartupProgress::default();
        assert_ne!(a, b_id);
        assert!(
            initialize(src.clone(), local.clone(), "0.1.107".into(), &progress)
                .await
                .is_err()
        );
        assert_eq!(
            latest_location_record(&local.join("bootstrap"))
                .unwrap()
                .unwrap()
                .state,
            "pending"
        );
        fs::rename(&src, scratch.path().join("alternate-b")).unwrap();
        fs::rename(scratch.path().join("original-a"), &src).unwrap();
        let started = initialize(src, local.clone(), "0.1.107".into(), &progress)
            .await
            .unwrap();
        assert_eq!(
            started
                .database()
                .await
                .unwrap()
                .database_uuid()
                .await
                .unwrap(),
            a
        );
        assert_eq!(
            get_last_data_move_result(&local.join("bootstrap"))
                .unwrap()
                .unwrap()
                .outcome,
            "rolled_back"
        );
        started.database().await.unwrap().close().await;
        drop(started);
        drop(progress);
        close_scratch(scratch).await;
    }
    #[tokio::test]
    async fn retry_after_unwritable_bootstrap() {
        let scratch = tempfile::tempdir().unwrap();
        let src = scratch.path().join("source");
        let target = scratch.path().join("target");
        let bootstrap = scratch.path().join("bootstrap-unavailable");
        fs::write(&bootstrap, b"fixture").unwrap();
        fs::create_dir(&target).unwrap();
        let state = AppState::initialize(src, "0.1.107".into()).await;
        let source_before = state
            .database()
            .await
            .unwrap()
            .database_uuid()
            .await
            .unwrap();
        let plan = prepare_data_move(&state, target.clone()).await.unwrap();
        assert!(
            schedule_data_move(&state, &bootstrap, &request(&plan))
                .await
                .is_err()
        );
        assert!(fs::read_dir(&target).unwrap().next().is_none());
        assert_eq!(
            state
                .database()
                .await
                .unwrap()
                .database_uuid()
                .await
                .unwrap(),
            source_before
        );
        let retry = prepare_data_move(&state, target.clone()).await.unwrap();
        let backups = state.data_root().join("backup");
        let old_archive = format!(".data-move-{}.tqb", plan.move_token);
        let ordinary = format!(".data-move-{}.tqb", Uuid::now_v7());
        fs::write(backups.join(&old_archive), b"old transfer").unwrap();
        fs::write(backups.join(&ordinary), b"user backup").unwrap();
        schedule_data_move(
            &state,
            &scratch.path().join("good-bootstrap"),
            &request(&retry),
        )
        .await
        .unwrap();
        assert!(!target.join("backup").join(old_archive).exists());
        assert_eq!(
            fs::read(target.join("backup").join(ordinary)).unwrap(),
            b"user backup"
        );
        drop(state);
        close_scratch(scratch).await;
    }

    async fn downgrade_database_one_migration(root: &Path) -> i64 {
        use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

        let current = Database::current_schema_version();
        assert!(current >= 2, "需要至少两个迁移才能构造旧 schema 测试样本");
        let db_path = root.join("database/zhitiku.sqlite3");
        let options = SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(false);
        let mut conn = SqliteConnection::connect_with(&options).await.unwrap();
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version = ?")
            .bind(current)
            .execute(&mut conn)
            .await
            .unwrap();
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();
        current - 1
    }

    fn rewrite_latest_pending_record(
        bootstrap_dir: &Path,
        target: &Path,
        schema_version: Option<i64>,
        strip_schema_field: bool,
    ) {
        let mut record_path = None;
        let mut latest_name = String::new();
        for entry in fs::read_dir(bootstrap_dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("location-") && name.ends_with(".json") && name > latest_name {
                latest_name = name;
                record_path = Some(entry.path());
            }
        }
        let path = record_path.expect("必须存在 pending location 记录");
        let mut record: LocationRecord = read_json(&path).unwrap();
        let (hash, stats) = hash_persistent_components(target, None).unwrap();
        record.target_tree_sha256_hex = hash;
        record.copied_file_count = stats.file_count;
        record.copied_byte_size = stats.byte_size;
        record.source_schema_version = schema_version;
        let mut json_val = serde_json::to_value(&record).unwrap();
        if strip_schema_field {
            json_val
                .as_object_mut()
                .unwrap()
                .remove("sourceSchemaVersion");
        }
        fs::write(&path, serde_json::to_vec(&json_val).unwrap()).unwrap();
    }

    #[tokio::test]
    async fn pending_move_from_older_schema_switches_cleanly_after_app_upgrade() {
        for strip_schema_field in [false, true] {
            let scratch = tempfile::tempdir().unwrap();
            let src = scratch.path().join("source");
            let target = scratch.path().join("target");
            let local = scratch.path().join("local");
            let bootstrap = local.join("bootstrap");
            fs::create_dir(&target).unwrap();

            let state = AppState::initialize(src.clone(), "0.1.107".into()).await;
            let expected_uuid = state
                .database()
                .await
                .unwrap()
                .database_uuid()
                .await
                .unwrap();
            let plan = prepare_data_move(&state, target.clone()).await.unwrap();
            schedule_data_move(&state, &bootstrap, &request(&plan))
                .await
                .unwrap();
            drop(state);

            // 模拟旧版软件创建迁移后跨版本升级：原库与目标库均处于 current - 1
            let old_schema = downgrade_database_one_migration(&src).await;
            let target_old_schema = downgrade_database_one_migration(&target).await;
            assert_eq!(old_schema, target_old_schema);
            rewrite_latest_pending_record(
                &bootstrap,
                &target,
                if strip_schema_field {
                    None
                } else {
                    Some(old_schema)
                },
                strip_schema_field,
            );

            let progress = StartupProgress::default();
            let started = initialize(src.clone(), local.clone(), "0.1.108".into(), &progress)
                .await
                .expect("旧版 schema 的 pending 迁移跨版本升级后必须成功切换");
            let db = started.database().await.unwrap();
            assert_eq!(db.database_uuid().await.unwrap(), expected_uuid);
            assert_eq!(
                db.schema_version().await.unwrap(),
                Database::current_schema_version()
            );
            assert_eq!(
                fs::canonicalize(started.data_root()).unwrap(),
                fs::canonicalize(&target).unwrap()
            );
            assert_eq!(
                get_last_data_move_result(&bootstrap)
                    .unwrap()
                    .unwrap()
                    .outcome,
                "success"
            );
            db.close().await;
            drop(started);
            drop(progress);
            close_scratch(scratch).await;
        }
    }

    #[tokio::test]
    async fn pending_move_from_older_schema_rolls_back_and_upgrades_original_when_target_corrupt() {
        let scratch = tempfile::tempdir().unwrap();
        let src = scratch.path().join("source");
        let target = scratch.path().join("target");
        let local = scratch.path().join("local");
        let bootstrap = local.join("bootstrap");
        fs::create_dir(&target).unwrap();

        let state = AppState::initialize(src.clone(), "0.1.107".into()).await;
        let expected_uuid = state
            .database()
            .await
            .unwrap()
            .database_uuid()
            .await
            .unwrap();
        let plan = prepare_data_move(&state, target.clone()).await.unwrap();
        schedule_data_move(&state, &bootstrap, &request(&plan))
            .await
            .unwrap();
        drop(state);

        let old_schema = downgrade_database_one_migration(&src).await;
        let _ = downgrade_database_one_migration(&target).await;
        rewrite_latest_pending_record(&bootstrap, &target, Some(old_schema), false);

        // 破坏目标库文件，验证不会与旧版原库互锁，而是安全回退并把原库升级到当前 schema
        fs::write(target.join("database/zhitiku.sqlite3"), b"corrupted-target").unwrap();

        let progress = StartupProgress::default();
        let started = initialize(src.clone(), local.clone(), "0.1.108".into(), &progress)
            .await
            .expect("目标损坏且原库为旧 schema 时必须安全回退并升级，绝不永久死锁");
        let db = started.database().await.unwrap();
        assert_eq!(db.database_uuid().await.unwrap(), expected_uuid);
        assert_eq!(
            db.schema_version().await.unwrap(),
            Database::current_schema_version()
        );
        assert_eq!(
            fs::canonicalize(started.data_root()).unwrap(),
            fs::canonicalize(&src).unwrap()
        );
        assert_eq!(
            get_last_data_move_result(&bootstrap)
                .unwrap()
                .unwrap()
                .outcome,
            "rolled_back"
        );
        db.close().await;
        drop(started);
        drop(progress);
        close_scratch(scratch).await;
    }

    #[tokio::test]
    async fn pending_move_recovers_after_fallback_upgraded_before_finalize_failed() {
        let scratch = tempfile::tempdir().unwrap();
        let src = scratch.path().join("source");
        let target = scratch.path().join("target");
        let local = scratch.path().join("local");
        let bootstrap = local.join("bootstrap");
        fs::create_dir(&target).unwrap();

        let state = AppState::initialize(src.clone(), "0.1.107".into()).await;
        let expected_uuid = state
            .database()
            .await
            .unwrap()
            .database_uuid()
            .await
            .unwrap();
        let plan = prepare_data_move(&state, target.clone()).await.unwrap();
        schedule_data_move(&state, &bootstrap, &request(&plan))
            .await
            .unwrap();
        drop(state);

        // 模拟旧版 schema 创建的 pending 迁移，跨版本升级后目标损坏。
        let old_schema = downgrade_database_one_migration(&src).await;
        let _ = downgrade_database_one_migration(&target).await;
        rewrite_latest_pending_record(&bootstrap, &target, Some(old_schema), false);
        fs::write(target.join("database/zhitiku.sqlite3"), b"corrupted-target").unwrap();

        // 模拟前一次启动已回退并将原库就地升级到 current_schema，但 finalize_pending_startup 未能落盘：
        // 此时原库已是 current_schema，而 pending 记录里 source_schema_version 仍是 old_schema。
        let upgraded = crate::api::open_database(&src, "0.1.108").await.unwrap();
        assert_eq!(
            upgraded.schema_version().await.unwrap(),
            Database::current_schema_version()
        );
        upgraded.close().await;
        drop(upgraded);
        assert_eq!(
            latest_location_record(&bootstrap).unwrap().unwrap().state,
            "pending"
        );

        // 重启后再次启动初始化：绝不报 RESTORE_DATABASE_SCHEMA_MISMATCH，应正常恢复并提交 rolled_back。
        let progress = StartupProgress::default();
        let started = initialize(src.clone(), local.clone(), "0.1.108".into(), &progress)
            .await
            .expect("原库已就地升级到 current_schema 后重启必须顺利恢复，不得永久砖化");
        let db = started.database().await.unwrap();
        assert_eq!(db.database_uuid().await.unwrap(), expected_uuid);
        assert_eq!(
            db.schema_version().await.unwrap(),
            Database::current_schema_version()
        );
        assert_eq!(
            fs::canonicalize(started.data_root()).unwrap(),
            fs::canonicalize(&src).unwrap()
        );
        assert_eq!(
            get_last_data_move_result(&bootstrap)
                .unwrap()
                .unwrap()
                .outcome,
            "rolled_back"
        );
        db.close().await;
        drop(started);
        drop(progress);
        close_scratch(scratch).await;
    }

    #[tokio::test]
    async fn pending_move_recovers_after_target_upgraded_and_tree_changed_before_finalize_failed() {
        for strip_schema_field in [false, true] {
            let scratch = tempfile::tempdir().unwrap();
            let src = scratch.path().join("source");
            let target = scratch.path().join("target");
            let local = scratch.path().join("local");
            let bootstrap = local.join("bootstrap");
            fs::create_dir(&target).unwrap();

            let state = AppState::initialize(src.clone(), "0.1.107".into()).await;
            let expected_uuid = state
                .database()
                .await
                .unwrap()
                .database_uuid()
                .await
                .unwrap();
            let plan = prepare_data_move(&state, target.clone()).await.unwrap();
            schedule_data_move(&state, &bootstrap, &request(&plan))
                .await
                .unwrap();
            drop(state);

            let old_schema = downgrade_database_one_migration(&src).await;
            let _ = downgrade_database_one_migration(&target).await;
            rewrite_latest_pending_record(
                &bootstrap,
                &target,
                if strip_schema_field {
                    None
                } else {
                    Some(old_schema)
                },
                strip_schema_field,
            );

            // 先验证：目标库仍停留在 old_schema 但目录被额外篡改时，必须报 DATA_MOVE_TARGET_CHANGED
            let tamper_file = target.join("backup/tampered-before-upgrade.txt");
            fs::write(&tamper_file, b"tampered").unwrap();
            let startup_before_upgrade =
                resolve_startup_data_root(&bootstrap, src.clone()).unwrap();
            let err = validate_pending_target(&startup_before_upgrade)
                .await
                .unwrap_err();
            assert_eq!(err.code, "DATA_MOVE_TARGET_CHANGED");
            fs::remove_file(&tamper_file).unwrap();

            // 模拟前一次启动已就地升级目标库到 current_schema，并在 backup/ 写入唯一的升级前备份
            // zhitiku-pre-migration-*.sqlite3 导致直接树哈希变化，但 finalize_pending_startup 未落盘；
            // 同时原库离线，验证仍能通过升级前逻辑树与试升级逐表比对安全启用目标库而不死锁。
            let upgraded_target = crate::api::open_database(&target, "0.1.108").await.unwrap();
            assert_eq!(
                upgraded_target.schema_version().await.unwrap(),
                Database::current_schema_version()
            );
            upgraded_target.close().await;
            drop(upgraded_target);

            // 升级后若向 backup/ 注入未预期额外文件，必须被升级前逻辑树哈希拦截
            let injected = target.join("backup/pre-upgrade-auto.tqb");
            fs::write(&injected, b"unexpected").unwrap();
            let startup_injected = resolve_startup_data_root(&bootstrap, src.clone()).unwrap();
            let err = validate_pending_target(&startup_injected)
                .await
                .unwrap_err();
            assert_eq!(err.code, "DATA_MOVE_TARGET_CHANGED");
            fs::remove_file(&injected).unwrap();

            fs::rename(&src, scratch.path().join("offline-source")).unwrap();

            let progress = StartupProgress::default();
            let started = initialize(src.clone(), local.clone(), "0.1.108".into(), &progress)
                .await
                .expect("已就地升级到 current_schema 的目标库在 finalize 失败后重启必须正常启用");
            let db = started.database().await.unwrap();
            assert_eq!(db.database_uuid().await.unwrap(), expected_uuid);
            assert_eq!(
                db.schema_version().await.unwrap(),
                Database::current_schema_version()
            );
            assert_eq!(
                fs::canonicalize(started.data_root()).unwrap(),
                fs::canonicalize(&target).unwrap()
            );
            assert_eq!(
                get_last_data_move_result(&bootstrap)
                    .unwrap()
                    .unwrap()
                    .outcome,
                "success"
            );
            db.close().await;
            drop(started);
            drop(progress);
            close_scratch(scratch).await;
        }
    }

    #[tokio::test]
    async fn pending_move_upgraded_target_rejects_db_tamper_deleted_backup_export_and_injected_files()
     {
        use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

        let scratch = tempfile::tempdir().unwrap();
        let src = scratch.path().join("source");
        let target = scratch.path().join("target");
        let local = scratch.path().join("local");
        let bootstrap = local.join("bootstrap");
        fs::create_dir(&target).unwrap();

        let state = AppState::initialize(src.clone(), "0.1.107".into()).await;
        // 预先在 backup/ 与 export/ 写入真实用户文件，确保跨版本升级校验不会忽略这两个目录
        fs::write(src.join("backup/user-archive.tqb"), b"user-backup-bytes").unwrap();
        fs::write(src.join("export/paper.docx"), b"user-export-bytes").unwrap();
        let plan = prepare_data_move(&state, target.clone()).await.unwrap();
        schedule_data_move(&state, &bootstrap, &request(&plan))
            .await
            .unwrap();
        drop(state);

        let old_schema = downgrade_database_one_migration(&src).await;
        let _ = downgrade_database_one_migration(&target).await;
        rewrite_latest_pending_record(&bootstrap, &target, Some(old_schema), false);

        // 合法就地升级目标库到 current_schema（生成唯一的 backup/zhitiku-pre-migration-*.sqlite3）
        let upgraded = AppState::initialize(target.clone(), "0.1.108".into()).await;
        // 核验离线目录前完成日志落盘和辅助文件释放，避免扫描到正在回收的条目。
        upgraded.take_offline_for_test().await;

        let startup = resolve_startup_data_root(&bootstrap, src.clone()).unwrap();
        // 基线：未篡改的已升级目标应校验通过
        validate_pending_target(&startup)
            .await
            .expect("未篡改的合法跨版本升级目标必须通过校验");

        // 1. 删空 export/ 中的用户导出文件 -> 必须拒收 DATA_MOVE_TARGET_CHANGED
        let target_export = target.join("export/paper.docx");
        let saved_export = fs::read(&target_export).unwrap();
        fs::remove_file(&target_export).unwrap();
        let err = validate_pending_target(&startup).await.unwrap_err();
        assert_eq!(err.code, "DATA_MOVE_TARGET_CHANGED");
        fs::write(&target_export, saved_export).unwrap();

        // 2. 删除 backup/ 中原有的用户备份 -> 必须拒收 DATA_MOVE_TARGET_CHANGED
        let target_backup = target.join("backup/user-archive.tqb");
        let saved_backup = fs::read(&target_backup).unwrap();
        fs::remove_file(&target_backup).unwrap();
        let err = validate_pending_target(&startup).await.unwrap_err();
        assert_eq!(err.code, "DATA_MOVE_TARGET_CHANGED");
        fs::write(&target_backup, saved_backup).unwrap();

        // 3. 向 database/ 注入额外文件 -> 必须拒收 DATA_MOVE_TARGET_CHANGED
        let injected_db = target.join("database/extra.bin");
        fs::write(&injected_db, b"injected").unwrap();
        let err = validate_pending_target(&startup).await.unwrap_err();
        assert_eq!(err.code, "DATA_MOVE_TARGET_CHANGED");
        fs::remove_file(&injected_db).unwrap();

        // 4. 在 backup/ 事后伪造第二个 zhitiku-pre-migration-*.sqlite3 -> 逻辑树文件数与摘要不匹配必须拒收
        let second_pre = target.join("backup/zhitiku-pre-migration-second.sqlite3");
        fs::write(&second_pre, b"duplicate").unwrap();
        let err = validate_pending_target(&startup).await.unwrap_err();
        assert_eq!(err.code, "DATA_MOVE_TARGET_CHANGED");
        fs::remove_file(&second_pre).unwrap();

        // 5. 篡改已升级目标库中的业务数据 -> 试升级逐表比对必须拒收 DATA_MOVE_TARGET_CHANGED
        {
            let opts = SqliteConnectOptions::new()
                .filename(target.join("database/zhitiku.sqlite3"))
                .create_if_missing(false);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query(
                "INSERT INTO subjects(id,name,name_key,sort_order,created_at_ms,updated_at_ms) \
                 VALUES('00000000-0000-4000-8000-000000000099','篡改科目','篡改科目',99,1,1)",
            )
            .execute(&mut conn)
            .await
            .unwrap();
            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .execute(&mut conn)
                .await
                .unwrap();
            conn.close().await.unwrap();
        }
        let err = validate_pending_target(&startup).await.unwrap_err();
        assert_eq!(
            err.code, "DATA_MOVE_TARGET_CHANGED",
            "篡改已升级目标库表数据必须被试升级逐表比对拒收"
        );

        close_scratch(scratch).await;
    }

    #[tokio::test]
    async fn pending_move_recovers_after_target_upgraded_with_multiple_existing_pre_migration_backups()
     {
        let scratch = tempfile::tempdir().unwrap();
        let src = scratch.path().join("source");
        let target = scratch.path().join("target");
        let local = scratch.path().join("local");
        let bootstrap = local.join("bootstrap");
        fs::create_dir(&target).unwrap();

        let state = AppState::initialize(src.clone(), "0.1.107".into()).await;
        let expected_uuid = state
            .database()
            .await
            .unwrap()
            .database_uuid()
            .await
            .unwrap();
        // 模拟老用户目录原本已存在 2 个历史预迁移备份文件
        let hist1_bytes = b"legacy-pre-migration-snapshot-20250101".to_vec();
        let hist2_bytes = b"legacy-pre-migration-snapshot-20250601-v2".to_vec();
        fs::write(
            src.join("backup/zhitiku-pre-migration-20250101.sqlite3"),
            &hist1_bytes,
        )
        .unwrap();
        fs::write(
            src.join("backup/zhitiku-pre-migration-20250601.sqlite3"),
            &hist2_bytes,
        )
        .unwrap();

        let plan = prepare_data_move(&state, target.clone()).await.unwrap();
        schedule_data_move(&state, &bootstrap, &request(&plan))
            .await
            .unwrap();
        drop(state);

        let old_schema = downgrade_database_one_migration(&src).await;
        let _ = downgrade_database_one_migration(&target).await;
        rewrite_latest_pending_record(&bootstrap, &target, Some(old_schema), false);

        // 模拟跨版本启动已就地升级目标库到 current_schema，并在 target/backup/ 生成第 3 个预迁移备份
        let upgraded_target = AppState::initialize(target.clone(), "0.1.108".into()).await;
        assert_eq!(
            upgraded_target
                .database()
                .await
                .unwrap()
                .schema_version()
                .await
                .unwrap(),
            Database::current_schema_version()
        );
        upgraded_target.take_offline_for_test().await;

        let pre_migration_count = fs::read_dir(target.join("backup"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                let name = entry.file_name();
                name.to_str().is_some_and(|text| {
                    text.starts_with("zhitiku-pre-migration-") && text.ends_with(".sqlite3")
                })
            })
            .count();
        assert_eq!(
            pre_migration_count, 3,
            "目标 backup/ 应同时包含 2 个历史预迁移备份与 1 个本次升级生成的新备份"
        );

        let startup = resolve_startup_data_root(&bootstrap, src.clone()).unwrap();

        // 事后额外注入第 4 个伪造预迁移备份必须仍被拒收
        let forged = target.join("backup/zhitiku-pre-migration-forged.sqlite3");
        fs::write(&forged, b"forged-backup").unwrap();
        let err = validate_pending_target(&startup).await.unwrap_err();
        assert_eq!(err.code, "DATA_MOVE_TARGET_CHANGED", "{err:?}");
        fs::remove_file(&forged).unwrap();

        // 任一历史预迁移备份被置空（0 字节）必须立即拒收
        let hist1_target = target.join("backup/zhitiku-pre-migration-20250101.sqlite3");
        fs::write(&hist1_target, b"").unwrap();
        let err = validate_pending_target(&startup).await.unwrap_err();
        assert_eq!(err.code, "DATA_MOVE_TARGET_CHANGED", "{err:?}");
        fs::write(&hist1_target, &hist1_bytes).unwrap();

        // 原库离线后重启初始化，必须精准匹配第 3 个预迁移备份并成功切换至 target
        fs::rename(&src, scratch.path().join("offline-source")).unwrap();
        let progress = StartupProgress::default();
        let started = initialize(src.clone(), local.clone(), "0.1.108".into(), &progress)
            .await
            .expect("多历史预迁移备份场景下跨版本重启恢复必须成功");
        let db = started.database().await.unwrap();
        assert_eq!(db.database_uuid().await.unwrap(), expected_uuid);
        assert_eq!(
            db.schema_version().await.unwrap(),
            Database::current_schema_version()
        );
        assert_eq!(
            fs::canonicalize(started.data_root()).unwrap(),
            fs::canonicalize(&target).unwrap()
        );
        assert_eq!(
            get_last_data_move_result(&bootstrap)
                .unwrap()
                .unwrap()
                .outcome,
            "success"
        );
        assert_eq!(fs::read(&hist1_target).unwrap(), hist1_bytes);
        assert_eq!(
            fs::read(target.join("backup/zhitiku-pre-migration-20250601.sqlite3")).unwrap(),
            hist2_bytes
        );
        db.close().await;
        drop(started);
        drop(progress);
        close_scratch(scratch).await;
    }

    #[tokio::test]
    async fn pending_move_recovers_with_existing_zero_byte_and_directory_pre_migration_entries() {
        let scratch = tempfile::tempdir().unwrap();
        let src = scratch.path().join("source");
        let target = scratch.path().join("target");
        let local = scratch.path().join("local");
        let bootstrap = local.join("bootstrap");
        fs::create_dir(&target).unwrap();

        let state = AppState::initialize(src.clone(), "0.1.107".into()).await;
        let expected_uuid = state
            .database()
            .await
            .unwrap()
            .database_uuid()
            .await
            .unwrap();

        // 模拟老用户源目录 backup/ 中原本就存在同名 0 字节文件与同名子目录
        let empty_name = "zhitiku-pre-migration-empty.sqlite3";
        let dir_name = "zhitiku-pre-migration-legacy-dir.sqlite3";
        fs::write(src.join("backup").join(empty_name), b"").unwrap();
        fs::create_dir(src.join("backup").join(dir_name)).unwrap();
        fs::write(src.join("backup").join(dir_name).join("note.txt"), b"keep").unwrap();

        let plan = prepare_data_move(&state, target.clone()).await.unwrap();
        schedule_data_move(&state, &bootstrap, &request(&plan))
            .await
            .unwrap();
        drop(state);

        let old_schema = downgrade_database_one_migration(&src).await;
        let _ = downgrade_database_one_migration(&target).await;
        rewrite_latest_pending_record(&bootstrap, &target, Some(old_schema), false);

        // 模拟跨版本启动已就地升级目标库到 current_schema，并在 target/backup/ 生成真正的新预迁移备份
        let upgraded_target = crate::api::open_database(&target, "0.1.108").await.unwrap();
        assert_eq!(
            upgraded_target.schema_version().await.unwrap(),
            Database::current_schema_version()
        );
        upgraded_target.close().await;
        drop(upgraded_target);

        let startup = resolve_startup_data_root(&bootstrap, src.clone()).unwrap();

        // 事后额外注入新的 0 字节同名文件仍会因树哈希不匹配被 100% 拒收
        let injected_empty = target.join("backup/zhitiku-pre-migration-injected-empty.sqlite3");
        fs::write(&injected_empty, b"").unwrap();
        let err = validate_pending_target(&startup).await.unwrap_err();
        assert_eq!(err.code, "DATA_MOVE_TARGET_CHANGED");
        fs::remove_file(&injected_empty).unwrap();

        // 原库离线后重启初始化，必须跳过历史 0 字节文件与同名子目录并成功恢复跨版本迁移
        fs::rename(&src, scratch.path().join("offline-source")).unwrap();
        let progress = StartupProgress::default();
        let started = initialize(src.clone(), local.clone(), "0.1.108".into(), &progress)
            .await
            .expect("源目录原有同名 0 字节文件与子目录场景下跨版本恢复必须成功");
        let db = started.database().await.unwrap();
        assert_eq!(db.database_uuid().await.unwrap(), expected_uuid);
        assert_eq!(
            db.schema_version().await.unwrap(),
            Database::current_schema_version()
        );
        assert_eq!(
            fs::canonicalize(started.data_root()).unwrap(),
            fs::canonicalize(&target).unwrap()
        );
        assert_eq!(
            get_last_data_move_result(&bootstrap)
                .unwrap()
                .unwrap()
                .outcome,
            "success"
        );
        assert_eq!(
            fs::read(target.join("backup").join(empty_name)).unwrap(),
            b""
        );
        assert_eq!(
            fs::read(target.join("backup").join(dir_name).join("note.txt")).unwrap(),
            b"keep"
        );

        db.close().await;
        drop(started);
        drop(progress);
        close_scratch(scratch).await;
    }
}
