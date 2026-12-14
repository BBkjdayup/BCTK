//! 重启切换型事务（数据目录迁移与备份恢复）的共享文件与状态原语。
//!
//! 统一承载 `data_move` 与 `restore::workflow` 共同依赖的令牌/摘要校验、真实目录检查、
//! 受控操作目录创建与越界防护、带大小上限的原子 JSON 读写、Windows 共享冲突重试以及
//! 领域化错误构造，严格保持 `DATA_MOVE_*` 与 `RESTORE_*` 两套对外错误码与中文文案不变。

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::{
    api::models::{CommandError, CommandResult},
    backup,
    infra::is_symlink_or_reparse_point,
};

/// 重启切换状态 JSON 文件的安全体积上限（2 MiB）。
pub(crate) const MAX_STATE_BYTES: u64 = 2 * 1024 * 1024;
/// Windows 下遇到杀毒软件、索引器或刚释放句柄造成的短暂共享冲突时的重命名退避序列（毫秒）。
pub(crate) const DATA_MOVE_RENAME_RETRY_DELAYS_MS: [u64; 8] =
    [20, 50, 100, 200, 400, 800, 1_000, 1_500];
/// 备份恢复目录组件切换时的固定间隔重命名退避序列（首次尝试 + 7 次 125ms 重试 = 共 8 次尝试）。
pub(crate) const RESTORE_SWITCH_RETRY_DELAYS_MS: [u64; 7] = [125; 7];

/// 重启切换流程的领域错误码与中文提示配置。
#[derive(Clone, Copy, Debug)]
pub(crate) struct RestartOpsDomain {
    pub maintenance_dir_name: &'static str,
    pub maintenance_dir_label: &'static str,
    pub operation_dir_label: &'static str,
    pub state_label: &'static str,
    pub state_temp_prefix: &'static str,
    pub token_non_canonical_message: &'static str,
    pub token_invalid_message: &'static str,
    pub io_error_code: &'static str,
    pub archive_rejected_code: &'static str,
    pub clock_invalid_code: &'static str,
    pub clock_invalid_prefix: &'static str,
    pub directory_invalid_code: &'static str,
    pub root_create_failed_code: &'static str,
    pub operation_create_failed_code: &'static str,
    pub operation_path_invalid_code: &'static str,
    pub canonicalize_root_context: &'static str,
    pub canonicalize_operation_context: &'static str,
    pub state_exists_code: &'static str,
    pub state_serialize_failed_code: &'static str,
    pub state_too_large_code: &'static str,
    pub state_path_invalid_code: &'static str,
    pub state_missing_parent_message: &'static str,
    pub state_write_failed_code: &'static str,
    pub state_commit_failed_code: &'static str,
    pub state_invalid_code: &'static str,
    pub json_invalid_code: &'static str,
    pub retry_read_sharing: bool,
}

/// 数据目录迁移（`data_move`）领域的错误码与提示映射。
pub(crate) const DATA_MOVE_DOMAIN: RestartOpsDomain = RestartOpsDomain {
    maintenance_dir_name: ".data-move",
    maintenance_dir_label: "数据迁移维护目录",
    operation_dir_label: "数据迁移工作目录",
    state_label: "数据迁移状态",
    state_temp_prefix: ".data-move-state-",
    token_non_canonical_message: "数据迁移令牌必须使用规范小写 UUID 格式。",
    token_invalid_message: "数据迁移令牌不是有效 UUID。",
    io_error_code: "DATA_MOVE_IO_ERROR",
    archive_rejected_code: "DATA_MOVE_ARCHIVE_REJECTED",
    clock_invalid_code: "DATA_MOVE_CLOCK_INVALID",
    clock_invalid_prefix: "系统时间无法用于数据迁移",
    directory_invalid_code: "DATA_MOVE_DIRECTORY_INVALID",
    root_create_failed_code: "DATA_MOVE_IO_ERROR",
    operation_create_failed_code: "DATA_MOVE_IO_ERROR",
    operation_path_invalid_code: "DATA_MOVE_OPERATION_PATH_INVALID",
    canonicalize_root_context: "无法规范化数据目录",
    canonicalize_operation_context: "无法规范化数据目录",
    state_exists_code: "DATA_MOVE_STATE_EXISTS",
    state_serialize_failed_code: "DATA_MOVE_STATE_SERIALIZE_FAILED",
    state_too_large_code: "DATA_MOVE_STATE_TOO_LARGE",
    state_path_invalid_code: "DATA_MOVE_STATE_PATH_INVALID",
    state_missing_parent_message: "数据迁移状态缺少父目录。",
    state_write_failed_code: "DATA_MOVE_IO_ERROR",
    state_commit_failed_code: "DATA_MOVE_STATE_COMMIT_FAILED",
    state_invalid_code: "DATA_MOVE_STATE_INVALID",
    json_invalid_code: "DATA_MOVE_STATE_INVALID",
    retry_read_sharing: false,
};

