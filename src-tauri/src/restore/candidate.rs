use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{BufReader, Read},
    path::{Component, Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Connection, Row, SqliteConnection, sqlite::SqliteConnectOptions};
use uuid::Uuid;

use crate::{
    api::models::{CommandError, CommandResult},
    backup::ExtractedBackup,
    db::{APPLICATION_ID, Database, compatible_line_ending_checksum, migration_sql_for_version},
    infra::is_symlink_or_reparse_point,
};

const RESTORE_FILE_LOCK_RETRY_DELAYS_MS: [u64; 8] = [20, 50, 100, 200, 400, 800, 1_000, 1_500];
const MOVE_VERIFY_PREFIX: &str = "zhitiku-move-verify-";
const MOVE_VERIFY_RAND_LEN: usize = 16;
const MOVE_VERIFY_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreCandidateSummary {
    pub database_uuid: String,
    pub database_schema_version: i64,
    pub question_count: u64,
    pub paper_count: u64,
    pub template_count: u64,
    pub resource_count: u64,
}

#[derive(Clone, Debug)]
struct ManagedFileExpectation {
    relative_path: String,
    sha256: Vec<u8>,
    byte_size: u64,
    label: &'static str,
}

struct SnapshotGuard(PathBuf);

impl Drop for SnapshotGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub async fn prepare_restore_candidate(
    extracted: &ExtractedBackup,
    app_version: &str,
) -> CommandResult<RestoreCandidateSummary> {
    let expected_uuid = extracted.inspection.manifest.database_uuid.as_str();
    let expected_schema = i64::from(extracted.inspection.manifest.database_schema_version);
    preflight_database(
        &extracted.database_path,
        expected_uuid,
        expected_schema,
        false,
    )
    .await?;
    if expected_schema > Database::current_schema_version() {
        return Err(CommandError::new(
            "RESTORE_DATABASE_VERSION_TOO_NEW",
            format!(
                "备份数据库版本 {expected_schema} 高于当前软件支持的版本 {}，请升级软件后再恢复。",
                Database::current_schema_version()
            ),
        ));
    }

    // The archive extractor places database/resources/templates in exactly the
    // same layout as a normal data root. The non-empty/application-id preflight
    // above is mandatory: it prevents Database::open from treating a corrupt
    // zero-byte candidate as a new empty database.
    let database = crate::api::open_database(extracted.staging_dir.clone(), app_version)
        .await
        .map_err(|error| {
            CommandError::new(
                "RESTORE_DATABASE_MIGRATION_FAILED",
                format!("备份数据库无法安全迁移到当前版本：{error}"),
            )
        })?;
    let database_path = database.paths().database_file().to_path_buf();
    let snapshot_path = database_path.with_file_name(format!(
        ".restore-ready-{}.sqlite3",
        Uuid::now_v7().simple()
    ));
    let _snapshot_guard = SnapshotGuard(snapshot_path.clone());
    let preparation_result: CommandResult<()> = async {
        let migrated_uuid = database
            .database_uuid()
            .await
            .map_err(CommandError::database)?;
        if migrated_uuid != expected_uuid {
            return Err(CommandError::new(
                "RESTORE_DATABASE_IDENTITY_MISMATCH",
                "备份数据库身份与归档清单不一致。",
            ));
        }
        let migrated_schema = database
            .schema_version()
            .await
            .map_err(CommandError::database)?;
        if migrated_schema != Database::current_schema_version() {
            return Err(CommandError::new(
                "RESTORE_DATABASE_SCHEMA_INCOMPLETE",
                "备份数据库未能迁移到当前软件要求的完整结构。",
            ));
        }
        database.verify_integrity().await.map_err(|error| {
            CommandError::new(
                "RESTORE_DATABASE_INTEGRITY_FAILED",
                format!("迁移后的备份数据库完整性检查失败：{error}"),
            )
        })?;
        let expectations = managed_file_expectations(database.pool()).await?;
        validate_managed_files(
            extracted.staging_dir.join("resources"),
            extracted.staging_dir.join("templates"),
            expectations,
        )
        .await?;

        let snapshot_text = snapshot_path.to_str().ok_or_else(|| {
            CommandError::new(
                "RESTORE_DATABASE_PATH_INVALID",
                "恢复暂存数据库路径包含当前系统无法处理的字符。",
            )
        })?;
        sqlx::query("VACUUM INTO ?")
            .bind(snapshot_text)
            .execute(database.pool())
            .await
            .map_err(|error| {
                CommandError::new(
                    "RESTORE_DATABASE_SNAPSHOT_FAILED",
                    format!("无法生成自包含的恢复数据库：{error}"),
                )
            })?;
        Ok(())
    }
    .await;

    // SQLx closes SQLite connections asynchronously. Always wait for the pool
    // to finish closing, including validation failures, before touching WAL/SHM
    // files on Windows.
    database.close().await;
    drop(database);
    preparation_result?;

    sync_file(&snapshot_path)?;
    remove_sqlite_sidecars(&database_path).await?;
    remove_restore_work_file(
        &database_path,
        false,
        "RESTORE_DATABASE_REPLACE_FAILED",
        "无法移除暂存数据库的旧工作副本",
    )
    .await?;
    fs::rename(&snapshot_path, &database_path).map_err(|error| {
        CommandError::new(
            "RESTORE_DATABASE_REPLACE_FAILED",
            format!("无法提交自包含的恢复数据库：{error}"),
        )
    })?;
    sync_file(&database_path)?;

    inspect_prepared_candidate(&extracted.staging_dir, expected_uuid).await
}

pub async fn inspect_prepared_candidate(
    staging_root: &Path,
    expected_uuid: &str,
) -> CommandResult<RestoreCandidateSummary> {
    inspect_database_with_files(
        &staging_root.join("database/zhitiku.sqlite3"),
        staging_root,
        expected_uuid,
    )
    .await
}

/// 清理系统临时目录下过期的迁移核验临时目录（`zhitiku-move-verify-*`）。
///
/// 仅回收超过有效期且未持有 `active.lock` 排他锁的残留目录，避免影响并发进程；
/// 任何 I/O 失败均降级忽略，绝不阻断正常启动或核验。
pub(crate) fn prune_stale_move_verify_dirs() {
    prune_stale_move_verify_dirs_in(&std::env::temp_dir(), MOVE_VERIFY_MAX_AGE);
}

