use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    api::{
        AppState, backups,
        models::{
            BackupInspectionApi, BackupRecordApi, CommandError, CommandResult,
            RestoreDataSummaryApi, RestorePlanApi, RestoreResultApi, RestoreScheduledApi,
            ScheduleRestoreRequestApi,
        },
    },
    backup::{self, BackupInspection, BackupLimits},
    db::Database,
    infra::is_symlink_or_reparse_point,
    restart_ops::{
        self, RESTORE_DOMAIN, RESTORE_SWITCH_RETRY_DELAYS_MS,
        retry_windows_sharing as retry_sharing, valid_sha256,
    },
};

use super::{RestoreCandidateSummary, inspect_prepared_candidate, prepare_restore_candidate};

const RESTORE_STATE_VERSION: u32 = 1;
const RESTORE_PLAN_LIFETIME_MS: i64 = 30 * 60 * 1_000;
const COMPONENTS: [&str; 3] = ["database", "resources", "templates"];
// Created before any rollback move and retained after it completes. Besides
// preserving the rejected candidate, this directory records the rollback phase
// across restarts, including journals left by versions without this check.
const ROLLBACK_STAGING_DIR: &str = "failed-new";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RestorePlanFile {
    version: u32,
    operation_id: String,
    restore_token: String,
    created_at: i64,
    expires_at: i64,
    source_display_filename: String,
    archive_sha256_hex: String,
    source_database_uuid: String,
    incoming_summary: RestoreCandidateSummary,
    incoming_tree_sha256_hex: String,
    #[serde(
        default,
        deserialize_with = "present_rescue_mode",
        skip_serializing_if = "Option::is_none"
    )]
    rescue_mode: Option<bool>,
}

// Older plans omitted the flag. An explicit null is not a legacy plan.
fn present_rescue_mode<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<bool>, D::Error> {
    bool::deserialize(input).map(Some)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ActiveRestoreJournal {
    version: u32,
    operation_id: String,
    restore_token: String,
    scheduled_at: i64,
    source_database_uuid: String,
    archive_sha256_hex: String,
    incoming_summary: RestoreCandidateSummary,
    incoming_tree_sha256_hex: String,
    #[serde(default)]
    original_database_sha256: Option<String>,
    pre_restore_backup: Option<BackupRecordApi>,
    rescue_mode: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PreflightOwner {
    version: u32,
    operation_id: String,
    created_at: i64,
}

struct OperationCleanup {
    path: PathBuf,
    active: bool,
}

impl OperationCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for OperationCleanup {
    fn drop(&mut self) {
        if self.active {
            let _ = remove_preflight(&self.path);
        }
    }
}

pub async fn prepare_restore(
    state: &AppState,
    backup_path: PathBuf,
) -> CommandResult<RestorePlanApi> {
    state.ensure_location_confirmed()?;
    let original_inspection = inspect_archive(backup_path.clone()).await?;
    state.ensure_location_confirmed()?;
    let operation_id = Uuid::now_v7().to_string();
    let restore_token = operation_id.clone();
    let operation_dir = create_operation_dir(state.data_root(), &operation_id)?;
    let mut cleanup = OperationCleanup::new(operation_dir.clone());
    write_json_new(
        &operation_dir.join("preparing.json"),
        &PreflightOwner {
            version: RESTORE_STATE_VERSION,
            operation_id: operation_id.clone(),
            created_at: now_millis()?,
        },
    )?;
    let controlled_archive = operation_dir.join("source.tqb");
    copy_controlled_archive(&backup_path, &controlled_archive, &original_inspection).await?;
    let controlled_inspection = inspect_archive(controlled_archive.clone()).await?;
    if controlled_inspection.archive_sha256_hex != original_inspection.archive_sha256_hex
        || controlled_inspection.manifest_sha256_hex != original_inspection.manifest_sha256_hex
    {
        return Err(CommandError::new(
            "RESTORE_ARCHIVE_CHANGED",
            "备份文件在复制到安全暂存区时发生变化，已停止恢复。",
        ));
    }

    let incoming_dir = operation_dir.join("incoming");
    fs::create_dir(&incoming_dir).map_err(|error| {
        CommandError::new(
            "RESTORE_STAGING_CREATE_FAILED",
            format!("无法创建恢复暂存目录：{error}"),
        )
    })?;
    let archive_for_extract = controlled_archive.clone();
    let incoming_for_extract = incoming_dir.clone();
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
            "RESTORE_EXTRACT_TASK_FAILED",
            format!("恢复解包任务未能正常完成：{error}"),
        )
    })?
    .map_err(backup_error)?;
    let incoming_summary = prepare_restore_candidate(&extracted, state.app_version()).await?;
    let incoming_tree_sha256_hex = hash_candidate_tree(incoming_dir.clone()).await?;
    let current_summary = match state.database().await {
        Ok(database) => Some(database_summary(&database).await?),
        Err(_) => None,
    };
    state.ensure_location_confirmed()?;
    let now = now_millis()?;
    let expires_at = now.saturating_add(RESTORE_PLAN_LIFETIME_MS);
    let plan = RestorePlanFile {
        version: RESTORE_STATE_VERSION,
        operation_id: operation_id.clone(),
        restore_token: restore_token.clone(),
        created_at: now,
        expires_at,
        source_display_filename: display_filename(&backup_path)?,
        archive_sha256_hex: controlled_inspection.archive_sha256_hex.clone(),
        source_database_uuid: controlled_inspection.manifest.database_uuid.clone(),
        incoming_summary: incoming_summary.clone(),
        incoming_tree_sha256_hex,
        rescue_mode: Some(current_summary.is_none()),
    };
    write_json_new(&operation_dir.join("plan.json"), &plan)?;
    cleanup.disarm();

    let mut warnings = vec![
        "确认后软件会先创建当前数据的完整恢复前备份，再自动重启并切换数据。".to_owned(),
        "恢复成功后，原数据库、模板和资源目录仍会保留，不会自动删除。".to_owned(),
    ];
    if current_summary.is_none() {
        warnings.push(
            "当前数据库无法读取，因此不能生成标准 .tqb 恢复前备份；救援恢复会把现有数据库、模板和资源目录原样隔离保留，再切换到已验证的备份。"
                .to_owned(),
        );
    }
    let current_database_healthy = current_summary.is_some();
    Ok(RestorePlanApi {
        restore_token,
        expires_at,
        source_display_filename: plan.source_display_filename,
        archive_inspection: inspection_api(&controlled_inspection),
        current_summary: current_summary.map(summary_api),
        incoming_summary: summary_api(incoming_summary),
        current_database_healthy,
        warnings,
        automatic_pre_restore_backup_required: current_database_healthy,
        requires_restart: true,
    })
}

pub async fn cancel_restore(state: &AppState, restore_token: &str) -> CommandResult<()> {
    state.ensure_location_confirmed()?;
    let operation_id = canonical_token(restore_token)?;
    let _maintenance = state.exclusive_maintenance_lease().await;
    state.ensure_location_confirmed()?;
    let restore_root = ensure_restore_root(state.data_root())?;
    if matches!(fs::symlink_metadata(restore_root.join(&operation_id)), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(());
    }
    let active_path = restore_root.join("active.json");
    if active_path.exists() {
        return Err(CommandError::new(
            "RESTORE_ALREADY_SCHEDULED",
            "恢复已经进入重启切换阶段，不能再取消。",
        ));
    }
    let operation_dir = checked_operation_dir(&restore_root, &operation_id)?;
    if operation_dir.join("old").exists()
        || operation_dir.join(ROLLBACK_STAGING_DIR).exists()
        || operation_dir.join("terminal.json").exists()
    {
        return Err(CommandError::new(
            "RESTORE_ALREADY_FINISHED",
            "恢复已经执行，保留的旧数据不能通过取消操作删除。",
        ));
    }
    // A previous cancellation can have removed the last file while a directory
    // handle still prevented removal of the now empty directory.
    if fs::read_dir(&operation_dir)
        .map_err(io_error("无法检查恢复工作目录"))?
        .next()
        .is_none()
    {
        return remove_preflight_path(|| fs::remove_dir(&operation_dir));
    }
    let plan: RestorePlanFile = read_json(&operation_dir.join("plan.json"))?;
    validate_plan_identity(&plan, &operation_id)?;
    remove_preflight(&operation_dir)
}

