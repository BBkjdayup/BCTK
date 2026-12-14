mod error;
mod initialize;
mod paths;

pub use error::{DatabaseError, DatabaseResult};
pub use initialize::{APPLICATION_ID, Database, PostMigrationFuture, PostMigrationHook};
pub(crate) use initialize::{compatible_line_ending_checksum, migration_sql_for_version};
#[cfg(test)]
pub(crate) use initialize::{connect_raw_connection, migrator};
pub use paths::DatabasePaths;

/// Release pooled SQLite workers before removing a test-owned temporary tree.
/// Yield between attempts so pending Tokio connection returns can complete.
#[cfg(test)]
pub(crate) async fn remove_test_root(root: &std::path::Path) {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let target = root.canonicalize().unwrap();
    assert_eq!(target.parent(), Some(temp.as_path()));
    let name = target.file_name().unwrap().to_string_lossy();
    assert!(name.starts_with("zhitiku-") || name.starts_with("tk-restore-restart-"));
    for delay in [20, 50, 100, 200, 400, 800, 1000, 1500, 2000, 2000, 2000, 0] {
        match tokio::fs::remove_dir_all(&target).await {
            Ok(()) => return,
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && matches!(target.try_exists(), Ok(false)) =>
            {
                return;
            }
            Err(e)
                if cfg!(windows)
                    && delay > 0
                    && matches!(e.raw_os_error(), Some(2 | 3 | 5 | 32 | 33 | 145)) =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            Err(e) => {
                let database = target.join("database/zhitiku.sqlite3");
                let metadata = std::fs::symlink_metadata(&database).map(|m| m.len());
                panic!(
                    "cannot remove test database directory {} after connection close: {e}; SQLite file {} length: {metadata:?}",
                    target.display(),
                    database.display()
                );
            }
        }
    }
}
