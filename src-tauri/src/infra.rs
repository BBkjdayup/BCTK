//! 桌面端共享安全与基础原语模块。
//!
//! 统一承载文件系统重解析点判定、文件落盘同步、UNIX 毫秒时间戳、十六进制编码、
//! 语义分离的 UUID 解析/规范化、SQLite 唯一约束识别与 Excel 列名转换，
//! 避免各业务模块重复维护高危安全检查或出现同名不同义实现。

use std::{
    fs::{Metadata, OpenOptions},
    io,
    path::Path,
    time::{SystemTime, SystemTimeError, UNIX_EPOCH},
};

use uuid::Uuid;

/// 判断文件系统元数据是否为符号链接或 Windows 重解析点（含目录联接点与挂载点）。
pub(crate) fn is_symlink_or_reparse_point(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_type().is_symlink()
            || (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// 以读写方式打开文件并强制将文件数据及元数据刷写至磁盘。
pub(crate) fn sync_file(path: &Path) -> io::Result<()> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?
        .sync_all()
}

/// 获取当前 UNIX 毫秒时间戳（`i64`，超出范围时饱和至 `i64::MAX`）。
///
/// 当系统时钟早于 1970-01-01 时返回 `SystemTimeError`，供关键迁移或恢复流程显式拦截异常时钟。
pub(crate) fn unix_timestamp_millis() -> Result<i64, SystemTimeError> {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH)?;
    Ok(elapsed.as_millis().min(i64::MAX as u128) as i64)
}

/// 获取当前 UNIX 毫秒时间戳（`i64`），系统时钟早于 1970-01-01 时回退为 `0`。
pub(crate) fn now_millis_i64() -> i64 {
    unix_timestamp_millis().unwrap_or(0)
}

/// 获取当前 UNIX 毫秒时间戳（`u64`，超出范围时饱和至 `u64::MAX`），系统时钟异常时回退为 `0`。
pub(crate) fn now_millis_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

/// 将字节切片编码为小写十六进制字符串。
pub(crate) fn lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    output
}

/// 严格解析标准 36 字符小写带连字符 UUID。
///
/// 仅接受形如 `018f4c1a-1234-7abc-8def-0123456789ab` 的规范表示，
/// 拒绝任何首尾空白、大写字母、32 位无连字符形式或花括号形式。
pub(crate) fn parse_strict_canonical_uuid(value: &str) -> Option<String> {
    Uuid::parse_str(value)
        .ok()
        .map(|parsed| parsed.to_string())
        .filter(|canonical| canonical == value)
}

/// 宽松解析 UUID 并规范化为标准 36 字符小写带连字符格式。
///
/// 拒绝包含前导或尾随空白字符的输入，但接受大写字母、32 位无连字符或花括号形式，
/// 并统一输出规范小写字符串。
pub(crate) fn normalize_uuid(value: &str) -> Option<String> {
    if value.trim() != value {
        return None;
    }
    Uuid::parse_str(value).ok().map(|parsed| parsed.to_string())
}

/// 判断 SQLx 错误是否为 SQLite 主键或唯一约束冲突
/// （`SQLITE_CONSTRAINT_PRIMARYKEY = 1555` 或 `SQLITE_CONSTRAINT_UNIQUE = 2067`）。
pub(crate) fn is_sqlite_unique_violation(error: &sqlx::Error) -> bool {
    let sqlx::Error::Database(db_error) = error else {
        return false;
    };
    matches!(db_error.code().as_deref(), Some("1555" | "2067"))
        || db_error.message().contains("UNIQUE constraint failed")
}