pub async fn schedule_restore(
    state: &AppState,
    request: &ScheduleRestoreRequestApi,
) -> CommandResult<RestoreScheduledApi> {
    state.ensure_location_confirmed()?;
    if !request.confirmed_current_data_replacement {
        return Err(CommandError::validation(
            "必须明确确认当前题库数据将被备份内容替换。",
        ));
    }
    let operation_id = canonical_token(&request.restore_token)?;
    if !valid_sha256(&request.expected_archive_sha256_hex) {
        return Err(CommandError::validation("恢复确认中的归档 SHA-256 无效。"));
    }
    let mut maintenance = state.restore_maintenance_lease().await;
    state.ensure_location_confirmed()?;
    let restore_root = ensure_restore_root(state.data_root())?;
    if restore_root.join("last-result.json").exists() {
        return Err(CommandError::new(
            "RESTORE_RESULT_PENDING_ACKNOWLEDGEMENT",
            "请先查看并确认上一次恢复结果，再安排新的恢复。",
        ));
    }
    let operation_dir = checked_operation_dir(&restore_root, &operation_id)?;
    let plan: RestorePlanFile = read_json(&operation_dir.join("plan.json"))?;
    validate_plan_identity(&plan, &operation_id)?;
    if now_millis()? > plan.expires_at {
        return Err(CommandError::new(
            "RESTORE_PLAN_EXPIRED",
            "恢复确认已过期，请重新选择并校验备份文件。",
        ));
    }
    if request.expected_archive_sha256_hex != plan.archive_sha256_hex {
        return Err(CommandError::new(
            "RESTORE_CONFIRMATION_MISMATCH",
            "恢复确认的备份摘要与预检结果不一致。",
        ));
    }

    let active_path = restore_root.join("active.json");
    if active_path.exists() {
        return Err(CommandError::new(
            "RESTORE_ALREADY_SCHEDULED",
            "已经有一项恢复等待重启执行。",
        ));
    }
    let controlled_archive = operation_dir.join("source.tqb");
    let inspection = inspect_archive(controlled_archive).await?;
    if inspection.archive_sha256_hex != plan.archive_sha256_hex
        || inspection.manifest.database_uuid != plan.source_database_uuid
    {
        return Err(CommandError::new(
            "RESTORE_ARCHIVE_CHANGED",
            "受控备份副本在确认后发生变化，已停止恢复。",
        ));
    }
    let summary =
        inspect_prepared_candidate(&operation_dir.join("incoming"), &plan.source_database_uuid)
            .await?;
    if summary != plan.incoming_summary {
        return Err(CommandError::new(
            "RESTORE_CANDIDATE_CHANGED",
            "恢复候选内容在确认后发生变化，已停止恢复。",
        ));
    }
    let tree_sha256 = hash_candidate_tree(operation_dir.join("incoming")).await?;
    if tree_sha256 != plan.incoming_tree_sha256_hex {
        return Err(CommandError::new(
            "RESTORE_CANDIDATE_CHANGED",
            "恢复候选文件在确认后发生变化，已停止恢复。",
        ));
    }

    let timestamp = now_millis()?;
    let rescue_mode = plan.rescue_mode.unwrap_or(false);
    let pre_restore_backup = if !rescue_mode {
        let database = maintenance.database().ok_or_else(|| {
            CommandError::new(
                "DATABASE_UNAVAILABLE",
                "当前数据库不可用，无法创建恢复前备份；请重新检查或改用救援恢复。",
            )
        })?;
        let filename = format!(
            "TK试题题库_恢复前_{}_{}.tqb",
            timestamp,
            Uuid::now_v7().simple()
        );
        let path = database.paths().backup_dir().join(&filename);
        Some(
            backups::create_pre_restore_backup(database, path, state.app_version())
                .await?
                .record,
        )
    } else {
        // 救援恢复计划仅在数据库不可用时有效；若当前数据库已恢复健康，必须拒绝并要求重新预检，
        // 以强制生成恢复前 .tqb 安全备份与原库磁盘摘要校验。
        if maintenance.database().is_some() {
            return Err(CommandError::new(
                "RESTORE_PLAN_STATE_CHANGED",
                "当前数据库已恢复健康，救援恢复计划已失效，请重新检查备份以创建恢复前安全备份。",
            ));
        }
        for name in COMPONENTS {
            let _ = direct_real_child(state.data_root(), name, "待救援的当前数据目录")?;
        }
        None
    };
    let pre_restore_filename = pre_restore_backup
        .as_ref()
        .map(|record| record.display_filename.clone());
    // 必须先完成 WAL 落盘并关闭 SQLite 连接池，再计算原库磁盘 SHA-256，
    // 否则后续 checkpoint 会改写主库文件并导致重启或回滚核验时摘要失配。
    let closed_db = state
        .flush_and_close_for_maintenance(&mut maintenance)
        .await?;
    let original_database_sha256 = if rescue_mode {
        None
    } else {
        match super::candidate::database_digest(state.data_root()).await {
            Ok(digest) => Some(digest),
            Err(error) => {
                if closed_db {
                    state
                        .reopen_after_maintenance_failure(&mut maintenance)
                        .await;
                }
                return Err(error);
            }
        }
    };
    let journal = ActiveRestoreJournal {
        version: RESTORE_STATE_VERSION,
        operation_id: operation_id.clone(),
        restore_token: request.restore_token.clone(),
        scheduled_at: timestamp,
        source_database_uuid: plan.source_database_uuid,
        archive_sha256_hex: plan.archive_sha256_hex,
        incoming_summary: plan.incoming_summary,
        incoming_tree_sha256_hex: plan.incoming_tree_sha256_hex,
        original_database_sha256,
        pre_restore_backup,
        rescue_mode,
    };
    if let Err(error) = write_json_new(&active_path, &journal) {
        if closed_db {
            state
                .reopen_after_maintenance_failure(&mut maintenance)
                .await;
        }
        return Err(error);
    }
    state
        .hold_restore_maintenance_until_restart(maintenance)
        .await;
    Ok(RestoreScheduledApi {
        operation_id,
        pre_restore_backup_filename: pre_restore_filename,
        requires_restart: true,
    })
}

/// Reconcile completed restores made by a client that only understands v1
/// locations, including a downgrade after we already bound a current UUID.
pub(crate) async fn legacy_restored_uuid(
    data_root: &Path,
    since: i64,
    base_uuid: &str,
    owned: bool,
    bound_record_id: Option<&str>,
) -> CommandResult<Option<String>> {
    let Some(root) = existing_restore_root(data_root)? else {
        return Ok(None);
    };
    let active: Option<ActiveRestoreJournal> = read_json_if_exists(&root.join("active.json"))?;
    let now = now_millis()?;
    let mut restores = Vec::new();
    for entry in fs::read_dir(&root).map_err(io_error("无法读取恢复历史"))? {
        let entry = entry.map_err(io_error("无法读取恢复历史"))?;
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|id| canonical_token(id).ok())
        else {
            continue;
        };
        // Both operation and bound location IDs are canonical UUIDv7. Older
        // operations were already considered at registration. Do not depend
        // on their historical files still being readable.
        if bound_record_id.is_some_and(|bound| id.as_str() <= bound)
            || active
                .as_ref()
                .is_some_and(|journal| journal.operation_id == id)
        {
            continue;
        }
        let dir = checked_operation_dir(&root, &id)?;
        let Some(result) = read_json_if_exists::<RestoreResultApi>(&dir.join("terminal.json"))?
        else {
            continue;
        };
        if result.operation_id != id || result.outcome != "success" {
            continue;
        }
        let plan: RestorePlanFile = read_json(&dir.join("plan.json"))?;
        validate_plan_identity(&plan, &id)?;
        if plan.created_at < since
            || (bound_record_id.is_some() && (plan.created_at == since || plan.created_at > now))
            || result.restored_database_uuid.as_deref() != Some(&plan.source_database_uuid)
            || plan.incoming_summary.database_uuid != plan.source_database_uuid
        {
            continue;
        }
        let backed_up = plan.rescue_mode != Some(true)
            && result.pre_restore_backup_filename.is_some()
            && result.summary.as_ref().is_some_and(|summary| {
                summary.database_uuid == plan.source_database_uuid
                    && summary.database_schema_version
                        == plan.incoming_summary.database_schema_version
            });
        restores.push((plan.created_at, id, plan.source_database_uuid, backed_up));
    }
    restores.sort();
    if bound_record_id.is_none() && owned {
        return Ok(restores.pop().map(|(_, _, uuid, _)| uuid));
    }
    if restores.is_empty()
        || (bound_record_id.is_some()
            && restores
                .last()
                .is_some_and(|(_, _, uuid, _)| uuid == base_uuid))
    {
        return Ok(None);
    }
    // A directory marker alone cannot supersede an already bound identity.
    // Also require the full chain when the original migration has no marker.
    let mut previous = base_uuid.to_owned();
    for (_, id, incoming, backed_up) in restores {
        if bound_record_id.is_some() {
            if incoming == previous {
                continue;
            }
            if !backed_up {
                return Err(CommandError::new(
                    "RESTORE_ORIGINAL_UNCONFIRMED",
                    "旧版本的恢复记录不足以核对已登记的题库身份。",
                ));
            }
        }
        let operation = checked_operation_dir(&root, &id)?;
        let old = direct_real_child(&operation, "old", "历史恢复的原题库目录")?;
        direct_real_child(&old, "database", "历史恢复的原数据库目录")?;
        if !matches!(super::candidate::existing_database_uuid(&old).await, Ok(actual) if actual == previous)
        {
            return Err(CommandError::new(
                "RESTORE_ORIGINAL_UNCONFIRMED",
                "无法核对历史恢复和迁移原库的归属。",
            ));
        }
        previous = incoming;
    }
    Ok(Some(previous))
}

/// Only an authenticated switch in progress may account for a gap in the
/// configured root. Validate ownership before considering any retained path.
pub(crate) fn retained_original(data_root: &Path) -> CommandResult<Option<PathBuf>> {
    let Some(root) = existing_restore_root(data_root)? else {
        return Ok(None);
    };
    let Some(journal) = read_json_if_exists::<ActiveRestoreJournal>(&root.join("active.json"))?
    else {
        return Ok(None);
    };
    let retained = retained_for_journal(&root, &journal)?;
    if retained.is_some()
        && read_json_if_exists::<RestoreResultApi>(
            &root.join(&journal.operation_id).join("terminal.json"),
        )?
        .is_some()
    {
        // A terminal operation can replay its result, but must have a complete
        // live library. Its old/ tree is no longer a rollback authorization.
        return Ok(None);
    }
    Ok(retained)
}

