use std::{
    fs,
    ops::Deref,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use sqlx::Row;
use tokio::sync::{Mutex, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

use crate::db::{Database, DatabaseError, DatabaseResult, PostMigrationFuture, PostMigrationHook};
use crate::startup::StartupProgress;

use super::models::{CommandError, CommandResult, RecoveryCapabilitiesApi};

/// 根据降级锁态与原始数据库错误信息，归类出结构化错误码与面向用户的白话摘要。
pub(crate) fn classify_database_error(
    location_locked: bool,
    initialization_error: Option<&str>,
) -> (&'static str, &'static str) {
    if location_locked {
        return (
            "LOCATION_UNCONFIRMED",
            "题库数据目录配置无法确认，原数据已保护且未新建空库。请先检查软件更新或查看诊断日志。",
        );
    }

    let raw = initialization_error.unwrap_or_default();
    let lower = raw.to_ascii_lowercase();

    if raw.contains("恢复维护") || lower.contains("restore") {
        (
            "RESTORE_PENDING",
            "上次数据恢复维护尚未完成，原题库保持关闭保护。建议重新加载或检查软件更新。",
        )
    } else if lower.contains("migration")
        || raw.contains("迁移")
        || lower.contains("_sqlx_migrations")
    {
        (
            "MIGRATION_FAILED",
            "本地题库版本升级校验未通过，原有题库文件完好未受损。建议先检查软件更新以获取修复版本。",
        )
    } else if lower.contains("locked")
        || lower.contains("busy")
        || raw.contains("占用")
        || lower.contains("being used by another process")
    {
        (
            "DATABASE_LOCKED",
            "本地题库文件正被其他程序占用，请关闭可能占用文件的程序后点击重新加载。",
        )
    } else {
        (
            "DATABASE_UNAVAILABLE",
            "本地题库暂时无法打开，软件已暂停所有写入操作以保护原有数据。您可以先检查更新、重新加载或从备份恢复。",
        )
    }
}

/// 应用层数据库迁移后处理钩子：完成文档录入草稿受管图片引用回填与待升级题目指纹重建。
#[derive(Clone, Copy, Debug, Default)]
struct AppPostMigrationHook;

impl PostMigrationHook for AppPostMigrationHook {
    fn run<'a>(
        &'a self,
        connection: &'a mut sqlx::SqliteConnection,
        progress: &'a StartupProgress,
    ) -> PostMigrationFuture<'a> {
        Box::pin(async move {
            super::drafts::backfill_document_draft_resource_refs(connection)
                .await
                .map_err(|error| DatabaseError::IntegrityCheck(error.message))?;
            super::content_identity::rebuild_pending_with_progress(
                connection,
                None,
                |done, total| progress.rebuilding(done, total),
            )
            .await
            .map_err(|error| DatabaseError::IntegrityCheck(error.message))?;
            Ok(())
        })
    }
}

/// 使用完整应用级迁移后处理钩子打开本地题库。
pub(crate) async fn open_database(
    data_root: impl Into<PathBuf>,
    app_version: &str,
) -> DatabaseResult<Database> {
    Database::open_with_hook(data_root, app_version, &AppPostMigrationHook).await
}

/// 使用完整应用级迁移后处理钩子与启动进度上报打开本地题库。
pub(crate) async fn open_database_with_progress(
    data_root: impl Into<PathBuf>,
    app_version: &str,
    progress: &StartupProgress,
) -> DatabaseResult<Database> {
    Database::open_with_progress_and_hook(data_root, app_version, progress, &AppPostMigrationHook)
        .await
}

#[derive(Clone)]
pub struct AppState {
    database: Arc<RwLock<Option<Database>>>,
    maintenance: Arc<RwLock<()>>,
    template_lock: Arc<RwLock<()>>,
    scheduled_maintenance: Arc<Mutex<Option<OwnedRwLockWriteGuard<()>>>>,
    initialization_error: Arc<RwLock<Option<String>>>,
    retry_guard: Arc<Mutex<()>>,
    data_root: PathBuf,
    app_version: String,
    location_locked: Arc<AtomicBool>,
    configured_app_local_root: Option<PathBuf>,
}

/// Shared access to the current database for the lifetime of a command.
///
/// Keeping the owned read guard beside the cloned database prevents an
/// exclusive maintenance operation from starting until this lease is dropped.
pub struct DatabaseLease {
    database: Database,
    _maintenance_guard: OwnedRwLockReadGuard<()>,
}

impl Deref for DatabaseLease {
    type Target = Database;

    fn deref(&self) -> &Self::Target {
        &self.database
    }
}

/// 受管 Word 模板读/预览操作专用租约：允许多个模板读/预览并发执行，
/// 同时与模板写入、配置或删除互斥，并持有共享维护读租约以防维护切换。
pub struct TemplateReadDatabaseLease {
    database: Database,
    _maintenance_guard: OwnedRwLockReadGuard<()>,
    _template_read_guard: OwnedRwLockReadGuard<()>,
}

impl Deref for TemplateReadDatabaseLease {
    type Target = Database;