/// 备份恢复（`restore`）领域的错误码与提示映射。
pub(crate) const RESTORE_DOMAIN: RestartOpsDomain = RestartOpsDomain {
    maintenance_dir_name: ".restore",
    maintenance_dir_label: "恢复维护目录",
    operation_dir_label: "恢复工作目录",
    state_label: "恢复状态",
    state_temp_prefix: ".restore-state-",
    token_non_canonical_message: "恢复令牌必须使用规范小写 UUID 格式。",
    token_invalid_message: "恢复令牌不是有效的规范 UUID。",
    io_error_code: "RESTORE_IO_ERROR",
    archive_rejected_code: "RESTORE_ARCHIVE_REJECTED",
    clock_invalid_code: "RESTORE_CLOCK_INVALID",
    clock_invalid_prefix: "系统时间无法用于恢复流程",
    directory_invalid_code: "RESTORE_DIRECTORY_INVALID",
    root_create_failed_code: "RESTORE_ROOT_CREATE_FAILED",
    operation_create_failed_code: "RESTORE_OPERATION_CREATE_FAILED",
    operation_path_invalid_code: "RESTORE_OPERATION_PATH_INVALID",
    canonicalize_root_context: "无法规范化恢复维护目录",
    canonicalize_operation_context: "无法规范化恢复工作目录",
    state_exists_code: "RESTORE_STATE_EXISTS",
    state_serialize_failed_code: "RESTORE_STATE_SERIALIZE_FAILED",
    state_too_large_code: "RESTORE_STATE_TOO_LARGE",
    state_path_invalid_code: "RESTORE_STATE_PATH_INVALID",
    state_missing_parent_message: "恢复状态路径缺少父目录。",
    state_write_failed_code: "RESTORE_STATE_WRITE_FAILED",
    state_commit_failed_code: "RESTORE_STATE_COMMIT_FAILED",
    state_invalid_code: "RESTORE_STATE_INVALID",
    json_invalid_code: "RESTORE_JSON_INVALID",
    retry_read_sharing: true,
};

/// 校验字符串是否为固定 64 位小写十六进制 SHA-256 摘要。
pub(crate) fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// 判断 `fs::rename` 的 I/O 错误是否属于 Windows 短暂共享冲突或权限占用，可安全退避重试。
pub(crate) fn is_retryable_rename_error(error: &io::Error) -> bool {
    #[cfg(windows)]
    {
        error.kind() == io::ErrorKind::PermissionDenied
            || matches!(error.raw_os_error(), Some(32 | 33))
    }
    #[cfg(not(windows))]
    {
        let _ = error;
        false
    }
}