fn retained_for_journal(
    root: &Path,
    journal: &ActiveRestoreJournal,
) -> CommandResult<Option<PathBuf>> {
    let id = canonical_token(&journal.operation_id)?;
    if journal.version != RESTORE_STATE_VERSION || journal.restore_token != id {
        return Err(CommandError::new(
            "RESTORE_JOURNAL_INVALID",
            "恢复状态或操作身份无效。",
        ));
    }
    if matches!(fs::symlink_metadata(root.join(&id)), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(None);
    }
    let dir = checked_operation_dir(root, &id)?;
    if !interrupted_restore_needs_rollback(&dir)? {
        return Ok(None);
    }
    validate_plan_for_journal(&dir, journal, true)?;
    let old = direct_real_child(&dir, "old", "原数据保留目录")?;
    for component in COMPONENTS {
        if !matches!(fs::symlink_metadata(old.join(component)), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
        {
            direct_real_child(&old, component, "恢复保留的原题库子目录")?;
        }
    }
    Ok(Some(old))
}

pub async fn apply_pending_restore(data_root: &Path) -> CommandResult<Option<RestoreResultApi>> {
    apply_configured_restore(data_root, None, |_| Ok(())).await
}

/// With a configured UUID, returning None guarantees the unchanged database
/// passed read-only identity inspection, even if .restore does not exist.
pub(crate) async fn apply_configured_restore(
    data_root: &Path,
    expected_uuid: Option<&str>,
    commit_identity: impl FnOnce(&str) -> CommandResult<()>,
) -> CommandResult<Option<RestoreResultApi>> {
    let root = existing_restore_root(data_root)?;
    let pending = match &root {
        Some(dir) => read_json_if_exists::<ActiveRestoreJournal>(&dir.join("active.json"))?,
        None => None,
    };
    let (Some(restore_root), Some(journal)) = (root.as_deref(), pending) else {
        if let Some(expected) = expected_uuid
            && super::candidate::existing_database_uuid(data_root).await? != expected
        {
            return Err(CommandError::new(
                "DATA_LOCATION_IDENTITY_MISMATCH",
                "当前目录中的题库与登记的题库身份不符，请检查原磁盘及目录。",
            ));
        }
        if let Some(dir) = root {
            prune_verification_dirs(&dir)?;
            prune_expired_preflights(&dir, None)?;
        }
        return Ok(None);
    };
    let active_path = restore_root.join("active.json");
    if journal.version != RESTORE_STATE_VERSION {
        return Err(CommandError::new(
            "RESTORE_JOURNAL_VERSION_UNSUPPORTED",
            "待执行恢复使用了当前软件不支持的状态版本。",
        ));
    }
    let operation_id = canonical_token(&journal.operation_id)?;
    if journal.restore_token != operation_id {
        return Err(CommandError::new(
            "RESTORE_JOURNAL_INVALID",
            "待执行恢复的身份字段不一致。",
        ));
    }
    if let Some(expected) = expected_uuid {
        let original = retained_for_journal(restore_root, &journal)?;
        let previous = match original.as_deref() {
            Some(old)
                if old
                    .join("database")
                    .try_exists()
                    .map_err(io_error("无法检查原数据库目录"))? =>
            {
                direct_real_child(old, "database", "保留的原数据库目录")?;
                old
            }
            _ => data_root,
        };
        let replaying_success = journal.source_database_uuid == expected
            && original.is_some()
            && read_json_if_exists::<RestoreResultApi>(
                &checked_operation_dir(restore_root, &operation_id)?.join("terminal.json"),
            )?
            .is_some_and(|result| {
                result.operation_id == operation_id && result.outcome == "success"
            });
        if !replaying_success {
            match (&journal.pre_restore_backup, journal.rescue_mode) {
                (Some(record), false) if record.source_database_uuid == expected => {
                    if super::candidate::existing_database_uuid(previous).await? != expected {
                        return Err(CommandError::new(
                            "RESTORE_ORIGINAL_UNCONFIRMED",
                            "恢复前题库与登记身份不符。",
                        ));
                    }
                }
                (None, true) => {
                    // Rescue can start with an unreadable original, but must
                    // never replace another healthy library at the same path.
                    match super::candidate::existing_database_uuid(previous).await {
                        Ok(actual) if actual == expected => {}
                        Err(error) if error.code == "DATABASE_ERROR" => {}
                        Err(error) => return Err(error),
                        Ok(_) => {
                            return Err(CommandError::new(
                                "RESTORE_ORIGINAL_UNCONFIRMED",
                                "待救援题库与登记身份不符。",
                            ));
                        }
                    }
                }
                _ => {
                    return Err(CommandError::new(
                        "RESTORE_ORIGINAL_UNCONFIRMED",
                        "恢复操作与登记的原题库身份不符。",
                    ));
                }
            }
        }
    }
    prune_verification_dirs(restore_root)?;
    let operation_missing = match fs::symlink_metadata(restore_root.join(&operation_id)) {
        Ok(_) => false,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => return Err(io_error("无法检查恢复工作目录")(error)),
    };
    if operation_missing {
        let original = journal
            .pre_restore_backup
            .as_ref()
            .filter(|_| !journal.rescue_mode)
            .ok_or_else(|| {
                CommandError::new(
                    "RESTORE_ORIGINAL_UNCONFIRMED",
                    "恢复工作目录缺失，无法确认原库。",
                )
            })?;
        let archive = verify_pre_restore_backup(data_root, original).await?;
        for component in COMPONENTS {
            direct_real_child(data_root, component, "原题库组件")?;
        }
        verify_original_contents(data_root, &journal, original).await?;
        super::candidate::verify_original_archive_files(data_root, archive.manifest).await?;
        // Only recreate the journal directory after proving every original component.
        create_operation_dir(data_root, &operation_id)?;
    }
    let operation_dir = checked_operation_dir(restore_root, &operation_id)?;
    prune_expired_preflights(restore_root, Some(&operation_id))?;
    let terminal_path = operation_dir.join("terminal.json");
    if terminal_path.exists() {
        let result: RestoreResultApi = read_json(&terminal_path)?;
        if result.operation_id != operation_id {
            return Err(CommandError::new(
                "RESTORE_TERMINAL_INVALID",
                "恢复终态记录与待执行恢复身份不一致。",
            ));
        }
        match result.outcome.as_str() {
            "rolled_back" => {
                verify_rolled_back_original(
                    data_root,
                    &journal,
                    interrupted_restore_needs_rollback(&operation_dir)?,
                )
                .await?
            }
            "success" => {
                let installed = super::candidate::inspect_installed_at_schema(
                    data_root,
                    &journal.source_database_uuid,
                    journal.incoming_summary.database_schema_version,
                )
                .await?;
                if let Some(record) = &journal.pre_restore_backup {
                    verify_pre_restore_backup(data_root, record).await?;
                }
                if installed != journal.incoming_summary
                    || result.restored_database_uuid.as_deref()
                        != Some(&journal.source_database_uuid)
                {
                    return Err(CommandError::new(
                        "RESTORE_CANDIDATE_CHANGED",
                        "恢复后的题库与预约内容不一致，已保留恢复现场。",
                    ));
                }
                let fingerprint = operation_dir.join("installed-database.json");
                if !fingerprint
                    .try_exists()
                    .map_err(io_error("无法检查安装指纹"))?
                {
                    super::candidate::verify_legacy_install(
                        data_root,
                        &operation_dir.join("source.tqb"),
                        &journal.archive_sha256_hex,
                        &journal.source_database_uuid,
                        journal.pre_restore_backup.as_ref(),
                        &operation_id,
                    )
                    .await?;
                } else if read_json::<String>(&fingerprint)?
                    != super::candidate::database_digest(data_root).await?
                {
                    return Err(CommandError::new(
                        "RESTORE_CANDIDATE_CHANGED",
                        "恢复后的数据库内容已发生变化。",
                    ));
                }
            }
            _ => {
                return Err(CommandError::new(
                    "RESTORE_TERMINAL_INVALID",
                    "恢复终态未知，已保留恢复现场。",
                ));
            }
        }
        persist_last_restore_result(restore_root, &result)?;
        if result.outcome == "success" {
            commit_identity(&journal.source_database_uuid)?;
        }
        remove_file_if_exists(&active_path, "无法清除已完成的恢复标记")?;
        return Ok(Some(result));
    }
    if interrupted_restore_needs_rollback(&operation_dir)? {
        let started_at = now_millis()?;
        rollback_and_verify(data_root, &operation_dir, &journal).await.map_err(|rollback_error| {
            CommandError::new(
                "RESTORE_INTERRUPTED_ROLLBACK_FAILED",
                format!(
                    "检测到上次恢复尚未完成，自动回滚失败：{}。现有的新旧数据均已保留，软件不会创建空数据库。",
                    rollback_error.message
                ),
            )
        })?;
        let result = RestoreResultApi {
            operation_id: operation_id.clone(),
            outcome: "rolled_back".to_owned(),
            restored_database_uuid: None,
            pre_restore_backup_filename: journal
                .pre_restore_backup
                .as_ref()
                .map(|record| record.display_filename.clone()),
            summary: None,
            duration_ms: now_millis()?.saturating_sub(started_at),
            warnings: vec!["上次恢复在完成切换前被中断；软件启动时已优先恢复原数据。".to_owned()],
            error_message: Some("恢复过程被异常关机或进程中断，未启用备份中的数据。".to_owned()),
        };
        write_json_new(&terminal_path, &result)?;
        persist_last_restore_result(restore_root, &result)?;
        remove_file_if_exists(&active_path, "无法清除已回滚的恢复标记")?;
        return Ok(Some(result));
    }
    if let Err(error) = validate_active_restore(data_root, &operation_dir, &journal).await {
        // No component has moved. Only resume the installed database after
        // independently checking its identity, integrity and managed files.
        let Some(record) = journal
            .pre_restore_backup
            .as_ref()
            .filter(|_| !journal.rescue_mode)
        else {
            return Err(error);
        };
        for component in COMPONENTS {
            direct_real_child(data_root, component, "原题库组件")?;
        }
        if !operation_missing {
            verify_original_contents(data_root, &journal, record).await?;
        }
        let result = RestoreResultApi {
            operation_id: operation_id.clone(),
            outcome: "rolled_back".to_owned(),
            restored_database_uuid: None,
            pre_restore_backup_filename: Some(record.display_filename.clone()),
            summary: None,
            duration_ms: 0,
            warnings: vec!["恢复预检失败，已核验并继续使用切换前的原题库。".to_owned()],
            error_message: Some(error.message),
        };
        write_json_new(&terminal_path, &result)?;
        persist_last_restore_result(restore_root, &result)?;
        remove_file_if_exists(&active_path, "无法清除已结束的恢复标记")?;
        return Ok(Some(result));
    }
    let started_at = now_millis()?;
    let switch_result = switch_operation(data_root, &operation_dir, &journal).await;
    let duration_ms = now_millis()?.saturating_sub(started_at);
    let result = match switch_result {
        Ok(summary) => {
            let mut warnings = vec![format!(
                "恢复前的原始数据目录保留在 {}。",
                operation_dir.join("old").display()
            )];
            if journal.rescue_mode {
                warnings.push(
                    "本次为损坏数据库救援恢复：无法生成标准恢复前备份，切换前的全部数据目录已原样隔离保留。"
                        .to_owned(),
                );
            } else if let Err(error) =
                register_pre_restore_backup(data_root, &journal, &operation_id).await
            {
                warnings.push(format!(
                    "恢复已成功，但恢复前备份未能显示在备份历史中：{}",
                    error.message
                ));
            }
            RestoreResultApi {
                operation_id: operation_id.clone(),
                outcome: "success".to_owned(),
                restored_database_uuid: Some(journal.source_database_uuid.clone()),
                pre_restore_backup_filename: journal
                    .pre_restore_backup
                    .as_ref()
                    .map(|record| record.display_filename.clone()),
                summary: Some(summary_api(summary)),
                duration_ms,
                warnings,
                error_message: None,
            }
        }
        Err(error) => {
            let rollback = rollback_and_verify(data_root, &operation_dir, &journal).await;
            match rollback {
                Ok(()) => RestoreResultApi {
                    operation_id: operation_id.clone(),
                    outcome: "rolled_back".to_owned(),
                    restored_database_uuid: None,
                    pre_restore_backup_filename: journal
                        .pre_restore_backup
                        .as_ref()
                        .map(|record| record.display_filename.clone()),
                    summary: None,
                    duration_ms,
                    warnings: vec![
                        "恢复切换失败，软件已把切换前的数据目录恢复到原位置。".to_owned(),
                    ],
                    error_message: Some(error.message),
                },
                Err(rollback_error) => {
                    return Err(CommandError::new(
                        "RESTORE_ROLLBACK_FAILED",
                        format!(
                            "恢复切换失败（{}），自动回滚也失败（{}）。现有的新旧数据保留在当前数据目录和恢复工作目录“{}”中，软件不会创建空数据库。",
                            error.message,
                            rollback_error.message,
                            operation_dir.display()
                        ),
                    ));
                }
            }
        }
    };
    if result.outcome == "success" {
        if let Some(record) = &journal.pre_restore_backup {
            verify_pre_restore_backup(data_root, record).await?;
        }
        write_json_new(
            &operation_dir.join("installed-database.json"),
            &super::candidate::database_digest(data_root).await?,
        )?;
    }
    write_json_new(&terminal_path, &result)?;
    persist_last_restore_result(restore_root, &result)?;
    if result.outcome == "success" {
        commit_identity(&journal.source_database_uuid)?;
    }
    remove_file_if_exists(&active_path, "恢复已经结束，但无法清除待执行标记")?;
    Ok(Some(result))
}

pub fn get_last_restore_result(data_root: &Path) -> CommandResult<Option<RestoreResultApi>> {
    let Some(root) = existing_restore_root(data_root)? else {
        return Ok(None);
    };
    let path = root.join("last-result.json");
    read_json_if_exists(&path)
}

pub fn acknowledge_restore_result(data_root: &Path, operation_id: &str) -> CommandResult<()> {
    let operation_id = canonical_token(operation_id)?;
    let Some(root) = existing_restore_root(data_root)? else {
        return Ok(());
    };
    let path = root.join("last-result.json");
    let Some(result) = read_json_if_exists::<RestoreResultApi>(&path)? else {
        return Ok(());
    };
    if result.operation_id != operation_id {
        return Err(CommandError::validation("恢复结果身份与确认请求不一致。"));
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        // 并发或重复确认时结果文件已被移除，按幂等成功处理。
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CommandError::new(
            "RESTORE_RESULT_CLEANUP_FAILED",
            format!("无法清除已经确认的恢复结果：{error}"),
        )),
    }
}