    fn deref(&self) -> &Self::Target {
        &self.database
    }
}

/// 受管 Word 模板写操作专用租约：串行所有模板目录与托管文件变更，并与模板读/预览互斥，
/// 同时持有共享维护读租约以与备份、恢复和数据目录迁移互斥，但不阻塞普通题库读写。
pub struct TemplateWriteDatabaseLease {
    database: Database,
    _maintenance_guard: OwnedRwLockReadGuard<()>,
    _template_write_guard: OwnedRwLockWriteGuard<()>,
}

impl Deref for TemplateWriteDatabaseLease {
    type Target = Database;

    fn deref(&self) -> &Self::Target {
        &self.database
    }
}

/// Exclusive access to the current database and all managed data files.
pub struct ExclusiveDatabaseLease {
    database: Database,
    _maintenance_guard: Option<OwnedRwLockWriteGuard<()>>,
}

impl Deref for ExclusiveDatabaseLease {
    type Target = Database;

    fn deref(&self) -> &Self::Target {
        &self.database
    }
}

/// Shared maintenance lease for commands that may read managed files without
/// querying SQLite, such as exporting from a managed Word template.
pub struct MaintenanceReadLease {
    _maintenance_guard: OwnedRwLockReadGuard<()>,
}

/// Exclusive maintenance access that does not require a healthy database.
/// This is used to serialize cancellation with restore scheduling.
pub struct ExclusiveMaintenanceLease {
    _maintenance_guard: OwnedRwLockWriteGuard<()>,
}

/// Exclusive restore access, optionally carrying the healthy database. A
/// missing database enables the explicit rescue path while still freezing all
/// managed files until restart.
pub struct RestoreMaintenanceLease {
    database: Option<Database>,
    closed_uuid: Option<String>,
    maintenance_guard: Option<OwnedRwLockWriteGuard<()>>,
}

impl RestoreMaintenanceLease {
    pub fn database(&self) -> Option<&Database> {
        self.database.as_ref()
    }
}

impl AppState {
    pub fn unavailable(data_root: PathBuf, app_version: String, message: String) -> Self {
        Self {
            database: Arc::new(RwLock::new(None)),
            maintenance: Arc::new(RwLock::new(())),
            template_lock: Arc::new(RwLock::new(())),
            scheduled_maintenance: Arc::new(Mutex::new(None)),
            initialization_error: Arc::new(RwLock::new(Some(message))),
            retry_guard: Arc::new(Mutex::new(())),
            data_root,
            app_version,
            location_locked: Arc::new(AtomicBool::new(false)),
            configured_app_local_root: None,
        }
    }

    /// 当启动阶段无法确认数据目录配置或启动任务异常中断时构造受控降级状态：
    /// 允许主界面加载与在线更新检查，但严禁自动建库、重试开库或触碰未确认的数据目录。
    pub fn location_locked(data_root: PathBuf, app_version: String, message: String) -> Self {
        Self {
            database: Arc::new(RwLock::new(None)),
            maintenance: Arc::new(RwLock::new(())),
            template_lock: Arc::new(RwLock::new(())),
            scheduled_maintenance: Arc::new(Mutex::new(None)),
            initialization_error: Arc::new(RwLock::new(Some(message))),
            retry_guard: Arc::new(Mutex::new(())),
            data_root,
            app_version,
            location_locked: Arc::new(AtomicBool::new(true)),
            configured_app_local_root: None,
        }
    }

    pub fn is_location_locked(&self) -> bool {
        self.location_locked.load(Ordering::Acquire)
    }

    pub(crate) fn with_configured_location(mut self, app_local_root: PathBuf) -> Self {
        self.configured_app_local_root = Some(app_local_root);
        self
    }

    pub fn recovery_capabilities(&self) -> RecoveryCapabilitiesApi {
        let allowed = !self.is_location_locked();
        RecoveryCapabilitiesApi {
            can_retry: allowed,
            can_open_data_dir: allowed,
            can_rescue_restore: allowed,
        }
    }