fn prune_stale_move_verify_dirs_in(base_dir: &Path, max_age: Duration) {
    let Ok(entries) = fs::read_dir(base_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(suffix) = name
            .to_str()
            .and_then(|n| n.strip_prefix(MOVE_VERIFY_PREFIX))
        else {
            continue;
        };
        if suffix.len() != MOVE_VERIFY_RAND_LEN
            || !suffix.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_dir()
            || is_symlink_or_reparse_point(&meta)
            || meta
                .modified()
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_none_or(|age| age < max_age)
        {
            continue;
        }
        let lease_path = path.join("active.lock");
        match fs::symlink_metadata(&lease_path) {
            Ok(lease_meta) if lease_meta.is_file() && !is_symlink_or_reparse_point(&lease_meta) => {
                let Ok(guard) = OpenOptions::new().read(true).write(true).open(&lease_path) else {
                    continue;
                };
                if guard.try_lock().is_err() {
                    continue;
                }
                drop(guard);
                let _ = fs::remove_dir_all(&path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let _ = fs::remove_dir_all(&path);
            }
            _ => {}
        }
    }
}

struct MoveVerificationTempDir {
    lease: File,
    directory: tempfile::TempDir,
}

impl MoveVerificationTempDir {
    fn new() -> CommandResult<Self> {
        prune_stale_move_verify_dirs();
        let directory = tempfile::Builder::new()
            .prefix(MOVE_VERIFY_PREFIX)
            .rand_bytes(MOVE_VERIFY_RAND_LEN)
            .tempdir()
            .map_err(CommandError::database)?;
        let lease = File::create_new(directory.path().join("active.lock"))
            .map_err(CommandError::database)?;
        lease.try_lock().map_err(CommandError::database)?;
        Ok(Self { lease, directory })
    }

    fn path(&self) -> &Path {
        self.directory.path()
    }

    /// 尽量清理核验临时目录；在 Windows 杀毒软件短暂占用等场景下仅打印警告，
    /// 绝不把已通过验证的健康数据库误判为损坏，残留目录将在后续启动自动回收。
    async fn close_best_effort(self) {
        let dir_path = self.directory.path().to_path_buf();
        drop(self.lease);
        if let Err(error) = close_verification_snapshot(self.directory).await {
            eprintln!(
                "警告：迁移核验临时目录 {} 清理失败（将在下次启动自动回收）：{}",
                dir_path.display(),
                error.message
            );
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct DatabaseSidecars {
    has_wal: bool,
    has_journal: bool,
    has_shm: bool,
}

impl DatabaseSidecars {
    fn any(self) -> bool {
        self.has_wal || self.has_journal || self.has_shm
    }
}

fn sidecar_path(database_path: &Path, suffix: &str) -> PathBuf {
    let mut name = database_path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn inspect_database_and_sidecars(database_path: &Path) -> CommandResult<DatabaseSidecars> {
    let metadata = fs::symlink_metadata(database_path).map_err(|error| {
        CommandError::new(
            "RESTORE_DATABASE_FILE_MISSING",
            format!("备份中的数据库文件无法读取：{error}"),
        )
    })?;
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() || metadata.len() == 0 {
        return Err(CommandError::new(
            "RESTORE_DATABASE_FILE_INVALID",
            "备份中的数据库必须是真实且非空的普通文件。",
        ));
    }
    let mut sidecars = DatabaseSidecars::default();
    for (suffix, flag) in [
        ("-wal", &mut sidecars.has_wal),
        ("-journal", &mut sidecars.has_journal),
        ("-shm", &mut sidecars.has_shm),
    ] {
        let path = sidecar_path(database_path, suffix);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && !is_symlink_or_reparse_point(&meta) => {
                *flag = true;
            }
            Ok(_) => {
                return Err(CommandError::new(
                    "RESTORE_DATABASE_FILE_INVALID",
                    "数据库日志文件的类型无效。",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(CommandError::database(error)),
        }
    }
    Ok(sidecars)
}

fn clear_readonly_on_temp_copy(path: &Path) -> CommandResult<()> {
    let mut permissions = fs::metadata(path)
        .map_err(CommandError::database)?
        .permissions();
    if permissions.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions).map_err(CommandError::database)?;
    }
    Ok(())
}

async fn copy_file_with_retry(source: &Path, dest: &Path) -> CommandResult<()> {
    let mut delays = RESTORE_FILE_LOCK_RETRY_DELAYS_MS.into_iter();
    loop {
        match fs::copy(source, dest) {
            Ok(_) => return Ok(()),
            Err(error)
                if cfg!(windows)
                    && matches!(error.raw_os_error(), Some(5 | 32 | 33))
                    && let Some(delay) = delays.next() =>
            {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            Err(error) => return Err(CommandError::database(error)),
        }
    }
}

/// 拷贝可选的 SQLite 伴生文件（`-wal`/`-journal`）。
/// 在 Windows 上上一个连接刚关闭删除伴生文件时可能短暂处于 `DELETE_PENDING`（`os error 5`）或共享占用（`32`/`33`）；
/// 按有界退避重试，若最终消失为 `NotFound` 说明伴生文件已安全回收，返回 `Ok(false)`。
async fn copy_optional_sidecar_with_retry(source: &Path, dest: &Path) -> CommandResult<bool> {
    let mut delays = RESTORE_FILE_LOCK_RETRY_DELAYS_MS.into_iter();
    loop {
        match fs::copy(source, dest) {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error)
                if cfg!(windows)
                    && matches!(error.raw_os_error(), Some(5 | 32 | 33))
                    && let Some(delay) = delays.next() =>
            {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            Err(error) => return Err(CommandError::database(error)),
        }
    }
}

/// Copy only the database and durable journals. SQLite reconstructs SHM locally.
async fn copy_isolated_database(
    database_path: &Path,
    sidecars: DatabaseSidecars,
    temp_root: &Path,
) -> CommandResult<PathBuf> {
    let raw_dir = temp_root.join("raw");
    fs::create_dir(&raw_dir).map_err(CommandError::database)?;
    let raw_db = raw_dir.join("zhitiku.sqlite3");
    copy_file_with_retry(database_path, &raw_db).await?;
    clear_readonly_on_temp_copy(&raw_db)?;
    if sidecars.has_wal {
        let raw_wal = sidecar_path(&raw_db, "-wal");
        if copy_optional_sidecar_with_retry(&sidecar_path(database_path, "-wal"), &raw_wal).await? {
            clear_readonly_on_temp_copy(&raw_wal)?;
        }
    }
    if sidecars.has_journal {
        let raw_journal = sidecar_path(&raw_db, "-journal");
        if copy_optional_sidecar_with_retry(&sidecar_path(database_path, "-journal"), &raw_journal)
            .await?
        {
            clear_readonly_on_temp_copy(&raw_journal)?;
        }
    }
    Ok(raw_db)
}

/// 在隔离目录中完成 WAL 回合并 `VACUUM INTO` 生成干净自包含的核验副本，
/// 确保对原目录或目标目录零写入、不产生 `-shm`，且兼容只读介质。
async fn stage_isolated_snapshot_from_sidecars(
    database_path: &Path,
    sidecars: DatabaseSidecars,
    temp_root: &Path,
) -> CommandResult<PathBuf> {
    let raw_db = copy_isolated_database(database_path, sidecars, temp_root).await?;
    let snapshot_dir = temp_root.join("database");
    fs::create_dir(&snapshot_dir).map_err(CommandError::database)?;
    let snapshot_db = snapshot_dir.join("zhitiku.sqlite3");
    let snapshot_text = snapshot_db.to_str().ok_or_else(|| {
        CommandError::new(
            "RESTORE_DATABASE_PATH_INVALID",
            "核验快照数据库路径包含当前系统无法处理的字符。",
        )
    })?;
    // 在隔离副本上允许 SQLite pager 回放 WAL/journal，绝不触碰原目录。
    let options = SqliteConnectOptions::new()
        .filename(&raw_db)
        .create_if_missing(false)
        .foreign_keys(true);
    let mut connection = SqliteConnection::connect_with(&options)
        .await
        .map_err(|error| {
            CommandError::new(
                "RESTORE_DATABASE_OPEN_FAILED",
                format!("备份数据库隔离副本无法打开：{error}"),
            )
        })?;
    let export_result: CommandResult<()> = async {
        sqlx::query("PRAGMA trusted_schema = OFF")
            .execute(&mut connection)
            .await
            .map_err(CommandError::database)?;
        let application_id: i64 = sqlx::query_scalar("PRAGMA application_id")
            .fetch_one(&mut connection)
            .await
            .map_err(|error| {
                CommandError::new(
                    "RESTORE_DATABASE_OPEN_FAILED",
                    format!("无法读取备份数据库应用标识：{error}"),
                )
            })?;
        if application_id != APPLICATION_ID {
            return Err(CommandError::new(
                "RESTORE_DATABASE_APPLICATION_ID_INVALID",
                "备份中的数据库不是本软件创建的题库文件。",
            ));
        }
        let quick_check: String = sqlx::query_scalar("PRAGMA quick_check")
            .fetch_one(&mut connection)
            .await
            .map_err(CommandError::database)?;
        if quick_check != "ok" {
            return Err(CommandError::new(
                "RESTORE_DATABASE_INTEGRITY_FAILED",
                format!("备份数据库完整性检查失败：{quick_check}"),
            ));
        }
        let schema_version: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE success = 1",
        )
        .fetch_one(&mut connection)
        .await
        .map_err(|error| {
            CommandError::new(
                "RESTORE_DATABASE_MIGRATIONS_INVALID",
                format!("无法读取备份数据库的迁移记录：{error}"),
            )
        })?;
        let current_schema = Database::current_schema_version();
        if schema_version > current_schema {
            return Err(CommandError::new(
                "RESTORE_DATABASE_VERSION_TOO_NEW",
                format!(
                    "迁移数据库版本 {schema_version} 高于当前软件支持的版本 {current_schema}，请升级软件后再打开。"
                ),
            ));
        }
        if schema_version < 1 {
            return Err(CommandError::new(
                "RESTORE_DATABASE_SCHEMA_MISMATCH",
                "备份清单、数据库迁移记录与当前软件支持版本不一致。",
            ));
        }
        reject_unexpected_triggers(&mut connection, schema_version).await?;
        sqlx::query("VACUUM INTO ?")
            .bind(snapshot_text)
            .execute(&mut connection)
            .await
            .map_err(|error| {
                CommandError::new(
                    "RESTORE_DATABASE_INTEGRITY_FAILED",
                    format!("无法生成隔离核验数据库快照：{error}"),
                )
            })?;
        Ok(())
    }
    .await;
    let close_result = connection.close().await.map_err(|error| {
        CommandError::new(
            "RESTORE_DATABASE_CLOSE_FAILED",
            format!("无法安全关闭隔离核验副本：{error}"),
        )
    });
    export_result?;
    close_result?;
    Ok(snapshot_db)
}

/// 核验数据目录迁移待切换/待回退候选。
///
/// 跨版本升级时 `pending` 迁移记录对应的数据库版本可能低于当前软件版本，
/// 也可能因前一次启动已就地升级到当前版本但状态提交失败而处于 `current_schema`；
/// 此入口全程对源/目标目录保持只读零污染（含 `-wal` 时先只读拷贝到隔离临时目录再打开），
/// 若库版本低于当前版本则在独立临时目录试跑升级迁移并校验完整性，
/// 绝不直接修改源或目标数据目录，把正式升级保留给后续启动初始化阶段。
pub async fn inspect_pending_move_candidate(
    root: &Path,
    expected_uuid: &str,
    expected_schema: Option<i64>,
) -> CommandResult<RestoreCandidateSummary> {
    let current_schema = Database::current_schema_version();
    if let Some(expected) = expected_schema {
        if expected > current_schema {
            return Err(CommandError::new(
                "RESTORE_DATABASE_VERSION_TOO_NEW",
                format!(
                    "迁移数据库版本 {expected} 高于当前软件支持的版本 {current_schema}，请升级软件后再打开。"
                ),
            ));
        }
        if expected < 1 {
            return Err(CommandError::new(
                "RESTORE_DATABASE_SCHEMA_MISMATCH",
                "迁移记录的数据库版本无效。",
            ));
        }
    }

    let database_path = root.join("database/zhitiku.sqlite3");
    let sidecars = inspect_database_and_sidecars(&database_path)?;

    if sidecars.any() {
        let temp = MoveVerificationTempDir::new()?;
        let outcome = async {
            let snapshot_db =
                stage_isolated_snapshot_from_sidecars(&database_path, sidecars, temp.path())
                    .await?;
            let schema_version =
                preflight_database_core(&snapshot_db, expected_uuid, expected_schema, false, true)
                    .await?;
            if schema_version == current_schema {
                return inspect_database_with_files(&snapshot_db, root, expected_uuid).await;
            }
            let migrated = crate::api::open_database(temp.path(), env!("CARGO_PKG_VERSION"))
                .await
                .map_err(|error| {
                    CommandError::new(
                        "RESTORE_DATABASE_MIGRATION_FAILED",
                        format!("旧版迁移候选数据库无法安全升级到当前版本：{error}"),
                    )
                })?;
            let integrity = migrated.verify_integrity().await.map_err(|error| {
                CommandError::new(
                    "RESTORE_DATABASE_INTEGRITY_FAILED",
                    format!("试迁移后的候选数据库完整性检查失败：{error}"),
                )
            });
            migrated.close().await;
            drop(migrated);
            integrity?;
            inspect_database_with_files(&snapshot_db, root, expected_uuid).await
        }
        .await;
        temp.close_best_effort().await;
        return outcome;
    }

    let schema_version =
        preflight_database_core(&database_path, expected_uuid, expected_schema, false, true)
            .await?;
    if schema_version == current_schema {
        return inspect_database_with_files(&database_path, root, expected_uuid).await;
    }

    let temp = MoveVerificationTempDir::new()?;
    let snapshot_dir = temp.path().join("database");
    let outcome = async {
        fs::create_dir(&snapshot_dir).map_err(CommandError::database)?;
        let snapshot_db = snapshot_dir.join("zhitiku.sqlite3");
        copy_database(&database_path, &snapshot_db).await?;
        let migrated = crate::api::open_database(temp.path(), env!("CARGO_PKG_VERSION"))
            .await
            .map_err(|error| {
                CommandError::new(
                    "RESTORE_DATABASE_MIGRATION_FAILED",
                    format!("旧版迁移候选数据库无法安全升级到当前版本：{error}"),
                )
            })?;
        let integrity = migrated.verify_integrity().await.map_err(|error| {
            CommandError::new(
                "RESTORE_DATABASE_INTEGRITY_FAILED",
                format!("试迁移后的候选数据库完整性检查失败：{error}"),
            )
        });
        migrated.close().await;
        drop(migrated);
        integrity?;
        inspect_database_with_files(&snapshot_db, root, expected_uuid).await
    }
    .await;
    temp.close_best_effort().await;
    outcome
}

pub(super) async fn inspect_installed_at_schema(
    root: &Path,
    uuid: &str,
    schema: i64,
) -> CommandResult<RestoreCandidateSummary> {
    let database_path = root.join("database/zhitiku.sqlite3");
    let sidecars = inspect_database_and_sidecars(&database_path)?;
    if sidecars.any() {
        let temp = MoveVerificationTempDir::new()?;
        let outcome = async {
            let snapshot_db =
                stage_isolated_snapshot_from_sidecars(&database_path, sidecars, temp.path())
                    .await?;
            inspect_database_at_schema(&snapshot_db, root, uuid, schema).await
        }
        .await;
        temp.close_best_effort().await;
        return outcome;
    }
    inspect_database_at_schema(&database_path, root, uuid, schema).await
}

async fn inspect_database_with_files(
    database_path: &Path,
    staging_root: &Path,
    expected_uuid: &str,
) -> CommandResult<RestoreCandidateSummary> {
    inspect_database_at_schema(
        database_path,
        staging_root,
        expected_uuid,
        Database::current_schema_version(),
    )
    .await
}

async fn inspect_database_at_schema(
    database_path: &Path,
    staging_root: &Path,
    expected_uuid: &str,
    schema: i64,
) -> CommandResult<RestoreCandidateSummary> {
    if schema > Database::current_schema_version() {
        return Err(CommandError::new(
            "RESTORE_DATABASE_VERSION_TOO_NEW",
            "题库版本超出当前软件支持范围。",
        ));
    }
    preflight_database(
        database_path,
        expected_uuid,
        schema,
        schema == Database::current_schema_version(),
    )
    .await?;
    let options = offline_read_options(database_path)?;
    let mut connection = SqliteConnection::connect_with(&options)
        .await
        .map_err(|error| {
            CommandError::new(
                "RESTORE_DATABASE_OPEN_FAILED",
                format!("无法只读打开恢复候选数据库：{error}"),
            )
        })?;
    let inspection_result: CommandResult<_> = async {
        let expectations = managed_file_expectations_connection(&mut connection).await?;
        let question_count = nonnegative_count(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM questions WHERE deleted_at_ms IS NULL",
            )
            .fetch_one(&mut connection)
            .await
            .map_err(CommandError::database)?,
            "题目",
        )?;
        let paper_count = nonnegative_count(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM papers WHERE paper_status = 'saved'",
            )
            .fetch_one(&mut connection)
            .await
            .map_err(CommandError::database)?,
            "历史试卷",
        )?;
        let template_count = nonnegative_count(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM word_templates")
                .fetch_one(&mut connection)
                .await
                .map_err(CommandError::database)?,
            "Word 模板",
        )?;
        let resource_count = nonnegative_count(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM resources WHERE availability_status = 'ready'",
            )
            .fetch_one(&mut connection)
            .await
            .map_err(CommandError::database)?,
            "资源",
        )?;
        Ok((
            expectations,
            question_count,
            paper_count,
            template_count,
            resource_count,
        ))
    }
    .await;
    let close_result = connection.close().await.map_err(CommandError::database);
    let (expectations, question_count, paper_count, template_count, resource_count) =
        inspection_result?;
    close_result?;
    validate_managed_files(
        staging_root.join("resources"),
        staging_root.join("templates"),
        expectations,
    )
    .await?;
    Ok(RestoreCandidateSummary {
        database_uuid: expected_uuid.to_owned(),
        database_schema_version: schema,
        question_count,
        paper_count,
        template_count,
        resource_count,
    })
}

struct VerificationDirectory {
    lease: File,
    directory: tempfile::TempDir,
}
impl VerificationDirectory {
    fn new(root: &Path) -> CommandResult<Self> {
        let owner = super::workflow::ensure_restore_root(root)?;
        let directory = tempfile::Builder::new()
            .prefix("verify-")
            .rand_bytes(16)
            .tempdir_in(owner)
            .map_err(CommandError::database)?;
        let lease = File::create_new(directory.path().join("active.lock"))
            .map_err(CommandError::database)?;
        lease.try_lock().map_err(CommandError::database)?;
        Ok(Self { lease, directory })
    }
    fn path(&self) -> &Path {
        self.directory.path()
    }
    async fn close(self) -> CommandResult<()> {
        drop(self.lease);
        close_verification_snapshot(self.directory).await
    }
}

async fn copy_database(source: &Path, dest: &Path) -> CommandResult<()> {
    let sidecars = inspect_database_and_sidecars(source)?;
    if sidecars.any() {
        let temp = MoveVerificationTempDir::new()?;
        let outcome = async {
            let snapshot_db =
                stage_isolated_snapshot_from_sidecars(source, sidecars, temp.path()).await?;
            copy_file_with_retry(&snapshot_db, dest).await?;
            sync_file(dest)
        }
        .await;
        temp.close_best_effort().await;
        return outcome;
    }
    let dest_text = dest.to_str().ok_or_else(|| {
        CommandError::new(
            "RESTORE_DATABASE_PATH_INVALID",
            "核验快照数据库路径包含当前系统无法处理的字符。",
        )
    })?;
    let mut db = SqliteConnection::connect_with(&offline_read_options(source)?)
        .await
        .map_err(CommandError::database)?;
    let copied: CommandResult<()> = async {
        sqlx::query("PRAGMA trusted_schema = OFF")
            .execute(&mut db)
            .await
            .map_err(CommandError::database)?;
        sqlx::query("VACUUM INTO ?")
            .bind(dest_text)
            .execute(&mut db)
            .await
            .map_err(CommandError::database)?;
        Ok(())
    }
    .await;
    let closed = db.close().await.map_err(CommandError::database);
    copied?;
    closed?;
    Ok(())
}

pub(super) async fn verify_legacy_install(
    root: &Path,
    archive: &Path,
    archive_sha: &str,
    uuid: &str,
    safety: Option<&crate::api::models::BackupRecordApi>,
    operation_id: &str,
) -> CommandResult<()> {
    let temp = VerificationDirectory::new(root)?;
    let outcome = async {
        let expected = temp.path().join("expected");
        fs::create_dir(&expected).map_err(CommandError::database)?;
        let file = archive.to_owned();
        let dest = expected.clone();
        let extracted = tokio::task::spawn_blocking(move || {
            crate::backup::extract_backup(&file, &dest, &Default::default())
        })
        .await
        .map_err(CommandError::database)?
        .map_err(CommandError::database)?;
        if extracted.inspection.archive_sha256_hex != archive_sha
            || extracted.inspection.manifest.database_uuid != uuid
        {
            return Err(CommandError::new(
                "RESTORE_CANDIDATE_CHANGED",
                "预约归档与原始凭据不一致。",
            ));
        }
        prepare_restore_candidate(&extracted, env!("CARGO_PKG_VERSION")).await?;
        let expected_db = crate::api::open_database(&expected, env!("CARGO_PKG_VERSION"))
            .await
            .map_err(CommandError::database)?;
        let registration = if let Some(record) = safety {
            crate::api::backups::register_pre_restore_backup_after_restore(
                &expected_db,
                record,
                operation_id,
            )
            .await
        } else {
            Ok(())
        };
        expected_db.close().await;
        registration?;
        let observed = temp.path().join("observed");
        fs::create_dir_all(observed.join("database")).map_err(CommandError::database)?;
        let dbfile = observed.join("database/zhitiku.sqlite3");
        copy_database(&root.join("database/zhitiku.sqlite3"), &dbfile).await?;
        let observed_db = crate::api::open_database(&observed, env!("CARGO_PKG_VERSION"))
            .await
            .map_err(CommandError::database)?;
        observed_db.close().await;
        let mut db = SqliteConnection::connect_with(&offline_read_options(&dbfile)?)
            .await
            .map_err(CommandError::database)?;
        let equal = archived_tables_match(
            &mut db,
            &extracted.database_path,
            None,
            extracted.inspection.manifest.database_schema_version < 7,
        )
        .await;
        let closed = db.close().await.map_err(CommandError::database);
        let equal = equal?;
        closed?;
        if !equal {
            return Err(CommandError::new(
                "RESTORE_CANDIDATE_CHANGED",
                "已安装题库的内容与预约归档不一致。",
            ));
        }
        Ok(())
    }
    .await;
    temp.close().await?;
    outcome
}

pub(super) async fn database_digest(root: &Path) -> CommandResult<String> {
    let temp = VerificationDirectory::new(root)?;
    let snapshot = temp.path().join("snapshot.sqlite3");
    let outcome = async {
        copy_database(&root.join("database/zhitiku.sqlite3"), &snapshot).await?;
        tokio::task::spawn_blocking(move || {
            let mut hash = Sha256::new();
            std::io::copy(&mut File::open(snapshot)?, &mut hash)?;
            Ok::<_, std::io::Error>(format!("{:x}", hash.finalize()))
        })
        .await
        .map_err(CommandError::database)?
        .map_err(CommandError::database)
    }
    .await;
    temp.close().await?;
    outcome
}

pub(super) async fn compare_archived_original(
    root: &Path,
    record: &crate::api::models::BackupRecordApi,
) -> CommandResult<()> {
    let temp = VerificationDirectory::new(root)?;
    let dest = temp.path().join("snapshot");
    fs::create_dir(&dest).map_err(CommandError::database)?;
    let archive = root.join("backup").join(&record.display_filename);
    let outcome = async {
        let extracted = tokio::task::spawn_blocking(move || {
            crate::backup::extract_backup(&archive, &dest, &crate::backup::BackupLimits::default())
        })
        .await
        .map_err(CommandError::database)?
        .map_err(CommandError::database)?;
        if Some(&extracted.inspection.archive_sha256_hex) != record.archive_sha256_hex.as_ref() {
            return Err(CommandError::new(
                "RESTORE_ORIGINAL_UNCONFIRMED",
                "原库核验所用的安全备份发生变化。",
            ));
        }
        let db_path = root.join("database/zhitiku.sqlite3");
        let sidecars = inspect_database_and_sidecars(&db_path)?;
        let effective_db = if sidecars.any() {
            let isolated = temp.path().join("isolated");
            fs::create_dir(&isolated).map_err(CommandError::database)?;
            stage_isolated_snapshot_from_sidecars(&db_path, sidecars, &isolated).await?
        } else {
            db_path
        };
        let options = offline_read_options(&effective_db)?;
        let mut db = SqliteConnection::connect_with(&options)
            .await
            .map_err(CommandError::database)?;
        let result = async {
            sqlx::query("PRAGMA trusted_schema = OFF")
                .execute(&mut db)
                .await
                .map_err(CommandError::database)?;
            archived_tables_match(&mut db, &extracted.database_path, Some(&record.id), false).await
        }
        .await;
        let closed = db.close().await.map_err(CommandError::database);
        let matched = result?;
        closed?;
        if !matched {
            return Err(CommandError::new(
                "RESTORE_ORIGINAL_UNCONFIRMED",
                "原数据库的业务内容与安全备份不一致。",
            ));
        }
        Ok(())
    }
    .await;
    temp.close().await?;
    outcome
}

async fn archived_tables_match(
    db: &mut SqliteConnection,
    archive: &Path,
    created_backup_id: Option<&str>,
    ignore_bootstrap_app_settings_timestamps: bool,
) -> CommandResult<bool> {
    let archive_text = archive.to_str().ok_or_else(|| {
        CommandError::new(
            "RESTORE_DATABASE_PATH_INVALID",
            "核验数据库路径包含当前系统无法处理的字符。",
        )
    })?;
    sqlx::query("ATTACH DATABASE ? AS previous")
        .bind(archive_text)
        .execute(&mut *db)
        .await
        .map_err(CommandError::database)?;
    let schema_diff: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT name,type,sql FROM main.sqlite_schema EXCEPT SELECT name,type,sql FROM previous.sqlite_schema)
          OR EXISTS(SELECT name,type,sql FROM previous.sqlite_schema EXCEPT SELECT name,type,sql FROM main.sqlite_schema)"
    )
    .fetch_one(&mut *db)
    .await
    .map_err(CommandError::database)?;
    if schema_diff {
        return Ok(false);
    }
    // Backup creation commits one registration and its own audit entry after taking the snapshot.
    if let Some(record_id) = created_backup_id {
        let log_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM main.operation_logs
        WHERE entity_type='backup' AND action='backup.create' AND entity_id=?",
        )
        .bind(record_id)
        .fetch_one(&mut *db)
        .await
        .map_err(CommandError::database)?;
        if log_count != 1 {
            return Ok(false);
        }
    }
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_table_list WHERE schema='previous' AND type IN ('table','shadow') AND name NOT GLOB 'sqlite_*'"
    )
    .fetch_all(&mut *db)
    .await
    .map_err(CommandError::database)?;
    let identifier = |value: &str| format!("\"{}\"", value.replace('"', "\"\""));
    for name in tables {
        let table = identifier(&name);
        let skip_app_settings_bootstrap_ts = ignore_bootstrap_app_settings_timestamps
            && created_backup_id.is_none()
            && name == "app_settings";
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info(?, 'previous') ORDER BY cid")
                .bind(&name)
                .fetch_all(&mut *db)
                .await
                .map_err(CommandError::database)?;
        if created_backup_id.is_none()
            && name == "_sqlx_migrations"
            && is_standard_sqlx_migrations_columns(&columns)
        {
            if !migration_ledger_rows_match(&mut *db).await? {
                return Ok(false);
            }
            continue;
        }
        let columns = columns
            .iter()
            // Independent migrations record their own timing. All migration identities and checksums must match.
            // 仅在跨过迁移 0007 的试升级比对中豁免 app_settings 初始化写入的非确定性时间戳，并单独核验其合法性与初始相等性。
            .filter(|c| {
                if created_backup_id.is_none()
                    && name == "_sqlx_migrations"
                    && matches!(c.as_str(), "execution_time" | "installed_on")
                {
                    return false;
                }
                if skip_app_settings_bootstrap_ts
                    && matches!(c.as_str(), "created_at_ms" | "updated_at_ms")
                {
                    return false;
                }
                true
            })
            .map(|c| format!("{} COLLATE BINARY", identifier(c)))
            .collect::<Vec<_>>()
            .join(",");
        let filter = match (created_backup_id, name.as_str()) {
            (Some(_), "backup_records") => " WHERE id <> ?1",
            (Some(_), "operation_logs") => {
                " WHERE NOT (entity_type IS 'backup' AND action IS 'backup.create' AND entity_id IS ?1)"
            }
            _ => "",
        };
        let live =
            format!("SELECT {columns},count(*) FROM main.{table}{filter} GROUP BY {columns}");
        let old = format!("SELECT {columns},count(*) FROM previous.{table} GROUP BY {columns}");
        let sql = format!("SELECT EXISTS({live} EXCEPT {old}) OR EXISTS({old} EXCEPT {live})");
        let mut check = sqlx::query_scalar::<_, bool>(&sql);
        if !filter.is_empty() {
            check = check.bind(created_backup_id);
        }
        if check
            .fetch_one(&mut *db)
            .await
            .map_err(CommandError::database)?
        {
            return Ok(false);
        }
        if skip_app_settings_bootstrap_ts {
            let invalid_bootstrap_ts: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM main.app_settings
                    WHERE created_at_ms IS NULL OR updated_at_ms IS NULL
                       OR created_at_ms < 0 OR updated_at_ms < 0
                       OR created_at_ms <> updated_at_ms
                ) OR EXISTS(
                    SELECT 1 FROM previous.app_settings
                    WHERE created_at_ms IS NULL OR updated_at_ms IS NULL
                       OR created_at_ms < 0 OR updated_at_ms < 0
                       OR created_at_ms <> updated_at_ms
                )",
            )
            .fetch_one(&mut *db)
            .await
            .map_err(CommandError::database)?;
            if invalid_bootstrap_ts {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// 校验 `_sqlx_migrations` 表是否具有标准 SQLx 6 列结构，避免额外未知列绕过常规全列比对。
fn is_standard_sqlx_migrations_columns(columns: &[String]) -> bool {
    const EXPECTED: [&str; 6] = [
        "version",
        "description",
        "installed_on",
        "success",
        "checksum",
        "execution_time",
    ];
    if columns.len() != EXPECTED.len() {
        return false;
    }
    let expected: BTreeSet<&str> = EXPECTED.into_iter().collect();
    let actual: BTreeSet<&str> = columns.iter().map(String::as_str).collect();
    actual == expected
}

/// 逐行比对 `main._sqlx_migrations` 与 `previous._sqlx_migrations`：
/// - `version`、`description`、`success` 必须完全一致；
/// - `checksum` 须完全相等，或两侧均通过当前内置对应迁移 SQL 的 LF/CRLF 合法 SHA-384 摘要校验；
/// - 任何未识别迁移版本或被篡改摘要均严格返回 `Ok(false)`。
async fn migration_ledger_rows_match(db: &mut SqliteConnection) -> CommandResult<bool> {
    let main_rows: Vec<(i64, String, i64, Vec<u8>)> = sqlx::query_as(
        "SELECT version, description, success, checksum \
         FROM main._sqlx_migrations \
         ORDER BY version, description, success, checksum",
    )
    .fetch_all(&mut *db)
    .await
    .map_err(CommandError::database)?;
    let prev_rows: Vec<(i64, String, i64, Vec<u8>)> = sqlx::query_as(
        "SELECT version, description, success, checksum \
         FROM previous._sqlx_migrations \
         ORDER BY version, description, success, checksum",
    )
    .fetch_all(&mut *db)
    .await
    .map_err(CommandError::database)?;
    if main_rows.len() != prev_rows.len() {
        return Ok(false);
    }
    for ((m_ver, m_desc, m_ok, m_sum), (p_ver, p_desc, p_ok, p_sum)) in
        main_rows.iter().zip(prev_rows.iter())
    {
        if m_ver != p_ver || m_desc != p_desc || m_ok != p_ok {
            return Ok(false);
        }
        if m_sum == p_sum {
            continue;
        }
        let Some(migration_sql) = migration_sql_for_version(*m_ver) else {
            return Ok(false);
        };
        if compatible_line_ending_checksum(migration_sql, m_sum).is_none()
            || compatible_line_ending_checksum(migration_sql, p_sum).is_none()
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// 将 `target/backup/` 中唯一的升级前数据库备份拷贝到隔离临时目录试升级，
/// 并与当前目标库（含隔离 WAL 快照）逐表比对，验证跨版本重启恢复的目标库业务数据 100% 一致。
pub(crate) async fn verify_upgraded_target_matches_pre_migration(
    target_root: &Path,
    pre_migration_db: &Path,
    expected_uuid: &str,
    expected_source_schema: Option<i64>,
) -> CommandResult<bool> {
    let current_schema = Database::current_schema_version();
    let pre_schema = preflight_database_core(
        pre_migration_db,
        expected_uuid,
        expected_source_schema,
        false,
        false,
    )
    .await?;
    if pre_schema >= current_schema {
        return Ok(false);
    }
    let target_db = target_root.join("database/zhitiku.sqlite3");
    let target_sidecars = inspect_database_and_sidecars(&target_db)?;
    let temp = MoveVerificationTempDir::new()?;
    let outcome: CommandResult<bool> = async {
        // 1. 在隔离临时目录中将升级前备份试升级至当前 schema，并固化为自包含快照。
        let expected_root = temp.path().join("expected");
        fs::create_dir_all(expected_root.join("database")).map_err(CommandError::database)?;
        let staged_pre = expected_root.join("database/zhitiku.sqlite3");
        fs::copy(pre_migration_db, &staged_pre).map_err(CommandError::database)?;
        clear_readonly_on_temp_copy(&staged_pre)?;
        let expected_db = crate::api::open_database(&expected_root, env!("CARGO_PKG_VERSION"))
            .await
            .map_err(|error| {
                CommandError::new(
                    "RESTORE_DATABASE_MIGRATION_FAILED",
                    format!("升级前备份无法安全试升级到当前版本：{error}"),
                )
            })?;
        let integrity = expected_db.verify_integrity().await.map_err(|error| {
            CommandError::new(
                "RESTORE_DATABASE_INTEGRITY_FAILED",
                format!("试升级产物完整性检查失败：{error}"),
            )
        });
        let expected_snapshot = temp.path().join("expected-snapshot.sqlite3");
        let expected_snapshot_text = expected_snapshot.to_str().ok_or_else(|| {
            CommandError::new(
                "RESTORE_DATABASE_PATH_INVALID",
                "核验快照数据库路径包含当前系统无法处理的字符。",
            )
        })?;
        let vacuum_expected = if integrity.is_ok() {
            sqlx::query("VACUUM INTO ?")
                .bind(expected_snapshot_text)
                .execute(expected_db.pool())
                .await
                .map(|_| ())
                .map_err(CommandError::database)
        } else {
            Ok(())
        };
        expected_db.close().await;
        drop(expected_db);
        integrity?;
        vacuum_expected?;

        // 2. 若当前目标库存在 WAL/journal/shm，先在隔离目录生成自包含快照，对目标目录零写入。
        let observed_db_path = if target_sidecars.any() {
            let observed_stage = temp.path().join("observed");
            fs::create_dir(&observed_stage).map_err(CommandError::database)?;
            stage_isolated_snapshot_from_sidecars(&target_db, target_sidecars, &observed_stage)
                .await?
        } else {
            target_db.clone()
        };

        let mut observed_conn =
            SqliteConnection::connect_with(&offline_read_options(&observed_db_path)?)
                .await
                .map_err(CommandError::database)?;
        let match_result = async {
            sqlx::query("PRAGMA trusted_schema = OFF")
                .execute(&mut observed_conn)
                .await
                .map_err(CommandError::database)?;
            archived_tables_match(&mut observed_conn, &expected_snapshot, None, pre_schema < 7)
                .await
        }
        .await;
        let close_result = observed_conn.close().await.map_err(CommandError::database);
        let equal = match_result?;
        close_result?;
        Ok(equal)
    }
    .await;
    temp.close_best_effort().await;
    outcome
}

/// Check the installed database against the backup registered immediately before switching.
pub(super) async fn verify_original(
    root: &Path,
    record: &crate::api::models::BackupRecordApi,
) -> CommandResult<()> {
    let path = root.join("database/zhitiku.sqlite3");
    let sidecars = inspect_database_and_sidecars(&path)?;
    if sidecars.any() {
        let temp = MoveVerificationTempDir::new()?;
        let outcome = async {
            let snapshot_db =
                stage_isolated_snapshot_from_sidecars(&path, sidecars, temp.path()).await?;
            verify_original_from_path(&snapshot_db, root, record).await
        }
        .await;
        temp.close_best_effort().await;
        return outcome;
    }
    verify_original_from_path(&path, root, record).await
}

async fn verify_original_from_path(
    path: &Path,
    root: &Path,
    record: &crate::api::models::BackupRecordApi,
) -> CommandResult<()> {
    let schema = i64::from(record.database_schema_version);
    let uuid = &record.source_database_uuid;
    preflight_database(path, uuid, schema, false).await?;
    let options = offline_read_options(path)?;
    let mut conn = SqliteConnection::connect_with(&options)
        .await
        .map_err(CommandError::database)?;
    let snapshot = async {
        sqlx::query("PRAGMA trusted_schema = OFF")
            .execute(&mut conn)
            .await
            .map_err(CommandError::database)?;
        let belongs: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM backup_records WHERE id=? AND backup_kind='pre_restore' AND status='ready' AND lower(hex(archive_sha256))=? AND source_database_uuid=? AND archive_rel_path=? AND display_filename=? AND lower(hex(manifest_sha256))=? AND archive_byte_size=? AND format_version=? AND database_schema_version=? AND source_app_version=? AND created_at_ms=? AND completed_at_ms IS ?)")
            .bind(&record.id).bind(&record.archive_sha256_hex).bind(uuid).bind(&record.display_filename).bind(&record.display_filename).bind(&record.manifest_sha256_hex).bind(record.archive_byte_size.map(|n|n as i64)).bind(i64::from(record.format_version)).bind(schema).bind(&record.source_app_version).bind(record.created_at).bind(record.completed_at).fetch_one(&mut conn).await.map_err(CommandError::database)?;
        if !belongs || schema > Database::current_schema_version() {
            return Err(CommandError::new("RESTORE_ORIGINAL_UNCONFIRMED","现存题库的版本或恢复前备份记录无法与预约时的原库对应。"));
        }
        if schema == Database::current_schema_version() { return Ok(None); }
        let temp = VerificationDirectory::new(root)?;
        let dir = temp.path().join("database");
        fs::create_dir(&dir).map_err(CommandError::database)?;
        let copy = dir.join("zhitiku.sqlite3");
        let copy_text = copy.to_str().ok_or_else(|| {
            CommandError::new(
                "RESTORE_DATABASE_PATH_INVALID",
                "核验快照数据库路径包含当前系统无法处理的字符。",
            )
        })?;
        sqlx::query("VACUUM INTO ?").bind(copy_text).execute(&mut conn).await.map_err(CommandError::database)?;
        Ok(Some(temp))
    }.await;
    let closed = conn.close().await.map_err(CommandError::database);
    let snapshot = snapshot?;
    closed?;
    if let Some(temp) = snapshot {
        let outcome = async {
            let migrated = crate::api::open_database(temp.path(), env!("CARGO_PKG_VERSION"))
                .await
                .map_err(CommandError::database)?;
            migrated.close().await;
            drop(migrated);
            inspect_database_with_files(&temp.path().join("database/zhitiku.sqlite3"), root, uuid)
                .await
        }
        .await;
        let cleaned = temp.close().await;
        outcome?;
        cleaned?;
    } else {
        inspect_database_with_files(path, root, uuid).await?;
    }
    Ok(())
}

// The snapshot is private to this verification. On Windows SQLite's final
// file release can outlive close(), even after all connections have shut down.
async fn close_verification_snapshot(temp: tempfile::TempDir) -> CommandResult<()> {
    let path = temp.path();
    let mut delays = RESTORE_FILE_LOCK_RETRY_DELAYS_MS.into_iter();
    loop {
        let Err(error) = tokio::fs::remove_dir_all(path).await else {
            break;
        };
        if error.kind() == std::io::ErrorKind::NotFound && matches!(path.try_exists(), Ok(false)) {
            break;
        }
        // TempDir::close wraps errors with a display path and hides the OS code.
        if cfg!(windows)
            && matches!(error.raw_os_error(), Some(2 | 3 | 5 | 32 | 33 | 145))
            && let Some(delay) = delays.next()
        {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            continue;
        }
        return Err(CommandError::new(
            "RESTORE_VERIFICATION_CLEANUP_FAILED",
            format!("无法清理核验使用的临时题库 {}：{error}", path.display()),
        ));
    }
    // Keep the RAII guard across all awaits. The directory is already gone here.
    let _ = temp.keep();
    Ok(())
}

pub(super) async fn verify_original_archive_files(
    root: &Path,
    manifest: crate::backup::BackupManifest,
) -> CommandResult<()> {
    let mut files = Vec::new();
    for file in manifest.files {
        let (prefix, label) = match file.role {
            crate::backup::BackupFileRole::Database => continue,
            crate::backup::BackupFileRole::Resource => ("resources/", "资源"),
            crate::backup::BackupFileRole::Template => ("templates/", "Word 模板"),
        };
        let relative = file.path.strip_prefix(prefix).ok_or_else(|| {
            CommandError::new("RESTORE_FILE_PATH_INVALID", "恢复前备份的组件路径不一致。")
        })?;
        files.push(ManagedFileExpectation {
            relative_path: relative.into(),
            sha256: crate::api::backups::decode_sha256(&file.sha256_hex)?,
            byte_size: file.size_bytes,
            label,
        });
    }
    validate_managed_files(root.join("resources"), root.join("templates"), files).await
}

// Startup owns the closed database tree. Opening a checkpointed WAL-mode file
// as an ordinary reader on Windows can create an empty WAL/SHM pair. A database
// with a pending journal must still use SQLite's normal journal-aware reader.
fn offline_read_options(path: &Path) -> CommandResult<SqliteConnectOptions> {
    let mut immutable = true;
    for suffix in ["-wal", "-journal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match fs::symlink_metadata(Path::new(&name)) {
            Ok(metadata) if metadata.is_file() && !is_symlink_or_reparse_point(&metadata) => {
                immutable = false
            }
            Ok(_) => {
                return Err(CommandError::new(
                    "RESTORE_DATABASE_FILE_INVALID",
                    "数据库日志文件的类型无效。",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(CommandError::database(error)),
        }
    }
    Ok(SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .create_if_missing(false)
        .foreign_keys(true)
        .immutable(immutable))
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static IDENTITY_INSPECTIONS: std::cell::Cell<usize>;
}

/// Read only the identity before allowing normal initialization to create
/// directories, upgrade the schema or enable WAL on a configured library.
pub(crate) async fn existing_database_uuid(data_root: &Path) -> CommandResult<String> {
    #[cfg(test)]
    let _ = IDENTITY_INSPECTIONS.try_with(|count| count.set(count.get() + 1));
    let path = data_root.join("database/zhitiku.sqlite3");
    let sidecars = inspect_database_and_sidecars(&path).map_err(identity_inspection_error)?;
    if !sidecars.any() {
        let options = SqliteConnectOptions::new()
            .filename(&path)
            .read_only(true)
            .immutable(true);
        return read_identity(options).await;
    }
    // A read-only SQLite connection can create SHM, and cannot roll back a hot
    // journal. Let the pager recover only the private copy before reading its UUID.
    let temp = MoveVerificationTempDir::new().map_err(identity_inspection_error)?;
    let result = async {
        let copy = copy_isolated_database(&path, sidecars, temp.path())
            .await
            .map_err(identity_inspection_error)?;
        if (sidecars.has_wal && !sidecar_path(&copy, "-wal").is_file())
            || (sidecars.has_journal && !sidecar_path(&copy, "-journal").is_file())
        {
            return Err(CommandError::new(
                "DATA_LOCATION_INSPECTION_FAILED",
                "核对题库身份时日志文件发生变化，请关闭占用后重试。",
            ));
        }
        let options = SqliteConnectOptions::new()
            .filename(copy)
            .create_if_missing(false);
        read_identity(options).await
    }
    .await;
    temp.close_best_effort().await;
    result
}

// I/O and staging errors are not evidence that the database needs rescue.
fn identity_inspection_error(mut error: CommandError) -> CommandError {
    if error.code == "DATABASE_ERROR" {
        error.code = "DATA_LOCATION_INSPECTION_FAILED".into();
    }
    error
}

fn identity_read_error(error: sqlx::Error) -> CommandError {
    let code = error
        .as_database_error()
        .and_then(|db| db.code()?.parse::<u32>().ok());
    // The sole selected column is the UUID. Missing or undecodable metadata
    // is unreadable content, as are missing schema, CORRUPT and NOTADB.
    if matches!(
        error,
        sqlx::Error::RowNotFound | sqlx::Error::ColumnDecode { .. }
    ) || code.is_some_and(|code| matches!(code & 0xff, 1 | 11 | 26))
    {
        CommandError::database(error)
    } else {
        identity_inspection_error(CommandError::database(error))
    }
}

async fn read_identity(options: SqliteConnectOptions) -> CommandResult<String> {
    let mut connection = SqliteConnection::connect_with(&options)
        .await
        .map_err(identity_read_error)?;
    let result = sqlx::query_scalar::<_, String>(
        "SELECT database_uuid FROM app_meta WHERE singleton_id = 1",
    )
    .fetch_one(&mut connection)
    .await;
    connection.close().await.map_err(identity_read_error)?;
    result.map_err(identity_read_error)
}

async fn preflight_database(
    database_path: &Path,
    expected_uuid: &str,
    expected_schema: i64,
    require_current_schema: bool,
) -> CommandResult<()> {
    preflight_database_core(
        database_path,
        expected_uuid,
        Some(expected_schema),
        require_current_schema,
        false,
    )
    .await
    .map(|_| ())
}

async fn preflight_database_core(
    database_path: &Path,
    expected_uuid: &str,
    expected_schema: Option<i64>,
    require_current_schema: bool,
    allow_upgraded_to_current: bool,
) -> CommandResult<i64> {
    let metadata = fs::symlink_metadata(database_path).map_err(|error| {
        CommandError::new(
            "RESTORE_DATABASE_FILE_MISSING",
            format!("备份中的数据库文件无法读取：{error}"),
        )
    })?;
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() || metadata.len() == 0 {
        return Err(CommandError::new(
            "RESTORE_DATABASE_FILE_INVALID",
            "备份中的数据库必须是真实且非空的普通文件。",
        ));
    }
    let options = offline_read_options(database_path)?;
    let mut connection = SqliteConnection::connect_with(&options)
        .await
        .map_err(|error| {
            CommandError::new(
                "RESTORE_DATABASE_OPEN_FAILED",
                format!("备份数据库无法只读打开：{error}"),
            )
        })?;
    let preflight_result: CommandResult<i64> = async {
        sqlx::query("PRAGMA trusted_schema = OFF")
            .execute(&mut connection)
            .await
            .map_err(CommandError::database)?;
        let application_id: i64 = sqlx::query_scalar("PRAGMA application_id")
            .fetch_one(&mut connection)
            .await
            .map_err(CommandError::database)?;
        if application_id != APPLICATION_ID {
            return Err(CommandError::new(
                "RESTORE_DATABASE_APPLICATION_ID_INVALID",
                "备份中的数据库不是本软件创建的题库文件。",
            ));
        }
        let quick_check: String = sqlx::query_scalar("PRAGMA quick_check")
            .fetch_one(&mut connection)
            .await
            .map_err(CommandError::database)?;
        if quick_check != "ok" {
            return Err(CommandError::new(
                "RESTORE_DATABASE_INTEGRITY_FAILED",
                format!("备份数据库完整性检查失败：{quick_check}"),
            ));
        }
        let foreign_key_violations: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM pragma_foreign_key_check")
                .fetch_one(&mut connection)
                .await
                .map_err(CommandError::database)?;
        if foreign_key_violations != 0 {
            return Err(CommandError::new(
                "RESTORE_DATABASE_FOREIGN_KEY_FAILED",
                format!("备份数据库包含 {foreign_key_violations} 条无效关联。"),
            ));
        }
        let schema_version: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE success = 1",
        )
        .fetch_one(&mut connection)
        .await
        .map_err(|error| {
            CommandError::new(
                "RESTORE_DATABASE_MIGRATIONS_INVALID",
                format!("无法读取备份数据库的迁移记录：{error}"),
            )
        })?;
        let current_schema = Database::current_schema_version();
        match expected_schema {
            Some(expected) => {
                let schema_matches = schema_version == expected
                    || (allow_upgraded_to_current
                        && expected <= current_schema
                        && schema_version == current_schema);
                if !schema_matches
                    || (require_current_schema && schema_version != current_schema)
                {
                    return Err(CommandError::new(
                        "RESTORE_DATABASE_SCHEMA_MISMATCH",
                        "备份清单、数据库迁移记录与当前软件支持版本不一致。",
                    ));
                }
            }
            None => {
                if schema_version > current_schema {
                    return Err(CommandError::new(
                        "RESTORE_DATABASE_VERSION_TOO_NEW",
                        format!(
                            "迁移数据库版本 {schema_version} 高于当前软件支持的版本 {current_schema}，请升级软件后再打开。"
                        ),
                    ));
                }
                if schema_version < 1 || (require_current_schema && schema_version != current_schema)
                {
                    return Err(CommandError::new(
                        "RESTORE_DATABASE_SCHEMA_MISMATCH",
                        "备份清单、数据库迁移记录与当前软件支持版本不一致。",
                    ));
                }
            }
        }
        let database_uuid: String =
            sqlx::query_scalar("SELECT database_uuid FROM app_meta WHERE singleton_id = 1")
                .fetch_one(&mut connection)
                .await
                .map_err(|error| {
                    CommandError::new(
                        "RESTORE_DATABASE_IDENTITY_INVALID",
                        format!("无法读取备份数据库身份：{error}"),
                    )
                })?;
        if database_uuid != expected_uuid || Uuid::parse_str(&database_uuid).is_err() {
            return Err(CommandError::new(
                "RESTORE_DATABASE_IDENTITY_MISMATCH",
                "备份数据库身份无效或与归档清单不一致。",
            ));
        }
        reject_unexpected_triggers(&mut connection, schema_version).await?;
        Ok(schema_version)
    }
    .await;
    let close_result = connection.close().await.map_err(|error| {
        CommandError::new(
            "RESTORE_DATABASE_CLOSE_FAILED",
            format!("无法安全关闭恢复候选数据库：{error}"),
        )
    });
    let schema_version = preflight_result?;
    close_result?;
    Ok(schema_version)
}

async fn reject_unexpected_triggers(
    connection: &mut SqliteConnection,
    schema_version: i64,
) -> CommandResult<()> {
    let mut names =
        sqlx::query("SELECT name FROM sqlite_master WHERE type = 'trigger' ORDER BY name")
            .fetch_all(&mut *connection)
            .await
            .map_err(CommandError::database)?
            .into_iter()
            .map(|row| {
                row.try_get::<String, _>("name")
                    .map_err(CommandError::database)
            })
            .collect::<CommandResult<Vec<_>>>()?;
    let normalize_trigger_sql = |value: &str| {
        value
            .trim()
            .trim_end_matches(';')
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let extract_trigger_sql = |source: &str, name: &str| -> Option<String> {
        let declaration = format!("CREATE TRIGGER {name}");
        let (_, tail) = source.split_once(&declaration)?;
        let (body, _) = tail.split_once("END;")?;
        Some(normalize_trigger_sql(&format!("{declaration}{body}END")))
    };
    let mut expected = Vec::new();
    if schema_version >= 8 {
        let fts_source = if schema_version >= 12 {
            include_str!("../../migrations/0012_dynamic_question_types.sql")
        } else {
            include_str!("../../migrations/0008_search_and_maintenance.sql")
        };
        for name in [
            "question_fts_after_delete",
            "question_fts_after_insert",
            "question_fts_after_search_update",
        ] {
            expected.push(name.to_owned());
            let sql: Option<String> =
                sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE type='trigger' AND name=?")
                    .bind(name)
                    .fetch_optional(&mut *connection)
                    .await
                    .map_err(CommandError::database)?;
            let trusted = extract_trigger_sql(fts_source, name);
            if trusted.is_none() || sql.as_deref().map(normalize_trigger_sql) != trusted {
                return Err(CommandError::new(
                    "RESTORE_DATABASE_TRIGGER_REJECTED",
                    "备份中的全文检索触发器定义与当前软件不一致，已拒绝恢复。",
                ));
            }
        }
    }
    if schema_version >= 26 {
        let source = include_str!("../../migrations/0026_optional_units.sql");
        for name in [
            "questions_unit_insert",
            "questions_unit_update",
            "units_chapter_update",
        ] {
            expected.push(name.to_owned());
            let sql: Option<String> =
                sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE type='trigger' AND name=?")
                    .bind(name)
                    .fetch_optional(&mut *connection)
                    .await
                    .map_err(CommandError::database)?;
            let trusted = extract_trigger_sql(source, name);
            if trusted.is_none() || sql.as_deref().map(normalize_trigger_sql) != trusted {
                return Err(CommandError::new(
                    "RESTORE_DATABASE_TRIGGER_REJECTED",
                    "备份中的单元分类约束与当前软件定义不一致，已拒绝恢复。",
                ));
            }
        }
    }
    names.sort();
    expected.sort();
    if names != expected {
        return Err(CommandError::new(
            "RESTORE_DATABASE_TRIGGER_REJECTED",
            "备份数据库包含当前软件未定义的触发器，已拒绝恢复。",
        ));
    }
    Ok(())
}

async fn managed_file_expectations(
    pool: &sqlx::SqlitePool,
) -> CommandResult<Vec<ManagedFileExpectation>> {
    let mut connection = pool.acquire().await.map_err(CommandError::database)?;
    managed_file_expectations_connection(&mut connection).await
}

async fn managed_file_expectations_connection(
    connection: &mut SqliteConnection,
) -> CommandResult<Vec<ManagedFileExpectation>> {
    let mut output = Vec::new();
    let resource_rows = sqlx::query(
        "SELECT storage_rel_path, sha256, byte_size FROM resources WHERE availability_status = 'ready'",
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(CommandError::database)?;
    for row in resource_rows {
        output.push(ManagedFileExpectation {
            relative_path: row
                .try_get("storage_rel_path")
                .map_err(CommandError::database)?,
            sha256: row.try_get("sha256").map_err(CommandError::database)?,
            byte_size: nonnegative_size(
                row.try_get("byte_size").map_err(CommandError::database)?,
                "资源",
            )?,
            label: "资源",
        });
    }
    let template_rows =
        sqlx::query("SELECT file_rel_path, file_sha256, file_byte_size FROM word_templates")
            .fetch_all(&mut *connection)
            .await
            .map_err(CommandError::database)?;
    for row in template_rows {
        output.push(ManagedFileExpectation {
            relative_path: row
                .try_get("file_rel_path")
                .map_err(CommandError::database)?,
            sha256: row.try_get("file_sha256").map_err(CommandError::database)?,
            byte_size: nonnegative_size(
                row.try_get("file_byte_size")
                    .map_err(CommandError::database)?,
                "Word 模板",
            )?,
            label: "Word 模板",
        });
    }
    Ok(output)
}

async fn validate_managed_files(
    resources_root: PathBuf,
    templates_root: PathBuf,
    expectations: Vec<ManagedFileExpectation>,
) -> CommandResult<()> {
    tokio::task::spawn_blocking(move || {
        for expectation in expectations {
            let root = if expectation.label == "资源" {
                &resources_root
            } else {
                &templates_root
            };
            validate_managed_file(root, &expectation)?;
        }
        Ok(())
    })
    .await
    .map_err(|error| {
        CommandError::new(
            "RESTORE_FILE_VERIFY_TASK_FAILED",
            format!("恢复资源校验任务未能正常完成：{error}"),
        )
    })?
}

fn validate_managed_file(root: &Path, expectation: &ManagedFileExpectation) -> CommandResult<()> {
    if expectation.sha256.len() != 32 {
        return Err(CommandError::new(
            "RESTORE_FILE_HASH_INVALID",
            format!("{}记录的 SHA-256 长度无效。", expectation.label),
        ));
    }
    let relative = Path::new(&expectation.relative_path);
    if expectation.relative_path.contains('\\')
        || relative.is_absolute()
        || relative.components().next().is_none()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(CommandError::new(
            "RESTORE_FILE_PATH_INVALID",
            format!("{}记录了不安全的相对路径。", expectation.label),
        ));
    }
    let root_metadata = fs::symlink_metadata(root).map_err(|error| {
        CommandError::new(
            "RESTORE_FILE_ROOT_INVALID",
            format!("无法检查{}目录：{error}", expectation.label),
        )
    })?;
    if is_symlink_or_reparse_point(&root_metadata) || !root_metadata.is_dir() {
        return Err(CommandError::new(
            "RESTORE_FILE_ROOT_INVALID",
            format!("{}目录不是安全的真实目录。", expectation.label),
        ));
    }
    let mut candidate = root.to_path_buf();
    for component in relative.components() {
        candidate.push(component.as_os_str());
        let metadata = fs::symlink_metadata(&candidate).map_err(|error| {
            CommandError::new(
                "RESTORE_FILE_MISSING",
                format!(
                    "{}文件“{}”缺失：{error}",
                    expectation.label, expectation.relative_path
                ),
            )
        })?;
        if is_symlink_or_reparse_point(&metadata) {
            return Err(CommandError::new(
                "RESTORE_FILE_SYMLINK_REJECTED",
                format!("{}文件路径包含符号链接或重解析点。", expectation.label),
            ));
        }
    }
    let metadata = fs::metadata(&candidate).map_err(|error| {
        CommandError::new(
            "RESTORE_FILE_MISSING",
            format!("无法检查{}文件：{error}", expectation.label),
        )
    })?;
    if !metadata.is_file() || metadata.len() != expectation.byte_size {
        return Err(CommandError::new(
            "RESTORE_FILE_SIZE_MISMATCH",
            format!("{}文件大小与数据库记录不一致。", expectation.label),
        ));
    }
    let mut reader = BufReader::new(File::open(&candidate).map_err(|error| {
        CommandError::new(
            "RESTORE_FILE_OPEN_FAILED",
            format!("无法打开{}文件：{error}", expectation.label),
        )
    })?);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 128 * 1024];
    loop {
        let count = reader.read(&mut buffer).map_err(|error| {
            CommandError::new(
                "RESTORE_FILE_READ_FAILED",
                format!("无法读取{}文件：{error}", expectation.label),
            )
        })?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    if hasher.finalize().as_slice() != expectation.sha256.as_slice() {
        return Err(CommandError::new(
            "RESTORE_FILE_HASH_MISMATCH",
            format!("{}文件内容与数据库 SHA-256 记录不一致。", expectation.label),
        ));
    }
    Ok(())
}

fn nonnegative_count(value: i64, label: &str) -> CommandResult<u64> {
    u64::try_from(value).map_err(|_| {
        CommandError::new(
            "RESTORE_SUMMARY_INVALID",
            format!("恢复候选中的{label}数量无效。"),
        )
    })
}

fn nonnegative_size(value: i64, label: &str) -> CommandResult<u64> {
    u64::try_from(value).map_err(|_| {
        CommandError::new(
            "RESTORE_FILE_SIZE_INVALID",
            format!("{label}文件大小记录无效。"),
        )
    })
}

async fn remove_sqlite_sidecars(database_path: &Path) -> CommandResult<()> {
    let file_name = database_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| CommandError::new("RESTORE_DATABASE_PATH_INVALID", "数据库文件名无效。"))?;
    for suffix in ["-wal", "-shm"] {
        let path = database_path.with_file_name(format!("{file_name}{suffix}"));
        remove_restore_work_file(
            &path,
            true,
            "RESTORE_DATABASE_SIDECAR_CLEANUP_FAILED",
            "无法清理暂存数据库工作文件",
        )
        .await?;
    }
    Ok(())
}

async fn remove_restore_work_file(
    path: &Path,
    allow_missing: bool,
    error_code: &'static str,
    error_context: &'static str,
) -> CommandResult<()> {
    let mut retry_index = 0usize;
    loop {
        match tokio::fs::remove_file(path).await {
            Ok(()) => return Ok(()),
            Err(error) if allow_missing && error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(());
            }
            Err(error)
                if retry_index < RESTORE_FILE_LOCK_RETRY_DELAYS_MS.len()
                    && (is_retryable_restore_file_lock(&error)
                        || (allow_missing && is_pending_sidecar_removal(path, &error))) =>
            {
                let delay_ms = RESTORE_FILE_LOCK_RETRY_DELAYS_MS[retry_index];
                retry_index += 1;
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            Err(error) => {
                let retry_note = if retry_index == 0 {
                    String::new()
                } else {
                    format!("，等待文件释放并重试 {retry_index} 次后仍未成功")
                };
                return Err(CommandError::new(
                    error_code,
                    format!("{error_context} {}{retry_note}：{error}", path.display()),
                ));
            }
        }
    }
}

// Windows can return access denied while the last owner completes a delete.
// A genuine denied ACL is still reported after bounded retries. A read-only
// file, directory or symlink is never modified to force deletion.
fn is_pending_sidecar_removal(path: &Path, error: &std::io::Error) -> bool {
    if !cfg!(windows) || error.raw_os_error() != Some(5) {
        return false;
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => meta.is_file() && !meta.permissions().readonly(),
        Err(e) => matches!(
            e.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
        ),
    }
}

#[cfg(windows)]
fn is_retryable_restore_file_lock(error: &std::io::Error) -> bool {
    // ERROR_SHARING_VIOLATION (32) and ERROR_LOCK_VIOLATION (33).
    matches!(error.raw_os_error(), Some(32 | 33))
}

#[cfg(not(windows))]
fn is_retryable_restore_file_lock(_error: &std::io::Error) -> bool {
    false
}

fn sync_file(path: &Path) -> CommandResult<()> {
    crate::infra::sync_file(path).map_err(|error| {
        CommandError::new(
            "RESTORE_FILE_SYNC_FAILED",
            format!("无法将恢复文件安全写入磁盘：{error}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_root(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "zhitiku-restore-candidate-{name}-{}",
            Uuid::now_v7().simple()
        ))
    }

    #[tokio::test]
    #[ignore = "launched by the isolated Windows crash-and-restart acceptance driver"]
    async fn verification_worker_restart() {
        let scratch = std::env::temp_dir();
        assert!(
            scratch
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("TKup-fix25-crash-")
        );
        let root = scratch.join("test-data");
        match std::env::var("TKUP_VERIFICATION_STAGE").unwrap().as_str() {
            "snapshot" => {
                let db = crate::api::open_database(&root, "test").await.unwrap();
                sqlx::query("INSERT INTO subjects(id,name,name_key,sort_order,created_at_ms,updated_at_ms) VALUES('00000000-0000-4000-8000-000000000001','snapshot sample','snapshot sample',0,1,1)").execute(db.pool()).await.unwrap();
                db.close().await;
                let verification = VerificationDirectory::new(&root).unwrap();
                copy_database(
                    &root.join("database/zhitiku.sqlite3"),
                    &verification.path().join("snapshot.sqlite3"),
                )
                .await
                .unwrap();
                std::fs::write(
                    scratch.join("snapshot-ready"),
                    verification.path().to_string_lossy().as_bytes(),
                )
                .unwrap();
                std::thread::park_timeout(std::time::Duration::from_secs(30));
                panic!("acceptance parent did not interrupt the worker");
            }
            "restart" => {
                let state = crate::startup::initialize_data_root(
                    root,
                    "test".into(),
                    &crate::startup::StartupProgress::default(),
                )
                .await;
                let db = state.database().await.unwrap();
                let subject: String = sqlx::query_scalar("SELECT name FROM subjects")
                    .fetch_one(db.pool())
                    .await
                    .unwrap();
                assert_eq!(subject, "snapshot sample");
                db.close().await;
            }
            _ => panic!("unexpected verification test stage"),
        }
    }

    #[test]
    fn expired_verification_snapshots_are_removed_only_after_the_writer_exits() {
        use std::time::{Duration, SystemTime};
        let root = tempfile::tempdir().unwrap();
        let active = VerificationDirectory::new(root.path()).unwrap();
        let path = active.path().to_owned();
        fs::write(path.join("snapshot.sqlite3"), b"isolated test data").unwrap();
        let old = SystemTime::now() - Duration::from_secs(30 * 86400);
        File::open(&path)
            .and_then(|file| file.set_modified(old))
            .or_else(|_| {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    std::fs::OpenOptions::new()
                        .write(true)
                        .custom_flags(0x02000000)
                        .open(&path)?
                        .set_modified(old)
                }
                #[cfg(not(windows))]
                {
                    Err(std::io::Error::other("cannot age fixture directory"))
                }
            })
            .unwrap();
        let owner = path.parent().unwrap();
        super::super::workflow::prune_verification_dirs(owner).unwrap();
        assert!(path.join("snapshot.sqlite3").is_file());
        let VerificationDirectory { lease, directory } = active;
        let kept = directory.keep();
        drop(lease);
        super::super::workflow::prune_verification_dirs(owner).unwrap();
        assert!(!kept.exists());
    }

    #[test]
    fn managed_relative_paths_reject_parent_and_windows_separators() {
        let expectation = |relative_path: &str| ManagedFileExpectation {
            relative_path: relative_path.to_owned(),
            sha256: vec![0; 32],
            byte_size: 0,
            label: "资源",
        };
        let missing_root = Path::new("Z:/definitely-missing-restore-root");
        assert!(validate_managed_file(missing_root, &expectation("../escape.png")).is_err());
        assert!(validate_managed_file(missing_root, &expectation("nested\\escape.png")).is_err());
        assert!(validate_managed_file(missing_root, &expectation("/absolute.png")).is_err());
    }

    #[tokio::test]
    async fn unit_constraint_definitions_are_required_and_cannot_be_replaced_by_name() {
        let root = test_root("unit-constraints");
        let database = crate::api::open_database(&root, "test").await.unwrap();
        let mut connection = database.pool().acquire().await.unwrap();
        reject_unexpected_triggers(&mut connection, Database::current_schema_version())
            .await
            .unwrap();
        sqlx::query("DROP TRIGGER questions_unit_insert")
            .execute(&mut *connection)
            .await
            .unwrap();
        let error = reject_unexpected_triggers(&mut connection, Database::current_schema_version())
            .await
            .unwrap_err();
        assert_eq!(error.code, "RESTORE_DATABASE_TRIGGER_REJECTED");
        sqlx::query(
            "CREATE TRIGGER questions_unit_insert BEFORE INSERT ON questions BEGIN SELECT 1; END",
        )
        .execute(&mut *connection)
        .await
        .unwrap();
        let error = reject_unexpected_triggers(&mut connection, Database::current_schema_version())
            .await
            .unwrap_err();
        assert_eq!(error.code, "RESTORE_DATABASE_TRIGGER_REJECTED");
        drop(connection);
        database.close().await;
        drop(database);
        crate::db::remove_test_root(&root).await;
    }

    #[tokio::test]
    async fn prepared_candidate_releases_sqlite_files_before_cleanup() {
        let root = test_root("sqlite-cleanup");
        let database = crate::api::open_database(&root, "test").await.unwrap();
        let database_uuid = database.database_uuid().await.unwrap();
        database.close().await;
        drop(database);

        let database_path = root.join("database").join("zhitiku.sqlite3");
        let extracted = ExtractedBackup {
            staging_dir: root.clone(),
            database_path: database_path.clone(),
            resources_dir: Some(root.join("resources")),
            templates_dir: Some(root.join("templates")),
            inspection: crate::backup::BackupInspection {
                manifest: crate::backup::BackupManifest {
                    format: crate::backup::BACKUP_FORMAT.to_owned(),
                    version: crate::backup::BACKUP_FORMAT_VERSION,
                    created_at_unix_ms: 0,
                    application_version: "test".to_owned(),
                    database_schema_version: u32::try_from(Database::current_schema_version())
                        .unwrap(),
                    database_uuid: database_uuid.clone(),
                    files: Vec::new(),
                },
                manifest_sha256_hex: String::new(),
                archive_sha256_hex: String::new(),
                archive_size_bytes: 0,
                payload_size_bytes: 0,
                payload_file_count: 0,
            },
        };

        let summary = prepare_restore_candidate(&extracted, "test").await.unwrap();
        assert_eq!(summary.database_uuid, database_uuid);
        assert!(database_path.is_file());
        assert!(!database_path.with_file_name("zhitiku.sqlite3-wal").exists());
        assert!(!database_path.with_file_name("zhitiku.sqlite3-shm").exists());
        crate::db::remove_test_root(&root).await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn old_schema_snapshot_cleanup_waits_for_the_last_handle() {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().to_owned();
        let held = OpenOptions::new()
            .create_new(true)
            .write(true)
            .share_mode(0)
            .open(path.join("zhitiku.sqlite3"))
            .unwrap();
        let (cleaned, ()) = tokio::join!(close_verification_snapshot(temp), async {
            tokio::time::sleep(Duration::from_millis(65)).await;
            drop(held);
        });
        cleaned.unwrap();
        assert!(!path.try_exists().unwrap());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn sidecar_cleanup_waits_for_an_open_handle_and_reports_real_permissions() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = test_root("held-sidecar");
        fs::create_dir(&root).unwrap();
        let path = root.join("stage.sqlite-wal");
        let held = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let (result, ()) = tokio::join!(
            remove_restore_work_file(&path, true, "TEST", "cleanup"),
            async {
                tokio::time::sleep(Duration::from_millis(45)).await;
                drop(held);
            }
        );
        result.unwrap();
        assert!(!path.exists());
        fs::write(&path, "readonly").unwrap();
        let denied = std::io::Error::from_raw_os_error(5);
        assert!(is_pending_sidecar_removal(&path, &denied));
        let original = fs::metadata(&path).unwrap().permissions();
        let mut protected = original.clone();
        protected.set_readonly(true);
        fs::set_permissions(&path, protected).unwrap();
        assert!(!is_pending_sidecar_removal(&path, &denied));
        fs::set_permissions(&path, original).unwrap();
        fs::remove_file(&path).unwrap();

        // Modern Windows can delete a read-only file. A non-empty directory
        // at the sidecar path reliably exercises a real, permanent failure.
        fs::create_dir(&path).unwrap();
        fs::write(path.join("keep"), "protected").unwrap();
        assert!(!is_pending_sidecar_removal(&path, &denied));
        let error = remove_restore_work_file(&path, true, "TEST", "cleanup")
            .await
            .unwrap_err();
        assert!(error.message.contains("stage.sqlite-wal"));
        assert_eq!(fs::read(path.join("keep")).unwrap(), b"protected");
        crate::db::remove_test_root(&root).await;
    }

    #[cfg(windows)]
    #[test]
    fn windows_sharing_violations_are_retryable() {
        assert!(is_retryable_restore_file_lock(
            &std::io::Error::from_raw_os_error(32)
        ));
        assert!(is_retryable_restore_file_lock(
            &std::io::Error::from_raw_os_error(33)
        ));
        assert!(!is_retryable_restore_file_lock(
            &std::io::Error::from_raw_os_error(5)
        ));
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn qa14_locked_identity_copy_does_not_authorize_rescue() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("database");
        fs::create_dir(&directory).unwrap();
        let path = directory.join("zhitiku.sqlite3");
        fs::write(&path, b"unreadable original").unwrap();
        let lock = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(sidecar_path(&path, "-wal"))
            .unwrap();
        let error = existing_database_uuid(root.path()).await.unwrap_err();
        assert_eq!(error.code, "DATA_LOCATION_INSPECTION_FAILED", "{error:?}");
        drop(lock);
        let damaged = existing_database_uuid(root.path()).await.unwrap_err();
        assert_eq!(damaged.code, "DATABASE_ERROR", "{damaged:?}");
        assert!(!sidecar_path(&path, "-shm").exists());
    }

    #[tokio::test]
    async fn pending_move_inspect_with_wal_and_readonly_source_causes_zero_sidecar_pollution() {
        let root = test_root("readonly-wal-zero-pollution");
        let database = crate::api::open_database(&root, "test").await.unwrap();
        let expected_uuid = database.database_uuid().await.unwrap();
        database.close().await;
        drop(database);

        let db_dir = root.join("database");
        let db_path = db_dir.join("zhitiku.sqlite3");
        let wal_path = sidecar_path(&db_path, "-wal");
        let shm_path = sidecar_path(&db_path, "-shm");

        // 打开独立 WAL 连接写入一条题目且故意禁用自动 checkpoint，构造真实残留 -wal 现场。
        {
            let opts = SqliteConnectOptions::new()
                .filename(&db_path)
                .create_if_missing(false);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("PRAGMA wal_autocheckpoint = 0")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("INSERT INTO subjects(id,name,name_key,sort_order,created_at_ms,updated_at_ms) VALUES('00000000-0000-4000-8000-000000000011','数学','数学',0,1,1)")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("INSERT INTO chapters(id,subject_id,name,name_key,sort_order,created_at_ms,updated_at_ms) VALUES('00000000-0000-4000-8000-000000000012','00000000-0000-4000-8000-000000000011','第一章','第一章',0,1,1)")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("INSERT INTO questions(id,question_type,subject_id,chapter_id,stem_json,answer_json,explanation_json,stem_plain,answer_plain,exact_fingerprint,content_version,created_at_ms,updated_at_ms) VALUES('00000000-0000-4000-8000-000000000013','short_answer','00000000-0000-4000-8000-000000000011','00000000-0000-4000-8000-000000000012','{}','{}','{}','WAL题干','WAL答案',zeroblob(32),1,1,1)")
                .execute(&mut conn)
                .await
                .unwrap();
            // 拷贝未关闭前的 db 与 -wal 到独立测试目录，模拟异常断电遗留 -wal 且无 -shm 的只读现场
            let wal_bytes_live = fs::read(&wal_path).unwrap();
            assert!(!wal_bytes_live.is_empty(), "应已生成非空 -wal 文件");
            let snapshot_root = test_root("readonly-wal-copy");
            fs::create_dir_all(snapshot_root.join("database")).unwrap();
            fs::create_dir_all(snapshot_root.join("resources")).unwrap();
            fs::create_dir_all(snapshot_root.join("templates")).unwrap();
            let snap_db = snapshot_root.join("database/zhitiku.sqlite3");
            let snap_wal = sidecar_path(&snap_db, "-wal");
            let snap_shm = sidecar_path(&snap_db, "-shm");
            fs::copy(&db_path, &snap_db).unwrap();
            fs::write(&snap_wal, &wal_bytes_live).unwrap();
            conn.close().await.unwrap();

            // 将源 db 与 -wal 全部设为只读，验证离线核验绝不触发写入或生成 -shm
            let db_before = fs::read(&snap_db).unwrap();
            let wal_before = fs::read(&snap_wal).unwrap();
            for p in [&snap_db, &snap_wal] {
                let mut perms = fs::metadata(p).unwrap().permissions();
                perms.set_readonly(true);
                fs::set_permissions(p, perms).unwrap();
            }

            let summary = inspect_pending_move_candidate(
                &snapshot_root,
                &expected_uuid,
                Some(Database::current_schema_version()),
            )
            .await
            .expect("只读含 -wal 候选库应在隔离临时目录安全核验通过");
            assert_eq!(summary.database_uuid, expected_uuid);
            assert_eq!(
                summary.question_count, 1,
                "隔离核验必须包含 -wal 中的已提交记录"
            );
            assert!(!snap_shm.exists(), "离线核验绝不能在源目录生成 -shm 文件");
            assert_eq!(fs::read(&snap_db).unwrap(), db_before);
            assert_eq!(fs::read(&snap_wal).unwrap(), wal_before);

            for p in [&snap_db, &snap_wal] {
                let mut perms = fs::metadata(p).unwrap().permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                fs::set_permissions(p, perms).unwrap();
            }
            crate::db::remove_test_root(&snapshot_root).await;
        }
        let _ = shm_path;
        crate::db::remove_test_root(&root).await;
    }

    #[test]
    fn prune_stale_move_verify_dirs_removes_expired_unlocked_and_keeps_active() {
        use std::time::SystemTime;

        let scratch = tempfile::tempdir().unwrap();
        let age_dir = |path: &Path| {
            let old = SystemTime::now() - Duration::from_secs(48 * 60 * 60);
            File::open(path)
                .and_then(|file| file.set_modified(old))
                .or_else(|_| {
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::OpenOptionsExt;
                        OpenOptions::new()
                            .write(true)
                            .custom_flags(0x02000000)
                            .open(path)?
                            .set_modified(old)
                    }
                    #[cfg(not(windows))]
                    {
                        Err(std::io::Error::other("cannot age fixture directory"))
                    }
                })
                .unwrap();
        };

        let expired_unlocked = scratch.path().join("zhitiku-move-verify-0123456789abcdef");
        fs::create_dir(&expired_unlocked).unwrap();
        fs::write(expired_unlocked.join("active.lock"), b"").unwrap();
        fs::write(expired_unlocked.join("temp.bin"), b"stale").unwrap();
        age_dir(&expired_unlocked);

        let expired_locked = scratch.path().join("zhitiku-move-verify-fedcba9876543210");
        fs::create_dir(&expired_locked).unwrap();
        let active_lock = File::create_new(expired_locked.join("active.lock")).unwrap();
        active_lock.try_lock().unwrap();
        age_dir(&expired_locked);

        let fresh_unlocked = scratch.path().join("zhitiku-move-verify-aaaa1111bbbb2222");
        fs::create_dir(&fresh_unlocked).unwrap();

        let unrelated = scratch.path().join("other-temp-dir");
        fs::create_dir(&unrelated).unwrap();
        age_dir(&unrelated);

        prune_stale_move_verify_dirs_in(scratch.path(), Duration::from_secs(24 * 60 * 60));

        assert!(
            !expired_unlocked.exists(),
            "过期且无锁的核验残留目录应被清理"
        );
        assert!(expired_locked.exists(), "持锁中的核验目录不得被清理");
        assert!(fresh_unlocked.exists(), "未过期的核验目录不得被清理");
        assert!(unrelated.exists(), "非核验前缀目录不得被触碰");

        drop(active_lock);
        prune_stale_move_verify_dirs_in(scratch.path(), Duration::from_secs(24 * 60 * 60));
        assert!(!expired_locked.exists(), "释放锁后的过期核验目录应被清理");
    }

    #[tokio::test]
    async fn isolated_wal_snapshot_rejects_malicious_trigger_before_vacuum_and_offline_verifiers_do_not_write_source()
     {
        // 1. 构造通过未 checkpoint 的 -wal 植入恶意触发器的候选库，验证在 VACUUM INTO 之前就被拦截
        let root = test_root("wal-malicious-trigger");
        let database = crate::api::open_database(&root, "test").await.unwrap();
        let expected_uuid = database.database_uuid().await.unwrap();
        database.close().await;
        drop(database);

        let db_path = root.join("database/zhitiku.sqlite3");
        let wal_path = sidecar_path(&db_path, "-wal");
        {
            let opts = SqliteConnectOptions::new()
                .filename(&db_path)
                .create_if_missing(false);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("PRAGMA wal_autocheckpoint = 0")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query(
                "CREATE TRIGGER evil_wal_trigger AFTER INSERT ON subjects BEGIN SELECT 1; END",
            )
            .execute(&mut conn)
            .await
            .unwrap();
            let wal_bytes = fs::read(&wal_path).unwrap();
            assert!(!wal_bytes.is_empty());

            let evil_root = test_root("wal-malicious-copy");
            fs::create_dir_all(evil_root.join("database")).unwrap();
            fs::create_dir_all(evil_root.join("resources")).unwrap();
            fs::create_dir_all(evil_root.join("templates")).unwrap();
            let evil_db = evil_root.join("database/zhitiku.sqlite3");
            let evil_wal = sidecar_path(&evil_db, "-wal");
            let evil_shm = sidecar_path(&evil_db, "-shm");
            fs::copy(&db_path, &evil_db).unwrap();
            fs::write(&evil_wal, &wal_bytes).unwrap();
            conn.close().await.unwrap();

            let err = inspect_pending_move_candidate(
                &evil_root,
                &expected_uuid,
                Some(Database::current_schema_version()),
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, "RESTORE_DATABASE_TRIGGER_REJECTED");
            assert!(!evil_shm.exists(), "隔离核验拒收后绝不能在源目录留下 -shm");

            let err2 = inspect_installed_at_schema(
                &evil_root,
                &expected_uuid,
                Database::current_schema_version(),
            )
            .await
            .unwrap_err();
            assert_eq!(err2.code, "RESTORE_DATABASE_TRIGGER_REJECTED");
            assert!(!evil_shm.exists());

            let copied_dest = evil_root.join("out.sqlite3");
            let err3 = copy_database(&evil_db, &copied_dest).await.unwrap_err();
            assert_eq!(err3.code, "RESTORE_DATABASE_TRIGGER_REJECTED");
            assert!(!copied_dest.exists());
            assert!(!evil_shm.exists());

            crate::db::remove_test_root(&evil_root).await;
        }
        crate::db::remove_test_root(&root).await;

        // 2. 构造合法含 -wal 的只读候选库，验证 inspect_installed_at_schema 与 copy_database 零源目录写入
        let clean_root = test_root("wal-clean-readonly-src");
        let db = crate::api::open_database(&clean_root, "test")
            .await
            .unwrap();
        let clean_uuid = db.database_uuid().await.unwrap();
        db.close().await;
        drop(db);

        let clean_db = clean_root.join("database/zhitiku.sqlite3");
        let clean_wal = sidecar_path(&clean_db, "-wal");
        {
            let opts = SqliteConnectOptions::new()
                .filename(&clean_db)
                .create_if_missing(false);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("PRAGMA wal_autocheckpoint = 0")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO subjects(id,name,name_key,sort_order,created_at_ms,updated_at_ms) \
                 VALUES('00000000-0000-4000-8000-000000000021','物理','物理',0,1,1)",
            )
            .execute(&mut conn)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO chapters(id,subject_id,name,name_key,sort_order,created_at_ms,updated_at_ms) \
                 VALUES('00000000-0000-4000-8000-000000000022','00000000-0000-4000-8000-000000000021','力学','力学',0,1,1)",
            )
            .execute(&mut conn)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO questions(id,question_type,subject_id,chapter_id,stem_json,answer_json,explanation_json,stem_plain,answer_plain,exact_fingerprint,content_version,created_at_ms,updated_at_ms) \
                 VALUES('00000000-0000-4000-8000-000000000023','short_answer','00000000-0000-4000-8000-000000000021','00000000-0000-4000-8000-000000000022','{}','{}','{}','题干','答案',zeroblob(32),1,1,1)",
            )
            .execute(&mut conn)
            .await
            .unwrap();
            let wal_bytes = fs::read(&clean_wal).unwrap();
            assert!(!wal_bytes.is_empty());

            let ro_root = test_root("wal-clean-readonly-copy");
            fs::create_dir_all(ro_root.join("database")).unwrap();
            fs::create_dir_all(ro_root.join("resources")).unwrap();
            fs::create_dir_all(ro_root.join("templates")).unwrap();
            let ro_db = ro_root.join("database/zhitiku.sqlite3");
            let ro_wal = sidecar_path(&ro_db, "-wal");
            let ro_shm = sidecar_path(&ro_db, "-shm");
            fs::copy(&clean_db, &ro_db).unwrap();
            fs::write(&ro_wal, &wal_bytes).unwrap();
            conn.close().await.unwrap();

            let db_before = fs::read(&ro_db).unwrap();
            let wal_before = fs::read(&ro_wal).unwrap();
            for p in [&ro_db, &ro_wal] {
                let mut perms = fs::metadata(p).unwrap().permissions();
                perms.set_readonly(true);
                fs::set_permissions(p, perms).unwrap();
            }

            let summary = inspect_installed_at_schema(
                &ro_root,
                &clean_uuid,
                Database::current_schema_version(),
            )
            .await
            .expect("inspect_installed_at_schema 必须在只读含 -wal 现场隔离通过");
            assert_eq!(summary.question_count, 1);
            assert!(!ro_shm.exists(), "不得向原目录生成 -shm");
            assert_eq!(fs::read(&ro_db).unwrap(), db_before);
            assert_eq!(fs::read(&ro_wal).unwrap(), wal_before);

            let copy_dest_dir = tempfile::tempdir().unwrap();
            let copy_dest = copy_dest_dir.path().join("copied.sqlite3");
            copy_database(&ro_db, &copy_dest)
                .await
                .expect("copy_database 必须在只读含 -wal 现场隔离拷贝成功");
            assert!(!ro_shm.exists(), "copy_database 不得向原目录生成 -shm");
            assert_eq!(fs::read(&ro_db).unwrap(), db_before);
            assert_eq!(fs::read(&ro_wal).unwrap(), wal_before);
            assert!(copy_dest.is_file());

            for p in [&ro_db, &ro_wal] {
                let mut perms = fs::metadata(p).unwrap().permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                fs::set_permissions(p, perms).unwrap();
            }
            copy_dest_dir.close().unwrap();
            crate::db::remove_test_root(&ro_root).await;
        }
        crate::db::remove_test_root(&clean_root).await;
    }

    #[tokio::test]
    async fn archived_tables_match_allows_bootstrap_app_settings_timestamps_only_when_crossing_0007()
     {
        use std::borrow::Cow;

        let all_migrations = sqlx::migrate!("./migrations");
        let pre_0007_migrations = all_migrations
            .iter()
            .filter(|m| m.version <= 6)
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(pre_0007_migrations.len(), 6);
        let schema6_migrator = sqlx::migrate::Migrator {
            migrations: Cow::Owned(pre_0007_migrations),
            ignore_missing: false,
            locking: true,
            no_tx: false,
        };

        // 1. 构造真实 schema 6 升级前数据库，并跨过迁移 0007 升级到当前 schema
        let root = test_root("cross-0007-app-settings-ts");
        fs::create_dir_all(root.join("database")).unwrap();
        fs::create_dir_all(root.join("backup")).unwrap();
        let pre_schema6_db = root.join("backup/zhitiku-pre-migration-schema6.sqlite3");
        let uuid = Uuid::now_v7().to_string();
        {
            let opts = SqliteConnectOptions::new()
                .filename(&pre_schema6_db)
                .create_if_missing(true);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query(&format!("PRAGMA application_id = {APPLICATION_ID}"))
                .execute(&mut conn)
                .await
                .unwrap();
            schema6_migrator.run(&mut conn).await.unwrap();
            sqlx::query(
                "INSERT INTO app_meta(singleton_id, database_uuid, created_by_app_version, created_at_ms) \
                 VALUES(1, ?, '0.1.0', 1700000000000)",
            )
            .bind(&uuid)
            .execute(&mut conn)
            .await
            .unwrap();
            conn.close().await.unwrap();
        }

        let target_db = root.join("database/zhitiku.sqlite3");
        fs::copy(&pre_schema6_db, &target_db).unwrap();
        let upgraded = crate::api::open_database(&root, "0.1.108").await.unwrap();
        assert_eq!(
            upgraded.schema_version().await.unwrap(),
            Database::current_schema_version()
        );
        upgraded.close().await;
        drop(upgraded);

        // 模拟实际就地升级与试升级跨越整秒边界，导致迁移 0007 写入的 app_settings 初始时间戳不同
        {
            let opts = SqliteConnectOptions::new()
                .filename(&target_db)
                .create_if_missing(false);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("UPDATE app_settings SET created_at_ms = 1700000001000, updated_at_ms = 1700000001000")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .execute(&mut conn)
                .await
                .unwrap();
            conn.close().await.unwrap();
        }
        assert!(
            verify_upgraded_target_matches_pre_migration(&root, &pre_schema6_db, &uuid, Some(6))
                .await
                .unwrap(),
            "跨迁移 0007 升级且 app_settings 仅初始时间戳不同（且 created_at_ms == updated_at_ms >= 0）应校验通过"
        );

        // 2. 跨迁移 0007 但 app_settings.updated_at_ms != created_at_ms 必须拒收
        {
            let opts = SqliteConnectOptions::new()
                .filename(&target_db)
                .create_if_missing(false);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("UPDATE app_settings SET updated_at_ms = created_at_ms + 1")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .execute(&mut conn)
                .await
                .unwrap();
            conn.close().await.unwrap();
        }
        assert!(
            !verify_upgraded_target_matches_pre_migration(&root, &pre_schema6_db, &uuid, Some(6))
                .await
                .unwrap(),
            "跨迁移 0007 时 app_settings.updated_at_ms != created_at_ms 必须拒收"
        );

        // 3. 未跨迁移 0007 时，修改 app_settings.updated_at_ms（或同时修改双时间戳）依然必须被拒收
        let current_root = test_root("no-cross-0007-app-settings-ts");
        // 离线快照必须在 WAL 落盘、辅助文件释放后取得。
        let current =
            crate::api::AppState::initialize(current_root.clone(), "0.1.108".into()).await;
        current.take_offline_for_test().await;
        let live_path = current_root.join("database/zhitiku.sqlite3");
        let snapshot_path = current_root.join("snapshot.sqlite3");
        copy_database(&live_path, &snapshot_path).await.unwrap();
        {
            let opts = SqliteConnectOptions::new()
                .filename(&live_path)
                .create_if_missing(false);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("UPDATE app_settings SET updated_at_ms = updated_at_ms + 5000")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .execute(&mut conn)
                .await
                .unwrap();
            conn.close().await.unwrap();
        }
        {
            let mut conn =
                SqliteConnection::connect_with(&offline_read_options(&live_path).unwrap())
                    .await
                    .unwrap();
            let matched = archived_tables_match(&mut conn, &snapshot_path, None, false)
                .await
                .unwrap();
            conn.close().await.unwrap();
            assert!(
                !matched,
                "未跨 0007 修改 app_settings.updated_at_ms 必须拒收"
            );
        }
        {
            let opts = SqliteConnectOptions::new()
                .filename(&live_path)
                .create_if_missing(false);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("UPDATE app_settings SET created_at_ms = 1700000009000, updated_at_ms = 1700000009000")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .execute(&mut conn)
                .await
                .unwrap();
            conn.close().await.unwrap();
        }
        {
            let mut conn =
                SqliteConnection::connect_with(&offline_read_options(&live_path).unwrap())
                    .await
                    .unwrap();
            let matched = archived_tables_match(&mut conn, &snapshot_path, None, false)
                .await
                .unwrap();
            conn.close().await.unwrap();
            assert!(
                !matched,
                "未跨 0007 即使 created_at_ms == updated_at_ms 被篡改也必须拒收"
            );
        }

        crate::db::remove_test_root(&current_root).await;
        crate::db::remove_test_root(&root).await;
    }

    #[tokio::test]
    async fn archived_tables_match_accepts_crlf_lf_migration_checksum_and_rejects_tampered_or_unknown()
     {
        use sha2::{Digest, Sha384};

        let root = test_root("migration-checksum-crlf-match");
        let db = crate::api::open_database(&root, "0.1.111-test")
            .await
            .unwrap();
        db.close().await;
        drop(db);

        let live_path = root.join("database/zhitiku.sqlite3");
        let snapshot_path = root.join("snapshot.sqlite3");
        copy_database(&live_path, &snapshot_path).await.unwrap();

        let sql_33 = crate::db::migration_sql_for_version(33).expect("migration 33 sql must exist");
        let crlf_sql_33 = sql_33.replace("\r\n", "\n").replace('\n', "\r\n");
        let crlf_digest_33 = Sha384::digest(crlf_sql_33.as_bytes());
        let lf_digest_33 = Sha384::digest(sql_33.replace("\r\n", "\n").as_bytes());
        assert_ne!(crlf_digest_33, lf_digest_33);

        // 1. 一侧为 CRLF 合法摘要、另一侧为 LF 合法摘要时应返回 Ok(true)
        {
            let opts = SqliteConnectOptions::new()
                .filename(&live_path)
                .create_if_missing(false);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("UPDATE _sqlx_migrations SET checksum = ? WHERE version = 33")
                .bind(crlf_digest_33.as_slice())
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .execute(&mut conn)
                .await
                .unwrap();
            conn.close().await.unwrap();
        }
        {
            let mut conn =
                SqliteConnection::connect_with(&offline_read_options(&live_path).unwrap())
                    .await
                    .unwrap();
            let matched = archived_tables_match(&mut conn, &snapshot_path, None, false)
                .await
                .unwrap();
            conn.close().await.unwrap();
            assert!(
                matched,
                "同一迁移版本一侧 CRLF 摘要、另一侧 LF 摘要必须兼容通过"
            );
        }

        // 2. 将摘要篡改为非法字节（或内容改动后的摘要）时必须严格返回 Ok(false)
        let tampered_digest_33 =
            Sha384::digest(format!("{} ", sql_33.replace("\r\n", "\n")).as_bytes());
        {
            let opts = SqliteConnectOptions::new()
                .filename(&live_path)
                .create_if_missing(false);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("UPDATE _sqlx_migrations SET checksum = ? WHERE version = 33")
                .bind(tampered_digest_33.as_slice())
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .execute(&mut conn)
                .await
                .unwrap();
            conn.close().await.unwrap();
        }
        {
            let mut conn =
                SqliteConnection::connect_with(&offline_read_options(&live_path).unwrap())
                    .await
                    .unwrap();
            let matched = archived_tables_match(&mut conn, &snapshot_path, None, false)
                .await
                .unwrap();
            conn.close().await.unwrap();
            assert!(
                !matched,
                "被篡改的 _sqlx_migrations 摘要必须严格拒绝并返回 Ok(false)"
            );
        }

        // 3. 未识别版本号且两侧摘要不同时也必须严格返回 Ok(false)
        {
            let opts = SqliteConnectOptions::new()
                .filename(&live_path)
                .create_if_missing(false);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("UPDATE _sqlx_migrations SET checksum = ? WHERE version = 33")
                .bind(lf_digest_33.as_slice())
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO _sqlx_migrations (version, description, installed_on, success, checksum, execution_time) \
                 VALUES (9999, 'unknown', CURRENT_TIMESTAMP, 1, ?, 1)",
            )
            .bind(&[0xaa_u8; 48][..])
            .execute(&mut conn)
            .await
            .unwrap();
            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .execute(&mut conn)
                .await
                .unwrap();
            conn.close().await.unwrap();
        }
        {
            let opts = SqliteConnectOptions::new()
                .filename(&snapshot_path)
                .create_if_missing(false);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query(
                "INSERT INTO _sqlx_migrations (version, description, installed_on, success, checksum, execution_time) \
                 VALUES (9999, 'unknown', CURRENT_TIMESTAMP, 1, ?, 1)",
            )
            .bind(&[0xbb_u8; 48][..])
            .execute(&mut conn)
            .await
            .unwrap();
            conn.close().await.unwrap();
        }
        {
            let mut conn =
                SqliteConnection::connect_with(&offline_read_options(&live_path).unwrap())
                    .await
                    .unwrap();
            let matched = archived_tables_match(&mut conn, &snapshot_path, None, false)
                .await
                .unwrap();
            conn.close().await.unwrap();
            assert!(
                !matched,
                "未识别迁移版本号摘要不一致时必须严格返回 Ok(false)"
            );
        }

        crate::db::remove_test_root(&root).await;
    }
}