fn validate_plan_for_journal(
    operation_dir: &Path,
    journal: &ActiveRestoreJournal,
    interrupted: bool,
) -> CommandResult<()> {
    let plan: RestorePlanFile = read_json(&operation_dir.join("plan.json"))?;
    validate_plan_identity(&plan, &journal.operation_id)?;
    // Through schema 41 (before 1407d6c), only the journal recorded rescue mode.
    // This exception can return retained files, never authorize an installation.
    let legacy_rollback = interrupted
        && plan.rescue_mode.is_none()
        && journal.rescue_mode
        && journal.pre_restore_backup.is_none()
        && journal.original_database_sha256.is_none()
        && (1..=41).contains(&journal.incoming_summary.database_schema_version)
        && journal.incoming_summary.database_uuid == journal.source_database_uuid
        && read_json_if_exists::<RestoreResultApi>(&operation_dir.join("terminal.json"))?
            .is_none_or(|result| {
                result.operation_id == journal.operation_id && result.outcome == "rolled_back"
            });
    if plan.archive_sha256_hex != journal.archive_sha256_hex
        || plan.source_database_uuid != journal.source_database_uuid
        || plan.incoming_summary != journal.incoming_summary
        || plan.incoming_tree_sha256_hex != journal.incoming_tree_sha256_hex
        || (plan.rescue_mode.unwrap_or(false) != journal.rescue_mode && !legacy_rollback)
    {
        return Err(CommandError::new(
            "RESTORE_JOURNAL_MISMATCH",
            "恢复计划与重启切换记录不一致，已停止恢复。",
        ));
    }

    Ok(())
}

async fn validate_active_restore(
    data_root: &Path,
    operation_dir: &Path,
    journal: &ActiveRestoreJournal,
) -> CommandResult<()> {
    validate_plan_for_journal(operation_dir, journal, false)?;
    let controlled = inspect_archive(operation_dir.join("source.tqb")).await?;
    if controlled.archive_sha256_hex != journal.archive_sha256_hex
        || controlled.manifest.database_uuid != journal.source_database_uuid
    {
        return Err(CommandError::new(
            "RESTORE_ARCHIVE_CHANGED",
            "受控备份副本在重启前发生变化，已停止恢复。",
        ));
    }

    let incoming = direct_real_child(operation_dir, "incoming", "恢复候选根目录")?;
    let tree_sha256 = hash_candidate_tree(incoming.clone()).await?;
    if tree_sha256 != journal.incoming_tree_sha256_hex {
        return Err(CommandError::new(
            "RESTORE_CANDIDATE_CHANGED",
            "恢复候选文件与确认时的完整摘要不一致，已停止恢复。",
        ));
    }
    let summary = inspect_prepared_candidate(&incoming, &journal.source_database_uuid).await?;
    if summary != journal.incoming_summary {
        return Err(CommandError::new(
            "RESTORE_CANDIDATE_CHANGED",
            "恢复候选数据库摘要与确认时不一致，已停止恢复。",
        ));
    }
    match (&journal.pre_restore_backup, journal.rescue_mode) {
        (Some(record), false) => verify_pre_restore_backup(data_root, record)
            .await
            .map(|_| ()),
        (None, true) => {
            for name in COMPONENTS {
                let _ = direct_real_child(data_root, name, "待救援的当前数据目录")?;
            }
            Ok(())
        }
        _ => Err(CommandError::new(
            "RESTORE_SAFETY_MODE_INVALID",
            "恢复安全备份状态与救援模式不一致。",
        )),
    }
}