    /// 校验当前题库数据目录已确认；处于 `location_locked` 受控降级态时拒绝所有目录及恢复命令。
    pub fn ensure_location_confirmed(&self) -> CommandResult<()> {
        if self.is_location_locked() {
            return Err(CommandError::new(
                "LOCATION_UNCONFIRMED",
                "题库数据目录配置尚未确认，已禁止访问数据目录或执行恢复操作。请先检查软件更新或按日志修复目录配置后重启软件。",
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    pub async fn initialize(data_root: PathBuf, app_version: String) -> Self {
        Self::initialize_with_progress(data_root, app_version, &StartupProgress::default()).await
    }

    pub async fn initialize_with_progress(
        data_root: PathBuf,
        app_version: String,
        progress: &StartupProgress,
    ) -> Self {
        let database = open_database_with_progress(data_root.clone(), &app_version, progress).await;
        match database {
            Ok(database) => Self {
                database: Arc::new(RwLock::new(Some(database))),
                maintenance: Arc::new(RwLock::new(())),
                template_lock: Arc::new(RwLock::new(())),
                scheduled_maintenance: Arc::new(Mutex::new(None)),
                initialization_error: Arc::new(RwLock::new(None)),
                retry_guard: Arc::new(Mutex::new(())),
                data_root,
                app_version,
                location_locked: Arc::new(AtomicBool::new(false)),
                configured_app_local_root: None,
            },
            Err(error) => Self {
                database: Arc::new(RwLock::new(None)),
                maintenance: Arc::new(RwLock::new(())),
                template_lock: Arc::new(RwLock::new(())),
                scheduled_maintenance: Arc::new(Mutex::new(None)),
                initialization_error: Arc::new(RwLock::new(Some(error.to_string()))),
                retry_guard: Arc::new(Mutex::new(())),
                data_root,
                app_version,
                location_locked: Arc::new(AtomicBool::new(false)),
                configured_app_local_root: None,
            },
        }
    }

    pub async fn database(&self) -> CommandResult<DatabaseLease> {
        let maintenance_guard = Arc::clone(&self.maintenance).read_owned().await;
        let database = self.current_database().await?;
        Ok(DatabaseLease {
            database,
            _maintenance_guard: maintenance_guard,
        })
    }

    /// 获取受管模板读锁与共享维护读租约；锁序固定为 `template_lock -> maintenance`，
    /// 允许模板读/预览并发执行，同时阻止并发模板写入、配置或删除移除正在读取的托管文件。
    pub async fn template_read_database(&self) -> CommandResult<TemplateReadDatabaseLease> {
        let template_read_guard = Arc::clone(&self.template_lock).read_owned().await;
        let maintenance_guard = Arc::clone(&self.maintenance).read_owned().await;
        let database = self.current_database().await?;
        Ok(TemplateReadDatabaseLease {
            database,
            _maintenance_guard: maintenance_guard,
            _template_read_guard: template_read_guard,
        })
    }

    /// 获取受管模板写锁与共享维护读租约；锁序固定为 `template_lock -> maintenance`，
    /// 与模板读/预览及其他模板写操作互斥，与备份/恢复/导出等独占维护操作天然无死锁，且不阻塞普通题库读写。
    pub async fn template_write_database(&self) -> CommandResult<TemplateWriteDatabaseLease> {
        let template_write_guard = Arc::clone(&self.template_lock).write_owned().await;
        let maintenance_guard = Arc::clone(&self.maintenance).read_owned().await;
        let database = self.current_database().await?;
        Ok(TemplateWriteDatabaseLease {
            database,
            _maintenance_guard: maintenance_guard,
            _template_write_guard: template_write_guard,
        })
    }

    pub async fn exclusive_database(&self) -> CommandResult<ExclusiveDatabaseLease> {
        let maintenance_guard = Arc::clone(&self.maintenance).write_owned().await;
        let database = self.current_database().await?;
        Ok(ExclusiveDatabaseLease {
            database,
            _maintenance_guard: Some(maintenance_guard),
        })
    }

    pub async fn exclusive_maintenance_lease(&self) -> ExclusiveMaintenanceLease {
        ExclusiveMaintenanceLease {
            _maintenance_guard: Arc::clone(&self.maintenance).write_owned().await,
        }
    }

    pub async fn restore_maintenance_lease(&self) -> RestoreMaintenanceLease {
        let maintenance_guard = Arc::clone(&self.maintenance).write_owned().await;
        let database = self.database.read().await.clone();
        RestoreMaintenanceLease {
            database,
            closed_uuid: None,
            maintenance_guard: Some(maintenance_guard),
        }
    }

    /// 在写入重启切换标记或计算原库磁盘摘要之前，先完成 WAL checkpoint(TRUNCATE)
    /// 并彻底关闭 SQLite 连接池，避免重启前遗留未刷盘的 `-wal/-shm` 引发摘要漂移或回滚只读核验失败。
    /// 返回 `Ok(true)` 表示确实关闭了活动数据库连接池；返回 `Ok(false)` 表示调用前已无活动连接。
    pub async fn flush_and_close_for_maintenance(
        &self,
        lease: &mut RestoreMaintenanceLease,
    ) -> CommandResult<bool> {
        // 从仍然打开的原库读取，不能在关闭后到可能已更换的路径重新推断身份。
        if let Some(database) = lease.database() {
            lease.closed_uuid = Some(
                database
                    .database_uuid()
                    .await
                    .map_err(CommandError::database)?,
            );
        }
        let lease_db = lease.database.take();
        let active_database = self.database.write().await.take();
        let Some(database) = active_database else {
            drop(lease_db);
            return Ok(false);
        };
        drop(lease_db);

        let mut checkpoint_ok = false;
        let mut last_detail = String::new();
        for attempt in 0..5 {
            match sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .fetch_all(database.pool())
                .await
            {
                Ok(rows) => {
                    if let Some(row) = rows.first() {
                        let busy: i64 = row.try_get(0).unwrap_or(1);
                        let log: i64 = row.try_get(1).unwrap_or(-1);
                        let checkpointed: i64 = row.try_get(2).unwrap_or(-1);
                        if busy == 0 && (log <= 0 || checkpointed == log) {
                            checkpoint_ok = true;
                            break;
                        }
                        last_detail =
                            format!("busy={busy}, log={log}, checkpointed={checkpointed}");
                    } else {
                        last_detail = "empty checkpoint result".to_owned();
                    }
                }
                Err(error) => {
                    last_detail = error.to_string();
                }
            }
            if attempt < 4 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }

        if !checkpoint_ok {
            let restored = database.clone();
            *self.database.write().await = Some(database);
            lease.database = Some(restored);
            return Err(CommandError::new(
                "DATABASE_CHECKPOINT_BUSY",
                format!("无法完成题库日志落盘，请关闭占用后重试（{last_detail}）。"),
            ));
        }

        let db_file = database.paths().database_file().to_path_buf();
        database.close().await;
        drop(database);
        wait_sqlite_sidecars_released(&db_file).await;
        Ok(true)
    }

    /// Simulate a closed application before a test swaps a library on disk.
    #[cfg(test)]
    pub(crate) async fn take_offline_for_test(self) {
        let mut lease = self.restore_maintenance_lease().await;
        assert!(
            self.flush_and_close_for_maintenance(&mut lease)
                .await
                .unwrap()
        );
    }

    // 提交失败后只能核对关闭前的题库，不能顺带执行恢复任务或新建空库。
    async fn confirm_closed_library(&self, expected: &str) -> Result<(), String> {
        if let Some(local) = &self.configured_app_local_root {
            let location = crate::data_move::resolve_startup_data_root(
                &local.join("bootstrap"),
                self.data_root.clone(),
            )
            .map_err(|error| error.message)?;
            if !location.configured || location.selected_data_root != self.data_root {
                return Err("题库位置登记已变化。".into());
            }
            crate::uninstall::verify_registered_root(local, &self.data_root)?;
        }
        let actual = crate::restore::existing_database_uuid(&self.data_root)
            .await
            .map_err(|error| error.message)?;
        if actual != expected {
            return Err("题库身份与关闭前不符。".into());
        }
        Ok(())
    }

    async fn lock_unconfirmed_location(&self, reason: &str) {
        self.location_locked.store(true, Ordering::Release);
        *self.initialization_error.write().await = Some(format!(
            "维护操作未完成，无法确认原题库，请检查原磁盘及目录后重启软件：{reason}"
        ));
    }

    /// 当 `flush_and_close_for_maintenance` 已经关闭数据库连接池，但后续写入切换标记或计算摘要失败时，
    /// 在独占维护锁尚未释放前重新打开原数据库，避免应用陷入长期 `DATABASE_UNAVAILABLE` 且误入救援恢复分支。
    pub async fn reopen_after_maintenance_failure(&self, lease: &mut RestoreMaintenanceLease) {
        if self.is_location_locked() || self.database.read().await.is_some() {
            return;
        }
        let Some(expected) = lease.closed_uuid.as_deref() else {
            return;
        };
        if let Err(reason) = self.confirm_closed_library(expected).await {
            self.lock_unconfirmed_location(&reason).await;
            return;
        }
        let progress = StartupProgress::default();
        match open_database_with_progress(self.data_root.clone(), &self.app_version, &progress)
            .await
        {
            Ok(database) => {
                if !matches!(database.database_uuid().await, Ok(actual) if actual == expected) {
                    database.close().await;
                    self.lock_unconfirmed_location("重新打开后的题库身份与关闭前不符。")
                        .await;
                    return;
                }
                let cloned = database.clone();
                *self.database.write().await = Some(database);
                *self.initialization_error.write().await = None;
                lease.database = Some(cloned);
            }
            Err(error) => {
                *self.initialization_error.write().await =
                    Some(format!("维护操作未完成，重新打开本地数据库失败：{error}"));
            }
        }
    }

    /// Keep the exclusive lock alive after a maintenance switch is committed.
    /// New commands remain blocked during the short interval before restart,
    /// so restore and data-move snapshots exactly match the retained old data.
    pub async fn hold_restore_maintenance_until_restart(&self, mut lease: RestoreMaintenanceLease) {
        let guard = lease
            .maintenance_guard
            .take()
            .expect("a fresh restore maintenance lease must own its write guard");
        // 兜底确保重启前不再持有打开的 SQLite 连接池句柄。
        drop(lease.database.take());
        let active_database = self.database.write().await.take();
        if let Some(database) = active_database {
            let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .fetch_all(database.pool())
                .await;
            database.close().await;
        }
        let mut scheduled = self.scheduled_maintenance.lock().await;
        debug_assert!(scheduled.is_none());
        *scheduled = Some(guard);
    }

    pub async fn maintenance_read_lease(&self) -> MaintenanceReadLease {
        MaintenanceReadLease {
            _maintenance_guard: Arc::clone(&self.maintenance).read_owned().await,
        }
    }

    async fn current_database(&self) -> CommandResult<Database> {
        self.database.read().await.clone().ok_or_else(|| {
            CommandError::new(
                "DATABASE_UNAVAILABLE",
                "本地数据库当前不可用，写入操作已停止。",
            )
        })
    }

    pub async fn initialization_error(&self) -> Option<String> {
        self.initialization_error.read().await.clone()
    }

    #[cfg(test)]
    pub async fn retry_initialize(&self) -> CommandResult<()> {
        self.retry_initialize_with_progress(&StartupProgress::default())
            .await
    }

    pub async fn retry_initialize_with_progress(
        &self,
        progress: &StartupProgress,
    ) -> CommandResult<()> {
        if self.is_location_locked() {
            return Err(CommandError::new(
                "LOCATION_UNCONFIRMED",
                "题库数据目录配置尚未确认，已禁止自动建库。请先检查软件更新或按日志修复目录配置后重启软件。",
            ));
        }
        let _retry_guard = self.retry_guard.lock().await;
        let _maintenance_guard = Arc::clone(&self.maintenance).write_owned().await;
        // 等待维护锁时，失败的切换可能已发现磁盘上的题库身份发生变化。
        self.ensure_location_confirmed()?;
        if self.database.read().await.is_some() {
            return Ok(());
        }
        progress.restart();
        progress.stage("restore", "正在检查上次恢复任务");
        let maintenance = match &self.configured_app_local_root {
            Some(local) => crate::data_move::prepare_configured_root(local, &self.data_root)
                .await
                .map(Some),
            None => crate::restore::apply_pending_restore(&self.data_root)
                .await
                .map(|_| None),
        };
        let expected_uuid = match maintenance {
            Ok(expected) => expected,
            Err(error) => {
                let message = format!("恢复维护仍未完成：{}", error.message);
                *self.initialization_error.write().await = Some(message.clone());
                progress.finish(Some(message.clone()));
                return Err(CommandError::new("RESTORE_MAINTENANCE_UNRESOLVED", message));
            }
        };
        match open_database_with_progress(self.data_root.clone(), &self.app_version, progress).await
        {
            Ok(database) => {
                if let Some(expected) = expected_uuid
                    && !matches!(database.database_uuid().await, Ok(actual) if actual == expected)
                {
                    database.close().await;
                    let message = "重新打开后的题库身份与登记不符，请检查原磁盘及目录。".to_owned();
                    *self.initialization_error.write().await = Some(message.clone());
                    progress.finish(Some(message.clone()));
                    return Err(CommandError::new(
                        "DATA_LOCATION_IDENTITY_MISMATCH",
                        message,
                    ));
                }
                let previous = self.database.write().await.replace(database);
                *self.initialization_error.write().await = None;
                if let Some(previous) = previous {
                    previous.close().await;
                }
                progress.finish(None);
                Ok(())
            }
            Err(error) => {
                let message = error.to_string();
                *self.initialization_error.write().await = Some(message.clone());
                progress.finish(Some(message.clone()));
                Err(CommandError::new(
                    "DATABASE_INITIALIZATION_FAILED",
                    format!("本地数据库重新加载失败：{message}"),
                ))
            }
        }
    }

    pub fn data_root(&self) -> &PathBuf {
        &self.data_root
    }
    pub fn app_version(&self) -> &str {
        &self.app_version
    }
}

/// 在完成 `PRAGMA wal_checkpoint(TRUNCATE)` 并关闭 SQLite 连接池后，等待操作系统释放
/// 残留的空 `-wal` / `-shm` 辅助文件，避免 Windows 上紧随其后的摘要计算或目录切换撞上异步释放竞态。
async fn wait_sqlite_sidecars_released(db_file: &Path) {
    let sidecars = ["-wal", "-shm"].map(|suffix| {
        let mut os = db_file.as_os_str().to_owned();
        os.push(suffix);
        (suffix, PathBuf::from(os))
    });
    for attempt in 0..20 {
        let mut remaining = false;
        for (suffix, path) in &sidecars {
            match fs::symlink_metadata(path) {
                Ok(metadata) => {
                    // 仅清理已截断为 0 字节的 -wal 或共享内存索引 -shm，绝不删除非空 -wal。
                    let safe_to_remove = !metadata.file_type().is_symlink()
                        && (*suffix == "-shm" || metadata.len() == 0);
                    if safe_to_remove && fs::remove_file(path).is_ok() {
                        continue;
                    }
                    remaining = true;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {
                    remaining = true;
                }
            }
        }
        if !remaining {
            return;
        }
        if attempt < 19 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tokio::{sync::oneshot, task::yield_now};
    use uuid::Uuid;

    use super::AppState;

    async fn test_state() -> (AppState, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "zhitiku-maintenance-lock-test-{}",
            Uuid::now_v7().simple()
        ));
        let state = AppState::initialize(root.clone(), "test".to_owned()).await;
        assert!(
            state.initialization_error().await.is_none(),
            "test database should initialize"
        );
        (state, root)
    }

    async fn close_and_remove(state: AppState, root: PathBuf) {
        if let Some(database) = state.database.write().await.take() {
            database.close().await;
        }
        drop(state);
        crate::db::remove_test_root(&root).await;
    }

    #[tokio::test]
    async fn failed_maintenance_reopens_only_the_original_default_library() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("default");
        let other = scratch.path().join("other");
        let state = AppState::initialize(root.clone(), "test".into()).await;
        let original = state
            .database()
            .await
            .unwrap()
            .database_uuid()
            .await
            .unwrap();
        let replacement = AppState::initialize(other.clone(), "test".into()).await;
        replacement.take_offline_for_test().await;

        let mut lease = state.restore_maintenance_lease().await;
        assert!(
            state
                .flush_and_close_for_maintenance(&mut lease)
                .await
                .unwrap()
        );
        state.reopen_after_maintenance_failure(&mut lease).await;
        assert_eq!(
            lease.database().unwrap().database_uuid().await.unwrap(),
            original
        );
        assert!(!state.is_location_locked());

        let observer = state.clone();
        assert!(
            state
                .flush_and_close_for_maintenance(&mut lease)
                .await
                .unwrap()
        );
        let file = root.join("database/zhitiku.sqlite3");
        let bytes = std::fs::read(other.join("database/zhitiku.sqlite3")).unwrap();
        std::fs::write(&file, &bytes).unwrap();
        state.reopen_after_maintenance_failure(&mut lease).await;
        assert!(lease.database().is_none());
        drop(lease);
        assert!(observer.is_location_locked());
        assert!(!observer.recovery_capabilities().can_rescue_restore);
        assert!(observer.database().await.is_err());
        assert_eq!(
            observer.retry_initialize().await.unwrap_err().code,
            "LOCATION_UNCONFIRMED"
        );
        assert_eq!(std::fs::read(file).unwrap(), bytes);
    }

    #[tokio::test]
    async fn failed_maintenance_never_creates_a_missing_database() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("default");
        let state = AppState::initialize(root.clone(), "test".into()).await;
        let mut lease = state.restore_maintenance_lease().await;
        assert!(
            state
                .flush_and_close_for_maintenance(&mut lease)
                .await
                .unwrap()
        );
        let file = root.join("database/zhitiku.sqlite3");
        std::fs::rename(&file, scratch.path().join("offline.sqlite3")).unwrap();
        state.reopen_after_maintenance_failure(&mut lease).await;
        drop(lease);
        assert!(state.is_location_locked());
        assert!(state.retry_initialize().await.is_err());
        assert!(!file.exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exclusive_database_waits_for_existing_read_lease() {
        let (state, root) = test_state().await;
        let read_lease = state.database().await.expect("read lease");
        let contender = state.clone();
        let (started_tx, started_rx) = oneshot::channel();
        let (acquired_tx, mut acquired_rx) = oneshot::channel();

        let task = tokio::spawn(async move {
            let _ = started_tx.send(());
            let lease = contender.exclusive_database().await;
            let _ = acquired_tx.send(());
            lease
        });

        started_rx.await.expect("exclusive task started");
        yield_now().await;
        assert!(
            matches!(
                acquired_rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "exclusive lease must wait while a read lease is alive"
        );

        drop(read_lease);
        acquired_rx.await.expect("exclusive lease acquired");
        let exclusive_lease = task.await.expect("exclusive task joined").expect("lease");
        drop(exclusive_lease);
        close_and_remove(state, root).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn new_database_read_waits_during_exclusive_lease() {
        let (state, root) = test_state().await;
        let exclusive_lease = state.exclusive_database().await.expect("exclusive lease");
        let contender = state.clone();
        let (started_tx, started_rx) = oneshot::channel();
        let (acquired_tx, mut acquired_rx) = oneshot::channel();

        let task = tokio::spawn(async move {
            let _ = started_tx.send(());
            let lease = contender.database().await;
            let _ = acquired_tx.send(());
            lease
        });

        started_rx.await.expect("read task started");
        yield_now().await;
        assert!(
            matches!(
                acquired_rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "new read leases must wait while maintenance is exclusive"
        );

        drop(exclusive_lease);
        acquired_rx.await.expect("read lease acquired");
        let read_lease = task.await.expect("read task joined").expect("lease");
        drop(read_lease);
        close_and_remove(state, root).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn template_write_database_serializes_template_writes_without_blocking_reads() {
        let (state, root) = test_state().await;
        let first_write = state
            .template_write_database()
            .await
            .expect("first template write lease");

        // 普通题库读租约不应被模板写锁阻塞
        let read_lease = state
            .database()
            .await
            .expect("ordinary read lease must not block on template write lock");
        drop(read_lease);

        let contender = state.clone();
        let (started_tx, started_rx) = oneshot::channel();
        let (acquired_tx, mut acquired_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            let _ = started_tx.send(());
            let lease = contender.template_write_database().await;
            let _ = acquired_tx.send(());
            lease
        });

        started_rx.await.expect("second template write started");
        yield_now().await;
        assert!(
            matches!(
                acquired_rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "concurrent template write must wait for active template write lease"
        );

        drop(first_write);
        acquired_rx
            .await
            .expect("second template write acquired after first drop");
        let second_write = task
            .await
            .expect("second template write task joined")
            .expect("second template write lease");
        drop(second_write);
        close_and_remove(state, root).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn template_read_and_write_database_enforce_rwlock_exclusivity() {
        let (state, root) = test_state().await;

        // 1. 多个模板读租约允许并发持有，且模板写租约必须等待所有模板读租约释放
        let first_read = state
            .template_read_database()
            .await
            .expect("first template read lease");
        let second_read = state
            .template_read_database()
            .await
            .expect("concurrent template read lease must not block");

        let write_contender = state.clone();
        let (write_started_tx, write_started_rx) = oneshot::channel();
        let (write_acquired_tx, mut write_acquired_rx) = oneshot::channel();
        let write_task = tokio::spawn(async move {
            let _ = write_started_tx.send(());
            let lease = write_contender.template_write_database().await;
            let _ = write_acquired_tx.send(());
            lease
        });

        write_started_rx.await.expect("template write task started");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(
            matches!(
                write_acquired_rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "template write must wait while template read leases are alive"
        );

        drop(first_read);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(
            matches!(
                write_acquired_rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "template write must keep waiting until the last template read lease drops"
        );

        drop(second_read);
        write_acquired_rx
            .await
            .expect("template write acquired after all template reads dropped");
        let active_write = write_task
            .await
            .expect("template write task joined")
            .expect("template write lease");

        // 2. 持有模板写租约期间，新的模板读租约必须等待，但普通题库读租约不受阻塞
        let ordinary_read = state
            .database()
            .await
            .expect("ordinary database read must not block on template write lock");
        drop(ordinary_read);

        let read_contender = state.clone();
        let (read_started_tx, read_started_rx) = oneshot::channel();
        let (read_acquired_tx, mut read_acquired_rx) = oneshot::channel();
        let read_task = tokio::spawn(async move {
            let _ = read_started_tx.send(());
            let lease = read_contender.template_read_database().await;
            let _ = read_acquired_tx.send(());
            lease
        });

        read_started_rx.await.expect("template read task started");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(
            matches!(
                read_acquired_rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "template read must wait while a template write lease is alive"
        );

        drop(active_write);
        read_acquired_rx
            .await
            .expect("template read acquired after template write dropped");
        let final_read = read_task
            .await
            .expect("template read task joined")
            .expect("template read lease");
        drop(final_read);

        close_and_remove(state, root).await;
    }

    #[tokio::test]
    async fn location_locked_state_blocks_retry_directory_creation_and_maintenance() {
        use super::{
            super::models::{BootstrapDataApi, RecoveryCapabilitiesApi, ScheduleRestoreRequestApi},
            classify_database_error,
        };

        let root = std::env::temp_dir().join(format!(
            "zhitiku-location-locked-test-{}",
            Uuid::now_v7().simple()
        ));
        assert!(!root.exists(), "test root must not exist beforehand");

        let state = AppState::location_locked(
            root.clone(),
            "0.1.109-test".to_owned(),
            "题库位置无法确认，请检查目录配置后重新打开软件：bootstrap 损坏".to_owned(),
        );

        assert!(state.is_location_locked());
        assert_eq!(
            state.recovery_capabilities(),
            RecoveryCapabilitiesApi {
                can_retry: false,
                can_open_data_dir: false,
                can_rescue_restore: false,
            }
        );
        assert_eq!(
            state.initialization_error().await.as_deref(),
            Some("题库位置无法确认，请检查目录配置后重新打开软件：bootstrap 损坏")
        );

        let db_err = state
            .database()
            .await
            .err()
            .expect("location_locked database() must fail");
        assert_eq!(db_err.code, "DATABASE_UNAVAILABLE");

        let retry_err = state
            .retry_initialize()
            .await
            .expect_err("location_locked retry_initialize() must be rejected");
        assert_eq!(retry_err.code, "LOCATION_UNCONFIRMED");
        assert!(
            !root.exists(),
            "location_locked retry must never create fallback directory"
        );

        let loc_err = state
            .ensure_location_confirmed()
            .expect_err("ensure_location_confirmed must reject location_locked state");
        assert_eq!(loc_err.code, "LOCATION_UNCONFIRMED");

        let prepare_err = crate::restore::prepare_restore(&state, root.join("missing.tqb"))
            .await
            .expect_err("prepare_restore must reject location_locked state");
        assert_eq!(prepare_err.code, "LOCATION_UNCONFIRMED");

        let cancel_err = crate::restore::cancel_restore(&state, &Uuid::now_v7().to_string())
            .await
            .expect_err("cancel_restore must reject location_locked state");
        assert_eq!(cancel_err.code, "LOCATION_UNCONFIRMED");

        let schedule_err = crate::restore::schedule_restore(
            &state,
            &ScheduleRestoreRequestApi {
                restore_token: Uuid::now_v7().to_string(),
                expected_archive_sha256_hex: "a".repeat(64),
                confirmed_current_data_replacement: true,
            },
        )
        .await
        .expect_err("schedule_restore must reject location_locked state");
        assert_eq!(schedule_err.code, "LOCATION_UNCONFIRMED");

        let open_dir_err = crate::api::dialogs::open_data_directory(&state, "root")
            .await
            .expect_err("open_data_directory must reject location_locked state");
        assert_eq!(open_dir_err.code, "LOCATION_UNCONFIRMED");
        assert!(
            !root.exists(),
            "location_locked guards must never create fallback directory"
        );

        // 对照验证常规 unavailable 降级态仍允许重试、打开目录和救援恢复。
        let unavailable = AppState::unavailable(
            root.clone(),
            "0.1.109-test".to_owned(),
            "database is locked".to_owned(),
        );
        assert!(!unavailable.is_location_locked());
        assert_eq!(
            unavailable.recovery_capabilities(),
            RecoveryCapabilitiesApi {
                can_retry: true,
                can_open_data_dir: true,
                can_rescue_restore: true,
            }
        );
        assert!(unavailable.ensure_location_confirmed().is_ok());

        // 验证 BootstrapDataApi 扩展字段的 camelCase 序列化契约。
        let (code, summary) = classify_database_error(
            state.is_location_locked(),
            state.initialization_error().await.as_deref(),
        );
        let bootstrap = BootstrapDataApi {
            initialized: false,
            data_root: state.data_root().to_string_lossy().into_owned(),
            subjects: Vec::new(),
            tags: Vec::new(),
            question_types: Vec::new(),
            pending_draft_count: 0,
            database_healthy: false,
            database_error: state.initialization_error().await,
            app_version: state.app_version().to_owned(),
            database_error_code: Some(code.to_owned()),
            database_error_summary: Some(summary.to_owned()),
            startup_log_path: Some("C:/logs/startup-latest.jsonl".to_owned()),
            recovery_capabilities: state.recovery_capabilities(),
        };
        let json = serde_json::to_value(&bootstrap).expect("serialize BootstrapDataApi");
        assert_eq!(json["databaseErrorCode"], "LOCATION_UNCONFIRMED");
        assert_eq!(
            json["databaseErrorSummary"],
            "题库数据目录配置无法确认，原数据已保护且未新建空库。请先检查软件更新或查看诊断日志。"
        );
        assert_eq!(json["startupLogPath"], "C:/logs/startup-latest.jsonl");
        assert_eq!(json["recoveryCapabilities"]["canRetry"], false);
        assert_eq!(json["recoveryCapabilities"]["canOpenDataDir"], false);
        assert_eq!(json["recoveryCapabilities"]["canRescueRestore"], false);
    }

    #[test]
    fn classify_database_error_covers_all_structured_categories() {
        use super::classify_database_error;

        // 1. location_locked 优先级最高，不受具体错误文案影响。
        for raw in [
            None,
            Some("恢复维护未完成"),
            Some("migration 42 was previously applied"),
            Some("database is locked"),
        ] {
            let (code, summary) = classify_database_error(true, raw);
            assert_eq!(code, "LOCATION_UNCONFIRMED");
            assert_eq!(
                summary,
                "题库数据目录配置无法确认，原数据已保护且未新建空库。请先检查软件更新或查看诊断日志。"
            );
        }

        // 2. RESTORE_PENDING
        for raw in [
            "恢复维护未完成，数据库保持关闭：原库被占用",
            "pending RESTORE state cannot be resumed",
        ] {
            let (code, summary) = classify_database_error(false, Some(raw));
            assert_eq!(code, "RESTORE_PENDING", "raw={raw}");
            assert_eq!(
                summary,
                "上次数据恢复维护尚未完成，原题库保持关闭保护。建议重新加载或检查软件更新。"
            );
        }

        // 3. MIGRATION_FAILED
        for raw in [
            "migration 47 was previously applied but has been modified",
            "本地数据库迁移校验失败",
            "error querying _SQLX_MIGRATIONS table",
        ] {
            let (code, summary) = classify_database_error(false, Some(raw));
            assert_eq!(code, "MIGRATION_FAILED", "raw={raw}");
            assert_eq!(
                summary,
                "本地题库版本升级校验未通过，原有题库文件完好未受损。建议先检查软件更新以获取修复版本。"
            );
        }

        // 4. DATABASE_LOCKED
        for raw in [
            "error returned from database: (code: 5) database is locked",
            "SQLITE_BUSY: database table is locked",
            "本地题库文件已被占用",
            "The process cannot access the file because it is being used by another process.",
        ] {
            let (code, summary) = classify_database_error(false, Some(raw));
            assert_eq!(code, "DATABASE_LOCKED", "raw={raw}");
            assert_eq!(
                summary,
                "本地题库文件正被其他程序占用，请关闭可能占用文件的程序后点击重新加载。"
            );
        }

        // 5. DATABASE_UNAVAILABLE 兜底
        for raw in [None, Some(""), Some("disk I/O error: corrupt page")] {
            let (code, summary) = classify_database_error(false, raw);
            assert_eq!(code, "DATABASE_UNAVAILABLE", "raw={raw:?}");
            assert_eq!(
                summary,
                "本地题库暂时无法打开，软件已暂停所有写入操作以保护原有数据。您可以先检查更新、重新加载或从备份恢复。"
            );
        }
    }
}