/// 在 Windows 上遇到短暂共享冲突（错误码 5/32/33）时对短小文件操作执行有界重试。
pub(crate) fn retry_windows_sharing<T>(
    mut operation: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    for _ in 0..4 {
        match operation() {
            Err(error) if cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33)) => {
                thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
    operation()
}

/// 按给定毫秒退避序列重试 `fs::rename`。
///
/// - 当 `only_retryable_sharing` 为 `true` 时，仅在 Windows 共享冲突或权限短暂占用时退避重试；
/// - 当 `only_retryable_sharing` 为 `false` 时，任何重命名失败均按 `delays_ms` 退避重试。
pub(crate) fn rename_with_retry(
    source: &Path,
    destination: &Path,
    delays_ms: &[u64],
    only_retryable_sharing: bool,
) -> io::Result<()> {
    let mut delays = delays_ms.iter().copied();
    loop {
        match fs::rename(source, destination) {
            Ok(()) => return Ok(()),
            Err(error) if !only_retryable_sharing || is_retryable_rename_error(&error) => {
                if let Some(delay_ms) = delays.next() {
                    thread::sleep(Duration::from_millis(delay_ms));
                    continue;
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        }
    }
}

/// 在确认目标路径尚不存在的前提下执行带退避重试的目录/文件切换重命名。
pub(crate) fn rename_into_new_target(
    source: &Path,
    destination: &Path,
    delays_ms: &[u64],
    target_exists_code: &'static str,
    target_exists_prefix: &'static str,
    rename_failed_code: &'static str,
) -> CommandResult<()> {
    if destination.exists() {
        return Err(CommandError::new(
            target_exists_code,
            format!("{target_exists_prefix}：{}", destination.display()),
        ));
    }
    rename_with_retry(source, destination, delays_ms, false).map_err(|error| {
        CommandError::new(
            rename_failed_code,
            format!(
                "无法切换“{}”到“{}”：{error}",
                source.display(),
                destination.display()
            ),
        )
    })
}

impl RestartOpsDomain {
    /// 构造本领域的通用 I/O 错误映射闭包。
    pub(crate) fn io_error(self, context: &'static str) -> impl FnOnce(io::Error) -> CommandError {
        move |error| CommandError::new(self.io_error_code, format!("{context}：{error}"))
    }

    /// 将底层备份归档错误映射为本领域的归档拒收错误。
    pub(crate) fn backup_error(self, error: backup::BackupError) -> CommandError {
        CommandError::new(self.archive_rejected_code, error.to_string())
    }

    /// 获取当前 UNIX 毫秒时间戳，系统时钟异常时返回领域化时钟错误。
    pub(crate) fn now_millis(self) -> CommandResult<i64> {
        crate::infra::unix_timestamp_millis().map_err(|error| {
            CommandError::new(
                self.clock_invalid_code,
                format!("{}：{error}", self.clock_invalid_prefix),
            )
        })
    }

    /// 严格校验并返回规范小写 UUID 令牌。
    pub(crate) fn canonical_token(self, value: &str) -> CommandResult<String> {
        if let Some(canonical) = crate::infra::parse_strict_canonical_uuid(value) {
            return Ok(canonical);
        }
        if Uuid::parse_str(value).is_ok() {
            return Err(CommandError::validation(self.token_non_canonical_message));
        }
        Err(CommandError::validation(self.token_invalid_message))
    }

    /// 校验目标路径存在且为非符号链接、非重解析点的真实目录。
    pub(crate) fn require_real_directory(self, path: &Path, label: &str) -> CommandResult<()> {
        let metadata = fs::symlink_metadata(path).map_err(|error| {
            CommandError::new(
                self.directory_invalid_code,
                format!("无法检查{label}：{error}"),
            )
        })?;
        if is_symlink_or_reparse_point(&metadata) || !metadata.is_dir() {
            return Err(CommandError::new(
                self.directory_invalid_code,
                format!("{label}不是安全的真实目录。"),
            ));
        }
        Ok(())
    }

    /// 校验并规范化真实目录路径。
    pub(crate) fn canonical_real_directory(
        self,
        path: &Path,
        label: &str,
    ) -> CommandResult<PathBuf> {
        self.require_real_directory(path, label)?;
        fs::canonicalize(path).map_err(self.io_error(self.canonicalize_root_context))
    }

    /// 创建或确认维护根目录（如 `.data-move` / `.restore`）为安全的真实目录。
    pub(crate) fn ensure_maintenance_root(self, base_root: &Path) -> CommandResult<PathBuf> {
        let root = base_root.join(self.maintenance_dir_name);
        fs::create_dir_all(&root).map_err(|error| {
            CommandError::new(
                self.root_create_failed_code,
                format!("无法创建{}：{error}", self.maintenance_dir_label),
            )
        })?;
        self.require_real_directory(&root, self.maintenance_dir_label)?;
        Ok(root)
    }

    /// 在受控维护根目录下独占创建单次操作工作目录并校验其为真实目录。
    pub(crate) fn create_operation_dir(
        self,
        base_root: &Path,
        operation_id: &str,
    ) -> CommandResult<PathBuf> {
        let maintenance_root = self.ensure_maintenance_root(base_root)?;
        let operation_dir = maintenance_root.join(operation_id);
        fs::create_dir(&operation_dir).map_err(|error| {
            CommandError::new(
                self.operation_create_failed_code,
                format!("无法创建{}：{error}", self.operation_dir_label),
            )
        })?;
        self.require_real_directory(&operation_dir, self.operation_dir_label)?;
        Ok(operation_dir)
    }

    /// 校验操作工作目录严格位于受控维护根目录的直接子级（禁止路径穿越与符号链接逃逸）。
    pub(crate) fn checked_operation_dir(
        self,
        maintenance_root: &Path,
        operation_id: &str,
    ) -> CommandResult<PathBuf> {
        let path = maintenance_root.join(operation_id);
        self.require_real_directory(maintenance_root, self.maintenance_dir_label)?;
        self.require_real_directory(&path, self.operation_dir_label)?;
        let canonical_root = fs::canonicalize(maintenance_root)
            .map_err(self.io_error(self.canonicalize_root_context))?;
        let canonical_path =
            fs::canonicalize(&path).map_err(self.io_error(self.canonicalize_operation_context))?;
        if canonical_path.parent() != Some(canonical_root.as_path()) {
            return Err(CommandError::new(
                self.operation_path_invalid_code,
                format!("{}超出受控维护目录。", self.operation_dir_label),
            ));
        }
        Ok(canonical_path)
    }

    /// 以“新建临时文件 -> 写入刷盘 -> 原子重命名提交”的方式持久化全新的 JSON 状态文件。
    pub(crate) fn write_json_new<T: Serialize>(self, path: &Path, value: &T) -> CommandResult<()> {
        if path.exists() {
            return Err(CommandError::new(
                self.state_exists_code,
                format!("{}文件已存在：{}", self.state_label, path.display()),
            ));
        }
        let bytes = serde_json::to_vec(value).map_err(|error| {
            CommandError::new(
                self.state_serialize_failed_code,
                format!("无法生成{}：{error}", self.state_label),
            )
        })?;
        if bytes.len() as u64 > MAX_STATE_BYTES {
            return Err(CommandError::new(
                self.state_too_large_code,
                format!("{}超过 2 MB 安全上限。", self.state_label),
            ));
        }
        let parent = path.parent().ok_or_else(|| {
            CommandError::new(
                self.state_path_invalid_code,
                self.state_missing_parent_message,
            )
        })?;
        self.require_real_directory(parent, &format!("{}父目录", self.state_label))?;
        let temporary = parent.join(format!(
            "{}{}.tmp",
            self.state_temp_prefix,
            Uuid::now_v7().simple()
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|error| {
                CommandError::new(
                    self.io_error_code,
                    format!("无法创建{}临时文件：{error}", self.state_label),
                )
            })?;
        let write_result = file
            .write_all(&bytes)
            .and_then(|()| file.flush())
            .and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temporary);
            return Err(CommandError::new(
                self.state_write_failed_code,
                format!("无法写入{}：{error}", self.state_label),
            ));
        }
        rename_with_retry(&temporary, path, &DATA_MOVE_RENAME_RETRY_DELAYS_MS, true).map_err(
            |error| {
                let _ = fs::remove_file(&temporary);
                CommandError::new(
                    self.state_commit_failed_code,
                    format!("无法提交{}：{error}", self.state_label),
                )
            },
        )
    }

    /// 安全校验并读取反序列化 JSON 状态文件。
    pub(crate) fn read_json<T: DeserializeOwned>(self, path: &Path) -> CommandResult<T> {
        self.read_json_internal(path, false)?.ok_or_else(|| {
            CommandError::new(
                self.state_invalid_code,
                format!("{}不存在。", self.state_label),
            )
        })
    }

    /// 若 JSON 状态文件存在则安全校验并反序列化；若文件不存在（含并发删除）则返回 `Ok(None)`。
    pub(crate) fn read_json_if_exists<T: DeserializeOwned>(
        self,
        path: &Path,
    ) -> CommandResult<Option<T>> {
        self.read_json_internal(path, true)
    }

    fn read_json_internal<T: DeserializeOwned>(
        self,
        path: &Path,
        allow_missing: bool,
    ) -> CommandResult<Option<T>> {
        let metadata_result = if self.retry_read_sharing {
            retry_windows_sharing(|| fs::symlink_metadata(path))
        } else {
            fs::symlink_metadata(path)
        };
        let metadata = match metadata_result {
            Ok(metadata) => metadata,
            Err(error) if allow_missing && error.kind() == io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => {
                return Err(CommandError::new(
                    self.io_error_code,
                    format!("无法检查{}：{error}", self.state_label),
                ));
            }
        };
        if is_symlink_or_reparse_point(&metadata)
            || !metadata.is_file()
            || metadata.len() > MAX_STATE_BYTES
        {
            return Err(CommandError::new(
                self.state_invalid_code,
                format!("{}不是安全的普通文件或超过大小上限。", self.state_label),
            ));
        }
        let read_once = || -> io::Result<Vec<u8>> {
            let mut bytes = Vec::with_capacity(metadata.len() as usize);
            File::open(path)?
                .take(MAX_STATE_BYTES + 1)
                .read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        let bytes_result = if self.retry_read_sharing {
            retry_windows_sharing(read_once)
        } else {
            read_once()
        };
        let bytes = match bytes_result {
            Ok(bytes) => bytes,
            Err(error) if allow_missing && error.kind() == io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => {
                return Err(CommandError::new(
                    self.io_error_code,
                    format!("无法读取{}：{error}", self.state_label),
                ));
            }
        };
        if bytes.len() as u64 > MAX_STATE_BYTES {
            return Err(CommandError::new(
                self.state_invalid_code,
                format!("{}超过大小上限。", self.state_label),
            ));
        }
        serde_json::from_slice(&bytes).map(Some).map_err(|error| {
            CommandError::new(
                self.json_invalid_code,
                format!("{}无法解析：{error}", self.state_label),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct SampleState {
        operation_id: String,
        step: u32,
    }

    #[test]
    fn valid_sha256_and_canonical_token_preserve_domain_contracts() {
        assert!(valid_sha256(&"0f".repeat(32)));
        assert!(!valid_sha256(&"0F".repeat(32)));
        assert!(!valid_sha256("1234"));

        let id = "018f4c1a-1234-7abc-8def-0123456789ab";
        assert_eq!(DATA_MOVE_DOMAIN.canonical_token(id).unwrap(), id);
        assert_eq!(RESTORE_DOMAIN.canonical_token(id).unwrap(), id);

        let upper = "018F4C1A-1234-7ABC-8DEF-0123456789AB";
        let dm_upper = DATA_MOVE_DOMAIN.canonical_token(upper).unwrap_err();
        assert_eq!(dm_upper.code, "VALIDATION_ERROR");
        assert_eq!(dm_upper.message, "数据迁移令牌必须使用规范小写 UUID 格式。");
        let rs_upper = RESTORE_DOMAIN.canonical_token(upper).unwrap_err();
        assert_eq!(rs_upper.code, "VALIDATION_ERROR");
        assert_eq!(rs_upper.message, "恢复令牌必须使用规范小写 UUID 格式。");

        let dm_bad = DATA_MOVE_DOMAIN.canonical_token("../escape").unwrap_err();
        assert_eq!(dm_bad.message, "数据迁移令牌不是有效 UUID。");
        let rs_bad = RESTORE_DOMAIN.canonical_token("../escape").unwrap_err();
        assert_eq!(rs_bad.message, "恢复令牌不是有效的规范 UUID。");
    }

    #[test]
    fn operation_dir_creation_and_boundary_checks_enforce_domain_codes() {
        let scratch = tempfile::tempdir().unwrap();
        let op_id = Uuid::now_v7().to_string();

        let dm_op = DATA_MOVE_DOMAIN
            .create_operation_dir(scratch.path(), &op_id)
            .unwrap();
        let dm_root = scratch.path().join(".data-move");
        assert_eq!(
            DATA_MOVE_DOMAIN
                .checked_operation_dir(&dm_root, &op_id)
                .unwrap(),
            fs::canonicalize(&dm_op).unwrap()
        );
        let escape_err = DATA_MOVE_DOMAIN
            .checked_operation_dir(&dm_root, "..")
            .expect_err("父目录逃逸必须被拦截");
        assert_eq!(escape_err.code, "DATA_MOVE_OPERATION_PATH_INVALID");

        let rs_op = RESTORE_DOMAIN
            .create_operation_dir(scratch.path(), &op_id)
            .unwrap();
        let rs_root = scratch.path().join(".restore");
        assert_eq!(
            RESTORE_DOMAIN
                .checked_operation_dir(&rs_root, &op_id)
                .unwrap(),
            fs::canonicalize(&rs_op).unwrap()
        );
        let rs_escape_err = RESTORE_DOMAIN
            .checked_operation_dir(&rs_root, "..")
            .expect_err("恢复目录逃逸必须被拦截");
        assert_eq!(rs_escape_err.code, "RESTORE_OPERATION_PATH_INVALID");
    }

    #[test]
    fn json_state_roundtrip_enforces_domain_error_codes_and_deny_unknown_fields() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("state.json");
        let state = SampleState {
            operation_id: Uuid::now_v7().to_string(),
            step: 2,
        };

        assert_eq!(
            RESTORE_DOMAIN
                .read_json_if_exists::<SampleState>(&path)
                .unwrap(),
            None
        );

        DATA_MOVE_DOMAIN.write_json_new(&path, &state).unwrap();
        assert_eq!(
            DATA_MOVE_DOMAIN.read_json::<SampleState>(&path).unwrap(),
            state
        );
        assert_eq!(
            RESTORE_DOMAIN
                .read_json_if_exists::<SampleState>(&path)
                .unwrap(),
            Some(state.clone())
        );

        let exists_dm = DATA_MOVE_DOMAIN.write_json_new(&path, &state).unwrap_err();
        assert_eq!(exists_dm.code, "DATA_MOVE_STATE_EXISTS");
        let exists_rs = RESTORE_DOMAIN.write_json_new(&path, &state).unwrap_err();
        assert_eq!(exists_rs.code, "RESTORE_STATE_EXISTS");

        // 未知字段应触发 deny_unknown_fields 并映射至各自领域的 JSON 解析错误码
        let unknown_field = scratch.path().join("unknown.json");
        fs::write(
            &unknown_field,
            br#"{"operationId":"018f4c1a-1234-7abc-8def-0123456789ab","step":1,"extra":true}"#,
        )
        .unwrap();
        assert_eq!(
            DATA_MOVE_DOMAIN
                .read_json::<SampleState>(&unknown_field)
                .unwrap_err()
                .code,
            "DATA_MOVE_STATE_INVALID"
        );
        assert_eq!(
            RESTORE_DOMAIN
                .read_json::<SampleState>(&unknown_field)
                .unwrap_err()
                .code,
            "RESTORE_JSON_INVALID"
        );

        // 超过 2 MiB 安全上限的状态文件必须被拒收
        let oversized = scratch.path().join("oversized.json");
        fs::write(&oversized, vec![b' '; (MAX_STATE_BYTES as usize) + 1]).unwrap();
        assert_eq!(
            DATA_MOVE_DOMAIN
                .read_json::<SampleState>(&oversized)
                .unwrap_err()
                .code,
            "DATA_MOVE_STATE_INVALID"
        );
        assert_eq!(
            RESTORE_DOMAIN
                .read_json_if_exists::<SampleState>(&oversized)
                .unwrap_err()
                .code,
            "RESTORE_STATE_INVALID"
        );
    }

    #[test]
    fn rename_into_new_target_rejects_existing_destination_and_moves_cleanly() {
        let scratch = tempfile::tempdir().unwrap();
        let src = scratch.path().join("src.bin");
        let existing = scratch.path().join("existing.bin");
        let dst = scratch.path().join("dst.bin");
        fs::write(&src, b"payload").unwrap();
        fs::write(&existing, b"occupied").unwrap();

        let exists_err = rename_into_new_target(
            &src,
            &existing,
            &[10],
            "RESTORE_RENAME_TARGET_EXISTS",
            "恢复切换目标已存在",
            "RESTORE_RENAME_FAILED",
        )
        .unwrap_err();
        assert_eq!(exists_err.code, "RESTORE_RENAME_TARGET_EXISTS");

        rename_into_new_target(
            &src,
            &dst,
            &[10],
            "RESTORE_RENAME_TARGET_EXISTS",
            "恢复切换目标已存在",
            "RESTORE_RENAME_FAILED",
        )
        .unwrap();
        assert!(!src.exists());
        assert_eq!(fs::read(&dst).unwrap(), b"payload");
    }
}