async fn register_pre_restore_backup(
    data_root: &Path,
    journal: &ActiveRestoreJournal,
    operation_id: &str,
) -> CommandResult<()> {
    let record = journal.pre_restore_backup.as_ref().ok_or_else(|| {
        CommandError::new("RESTORE_BACKUP_RECORD_MISSING", "恢复前备份记录不存在。")
    })?;
    let database = crate::api::open_database(data_root.to_path_buf(), &record.source_app_version)
        .await
        .map_err(CommandError::database)?;
    let result =
        backups::register_pre_restore_backup_after_restore(&database, record, operation_id).await;
    database.close().await;
    result
}

async fn verify_pre_restore_backup(
    data_root: &Path,
    record: &BackupRecordApi,
) -> CommandResult<BackupInspection> {
    if record.backup_kind != "pre_restore"
        || record.status != "ready"
        || record.file_available != Some(true)
    {
        return Err(CommandError::new(
            "RESTORE_SAFETY_BACKUP_INVALID",
            "恢复前安全备份记录不是可用的完整备份。",
        ));
    }
    let name_path = Path::new(&record.display_filename);
    if name_path.file_name().and_then(|name| name.to_str()) != Some(&record.display_filename)
        || name_path
            .parent()
            .is_some_and(|parent| !parent.as_os_str().is_empty())
    {
        return Err(CommandError::new(
            "RESTORE_SAFETY_BACKUP_PATH_INVALID",
            "恢复前安全备份文件名包含不安全路径。",
        ));
    }
    let backup_dir = direct_real_child(data_root, "backup", "备份目录")?;
    let backup_path = backup_dir.join(&record.display_filename);
    let metadata = fs::symlink_metadata(&backup_path).map_err(|error| {
        CommandError::new(
            "RESTORE_SAFETY_BACKUP_MISSING",
            format!("恢复前安全备份不存在：{error}"),
        )
    })?;
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() {
        return Err(CommandError::new(
            "RESTORE_SAFETY_BACKUP_INVALID",
            "恢复前安全备份不是安全的普通文件。",
        ));
    }
    let inspection = inspect_archive(backup_path).await?;
    let archive_hash = record.archive_sha256_hex.as_deref().ok_or_else(|| {
        CommandError::new(
            "RESTORE_SAFETY_BACKUP_INVALID",
            "恢复前安全备份缺少归档摘要。",
        )
    })?;
    let manifest_hash = record.manifest_sha256_hex.as_deref().ok_or_else(|| {
        CommandError::new(
            "RESTORE_SAFETY_BACKUP_INVALID",
            "恢复前安全备份缺少清单摘要。",
        )
    })?;
    if inspection.archive_sha256_hex != archive_hash
        || inspection.manifest_sha256_hex != manifest_hash
        || Some(inspection.archive_size_bytes) != record.archive_byte_size
        || inspection.manifest.database_uuid != record.source_database_uuid
        || inspection.manifest.version != record.format_version
        || inspection.manifest.database_schema_version != record.database_schema_version
    {
        return Err(CommandError::new(
            "RESTORE_SAFETY_BACKUP_CHANGED",
            "恢复前安全备份与创建完成时的摘要不一致，已停止数据切换。",
        ));
    }
    Ok(inspection)
}

fn persist_last_restore_result(root: &Path, result: &RestoreResultApi) -> CommandResult<()> {
    let path = root.join("last-result.json");
    if path.exists() {
        let existing: RestoreResultApi = match read_json(&path) {
            Ok(result) => result,
            Err(error) if error.code == "RESTORE_JSON_INVALID" => {
                let retained = root.join(format!("last-result.invalid-{}.json", Uuid::now_v7()));
                rename_with_retry(&path, &retained)?;
                return write_json_new(&path, result);
            }
            Err(error) => return Err(error),
        };
        if existing.operation_id == result.operation_id && existing.outcome == result.outcome {
            return Ok(());
        }
        return Err(CommandError::new(
            "RESTORE_RESULT_CONFLICT",
            "已有另一项尚未确认的恢复结果，当前恢复终态仍安全保留。",
        ));
    }
    write_json_new(&path, result)
}

fn remove_file_if_exists(path: &Path, context: &str) -> CommandResult<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CommandError::new(
            "RESTORE_JOURNAL_CLEANUP_FAILED",
            format!("{context}：{error}"),
        )),
    }
}

fn interrupted_restore_needs_rollback(operation_dir: &Path) -> CommandResult<bool> {
    let rollback_started = match fs::symlink_metadata(operation_dir.join(ROLLBACK_STAGING_DIR)) {
        Ok(_) => {
            // A file, symlink or path outside this operation is not a valid
            // rollback marker. Fail closed instead of starting another switch.
            direct_real_child(operation_dir, ROLLBACK_STAGING_DIR, "失败候选保留目录")?;
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(CommandError::new(
                "RESTORE_ROLLBACK_STAGING_FAILED",
                format!("无法检查回滚阶段目录：{error}"),
            ));
        }
    };
    let old_path = operation_dir.join("old");
    match fs::symlink_metadata(&old_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if rollback_started {
                return Err(CommandError::new(
                    "RESTORE_ROLLBACK_SOURCE_MISSING",
                    "回滚阶段记录仍在，但原数据保留目录缺失，已停止恢复。",
                ));
            }
            return Ok(false);
        }
        Err(error) => {
            return Err(CommandError::new(
                "RESTORE_OLD_DIRECTORY_INVALID",
                format!("无法检查原数据保留目录：{error}"),
            ));
        }
        Ok(_) => {}
    }
    let old = direct_real_child(operation_dir, "old", "原数据保留目录")?;
    if rollback_started {
        // old/ becomes empty after the last original component moves home.
        // Still run the idempotent rollback to verify all live components and
        // finish terminal.json; incoming/ is no longer a complete candidate.
        return Ok(true);
    }
    for name in COMPONENTS {
        match fs::symlink_metadata(old.join(name)) {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(CommandError::new(
                    "RESTORE_OLD_DIRECTORY_INVALID",
                    format!("无法检查已保留的原数据组件“{name}”：{error}"),
                ));
            }
        }
    }
    Ok(false)
}

async fn switch_operation(
    data_root: &Path,
    operation_dir: &Path,
    journal: &ActiveRestoreJournal,
) -> CommandResult<RestoreCandidateSummary> {
    let incoming = direct_real_child(operation_dir, "incoming", "恢复候选根目录")?;
    let old = operation_dir.join("old");
    let switch_started = COMPONENTS.iter().any(|name| old.join(name).exists());
    if !switch_started {
        inspect_prepared_candidate(&incoming, &journal.source_database_uuid).await?;
        if old.exists() {
            require_real_directory(&old, "原数据保留目录")?;
        } else {
            fs::create_dir(&old).map_err(|error| {
                CommandError::new(
                    "RESTORE_OLD_DIRECTORY_CREATE_FAILED",
                    format!("无法创建原数据保留目录：{error}"),
                )
            })?;
        }
    } else {
        require_real_directory(&old, "原数据保留目录")?;
    }
    let old = direct_real_child(operation_dir, "old", "原数据保留目录")?;

    for name in COMPONENTS {
        let retained = old.join(name);
        if retained.exists() {
            let _ = direct_real_child(&old, name, "已保留的原数据目录")?;
            continue;
        }
        let live = direct_real_child(data_root, name, "当前数据目录")?;
        rename_with_retry(&live, &retained)?;
    }
    for name in COMPONENTS {
        let live = data_root.join(name);
        let candidate = incoming.join(name);
        if live.exists() {
            let _ = direct_real_child(data_root, name, "切换后的正式数据目录")?;
            if candidate.exists() {
                return Err(CommandError::new(
                    "RESTORE_SWITCH_STATE_AMBIGUOUS",
                    format!("恢复组件“{name}”同时出现在正式目录和暂存目录。"),
                ));
            }
            continue;
        }
        let candidate = direct_real_child(&incoming, name, "恢复候选目录")?;
        rename_with_retry(&candidate, &live)?;
    }
    inspect_prepared_candidate(data_root, &journal.source_database_uuid).await
}

async fn verify_original_contents(
    root: &Path,
    journal: &ActiveRestoreJournal,
    record: &BackupRecordApi,
) -> CommandResult<()> {
    super::candidate::verify_original(root, record).await?;
    if let Some(expected) = &journal.original_database_sha256 {
        if super::candidate::database_digest(root).await? == *expected {
            return Ok(());
        }
        return Err(CommandError::new(
            "RESTORE_ORIGINAL_UNCONFIRMED",
            "现存原库内容与预约恢复时的数据库快照不一致。",
        ));
    }
    // Journals written before the content digest can still use their verified safety archive.
    verify_pre_restore_backup(root, record).await?;
    super::candidate::compare_archived_original(root, record).await
}

async fn verify_rolled_back_original(
    data_root: &Path,
    journal: &ActiveRestoreJournal,
    switched: bool,
) -> CommandResult<()> {
    if journal.rescue_mode {
        return Ok(());
    }
    let record = journal.pre_restore_backup.as_ref().ok_or_else(|| {
        CommandError::new(
            "RESTORE_ORIGINAL_UNCONFIRMED",
            "缺少恢复前备份记录，无法核验原库。",
        )
    })?;
    verify_original_contents(data_root, journal, record).await?;
    if switched {
        let archive = verify_pre_restore_backup(data_root, record).await?;
        super::candidate::verify_original_archive_files(data_root, archive.manifest).await?;
    }
    Ok(())
}