/// 将 1-based Excel 列序号转换为大写列名（例如 `1 -> "A"`、`26 -> "Z"`、`27 -> "AA"`，`0 -> ""`）。
pub(crate) fn excel_column_label(mut index: usize) -> String {
    let mut label = String::new();
    while index > 0 {
        index -= 1;
        label.push(char::from(b'A' + (index % 26) as u8));
        index /= 26;
    }
    label.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[cfg(windows)]
    fn create_test_dir_link(target: &Path, link: &Path) {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .expect("failed to invoke mklink /J");
        assert!(status.success(), "mklink /J must succeed on NTFS");
    }

    #[cfg(unix)]
    fn create_test_dir_link(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).expect("symlink creation must succeed");
    }

    fn remove_test_dir_link(link: &Path) {
        #[cfg(windows)]
        let _ = fs::remove_dir(link);
        #[cfg(not(windows))]
        let _ = fs::remove_file(link);
    }

    #[test]
    fn parse_strict_canonical_uuid_accepts_only_lowercase_hyphenated_uuid() {
        let canonical = "018f4c1a-1234-7abc-8def-0123456789ab";
        assert_eq!(
            parse_strict_canonical_uuid(canonical),
            Some(canonical.to_owned())
        );

        for rejected in [
            "018F4C1A-1234-7ABC-8DEF-0123456789AB",
            "018f4c1a12347abc8def0123456789ab",
            "{018f4c1a-1234-7abc-8def-0123456789ab}",
            " 018f4c1a-1234-7abc-8def-0123456789ab",
            "018f4c1a-1234-7abc-8def-0123456789ab ",
            "not-a-uuid",
            "",
        ] {
            assert_eq!(
                parse_strict_canonical_uuid(rejected),
                None,
                "strict parser must reject {rejected:?}"
            );
        }
    }

    #[test]
    fn normalize_uuid_normalizes_variants_and_rejects_surrounding_whitespace() {
        let canonical = "018f4c1a-1234-7abc-8def-0123456789ab";
        for accepted in [
            canonical,
            "018F4C1A-1234-7ABC-8DEF-0123456789AB",
            "018f4c1a12347abc8def0123456789ab",
            "018F4C1A12347ABC8DEF0123456789AB",
            "{018f4c1a-1234-7abc-8def-0123456789ab}",
            "{018F4C1A-1234-7ABC-8DEF-0123456789AB}",
        ] {
            assert_eq!(
                normalize_uuid(accepted),
                Some(canonical.to_owned()),
                "normalize_uuid must accept {accepted:?}"
            );
        }

        for rejected in [
            " 018f4c1a-1234-7abc-8def-0123456789ab",
            "018f4c1a-1234-7abc-8def-0123456789ab\n",
            "\t018f4c1a-1234-7abc-8def-0123456789ab",
            "not-a-uuid",
            "",
        ] {
            assert_eq!(
                normalize_uuid(rejected),
                None,
                "normalize_uuid must reject {rejected:?}"
            );
        }
    }

    #[test]
    fn lower_hex_encodes_empty_and_boundary_bytes() {
        assert_eq!(lower_hex(b""), "");
        assert_eq!(
            lower_hex(&[0x00, 0x09, 0x0a, 0x5c, 0x7f, 0xff]),
            "00090a5c7fff"
        );
    }

    #[test]
    fn excel_column_label_matches_one_based_spreadsheet_columns() {
        assert_eq!(excel_column_label(0), "");
        assert_eq!(excel_column_label(1), "A");
        assert_eq!(excel_column_label(26), "Z");
        assert_eq!(excel_column_label(27), "AA");
        assert_eq!(excel_column_label(52), "AZ");
        assert_eq!(excel_column_label(53), "BA");
        assert_eq!(excel_column_label(702), "ZZ");
        assert_eq!(excel_column_label(703), "AAA");
    }

    #[test]
    fn timestamps_and_sync_file_work_on_regular_files() {
        let millis = unix_timestamp_millis().expect("system clock should be after UNIX_EPOCH");
        assert!(millis > 0);
        assert!(now_millis_i64() > 0);
        assert!(now_millis_u64() > 0);

        let scratch = tempfile::tempdir().unwrap();
        let regular_file = scratch.path().join("sample.bin");
        fs::write(&regular_file, b"payload").unwrap();
        assert!(sync_file(&regular_file).is_ok());
        assert!(sync_file(&scratch.path().join("missing.bin")).is_err());
    }

    #[test]
    fn is_symlink_or_reparse_point_distinguishes_regular_paths_and_links() {
        let scratch = tempfile::tempdir().unwrap();
        let regular_dir = scratch.path().join("real-dir");
        let regular_file = scratch.path().join("real-file.txt");
        let link_dir = scratch.path().join("linked-dir");

        fs::create_dir(&regular_dir).unwrap();
        fs::write(&regular_file, b"ok").unwrap();
        create_test_dir_link(&regular_dir, &link_dir);

        let dir_meta = fs::symlink_metadata(&regular_dir).unwrap();
        let file_meta = fs::symlink_metadata(&regular_file).unwrap();
        let link_meta = fs::symlink_metadata(&link_dir).unwrap();

        assert!(!is_symlink_or_reparse_point(&dir_meta));
        assert!(!is_symlink_or_reparse_point(&file_meta));
        assert!(is_symlink_or_reparse_point(&link_meta));

        remove_test_dir_link(&link_dir);
    }
}