async fn rollback_and_verify(
    data_root: &Path,
    operation_dir: &Path,
    journal: &ActiveRestoreJournal,
) -> CommandResult<()> {
    rollback_operation(data_root, operation_dir)?;
    verify_rolled_back_original(data_root, journal, true).await
}

fn rollback_operation(data_root: &Path, operation_dir: &Path) -> CommandResult<()> {
    let old_path = operation_dir.join("old");
    if !old_path.exists() {
        for name in COMPONENTS {
            let _ = direct_real_child(data_root, name, "未切换的正式数据目录")?;
        }
        return Ok(());
    }
    let old = direct_real_child(operation_dir, "old", "原数据保留目录")?;
    let failed_new = operation_dir.join(ROLLBACK_STAGING_DIR);
    if !failed_new.exists() {
        fs::create_dir(&failed_new).map_err(|error| {
            CommandError::new(
                "RESTORE_ROLLBACK_STAGING_FAILED",
                format!("无法创建失败候选保留目录：{error}"),
            )
        })?;
    }
    // This persisted stage marker must exist before moving any original back.
    // Keep it even when no candidate component was installed or all moves finish.
    let failed_new = direct_real_child(operation_dir, ROLLBACK_STAGING_DIR, "失败候选保留目录")?;
    for name in COMPONENTS.into_iter().rev() {
        let live = data_root.join(name);
        let retained = old.join(name);
        if !retained.exists() {
            if !live.exists() {
                return Err(CommandError::new(
                    "RESTORE_ROLLBACK_SOURCE_MISSING",
                    format!("恢复前的“{name}”目录和正式目录都不存在。"),
                ));
            }
            let _ = direct_real_child(data_root, name, "回滚后的正式数据目录")?;
            continue;
        }
        let retained = direct_real_child(&old, name, "待回滚的原数据目录")?;
        if live.exists() {
            let live = direct_real_child(data_root, name, "失败的恢复候选目录")?;
            let failed = failed_new.join(name);
            if failed.exists() {
                return Err(CommandError::new(
                    "RESTORE_ROLLBACK_TARGET_EXISTS",
                    format!("失败候选保留位置“{name}”已存在。"),
                ));
            }
            rename_with_retry(&live, &failed)?;
        }
        rename_with_retry(&retained, &live)?;
    }
    Ok(())
}

async fn database_summary(database: &Database) -> CommandResult<RestoreCandidateSummary> {
    let question_count = count_query(
        database,
        "SELECT COUNT(*) FROM questions WHERE deleted_at_ms IS NULL",
    )
    .await?;
    let paper_count = count_query(
        database,
        "SELECT COUNT(*) FROM papers WHERE paper_status = 'saved'",
    )
    .await?;
    let template_count = count_query(database, "SELECT COUNT(*) FROM word_templates").await?;
    let resource_count = count_query(
        database,
        "SELECT COUNT(*) FROM resources WHERE availability_status = 'ready'",
    )
    .await?;
    Ok(RestoreCandidateSummary {
        database_uuid: database
            .database_uuid()
            .await
            .map_err(CommandError::database)?,
        database_schema_version: database
            .schema_version()
            .await
            .map_err(CommandError::database)?,
        question_count,
        paper_count,
        template_count,
        resource_count,
    })
}

async fn count_query(database: &Database, sql: &str) -> CommandResult<u64> {
    let value: i64 = sqlx::query_scalar(sql)
        .fetch_one(database.pool())
        .await
        .map_err(CommandError::database)?;
    u64::try_from(value).map_err(|_| CommandError::database("恢复统计数量无效"))
}

async fn inspect_archive(path: PathBuf) -> CommandResult<BackupInspection> {
    tokio::task::spawn_blocking(move || backup::inspect_backup(&path, &BackupLimits::default()))
        .await
        .map_err(|error| {
            CommandError::new(
                "RESTORE_INSPECTION_TASK_FAILED",
                format!("恢复备份检查任务未能正常完成：{error}"),
            )
        })?
        .map_err(backup_error)
}

async fn copy_controlled_archive(
    source: &Path,
    destination: &Path,
    expected: &BackupInspection,
) -> CommandResult<()> {
    let source = source.to_path_buf();
    let destination = destination.to_path_buf();
    let worker_destination = destination.clone();
    let expected_hash = expected.archive_sha256_hex.clone();
    tokio::task::spawn_blocking(move || {
        let partial = worker_destination.with_extension("partial");
        if worker_destination.exists() || partial.exists() {
            return Err(CommandError::new(
                "RESTORE_CONTROLLED_COPY_EXISTS",
                "恢复受控副本位置意外已存在。",
            ));
        }
        if let Err(error) = fs::copy(&source, &partial) {
            let _ = fs::remove_file(&partial);
            return Err(CommandError::new(
                "RESTORE_ARCHIVE_COPY_FAILED",
                format!("无法复制备份到安全暂存区：{error}"),
            ));
        }
        if let Err(error) = sync_file(&partial) {
            let _ = fs::remove_file(&partial);
            return Err(error);
        }
        if let Err(error) = fs::rename(&partial, &worker_destination) {
            let _ = fs::remove_file(&partial);
            return Err(CommandError::new(
                "RESTORE_ARCHIVE_COPY_FAILED",
                format!("无法提交备份受控副本：{error}"),
            ));
        }
        Ok(())
    })
    .await
    .map_err(|error| {
        CommandError::new(
            "RESTORE_COPY_TASK_FAILED",
            format!("恢复备份复制任务未能正常完成：{error}"),
        )
    })??;
    let copied = inspect_archive(destination).await?;
    if copied.archive_sha256_hex != expected_hash {
        return Err(CommandError::new(
            "RESTORE_ARCHIVE_COPY_MISMATCH",
            "恢复受控副本与选择的备份文件摘要不一致。",
        ));
    }
    Ok(())
}

#[derive(Debug)]
struct CandidateTreeEntry {
    relative_path: String,
    absolute_path: PathBuf,
    is_directory: bool,
}

async fn hash_candidate_tree(root: PathBuf) -> CommandResult<String> {
    tokio::task::spawn_blocking(move || hash_candidate_tree_blocking(&root))
        .await
        .map_err(|error| {
            CommandError::new(
                "RESTORE_CANDIDATE_HASH_TASK_FAILED",
                format!("恢复候选摘要任务未能正常完成：{error}"),
            )
        })?
}

fn hash_candidate_tree_blocking(root: &Path) -> CommandResult<String> {
    require_real_directory(root, "恢复候选根目录")?;
    let mut entries = Vec::new();
    collect_candidate_tree(root, root, &mut entries)?;
    entries.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));

    let mut hasher = Sha256::new();
    hasher.update(b"zhitiku-restore-candidate-tree-v1\0");
    let mut buffer = vec![0u8; 128 * 1024];
    for entry in entries {
        hasher.update(if entry.is_directory { b"D\0" } else { b"F\0" });
        let path_bytes = entry.relative_path.as_bytes();
        hasher.update((path_bytes.len() as u64).to_le_bytes());
        hasher.update(path_bytes);
        if entry.is_directory {
            continue;
        }
        let before =
            fs::symlink_metadata(&entry.absolute_path).map_err(io_error("无法检查恢复候选文件"))?;
        if is_symlink_or_reparse_point(&before) || !before.is_file() {
            return Err(CommandError::new(
                "RESTORE_CANDIDATE_FILE_INVALID",
                "恢复候选摘要中出现了非普通文件。",
            ));
        }
        hasher.update(before.len().to_le_bytes());
        let mut file =
            File::open(&entry.absolute_path).map_err(io_error("无法读取恢复候选文件"))?;
        loop {
            let count = file
                .read(&mut buffer)
                .map_err(io_error("无法读取恢复候选文件"))?;
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
        }
        let after =
            fs::symlink_metadata(&entry.absolute_path).map_err(io_error("无法复检恢复候选文件"))?;
        if is_symlink_or_reparse_point(&after) || !after.is_file() || after.len() != before.len() {
            return Err(CommandError::new(
                "RESTORE_CANDIDATE_CHANGED",
                "恢复候选文件在生成摘要时发生变化。",
            ));
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn collect_candidate_tree(
    root: &Path,
    directory: &Path,
    output: &mut Vec<CandidateTreeEntry>,
) -> CommandResult<()> {
    require_real_directory(directory, "恢复候选目录")?;
    let mut children = fs::read_dir(directory)
        .map_err(io_error("无法读取恢复候选目录"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(io_error("无法枚举恢复候选目录"))?;
    children.sort_by_key(|entry| entry.file_name());
    for child in children {
        let path = child.path();
        let metadata = fs::symlink_metadata(&path).map_err(io_error("无法检查恢复候选条目"))?;
        if is_symlink_or_reparse_point(&metadata) {
            return Err(CommandError::new(
                "RESTORE_CANDIDATE_SYMLINK_REJECTED",
                "恢复候选目录包含符号链接或重解析路径。",
            ));
        }
        let relative = path.strip_prefix(root).map_err(|_| {
            CommandError::new(
                "RESTORE_CANDIDATE_PATH_INVALID",
                "恢复候选条目超出受控根目录。",
            )
        })?;
        let relative_path = relative
            .components()
            .map(|component| {
                component.as_os_str().to_str().ok_or_else(|| {
                    CommandError::new(
                        "RESTORE_CANDIDATE_PATH_INVALID",
                        "恢复候选路径包含无法安全记录的字符。",
                    )
                })
            })
            .collect::<CommandResult<Vec<_>>>()?
            .join("/");
        if metadata.is_dir() {
            output.push(CandidateTreeEntry {
                relative_path,
                absolute_path: path.clone(),
                is_directory: true,
            });
            collect_candidate_tree(root, &path, output)?;
        } else if metadata.is_file() {
            output.push(CandidateTreeEntry {
                relative_path,
                absolute_path: path,
                is_directory: false,
            });
        } else {
            return Err(CommandError::new(
                "RESTORE_CANDIDATE_FILE_INVALID",
                "恢复候选目录包含不支持的文件类型。",
            ));
        }
    }
    Ok(())
}

fn create_operation_dir(data_root: &Path, operation_id: &str) -> CommandResult<PathBuf> {
    RESTORE_DOMAIN.create_operation_dir(data_root, operation_id)
}

pub(super) fn ensure_restore_root(data_root: &Path) -> CommandResult<PathBuf> {
    RESTORE_DOMAIN.ensure_maintenance_root(data_root)
}

fn existing_restore_root(data_root: &Path) -> CommandResult<Option<PathBuf>> {
    let root = data_root.join(".restore");
    match fs::symlink_metadata(&root) {
        Ok(metadata) if metadata.is_dir() => {
            require_real_directory(&root, "恢复维护目录")?;
            Ok(Some(root))
        }
        Ok(_) => Err(CommandError::new(
            "RESTORE_ROOT_INVALID",
            "恢复维护路径不是安全的真实目录。",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(CommandError::new(
            "RESTORE_ROOT_INVALID",
            format!("无法检查恢复维护目录：{error}"),
        )),
    }
}

// Verification snapshots are created under this data root. An OS lock protects
// live work, including a second application process performing preflight.
pub(super) fn prune_verification_dirs(root: &Path) -> CommandResult<()> {
    for entry in fs::read_dir(root).map_err(io_error("无法检查恢复核验目录"))? {
        let entry = entry.map_err(io_error("无法检查恢复核验目录"))?;
        let name = entry.file_name();
        let Some(suffix) = name.to_str().and_then(|n| n.strip_prefix("verify-")) else {
            continue;
        };
        if suffix.len() != 16 || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path()).map_err(io_error("无法检查恢复临时目录"))?;
        if !meta.is_dir()
            || is_symlink_or_reparse_point(&meta)
            || meta
                .modified()
                .ok()
                .and_then(|v| v.elapsed().ok())
                .is_none_or(|age| age < Duration::from_secs(86400))
        {
            continue;
        }
        let dir = checked_operation_dir(root, name.to_str().unwrap())?;
        let lease = dir.join("active.lock");
        match fs::symlink_metadata(&lease) {
            Ok(m) if m.is_file() && !is_symlink_or_reparse_point(&m) => {
                let guard = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&lease)
                    .map_err(io_error("无法检查核验锁"))?;
                if guard.try_lock().is_err() {
                    continue;
                }
                // The random directory name is never reused. Release our own file handle before removal.
                drop(guard);
                retry_sharing(|| fs::remove_dir_all(&dir))
                    .map_err(io_error("无法回收过期的核验副本"))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let _ = fs::remove_dir(&dir);
            }
            _ => {}
        }
    }
    Ok(())
}

fn checked_operation_dir(root: &Path, operation_id: &str) -> CommandResult<PathBuf> {
    RESTORE_DOMAIN.checked_operation_dir(root, operation_id)
}

fn remove_preflight_path(remove: impl FnMut() -> std::io::Result<()>) -> CommandResult<()> {
    match retry_sharing(remove) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CommandError::new(
            "RESTORE_OPERATION_CLEANUP_FAILED",
            format!("无法清理恢复暂存数据：{error}"),
        )),
    }
}

// The caller has verified this canonical direct child and the identity in its plan.
// Refuse rollback, terminal and unknown entries; keep the plan until payload removal succeeds.
fn is_state_temp(name: &str) -> bool {
    name.strip_prefix(".restore-state-")
        .and_then(|s| s.strip_suffix(".tmp"))
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn remove_preflight(dir: &Path) -> CommandResult<()> {
    let mut state_temps = Vec::new();
    for entry in fs::read_dir(dir).map_err(io_error("无法检查恢复目录"))? {
        let entry = entry.map_err(io_error("无法检查恢复文件"))?;
        let kind = entry
            .file_type()
            .map_err(io_error("无法检查恢复文件类型"))?;
        match entry.file_name().to_str() {
            Some("incoming") if kind.is_dir() => {
                direct_real_child(dir, "incoming", "候选题库目录")?;
            }
            Some("source.tqb" | "source.partial" | "plan.json" | "preparing.json")
                if kind.is_file() => {}
            Some(name) if kind.is_file() && is_state_temp(name) => state_temps.push(entry.path()),
            _ => {
                return Err(CommandError::new(
                    "RESTORE_OPERATION_PATH_INVALID",
                    "恢复目录包含其他数据，已保留。",
                ));
            }
        }
    }
    remove_preflight_path(|| fs::remove_dir_all(dir.join("incoming")))?;
    remove_preflight_path(|| fs::remove_file(dir.join("source.tqb")))?;
    remove_preflight_path(|| fs::remove_file(dir.join("source.partial")))?;
    for path in state_temps {
        remove_preflight_path(|| fs::remove_file(&path))?;
    }
    remove_preflight_path(|| fs::remove_file(dir.join("preparing.json")))?;
    remove_preflight_path(|| fs::remove_file(dir.join("plan.json")))?;
    remove_preflight_path(|| fs::remove_dir(dir))
}

fn prune_expired_preflights(root: &Path, active: Option<&str>) -> CommandResult<()> {
    let now = now_millis()?;
    for entry in fs::read_dir(root).map_err(io_error("无法检查恢复维护目录"))? {
        let entry = entry.map_err(io_error("无法检查恢复暂存目录"))?;
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|name| canonical_token(name).ok())
        else {
            continue;
        };
        if active == Some(id.as_str()) {
            continue;
        }
        let Ok(dir) = checked_operation_dir(root, &id) else {
            continue;
        };
        // A locked directory can survive the final cancellation step with no files.
        // remove_dir is atomic and cannot remove a payload or a newly written marker.
        if fs::metadata(&dir)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .is_some_and(|age| {
                age.as_millis()
                    .saturating_add(RESTORE_PLAN_LIFETIME_MS as u128)
                    < now as u128
            })
            && fs::remove_dir(&dir).is_ok()
        {
            continue;
        }
        let plan_path = dir.join("plan.json");
        let expired = match fs::symlink_metadata(&plan_path) {
            Ok(_) => read_json::<RestorePlanFile>(&plan_path).is_ok_and(|plan| {
                plan.expires_at < now && validate_plan_identity(&plan, &id).is_ok()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let expired_owner = |path: &Path| {
                    read_json::<PreflightOwner>(path).is_ok_and(|owner| {
                        owner.version == RESTORE_STATE_VERSION
                            && owner.operation_id == id
                            && owner.created_at > 0
                            && owner.created_at.saturating_add(RESTORE_PLAN_LIFETIME_MS) < now
                    })
                };
                let owner = dir.join("preparing.json");
                if owner.exists() {
                    expired_owner(&owner)
                } else {
                    // Only the first atomic owner write can precede all other files.
                    // A cancelled or locked sibling is disposable cleanup work.
                    // Keep startup available and let a later maintenance pass retry.
                    let Ok(mut entries) = fs::read_dir(&dir) else {
                        continue;
                    };
                    if let Some(Ok(entry)) = entries.next()
                        && entries.next().is_none()
                        && entry.file_type().is_ok_and(|t| t.is_file())
                        && entry.file_name().to_str().is_some_and(is_state_temp)
                        && expired_owner(&entry.path())
                    {
                        let _ = remove_preflight_path(|| fs::remove_file(entry.path()));
                        let _ = fs::remove_dir(&dir);
                    }
                    false
                }
            }
            Err(_) => false,
        };
        if expired {
            // A locked disposable copy can be retried at the next start.
            let _ = remove_preflight(&dir);
        }
    }
    Ok(())
}

fn validate_plan_identity(plan: &RestorePlanFile, operation_id: &str) -> CommandResult<()> {
    if plan.version != RESTORE_STATE_VERSION
        || plan.operation_id != operation_id
        || plan.restore_token != operation_id
    {
        return Err(CommandError::new(
            "RESTORE_PLAN_INVALID",
            "恢复计划身份或版本无效。",
        ));
    }
    Ok(())
}

fn canonical_token(value: &str) -> CommandResult<String> {
    RESTORE_DOMAIN.canonical_token(value)
}

fn display_filename(path: &Path) -> CommandResult<String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| CommandError::validation("恢复备份文件名无效。"))
}

fn require_real_directory(path: &Path, label: &str) -> CommandResult<()> {
    RESTORE_DOMAIN.require_real_directory(path, label)
}

fn direct_real_child(parent: &Path, name: &str, label: &str) -> CommandResult<PathBuf> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err(CommandError::new(
            "RESTORE_DIRECTORY_INVALID",
            format!("{label}名称无效。"),
        ));
    }
    require_real_directory(parent, "受控父目录")?;
    let child = parent.join(name);
    require_real_directory(&child, label)?;
    let canonical_parent = fs::canonicalize(parent).map_err(io_error("无法规范化受控父目录"))?;
    let canonical_child = fs::canonicalize(&child).map_err(io_error("无法规范化受控子目录"))?;
    if canonical_child.parent() != Some(canonical_parent.as_path()) {
        return Err(CommandError::new(
            "RESTORE_DIRECTORY_OUTSIDE_PARENT",
            format!("{label}不是受控父目录的真实直接子目录。"),
        ));
    }
    Ok(canonical_child)
}

fn rename_with_retry(source: &Path, destination: &Path) -> CommandResult<()> {
    restart_ops::rename_into_new_target(
        source,
        destination,
        &RESTORE_SWITCH_RETRY_DELAYS_MS,
        "RESTORE_RENAME_TARGET_EXISTS",
        "恢复切换目标已存在",
        "RESTORE_RENAME_FAILED",
    )
}

fn write_json_new<T: Serialize>(path: &Path, value: &T) -> CommandResult<()> {
    RESTORE_DOMAIN.write_json_new(path, value)
}

/// 若恢复状态文件存在则安全校验并反序列化；若文件不存在（含并发删除）则返回 `Ok(None)`。
fn read_json_if_exists<T: DeserializeOwned>(path: &Path) -> CommandResult<Option<T>> {
    RESTORE_DOMAIN.read_json_if_exists(path)
}

fn read_json<T: DeserializeOwned>(path: &Path) -> CommandResult<T> {
    RESTORE_DOMAIN.read_json(path)
}

fn sync_file(path: &Path) -> CommandResult<()> {
    crate::infra::sync_file(path).map_err(io_error("无法将恢复文件安全写入磁盘"))
}

fn summary_api(summary: RestoreCandidateSummary) -> RestoreDataSummaryApi {
    RestoreDataSummaryApi {
        database_uuid: summary.database_uuid,
        database_schema_version: summary.database_schema_version,
        question_count: summary.question_count,
        paper_count: summary.paper_count,
        template_count: summary.template_count,
        resource_count: summary.resource_count,
    }
}

fn inspection_api(inspection: &BackupInspection) -> BackupInspectionApi {
    BackupInspectionApi {
        format_version: inspection.manifest.version,
        created_at: i64::try_from(inspection.manifest.created_at_unix_ms).unwrap_or(i64::MAX),
        source_app_version: inspection.manifest.application_version.clone(),
        database_schema_version: inspection.manifest.database_schema_version,
        source_database_uuid: inspection.manifest.database_uuid.clone(),
        archive_sha256_hex: inspection.archive_sha256_hex.clone(),
        manifest_sha256_hex: inspection.manifest_sha256_hex.clone(),
        archive_byte_size: inspection.archive_size_bytes,
        payload_byte_size: inspection.payload_size_bytes,
        payload_file_count: inspection.payload_file_count as u64,
    }
}

fn backup_error(error: backup::BackupError) -> CommandError {
    RESTORE_DOMAIN.backup_error(error)
}

fn io_error(context: &'static str) -> impl FnOnce(std::io::Error) -> CommandError {
    RESTORE_DOMAIN.io_error(context)
}

fn now_millis() -> CommandResult<i64> {
    RESTORE_DOMAIN.now_millis()
}

#[cfg(test)]
#[path = "workflow_tests.rs"]
mod interruption_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_token_requires_canonical_uuid() {
        assert!(canonical_token("018f4c1a-1234-7abc-8def-0123456789ab").is_ok());
        assert!(canonical_token("018F4C1A-1234-7ABC-8DEF-0123456789AB").is_err());
        assert!(canonical_token("../active.json").is_err());
    }

    #[test]
    fn sha256_confirmation_is_lowercase_and_fixed_length() {
        assert!(valid_sha256(&"ab".repeat(32)));
        assert!(!valid_sha256(&"AB".repeat(32)));
        assert!(!valid_sha256("abcd"));
    }

    #[tokio::test]
    async fn rescue_plan_is_rejected_when_database_becomes_healthy() {
        let root = std::env::temp_dir().join(format!(
            "zhitiku-restore-rescue-healthy-{}",
            Uuid::now_v7().simple()
        ));
        fs::create_dir(&root).unwrap();

        let source_root = root.join("source");
        let source = crate::api::open_database(&source_root, "test")
            .await
            .unwrap();
        let archive = root.join("source.tqb");
        backups::create_manual_backup(&source, archive.clone(), "test")
            .await
            .unwrap();
        source.close().await;
        drop(source);

        // 先初始化一个健康目录，再以不可用状态创建救援恢复计划，最后换回健康态调度以模拟数据库恢复健康。
        let live_root = root.join("live");
        let seed_state = AppState::initialize(live_root.clone(), "test".into()).await;
        seed_state.database().await.unwrap().close().await;
        drop(seed_state);

        let broken_state = AppState::unavailable(
            live_root.clone(),
            "test".into(),
            "simulated unavailable".into(),
        );
        let plan = prepare_restore(&broken_state, archive).await.unwrap();
        assert!(!plan.current_database_healthy);
        assert!(!plan.automatic_pre_restore_backup_required);

        let healthy_state = AppState::initialize(live_root.clone(), "test".into()).await;
        let err = schedule_restore(
            &healthy_state,
            &ScheduleRestoreRequestApi {
                restore_token: plan.restore_token,
                expected_archive_sha256_hex: plan.archive_inspection.archive_sha256_hex,
                confirmed_current_data_replacement: true,
            },
        )
        .await
        .expect_err("rescue plan must be rejected once database becomes healthy");
        assert_eq!(err.code, "RESTORE_PLAN_STATE_CHANGED");
        assert!(!live_root.join(".restore/active.json").exists());
        assert!(healthy_state.database().await.is_ok());

        healthy_state.database().await.unwrap().close().await;
        drop(healthy_state);
        crate::db::remove_test_root(&root).await;
    }

    #[tokio::test]
    async fn copy_controlled_archive_failure_and_remove_preflight_clean_source_partial() {
        let root = std::env::temp_dir().join(format!(
            "zhitiku-restore-partial-cleanup-{}",
            Uuid::now_v7().simple()
        ));
        fs::create_dir(&root).unwrap();

        let source_root = root.join("source");
        let source = crate::api::open_database(&source_root, "test")
            .await
            .unwrap();
        let archive = root.join("source.tqb");
        backups::create_manual_backup(&source, archive.clone(), "test")
            .await
            .unwrap();
        source.close().await;
        drop(source);

        let expected = inspect_archive(archive).await.unwrap();
        let op_dir = root.join("op-copy-fail");
        fs::create_dir(&op_dir).unwrap();
        let destination = op_dir.join("source.tqb");
        let missing_source = root.join("missing.tqb");
        let copy_err = copy_controlled_archive(&missing_source, &destination, &expected)
            .await
            .expect_err("copying a missing archive must fail");
        assert_eq!(copy_err.code, "RESTORE_ARCHIVE_COPY_FAILED");
        assert!(!destination.with_extension("partial").exists());

        // 模拟进程异常中断遗留 source.partial 与 preparing.json，验证 remove_preflight 放行并彻底回收。
        let preflight_dir = root.join("op-preflight-partial");
        fs::create_dir(&preflight_dir).unwrap();
        let op_id = Uuid::now_v7().to_string();
        write_json_new(
            &preflight_dir.join("preparing.json"),
            &PreflightOwner {
                version: RESTORE_STATE_VERSION,
                operation_id: op_id,
                created_at: now_millis().unwrap(),
            },
        )
        .unwrap();
        fs::write(preflight_dir.join("source.partial"), b"truncated-archive").unwrap();
        remove_preflight(&preflight_dir).unwrap();
        assert!(!preflight_dir.exists());

        crate::db::remove_test_root(&root).await;
    }

    #[test]
    fn acknowledge_restore_result_is_idempotent_when_missing() {
        let root = std::env::temp_dir().join(format!(
            "zhitiku-restore-ack-idempotent-{}",
            Uuid::now_v7().simple()
        ));
        fs::create_dir(&root).unwrap();
        let restore_root = ensure_restore_root(&root).unwrap();
        let operation_id = Uuid::now_v7().to_string();
        let other_id = Uuid::now_v7().to_string();

        let result = RestoreResultApi {
            operation_id: operation_id.clone(),
            outcome: "success".to_owned(),
            restored_database_uuid: Some(Uuid::now_v7().to_string()),
            pre_restore_backup_filename: Some("safety.tqb".to_owned()),
            summary: None,
            duration_ms: 12,
            warnings: Vec::new(),
            error_message: None,
        };
        write_json_new(&restore_root.join("last-result.json"), &result).unwrap();

        assert_eq!(
            get_last_restore_result(&root)
                .unwrap()
                .map(|item| item.operation_id),
            Some(operation_id.clone())
        );

        let mismatch = acknowledge_restore_result(&root, &other_id)
            .expect_err("mismatched operation_id must still be rejected");
        assert_eq!(mismatch.code, "VALIDATION_ERROR");

        acknowledge_restore_result(&root, &operation_id).unwrap();
        assert!(get_last_restore_result(&root).unwrap().is_none());
        // 重复确认或并发移除后应幂等返回 Ok(())
        acknowledge_restore_result(&root, &operation_id).unwrap();

        let _ = fs::remove_dir_all(&root);
    }
}
