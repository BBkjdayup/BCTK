//! Excel（XLSX）压缩包与内部工作簿、关系、共享字符串、样式及工作表的流式安全预检。

use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap, HashSet},
    io::{BufReader, Cursor, Read, Seek},
};

use quick_xml::{Reader as XmlReader, events::Event};
use zip::ZipArchive;

use crate::api::models::{CommandError, CommandResult};

use super::{
    MAX_XLSX_PARTS, MAX_XLSX_SHEETS, MAX_XLSX_UNCOMPRESSED_BYTES,
    reader::{MAX_SCANNED_RAW_CELLS, MAX_SCANNED_TEXT_BYTES, MAX_SINGLE_CELL_RAW_BYTES},
};

pub(super) const MAX_SHARED_STRINGS_UNIQUE_COUNT: u64 = MAX_SCANNED_RAW_CELLS as u64;
const MAX_SHARED_STRINGS_TOTAL_COUNT: u64 = 50_000_000;
const MAX_SHARED_STRINGS_PART_BYTES: u64 = 64 * 1024 * 1024;
const SHARED_STRINGS_MIN_BYTES_PER_ENTRY: u64 = 4;
const SHARED_STRINGS_BASE_SLACK: u64 = 4_096;
const MAX_SHARED_STRINGS_HEADER_SCAN_BYTES: u64 = 1024 * 1024;
const MAX_WORKBOOK_PART_BYTES: u64 = 8 * 1024 * 1024;
pub(super) const MAX_WORKBOOK_DEFINED_NAMES: usize = 10_000;
const MAX_THEME_PART_BYTES: u64 = 8 * 1024 * 1024;
const MAX_STYLES_PART_BYTES: u64 = 8 * 1024 * 1024;
const MAX_STYLES_SECTION_ENTRIES: usize = 65_536;
const MAX_STYLES_TOTAL_ELEMENTS: usize = 512_000;
const MAX_STYLES_ATTR_BYTES: usize = 4_096;
const MAX_STYLES_ESTIMATED_CLONE_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_EXCEL_ROWS: u32 = 1_048_576;
pub(super) const MAX_EXCEL_COLS: u32 = 16_384;
const MAX_WORKSHEET_HEADER_SCAN_BYTES: u64 = 1024 * 1024;
const MAX_RELS_PART_BYTES: u64 = 4 * 1024 * 1024;
pub(super) fn preflight_archive(bytes: &[u8]) -> CommandResult<()> {
    let archive_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let mut cursor = Cursor::new(bytes);
    let central_directory =
        crate::zip_guard::inspect_zip_central_directory(&mut cursor, archive_bytes, MAX_XLSX_PARTS)
            .map_err(|error| {
                CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    format!("Excel 文件不是有效的 Open XML 工作簿：{error}"),
                )
            })?;
    if central_directory.exceeds_max_entries
        || central_directory.total_entries == 0
        || central_directory.total_entries > MAX_XLSX_PARTS
    {
        return Err(CommandError::new(
            "XLSX_PART_COUNT_INVALID",
            format!("Excel 文件部件数量必须在 1 到 {MAX_XLSX_PARTS} 之间。"),
        ));
    }
    if central_directory.prepended_bytes != 0 {
        return Err(CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            "Excel 文件在归档头之前包含未声明的前导数据，已停止读取。",
        ));
    }
    if central_directory.has_duplicate_raw_names() {
        return Err(CommandError::new(
            "XLSX_ARCHIVE_DUPLICATE_PART",
            "Excel 文件包含重复部件，已停止读取。",
        ));
    }
    if central_directory.has_ambiguous_legacy_encoding {
        return Err(CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            "Excel 文件包含未声明 UTF-8 标志或含非法 UTF-8 字节的非 ASCII 部件名，存在跨解析器解码分歧，已停止读取。",
        ));
    }
    let mut archive =
        crate::zip_guard::open_zip_archive_known_zero(Cursor::new(bytes)).map_err(|error| {
            CommandError::new(
                "XLSX_ARCHIVE_INVALID",
                format!("Excel 文件不是有效的 Open XML 工作簿：{error}"),
            )
        })?;
    if archive.central_directory_start() != central_directory.central_directory_offset {
        return Err(CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            "Excel 文件中央目录位置与安全预检不一致，已停止读取。",
        ));
    }
    if archive.offset() != 0 {
        return Err(CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            "Excel 文件在归档头之前包含未声明的前导数据，已停止读取。",
        ));
    }
    if archive.is_empty() || archive.len() > MAX_XLSX_PARTS {
        return Err(CommandError::new(
            "XLSX_PART_COUNT_INVALID",
            format!("Excel 文件部件数量必须在 1 到 {MAX_XLSX_PARTS} 之间。"),
        ));
    }
    if archive.len() != central_directory.total_entries {
        return Err(CommandError::new(
            "XLSX_ARCHIVE_DUPLICATE_PART",
            "Excel 文件包含重复部件，已停止读取。",
        ));
    }
    if crate::zip_guard::check_archive_entry_ranges_and_overlap(
        &mut archive,
        central_directory.central_directory_offset,
        archive_bytes,
    )
    .map_err(|error| {
        CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            format!("无法检查 Excel 归档结构：{error}"),
        )
    })? {
        return Err(CommandError::new(
            "XLSX_ARCHIVE_OVERLAPPING_ENTRIES",
            "Excel 文件包含重叠的压缩条目，已停止读取。",
        ));
    }
    // 第一遍零解压元数据预检：检查加密、符号链接、路径安全、ASCII 大小写判重、声明总大小与真实 header_start。
    let mut declared_uncompressed = 0u64;
    let mut part_indices: HashMap<String, usize> = HashMap::with_capacity(archive.len());
    let mut min_archive_header_start: Option<u64> = None;
    for index in 0..archive.len() {
        let part = archive.by_index_raw(index).map_err(|error| {
            CommandError::new(
                "XLSX_ARCHIVE_INVALID",
                format!("无法检查 Excel 部件：{error}"),
            )
        })?;
        let header_start = part.header_start();
        min_archive_header_start =
            Some(min_archive_header_start.map_or(header_start, |min| min.min(header_start)));
        if part.encrypted() {
            return Err(CommandError::new(
                "XLSX_ARCHIVE_ENCRYPTED_PART",
                "Excel 文件包含加密部件，暂不支持读取。",
            ));
        }
        if part.is_symlink() {
            return Err(CommandError::new(
                "XLSX_ARCHIVE_SYMLINK_PART",
                "Excel 文件包含符号链接部件，已停止读取。",
            ));
        }
        if part.enclosed_name().is_none() {
            return Err(CommandError::new(
                "XLSX_ARCHIVE_PATH_UNSAFE",
                "Excel 文件包含不安全的内部路径。",
            ));
        }
        let name = validate_xlsx_entry_path(part.name_raw(), part.name(), part.is_dir())?;
        if part_indices.insert(name, index).is_some() {
            return Err(CommandError::new(
                "XLSX_ARCHIVE_DUPLICATE_PART",
                "Excel 文件包含重复或仅大小写不同的部件，已停止读取。",
            ));
        }
        declared_uncompressed = declared_uncompressed.saturating_add(part.size());
        if declared_uncompressed > MAX_XLSX_UNCOMPRESSED_BYTES {
            return Err(CommandError::new(
                "XLSX_ARCHIVE_TOO_LARGE",
                "Excel 文件解压后的内容超过 512 MB 安全上限。",
            ));
        }
    }
    if min_archive_header_start.is_some_and(|offset| offset > 0) {
        return Err(CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            "Excel 文件在归档头之前包含未声明的前导数据，已停止读取。",
        ));
    }
    if !part_indices.contains_key("[content_types].xml")
        || !part_indices.contains_key("xl/workbook.xml")
    {
        return Err(CommandError::new(
            "XLSX_REQUIRED_PART_MISSING",
            "Excel 文件缺少必要的工作簿部件。",
        ));
    }
    // 第二遍流式解压核验实际字节数，防止伪造 ZIP 头绕过上限引发解压炸弹，
    // 同时记录每个部件的实际解压长度，供共享字符串表 `<sst uniqueCount>` 上界核验使用。
    let mut total_uncompressed = 0u64;
    let mut part_actual_bytes = vec![0u64; archive.len()];
    let mut scratch = [0u8; 64 * 1024];
    for (index, actual_slot) in part_actual_bytes.iter_mut().enumerate() {
        let mut part = archive.by_index(index).map_err(|error| {
            CommandError::new(
                "XLSX_ARCHIVE_INVALID",
                format!("无法解压检查 Excel 部件：{error}"),
            )
        })?;
        loop {
            let read_len = part.read(&mut scratch).map_err(|error| {
                CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    format!("无法解压检查 Excel 部件：{error}"),
                )
            })?;
            if read_len == 0 {
                break;
            }
            let chunk = read_len as u64;
            *actual_slot = actual_slot.saturating_add(chunk);
            total_uncompressed = total_uncompressed.saturating_add(chunk);
            if total_uncompressed > MAX_XLSX_UNCOMPRESSED_BYTES {
                return Err(CommandError::new(
                    "XLSX_ARCHIVE_TOO_LARGE",
                    "Excel 文件解压后的内容超过 512 MB 安全上限。",
                ));
            }
        }
    }
    // 第三遍安全预检：在进入 calamine::Xlsx::new 前分别检验：
    // 1. 全部 workbook / theme 部件体积、<sheet>/<definedName> 数量及核心关系合法性；
    // 2. 全部 sharedStrings 部件体积、根 <sst>、uniqueCount/count 及实际 <si> 数量上界；
    // 3. 全部 styles 部件体积、各表项计数、属性长度及二次方克隆估算（防 read_styles OOM）；
    // 4. 全部工作表完整流式扫描（<dimension>、共享公式 <f ref>、行列坐标边界与单元格计数上限）。
    preflight_workbook_parts(&mut archive, &part_indices, &part_actual_bytes)?;
    preflight_shared_strings_parts(&mut archive, &part_indices, &part_actual_bytes)?;
    preflight_styles_parts(&mut archive, &part_indices, &part_actual_bytes)?;
    preflight_worksheets(&mut archive, &part_indices, &part_actual_bytes)?;
    Ok(())
}

/// 严格校验 `.xlsx` 归档条目的原始 UTF-8 与有效路径，消除 `enclosed_name()` 折叠、Windows 盘符、
/// 首尾空白及路径分隔符带来的跨解析器路径分歧，并返回统一小写主键。
fn validate_xlsx_entry_path(
    raw_bytes: &[u8],
    effective_name: &str,
    is_dir: bool,
) -> CommandResult<String> {
    let raw_name = std::str::from_utf8(raw_bytes).map_err(|_| {
        CommandError::new(
            "XLSX_ARCHIVE_PATH_UNSAFE",
            "Excel 文件包含非 UTF-8 编码的内部路径。",
        )
    })?;
    for candidate in [raw_name, effective_name] {
        if candidate.is_empty()
            || candidate != candidate.trim()
            || candidate.starts_with('/')
            || candidate.contains('\\')
            || candidate.contains(':')
            || candidate.contains('?')
            || candidate.contains('#')
            || candidate.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            return Err(CommandError::new(
                "XLSX_ARCHIVE_PATH_UNSAFE",
                "Excel 文件包含不安全的内部路径（禁止空路径、首尾空白、反斜杠、盘符、前导斜杠或控制字符）。",
            ));
        }
        let lower = candidate.to_ascii_lowercase();
        if lower.contains("%00") || lower.contains("%2f") || lower.contains("%5c") {
            return Err(CommandError::new(
                "XLSX_ARCHIVE_PATH_UNSAFE",
                "Excel 文件包含非法百分号编码路径。",
            ));
        }
        let body = if let Some(stripped) = candidate.strip_suffix('/') {
            if !is_dir {
                return Err(CommandError::new(
                    "XLSX_ARCHIVE_PATH_UNSAFE",
                    "Excel 文件非目录条目不得以斜杠结尾。",
                ));
            }
            stripped
        } else {
            candidate
        };
        if body.is_empty()
            || body.split('/').any(|segment| {
                segment.is_empty() || segment == "." || segment == ".." || segment != segment.trim()
            })
        {
            return Err(CommandError::new(
                "XLSX_ARCHIVE_PATH_UNSAFE",
                "Excel 文件包含空路径段、`.`、`..` 或带首尾空白的内部路径段。",
            ));
        }
    }
    Ok(effective_name.to_ascii_lowercase())
}

/// 判定关系类型末段短名是否属于 Excel 核心工作簿/工作表/资源部件关系。
/// 使用 `rsplit('/').next()` 与 `calamine-0.38.0` 的 `split('/').next_back()` 严格对称，
/// 同时覆盖完整 URI 与不含前导 `/` 的短名（如 `"worksheet"`）。
fn is_core_xlsx_rel_type(rel_type_lower: &str) -> bool {
    matches!(
        rel_type_lower.rsplit('/').next(),
        Some(
            "officedocument"
                | "worksheet"
                | "chartsheet"
                | "dialogsheet"
                | "sharedstrings"
                | "styles"
                | "theme"
        )
    )
}

/// 将 OPC 关系文件中的 `Target` 解析为规范化小写归档内路径（统一使用 `/` 分隔），
/// 越过归档根目录的相对路径返回 `None`。
fn resolve_opc_relative_target(base_dir: &str, target: &str) -> Option<String> {
    let normalized = target.trim().replace('\\', "/");
    if normalized.is_empty() {
        return None;
    }
    let combined = if let Some(abs) = normalized.strip_prefix('/') {
        abs.to_owned()
    } else if base_dir.is_empty() {
        normalized
    } else {
        format!("{base_dir}{normalized}")
    };
    let mut segments: Vec<&str> = Vec::new();
    for segment in combined.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        return None;
    }
    Some(segments.join("/").to_ascii_lowercase())
}

/// 判断 XML 属性名是否为命名空间声明（`xmlns` 或 `xmlns:*`），此类声明不属于业务或安全属性。
fn is_xmlns_declaration(raw_key: &[u8]) -> bool {
    raw_key == b"xmlns" || raw_key.starts_with(b"xmlns:")
}

/// 严格匹配无前缀且不可重复的 XML 属性：
/// - 跳过命名空间声明（`xmlns` / `xmlns:*`）；
/// - 若属性本地名命中 `target` 但携带任意前缀（如 `x:Type`、`x:TargetMode`、`x:r`），立即返回 `XLSX_ARCHIVE_INVALID`；
/// - 若同标签上重复出现同一无前缀属性，立即返回 `XLSX_ARCHIVE_INVALID`。
fn match_unbound_unique_attr(
    attr_key: quick_xml::name::QName<'_>,
    target: &[u8],
    already_seen: bool,
    context: &str,
) -> CommandResult<bool> {
    let raw = attr_key.as_ref();
    if is_xmlns_declaration(raw) {
        return Ok(false);
    }
    if attr_key.local_name().as_ref() != target {
        return Ok(false);
    }
    if raw != target {
        return Err(CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            format!(
                "Excel {context} 包含带命名空间前缀的歧义属性“{}”，已停止读取。",
                String::from_utf8_lossy(raw)
            ),
        ));
    }
    if already_seen {
        return Err(CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            format!(
                "Excel {context} 包含重复的“{}”属性，已停止读取。",
                String::from_utf8_lossy(target)
            ),
        ));
    }
    Ok(true)
}

/// 读取受限大小的 `.rels` 部件，校验全部 `<Relationship>` 的命名空间声明、属性唯一性与 `Id` 唯一性，
/// 对满足核心关系类型或 `should_collect(id, trimmed_id, rel_type_lower)` 的条目执行严格内部目标校验，
/// 并返回所有命中 `should_collect` 的 `Target` 列表。
fn extract_rels_targets<R, F>(
    archive: &mut ZipArchive<R>,
    index: usize,
    mut should_collect: F,
) -> CommandResult<Vec<String>>
where
    R: Read + Seek,
    F: FnMut(&str, &str, Option<&str>) -> bool,
{
    let part = archive.by_index(index).map_err(|error| {
        CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            format!("无法读取 Excel 关系部件：{error}"),
        )
    })?;
    let mut bytes = Vec::new();
    let copied = part
        .take(MAX_RELS_PART_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| {
            CommandError::new(
                "XLSX_ARCHIVE_INVALID",
                format!("无法读取 Excel 关系部件：{error}"),
            )
        })? as u64;
    if copied > MAX_RELS_PART_BYTES {
        return Err(CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            "Excel 关系部件体积超过安全上限，已停止读取。",
        ));
    }
    let mut reader = XmlReader::from_reader(bytes.as_slice());
    reader.config_mut().check_end_names = false;
    reader.config_mut().check_comments = false;
    let mut buf = Vec::with_capacity(256);
    let mut targets = Vec::new();
    let mut seen_rel_ids: HashSet<String> = HashSet::new();
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::DocType(_)) => {
                return Err(CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    "Excel 关系部件包含不允许的 DOCTYPE 声明，已停止读取。",
                ));
            }
            Ok(Event::Start(ref e) | Event::Empty(ref e))
                if e.local_name().as_ref() == b"Relationship" =>
            {
                let mut rel_id: Option<String> = None;
                let mut rel_type_raw: Option<String> = None;
                let mut rel_type: Option<String> = None;
                let mut target_raw: Option<String> = None;
                let mut target: Option<String> = None;
                let mut target_mode: Option<String> = None;
                for attr in e.attributes() {
                    let attr = attr.map_err(|error| {
                        CommandError::new(
                            "XLSX_ARCHIVE_INVALID",
                            format!("Excel 关系部件属性无效：{error}"),
                        )
                    })?;
                    let raw_key = attr.key.as_ref();
                    if matches!(
                        raw_key,
                        b"xmlns:Id" | b"xmlns:Type" | b"xmlns:Target" | b"xmlns:TargetMode"
                    ) {
                        return Err(CommandError::new(
                            "XLSX_ARCHIVE_INVALID",
                            format!(
                                "Excel 关系部件包含歧义命名空间声明“{}”，已停止读取。",
                                String::from_utf8_lossy(raw_key)
                            ),
                        ));
                    }
                    if is_xmlns_declaration(raw_key) {
                        continue;
                    }
                    let local = attr.key.local_name();
                    let local_bytes = local.as_ref();
                    if matches!(local_bytes, b"Id" | b"Type" | b"Target" | b"TargetMode")
                        && raw_key != local_bytes
                    {
                        return Err(CommandError::new(
                            "XLSX_ARCHIVE_INVALID",
                            format!(
                                "Excel 关系部件包含带命名空间前缀的歧义属性“{}”，已停止读取。",
                                String::from_utf8_lossy(raw_key)
                            ),
                        ));
                    }
                    let raw = std::str::from_utf8(attr.value.as_ref()).map_err(|_| {
                        CommandError::new(
                            "XLSX_ARCHIVE_INVALID",
                            "Excel 关系部件包含非法 UTF-8 属性值。",
                        )
                    })?;
                    let val = quick_xml::escape::unescape(raw).map_err(|error| {
                        CommandError::new(
                            "XLSX_ARCHIVE_INVALID",
                            format!("Excel 关系部件属性反转义失败：{error}"),
                        )
                    })?;
                    match local_bytes {
                        b"Id" => {
                            if rel_id.is_some() {
                                return Err(CommandError::new(
                                    "XLSX_ARCHIVE_INVALID",
                                    "Excel 关系部件包含重复的 Id 属性，已停止读取。",
                                ));
                            }
                            rel_id = Some(val.into_owned());
                        }
                        b"Type" => {
                            if rel_type.is_some() {
                                return Err(CommandError::new(
                                    "XLSX_ARCHIVE_INVALID",
                                    "Excel 关系部件包含重复的 Type 属性，已停止读取。",
                                ));
                            }
                            rel_type_raw = Some(raw.to_owned());
                            rel_type = Some(val.into_owned());
                        }
                        b"Target" => {
                            if target.is_some() {
                                return Err(CommandError::new(
                                    "XLSX_ARCHIVE_INVALID",
                                    "Excel 关系部件包含重复的 Target 属性，已停止读取。",
                                ));
                            }
                            target_raw = Some(raw.to_owned());
                            target = Some(val.into_owned());
                        }
                        b"TargetMode" => {
                            if target_mode.is_some() {
                                return Err(CommandError::new(
                                    "XLSX_ARCHIVE_INVALID",
                                    "Excel 关系部件包含重复的 TargetMode 属性，已停止读取。",
                                ));
                            }
                            target_mode = Some(val.into_owned());
                        }
                        _ => {}
                    }
                }
                let Some(id) = rel_id.as_deref() else {
                    return Err(CommandError::new(
                        "XLSX_ARCHIVE_INVALID",
                        "Excel 关系部件缺少 Id 属性，已停止读取。",
                    ));
                };
                let trimmed_id = id.trim();
                if trimmed_id.is_empty() {
                    return Err(CommandError::new(
                        "XLSX_ARCHIVE_INVALID",
                        "Excel 关系部件包含空或纯空白的 Id 属性，已停止读取。",
                    ));
                }
                if !seen_rel_ids.insert(trimmed_id.to_owned()) {
                    return Err(CommandError::new(
                        "XLSX_ARCHIVE_INVALID",
                        "Excel 关系部件包含重复的 Relationship Id，已停止读取。",
                    ));
                }
                let rel_type_lower = rel_type.as_deref().map(str::to_ascii_lowercase);
                let is_core = rel_type_lower.as_deref().is_some_and(is_core_xlsx_rel_type);
                let matches_target = should_collect(id, trimmed_id, rel_type_lower.as_deref());
                if is_core || matches_target {
                    // 核心关系与命中目标严禁使用 External 或其它非内部 TargetMode，防止被 calamine 照常打开而绕过预检。
                    if target_mode
                        .as_deref()
                        .is_some_and(|m| !m.eq_ignore_ascii_case("internal"))
                    {
                        return Err(CommandError::new(
                            "XLSX_ARCHIVE_INVALID",
                            "Excel 核心关系部件不允许使用 External 或非内部 TargetMode，已停止读取。",
                        ));
                    }
                    if rel_type_raw != rel_type
                        || rel_type.as_deref().is_some_and(|t| {
                            t != t.trim() || t.bytes().any(|b| b < 0x20 || b == 0x7f)
                        })
                    {
                        return Err(CommandError::new(
                            "XLSX_ARCHIVE_INVALID",
                            "Excel 核心关系部件包含非规范 Type 属性，已停止读取。",
                        ));
                    }
                    let Some(t) = target.as_deref() else {
                        return Err(CommandError::new(
                            "XLSX_ARCHIVE_INVALID",
                            "Excel 核心关系部件缺少 Target 属性，已停止读取。",
                        ));
                    };
                    if t.is_empty()
                        || target_raw.as_deref() != Some(t)
                        || t != t.trim()
                        || t.bytes().any(|b| b < 0x20 || b == 0x7f)
                        || t.contains('\\')
                    {
                        return Err(CommandError::new(
                            "XLSX_ARCHIVE_INVALID",
                            "Excel 核心关系部件包含非规范 Target 属性（含实体转义分叉、首尾空白、反斜杠或控制字符），已停止读取。",
                        ));
                    }
                    if matches_target {
                        targets.push(t.to_owned());
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(error) => {
                return Err(CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    format!("Excel 关系部件 XML 格式无效：{error}"),
                ));
            }
            _ => {}
        }
    }
    Ok(targets)
}

/// 读取受限大小的 `.rels` 部件并提取末段关系类型名匹配 `type_name_or_suffix_lower` 的内部 Relationship `Target`。
/// 同步校验每条 `<Relationship>` 均携带非空且在当前 `.rels` 内唯一的 `Id`，拒绝歧义前缀或缺失/重复 `Id`。
fn extract_internal_rels_targets<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    type_name_or_suffix_lower: &str,
) -> CommandResult<Vec<String>> {
    let expected_rel_name = type_name_or_suffix_lower
        .rsplit('/')
        .next()
        .unwrap_or(type_name_or_suffix_lower);
    extract_rels_targets(archive, index, |_id, _trimmed_id, rel_type_lower| {
        rel_type_lower.is_some_and(|t| t.rsplit('/').next() == Some(expected_rel_name))
    })
}

/// 解析 `<sst>` 的整数字段（支持实体反转义、去首尾空白与可选前导 `+` 号），防止借格式变体绕过预检。
fn parse_sst_non_negative_u64(raw_bytes: &[u8]) -> Result<u64, CommandError> {
    let raw = std::str::from_utf8(raw_bytes).map_err(|_| {
        CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            "Excel 共享字符串表头部包含非法 UTF-8 属性值。",
        )
    })?;
    let unescaped = quick_xml::escape::unescape(raw).map_err(|error| {
        CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            format!("Excel 共享字符串表头部属性无效：{error}"),
        )
    })?;
    let trimmed = unescaped.trim();
    let digits = trimmed.strip_prefix('+').unwrap_or(trimmed);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            "Excel 共享字符串表声明了非法的计数值，已停止读取。",
        ));
    }
    digits.parse::<u64>().map_err(|_| {
        CommandError::new(
            "XLSX_SHARED_STRINGS_LIMIT_EXCEEDED",
            "Excel 共享字符串表声明数量超出安全上限，已停止读取。",
        )
    })
}

/// 完整流式预检单个共享字符串表部件：
/// 1. 强制解压体积不超过 64 MiB；
/// 2. 严格校验首个根节点为小写 `<sst>` 及 `uniqueCount`/`count` 上界；
/// 3. 继续流式扫描完整部件，拒绝 `DOCTYPE` 并统计实际 `<si>` 元素数量（<= 2,000,000），防缺失 `uniqueCount` 时的 OOM。
fn validate_shared_strings_part<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    part_actual_bytes: u64,
) -> CommandResult<()> {
    if part_actual_bytes > MAX_SHARED_STRINGS_PART_BYTES {
        return Err(CommandError::new(
            "XLSX_SHARED_STRINGS_LIMIT_EXCEEDED",
            format!(
                "Excel 共享字符串表体积（{part_actual_bytes} 字节）超出安全上限（{MAX_SHARED_STRINGS_PART_BYTES} 字节），已停止读取。"
            ),
        ));
    }
    let part = archive.by_index(index).map_err(|error| {
        CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            format!("无法读取 Excel 共享字符串表：{error}"),
        )
    })?;
    let mut reader = XmlReader::from_reader(BufReader::new(
        part.take(MAX_SHARED_STRINGS_PART_BYTES.saturating_add(1)),
    ));
    reader.config_mut().check_end_names = false;
    reader.config_mut().check_comments = false;

    let size_bound = (part_actual_bytes / SHARED_STRINGS_MIN_BYTES_PER_ENTRY)
        .saturating_add(SHARED_STRINGS_BASE_SLACK);
    let max_unique_count = MAX_SHARED_STRINGS_UNIQUE_COUNT.min(size_bound);

    let mut buf = Vec::with_capacity(512);
    let mut saw_root = false;
    let mut si_count = 0u64;
    loop {
        let event_pos = reader.buffer_position();
        if !saw_root && event_pos > MAX_SHARED_STRINGS_HEADER_SCAN_BYTES {
            return Err(CommandError::new(
                "XLSX_ARCHIVE_INVALID",
                "Excel 共享字符串表缺少有效的 <sst> 根节点或头部超出扫描上限。",
            ));
        }
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::DocType(_)) => {
                return Err(CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    "Excel 共享字符串表包含不允许的 DOCTYPE 声明，已停止读取。",
                ));
            }
            Ok(Event::Start(ref e) | Event::Empty(ref e)) => {
                let local = e.local_name();
                let local_bytes = local.as_ref();
                if !saw_root {
                    // 首个元素即为根节点，必须严格区分大小写匹配 `b"sst"`，与 calamine-0.38.0 严格一致；
                    // 任何非小写 `<sst>` 根节点（例如 `<SST><sst uniqueCount="..."/></SST>`）一律立即拒收。
                    if local_bytes != b"sst" {
                        return Err(CommandError::new(
                            "XLSX_ARCHIVE_INVALID",
                            "Excel 共享字符串表根节点必须为小写 <sst>，已停止读取。",
                        ));
                    }
                    let mut unique_count_val: Option<CommandResult<u64>> = None;
                    let mut total_count_val: Option<CommandResult<u64>> = None;
                    for attr in e.attributes() {
                        let attr = attr.map_err(|error| {
                            CommandError::new(
                                "XLSX_ARCHIVE_INVALID",
                                format!("Excel 共享字符串表头部属性无效：{error}"),
                            )
                        })?;
                        if match_unbound_unique_attr(
                            attr.key,
                            b"uniqueCount",
                            unique_count_val.is_some(),
                            "共享字符串表 <sst>",
                        )? {
                            unique_count_val =
                                Some(parse_sst_non_negative_u64(attr.value.as_ref()));
                        } else if match_unbound_unique_attr(
                            attr.key,
                            b"count",
                            total_count_val.is_some(),
                            "共享字符串表 <sst>",
                        )? {
                            total_count_val = Some(parse_sst_non_negative_u64(attr.value.as_ref()));
                        }
                    }
                    if let Some(unique_count) = unique_count_val.transpose()?
                        && unique_count > max_unique_count
                    {
                        return Err(CommandError::new(
                            "XLSX_SHARED_STRINGS_LIMIT_EXCEEDED",
                            format!(
                                "Excel 共享字符串表声明的 uniqueCount（{unique_count}）超出安全上限（{max_unique_count}），已停止读取。"
                            ),
                        ));
                    }
                    if let Some(total_count) = total_count_val.transpose()?
                        && total_count > MAX_SHARED_STRINGS_TOTAL_COUNT
                    {
                        return Err(CommandError::new(
                            "XLSX_SHARED_STRINGS_LIMIT_EXCEEDED",
                            format!(
                                "Excel 共享字符串表声明的 count（{total_count}）超出安全上限（{MAX_SHARED_STRINGS_TOTAL_COUNT}），已停止读取。"
                            ),
                        ));
                    }
                    saw_root = true;
                } else if local_bytes == b"si" {
                    si_count = si_count.saturating_add(1);
                    if si_count > MAX_SHARED_STRINGS_UNIQUE_COUNT {
                        return Err(CommandError::new(
                            "XLSX_SHARED_STRINGS_LIMIT_EXCEEDED",
                            format!(
                                "Excel 共享字符串表实际 <si> 条目数量超出安全上限（{MAX_SHARED_STRINGS_UNIQUE_COUNT}），已停止读取。"
                            ),
                        ));
                    }
                }
            }
            Ok(Event::Eof) => {
                if !saw_root {
                    return Err(CommandError::new(
                        "XLSX_ARCHIVE_INVALID",
                        "Excel 共享字符串表缺少有效的 <sst> 根节点或头部超出扫描上限。",
                    ));
                }
                return Ok(());
            }
            Err(error) => {
                return Err(CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    format!("Excel 共享字符串表 XML 格式无效：{error}"),
                ));
            }
            _ => {}
        }
    }
}

/// 预检工作簿部件（`xl/workbook.xml` 及 `_rels/.rels` 指向的所有 `officeDocument` 目标）及 `theme*.xml`：
/// 拦截超大工作簿/主题部件、DOCTYPE、海量 `<sheet>`（> 20）及海量 `<definedName>`（> 10,000）引发的 OOM。
fn preflight_workbook_parts<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    part_indices: &HashMap<String, usize>,
    part_actual_bytes: &[u64],
) -> CommandResult<()> {
    let mut workbook_indices = BTreeSet::new();
    for (norm_name, &index) in part_indices {
        if norm_name == "workbook.xml" || norm_name.ends_with("/workbook.xml") {
            workbook_indices.insert(index);
        }
    }
    if let Some(&root_rels_idx) = part_indices.get("_rels/.rels") {
        for target in
            extract_internal_rels_targets(archive, root_rels_idx, "/relationships/officedocument")?
        {
            let resolved = resolve_opc_relative_target("", &target).ok_or_else(|| {
                CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    "Excel 根关系部件包含越界的 officeDocument 目标路径，已停止读取。",
                )
            })?;
            if let Some(&target_idx) = part_indices.get(&resolved) {
                workbook_indices.insert(target_idx);
            }
        }
    }

    for index in workbook_indices {
        let actual_bytes = part_actual_bytes[index];
        if actual_bytes > MAX_WORKBOOK_PART_BYTES {
            return Err(CommandError::new(
                "XLSX_ARCHIVE_TOO_LARGE",
                format!(
                    "Excel 工作簿定义部件体积（{actual_bytes} 字节）超出安全上限（{MAX_WORKBOOK_PART_BYTES} 字节），已停止读取。"
                ),
            ));
        }
        let part = archive.by_index(index).map_err(|error| {
            CommandError::new(
                "XLSX_ARCHIVE_INVALID",
                format!("无法读取 Excel 工作簿定义部件：{error}"),
            )
        })?;
        let mut reader = XmlReader::from_reader(BufReader::new(
            part.take(MAX_WORKBOOK_PART_BYTES.saturating_add(1)),
        ));
        reader.config_mut().check_end_names = false;
        reader.config_mut().check_comments = false;

        let mut buf = Vec::with_capacity(512);
        let mut sheet_count = 0usize;
        let mut defined_name_count = 0usize;
        loop {
            buf.clear();
            match reader.read_event_into(&mut buf) {
                Ok(Event::DocType(_)) => {
                    return Err(CommandError::new(
                        "XLSX_ARCHIVE_INVALID",
                        "Excel 工作簿定义部件包含不允许的 DOCTYPE 声明，已停止读取。",
                    ));
                }
                Ok(Event::Start(ref e) | Event::Empty(ref e)) => match e.local_name().as_ref() {
                    b"sheet" => {
                        sheet_count += 1;
                        if sheet_count > MAX_XLSX_SHEETS {
                            return Err(CommandError::new(
                                "XLSX_SHEET_COUNT_INVALID",
                                format!("Excel 工作表数量必须在 1 到 {MAX_XLSX_SHEETS} 之间。"),
                            ));
                        }
                    }
                    b"definedName" => {
                        defined_name_count += 1;
                        if defined_name_count > MAX_WORKBOOK_DEFINED_NAMES {
                            return Err(CommandError::new(
                                "XLSX_ARCHIVE_TOO_LARGE",
                                format!(
                                    "Excel 工作簿定义名称（definedName）数量超过安全上限（{MAX_WORKBOOK_DEFINED_NAMES}），已停止读取。"
                                ),
                            ));
                        }
                    }
                    _ => {}
                },
                Ok(Event::Eof) => break,
                Err(error) => {
                    return Err(CommandError::new(
                        "XLSX_ARCHIVE_INVALID",
                        format!("Excel 工作簿定义部件 XML 格式无效：{error}"),
                    ));
                }
                _ => {}
            }
        }
    }

    // 同时约束归档中全部 theme*.xml（根目录、默认目录及工作簿关系重定向目标）的解压体积上限（<= 8 MiB）。
    let mut theme_indices = BTreeSet::new();
    for (norm_name, &index) in part_indices {
        if (norm_name.starts_with("theme/")
            || norm_name.starts_with("xl/theme/")
            || norm_name.contains("/theme/"))
            && norm_name.ends_with(".xml")
        {
            theme_indices.insert(index);
        }
    }
    let workbook_rels = collect_workbook_rels_paths(archive, part_indices)?;
    for (base_dir, rels_path) in workbook_rels {
        let default_theme = format!("{base_dir}theme/theme1.xml");
        if let Some(&theme_idx) = part_indices.get(&default_theme) {
            theme_indices.insert(theme_idx);
        }
        let Some(&rels_idx) = part_indices.get(&rels_path) else {
            continue;
        };
        for target in extract_internal_rels_targets(archive, rels_idx, "/theme")? {
            let resolved = resolve_opc_relative_target(&base_dir, &target).ok_or_else(|| {
                CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    "Excel 工作簿关系部件包含越界的 theme 目标路径，已停止读取。",
                )
            })?;
            if let Some(&target_idx) = part_indices.get(&resolved) {
                theme_indices.insert(target_idx);
            }
        }
    }
    for index in theme_indices {
        let actual_bytes = part_actual_bytes[index];
        if actual_bytes > MAX_THEME_PART_BYTES {
            return Err(CommandError::new(
                "XLSX_ARCHIVE_TOO_LARGE",
                format!(
                    "Excel 主题部件体积（{actual_bytes} 字节）超出安全上限（{MAX_THEME_PART_BYTES} 字节），已停止读取。"
                ),
            ));
        }
    }

    Ok(())
}

/// 收集所有可能关联工作簿资源的关系文件路径 `(base_dir, rels_norm_path)`，
/// 覆盖默认的 `xl/_rels/workbook.xml.rels` 以及通过 `_rels/.rels` 重定向的任意自定义工作簿路径。
fn collect_workbook_rels_paths<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    part_indices: &HashMap<String, usize>,
) -> CommandResult<BTreeSet<(String, String)>> {
    let mut workbook_rels: BTreeSet<(String, String)> = BTreeSet::new();
    workbook_rels.insert(("xl/".to_owned(), "xl/_rels/workbook.xml.rels".to_owned()));
    if let Some(&root_rels_idx) = part_indices.get("_rels/.rels") {
        for target in
            extract_internal_rels_targets(archive, root_rels_idx, "/relationships/officedocument")?
        {
            if let Some(workbook_path) = resolve_opc_relative_target("", &target) {
                let (dir, name) = match workbook_path.rfind('/') {
                    Some(pos) => workbook_path.split_at(pos + 1),
                    None => ("", workbook_path.as_str()),
                };
                if !name.is_empty() {
                    let rels_path = format!("{dir}_rels/{name}.rels");
                    workbook_rels.insert((dir.to_owned(), rels_path));
                }
            }
        }
    }
    Ok(workbook_rels)
}

/// 发现并预检工作簿归档内全部可能的共享字符串表部件：
/// 1. 归档中所有规范化路径为 `sharedstrings.xml` 或以 `/sharedstrings.xml` 结尾的条目
///    （覆盖 `calamine-0.38.0` 基于 `_rels/.rels` 推导任意 `xl_path` 后拼接 `sharedStrings.xml` 的路径）；
/// 2. 通过 `_rels/.rels` -> `<workbook>.rels`（以及默认 `xl/_rels/workbook.xml.rels`）中
///    `sharedStrings` Relationship `Target` 引用的所有自定义命名共享字符串部件。
fn preflight_shared_strings_parts<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    part_indices: &HashMap<String, usize>,
    part_actual_bytes: &[u64],
) -> CommandResult<()> {
    let mut candidate_indices = BTreeSet::new();
    for (norm_name, &index) in part_indices {
        if norm_name == "sharedstrings.xml" || norm_name.ends_with("/sharedstrings.xml") {
            candidate_indices.insert(index);
        }
    }

    let workbook_rels = collect_workbook_rels_paths(archive, part_indices)?;
    for (base_dir, rels_path) in workbook_rels {
        let Some(&rels_idx) = part_indices.get(&rels_path) else {
            continue;
        };
        for target in extract_internal_rels_targets(archive, rels_idx, "/sharedstrings")? {
            let resolved = resolve_opc_relative_target(&base_dir, &target).ok_or_else(|| {
                CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    "Excel 工作簿关系部件包含越界的 sharedStrings 目标路径，已停止读取。",
                )
            })?;
            if let Some(&target_idx) = part_indices.get(&resolved) {
                candidate_indices.insert(target_idx);
            }
        }
    }

    for index in candidate_indices {
        validate_shared_strings_part(archive, index, part_actual_bytes[index])?;
    }
    Ok(())
}

/// 流式校验单个样式表（`styles.xml`）部件，封堵 `calamine-0.38.0::read_styles` 因大字体名/格式串
/// 在 `<cellXfs>/<xf>` 中被二次方深拷贝引发的内存放大 OOM。
fn validate_styles_part<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    part_actual_bytes: u64,
) -> CommandResult<()> {
    if part_actual_bytes > MAX_STYLES_PART_BYTES {
        return Err(CommandError::new(
            "XLSX_STYLES_LIMIT_EXCEEDED",
            format!(
                "Excel 样式表体积（{part_actual_bytes} 字节）超过安全上限（{MAX_STYLES_PART_BYTES} 字节），已停止读取。"
            ),
        ));
    }
    let part = archive.by_index(index).map_err(|error| {
        CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            format!("无法读取 Excel 样式表：{error}"),
        )
    })?;
    let mut reader = XmlReader::from_reader(BufReader::new(
        part.take(MAX_STYLES_PART_BYTES.saturating_add(1)),
    ));
    reader.config_mut().check_end_names = false;
    reader.config_mut().check_comments = false;

    let mut buf = Vec::with_capacity(512);
    let mut total_elements = 0usize;
    let mut font_count = 0usize;
    let mut fill_count = 0usize;
    let mut border_count = 0usize;
    let mut num_fmt_count = 0usize;
    let mut xf_count = 0usize;
    let mut dxf_count = 0usize;
    let mut cell_style_count = 0usize;
    let mut in_font_depth = 0usize;
    let mut max_font_name_bytes = 0usize;
    let mut max_num_fmt_bytes = 0usize;

    let check_section_limit = |count: usize, name: &str| -> CommandResult<()> {
        if count > MAX_STYLES_SECTION_ENTRIES {
            return Err(CommandError::new(
                "XLSX_STYLES_LIMIT_EXCEEDED",
                format!(
                    "Excel 样式表 <{name}> 条目数量（{count}）超过安全上限（{MAX_STYLES_SECTION_ENTRIES}），已停止读取。"
                ),
            ));
        }
        Ok(())
    };

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::DocType(_)) => {
                return Err(CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    "Excel 样式表包含不允许的 DOCTYPE 声明，已停止读取。",
                ));
            }
            Ok(Event::Start(ref e)) => {
                total_elements += 1;
                if total_elements > MAX_STYLES_TOTAL_ELEMENTS {
                    return Err(CommandError::new(
                        "XLSX_STYLES_LIMIT_EXCEEDED",
                        format!(
                            "Excel 样式表元素总数超过安全上限（{MAX_STYLES_TOTAL_ELEMENTS}），已停止读取。"
                        ),
                    ));
                }
                let local = e.local_name();
                let local_bytes = local.as_ref();
                match local_bytes {
                    b"font" => {
                        font_count += 1;
                        check_section_limit(font_count, "font")?;
                        in_font_depth = in_font_depth.saturating_add(1);
                    }
                    b"fill" => {
                        fill_count += 1;
                        check_section_limit(fill_count, "fill")?;
                    }
                    b"border" => {
                        border_count += 1;
                        check_section_limit(border_count, "border")?;
                    }
                    b"numFmt" => {
                        num_fmt_count += 1;
                        check_section_limit(num_fmt_count, "numFmt")?;
                    }
                    b"xf" => {
                        xf_count += 1;
                        check_section_limit(xf_count, "xf")?;
                    }
                    b"dxf" => {
                        dxf_count += 1;
                        check_section_limit(dxf_count, "dxf")?;
                    }
                    b"cellStyle" => {
                        cell_style_count += 1;
                        check_section_limit(cell_style_count, "cellStyle")?;
                    }
                    _ => {}
                }
                validate_styles_element_attrs(
                    e,
                    local_bytes,
                    in_font_depth > 0,
                    &mut max_font_name_bytes,
                    &mut max_num_fmt_bytes,
                )?;
            }
            Ok(Event::Empty(ref e)) => {
                total_elements += 1;
                if total_elements > MAX_STYLES_TOTAL_ELEMENTS {
                    return Err(CommandError::new(
                        "XLSX_STYLES_LIMIT_EXCEEDED",
                        format!(
                            "Excel 样式表元素总数超过安全上限（{MAX_STYLES_TOTAL_ELEMENTS}），已停止读取。"
                        ),
                    ));
                }
                let local = e.local_name();
                let local_bytes = local.as_ref();
                match local_bytes {
                    b"font" => {
                        font_count += 1;
                        check_section_limit(font_count, "font")?;
                    }
                    b"fill" => {
                        fill_count += 1;
                        check_section_limit(fill_count, "fill")?;
                    }
                    b"border" => {
                        border_count += 1;
                        check_section_limit(border_count, "border")?;
                    }
                    b"numFmt" => {
                        num_fmt_count += 1;
                        check_section_limit(num_fmt_count, "numFmt")?;
                    }
                    b"xf" => {
                        xf_count += 1;
                        check_section_limit(xf_count, "xf")?;
                    }
                    b"dxf" => {
                        dxf_count += 1;
                        check_section_limit(dxf_count, "dxf")?;
                    }
                    b"cellStyle" => {
                        cell_style_count += 1;
                        check_section_limit(cell_style_count, "cellStyle")?;
                    }
                    _ => {}
                }
                validate_styles_element_attrs(
                    e,
                    local_bytes,
                    in_font_depth > 0,
                    &mut max_font_name_bytes,
                    &mut max_num_fmt_bytes,
                )?;
            }
            Ok(Event::End(ref e)) => {
                if e.local_name().as_ref() == b"font" {
                    in_font_depth = in_font_depth.saturating_sub(1);
                }
            }
            Ok(Event::Eof) => break,
            Err(error) => {
                return Err(CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    format!("Excel 样式表 XML 格式无效：{error}"),
                ));
            }
            _ => {}
        }
    }

    // 精确核算 `<xf>` 复用 `<font><name>` 与 `<numFmt formatCode>` 时的最坏克隆内存预算，
    // 防止单属性压在 4 KiB 上界以内仍通过数万个 `<xf>` 放大至数百 MB。
    let per_xf_string_bytes = max_font_name_bytes.saturating_add(max_num_fmt_bytes);
    let estimated_clone_bytes = xf_count.saturating_mul(per_xf_string_bytes);
    if estimated_clone_bytes > MAX_STYLES_ESTIMATED_CLONE_BYTES {
        return Err(CommandError::new(
            "XLSX_STYLES_LIMIT_EXCEEDED",
            format!(
                "Excel 样式表展开后的样式字符串体积估算（{estimated_clone_bytes} 字节）超出安全上限（{MAX_STYLES_ESTIMATED_CLONE_BYTES} 字节），已停止读取。"
            ),
        ));
    }
    Ok(())
}

fn validate_styles_element_attrs(
    element: &quick_xml::events::BytesStart<'_>,
    local_bytes: &[u8],
    inside_font: bool,
    max_font_name_bytes: &mut usize,
    max_num_fmt_bytes: &mut usize,
) -> CommandResult<()> {
    for attr in element.attributes() {
        let attr = attr.map_err(|error| {
            CommandError::new(
                "XLSX_ARCHIVE_INVALID",
                format!("Excel 样式表属性无效：{error}"),
            )
        })?;
        if attr.value.len() > MAX_STYLES_ATTR_BYTES {
            return Err(CommandError::new(
                "XLSX_STYLES_LIMIT_EXCEEDED",
                format!(
                    "Excel 样式表属性原始长度（{} 字节）超过安全上限（{MAX_STYLES_ATTR_BYTES} 字节），已停止读取。",
                    attr.value.len()
                ),
            ));
        }
        let raw = std::str::from_utf8(attr.value.as_ref()).map_err(|_| {
            CommandError::new(
                "XLSX_ARCHIVE_INVALID",
                "Excel 样式表包含非法 UTF-8 属性值。",
            )
        })?;
        let unescaped = quick_xml::escape::unescape(raw).map_err(|error| {
            CommandError::new(
                "XLSX_ARCHIVE_INVALID",
                format!("Excel 样式表属性反转义失败：{error}"),
            )
        })?;
        if unescaped.len() > MAX_STYLES_ATTR_BYTES {
            return Err(CommandError::new(
                "XLSX_STYLES_LIMIT_EXCEEDED",
                format!(
                    "Excel 样式表属性反转义后长度（{} 字节）超过安全上限（{MAX_STYLES_ATTR_BYTES} 字节），已停止读取。",
                    unescaped.len()
                ),
            ));
        }
        let key_local = attr.key.local_name();
        let key_bytes = key_local.as_ref();
        if inside_font && matches!(local_bytes, b"name" | b"rFont") && key_bytes == b"val" {
            *max_font_name_bytes = (*max_font_name_bytes).max(unescaped.len());
        } else if local_bytes == b"numFmt" && key_bytes == b"formatCode" {
            *max_num_fmt_bytes = (*max_num_fmt_bytes).max(unescaped.len());
        }
    }
    Ok(())
}

/// 发现并预检工作簿归档内全部可能的样式表部件（含默认 `styles.xml` 与关系重定向的自定义样式部件）。
pub(super) fn preflight_styles_parts<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    part_indices: &HashMap<String, usize>,
    part_actual_bytes: &[u64],
) -> CommandResult<()> {
    let mut candidate_indices = BTreeSet::new();
    for (norm_name, &index) in part_indices {
        if norm_name == "styles.xml" || norm_name.ends_with("/styles.xml") {
            candidate_indices.insert(index);
        }
    }

    let workbook_rels = collect_workbook_rels_paths(archive, part_indices)?;
    for (base_dir, rels_path) in workbook_rels {
        let Some(&rels_idx) = part_indices.get(&rels_path) else {
            continue;
        };
        for target in extract_internal_rels_targets(archive, rels_idx, "/styles")? {
            let resolved = resolve_opc_relative_target(&base_dir, &target).ok_or_else(|| {
                CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    "Excel 工作簿关系部件包含越界的 styles 目标路径，已停止读取。",
                )
            })?;
            if let Some(&target_idx) = part_indices.get(&resolved) {
                candidate_indices.insert(target_idx);
            }
        }
    }

    for index in candidate_indices {
        validate_styles_part(archive, index, part_actual_bytes[index])?;
    }
    Ok(())
}

/// 无溢出解析单个 Excel A1 单元格坐标（返回 0-based `(row, col)`），强制位于 Excel 官方最大行列边界内。
fn parse_excel_cell_ref(token: &str) -> Option<(u32, u32)> {
    let (row_opt, col_1based) = parse_excel_cell_or_col_ref(token)?;
    let row_1based = row_opt?;
    Some((row_1based - 1, col_1based - 1))
}

/// 无溢出解析 Excel 行号属性 `<row r="...">`（返回 1-based 行号，严格限定在 `1..=MAX_EXCEL_ROWS`）。
fn parse_excel_row_ref(token: &str) -> Option<u32> {
    let bytes = token.as_bytes();
    if bytes.is_empty() || bytes.len() > 16 {
        return None;
    }
    let mut row_1based = 0u32;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        row_1based = row_1based
            .checked_mul(10)?
            .checked_add(u32::from(byte - b'0'))?;
        if row_1based > MAX_EXCEL_ROWS {
            return None;
        }
    }
    (row_1based >= 1).then_some(row_1based)
}

/// 无溢出解析单元格 `<c r="...">` 属性（支持纯列如 `"A"` 或完整坐标如 `"XFD1048576"`），
/// 返回 `(Option<1-based 行号>, 1-based 列号)`，强制处于 Excel 官方行列边界内。
fn parse_excel_cell_or_col_ref(token: &str) -> Option<(Option<u32>, u32)> {
    let bytes = token.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return None;
    }
    let mut i = 0usize;
    let mut col_1based = 0u32;
    while i < bytes.len() {
        let val = match bytes[i] {
            b'A'..=b'Z' => u32::from(bytes[i] - b'A') + 1,
            b'a'..=b'z' => u32::from(bytes[i] - b'a') + 1,
            b'0'..=b'9' => break,
            _ => return None,
        };
        col_1based = col_1based.checked_mul(26)?.checked_add(val)?;
        if col_1based > MAX_EXCEL_COLS {
            return None;
        }
        i += 1;
    }
    if col_1based == 0 {
        return None;
    }
    if i == bytes.len() {
        return Some((None, col_1based));
    }
    let mut row_1based = 0u32;
    while i < bytes.len() {
        let digit = match bytes[i] {
            b'0'..=b'9' => u32::from(bytes[i] - b'0'),
            _ => return None,
        };
        row_1based = row_1based.checked_mul(10)?.checked_add(digit)?;
        if row_1based > MAX_EXCEL_ROWS {
            return None;
        }
        i += 1;
    }
    if row_1based == 0 {
        return None;
    }
    Some((Some(row_1based), col_1based))
}

/// 解码工作表 XML 属性值：无实体转义时零分配借用，含实体转义时执行标准反转义。
fn decode_worksheet_attr<'a>(raw_bytes: &'a [u8], label: &str) -> CommandResult<Cow<'a, str>> {
    let raw = std::str::from_utf8(raw_bytes).map_err(|_| {
        CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            format!("Excel 工作表 {label} 包含非法 UTF-8 字符。"),
        )
    })?;
    if !raw_bytes.contains(&b'&') {
        return Ok(Cow::Borrowed(raw));
    }
    quick_xml::escape::unescape(raw).map_err(|error| {
        CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            format!("Excel 工作表 {label} 属性反转义失败：{error}"),
        )
    })
}

/// 校验工作表 `<dimension ref="..."/>` 或公式 `<f ref="..."/>` 的坐标边界与起止方向（拦截反向区间如 `B2:A1` 及溢出/越界引用）。
fn validate_worksheet_dimension_ref(dim_ref: &str) -> CommandResult<()> {
    let trimmed = dim_ref.trim();
    if trimmed.is_empty() {
        return Err(CommandError::new(
            "XLSX_CELL_COORD_INVALID",
            "Excel 工作表声明了空的坐标范围引用，已停止读取。",
        ));
    }
    let mut parts = trimmed.split(':');
    let first = parts.next().unwrap_or_default();
    let second = parts.next();
    if parts.next().is_some() {
        return Err(CommandError::new(
            "XLSX_CELL_COORD_INVALID",
            "Excel 工作表坐标范围引用格式无效，已停止读取。",
        ));
    }
    let start = parse_excel_cell_ref(first).ok_or_else(|| {
        CommandError::new(
            "XLSX_CELL_COORD_INVALID",
            "Excel 工作表坐标范围起点超出合法行列范围，已停止读取。",
        )
    })?;
    if let Some(end_token) = second {
        let end = parse_excel_cell_ref(end_token).ok_or_else(|| {
            CommandError::new(
                "XLSX_CELL_COORD_INVALID",
                "Excel 工作表坐标范围终点超出合法行列范围，已停止读取。",
            )
        })?;
        if start.0 > end.0 || start.1 > end.1 {
            return Err(CommandError::new(
                "XLSX_CELL_COORD_INVALID",
                "Excel 工作表存在反向坐标区间，已停止读取。",
            ));
        }
    }
    Ok(())
}

/// 对单个工作表执行完整低内存流式安全预检：
/// 1. 拒绝任意位置的 `DOCTYPE`；
/// 2. `<sheetData>` 之前的头部超过 1 MiB 立即拒收（取消静默截断放行）；
/// 3. 校验全部 `<dimension ref>` 与带 `ref` 属性的公式 `<f ref>`（防反向区间与越界溢出）；
/// 4. 与 `calamine-0.38.0/src/xlsx/cells_reader.rs` 精确同步维护隐式 `current_row`/`current_col`，
///    对每个 `<row>`/`<c>` 执行无溢出边界校验并限制原始单元格扫描总数（<= `MAX_SCANNED_RAW_CELLS`）；
/// 5. 流式累计 `<c>` 内 `<t>`/`<v>`/`<f>` 节点的文本与公式字节数，拦截单格超 4 MiB 与整表超 64 MiB，
///    防止恶意内联字符串或公式在进入 `calamine` 单元格/公式缓冲前放大内存。
fn validate_worksheet_part<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
) -> CommandResult<()> {
    let part = archive.by_index(index).map_err(|error| {
        CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            format!("无法读取 Excel 工作表：{error}"),
        )
    })?;
    let mut reader = XmlReader::from_reader(BufReader::new(
        part.take(MAX_XLSX_UNCOMPRESSED_BYTES.saturating_add(1)),
    ));
    reader.config_mut().check_end_names = false;
    reader.config_mut().check_comments = false;

    let mut buf = Vec::with_capacity(512);
    let mut seen_sheet_data = false;
    let mut sheet_data_depth = 0usize;
    let mut cell_depth = 0usize;
    let mut t_depth = 0usize;
    let mut v_depth = 0usize;
    let mut f_depth = 0usize;
    let mut cell_t_bytes = 0usize;
    let mut cell_v_bytes = 0usize;
    let mut cell_f_bytes = 0usize;
    let mut sheet_text_bytes = 0usize;
    let mut current_row = 0u32;
    let mut current_col = 0u32;
    let mut scanned_cells = 0usize;

    loop {
        let event_pos = reader.buffer_position();
        if !seen_sheet_data && event_pos > MAX_WORKSHEET_HEADER_SCAN_BYTES {
            return Err(CommandError::new(
                "XLSX_ARCHIVE_INVALID",
                "Excel 工作表 <sheetData> 之前头部超过 1 MB 安全上限，已停止读取。",
            ));
        }
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::DocType(_)) => {
                return Err(CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    "Excel 工作表包含不允许的 DOCTYPE 声明，已停止读取。",
                ));
            }
            Ok(ref event @ (Event::Start(ref e) | Event::Empty(ref e))) => {
                let is_start = matches!(event, Event::Start(_));
                let local = e.local_name();
                match local.as_ref() {
                    b"dimension" => {
                        let mut dim_result: Option<CommandResult<()>> = None;
                        for attr in e.attributes() {
                            let attr = attr.map_err(|error| {
                                CommandError::new(
                                    "XLSX_ARCHIVE_INVALID",
                                    format!("Excel 工作表 <dimension> 属性无效：{error}"),
                                )
                            })?;
                            if match_unbound_unique_attr(
                                attr.key,
                                b"ref",
                                dim_result.is_some(),
                                "工作表 <dimension>",
                            )? {
                                let val =
                                    decode_worksheet_attr(attr.value.as_ref(), "<dimension ref>")?;
                                dim_result = Some(validate_worksheet_dimension_ref(&val));
                            }
                        }
                        if let Some(result) = dim_result {
                            result?;
                        }
                    }
                    b"sheetData" => {
                        seen_sheet_data = true;
                        if is_start {
                            sheet_data_depth = sheet_data_depth.saturating_add(1);
                        }
                    }
                    b"row" if sheet_data_depth > 0 => {
                        let mut explicit_row: Option<CommandResult<u32>> = None;
                        for attr in e.attributes() {
                            let attr = attr.map_err(|error| {
                                CommandError::new(
                                    "XLSX_ARCHIVE_INVALID",
                                    format!("Excel 工作表 <row> 属性无效：{error}"),
                                )
                            })?;
                            if match_unbound_unique_attr(
                                attr.key,
                                b"r",
                                explicit_row.is_some(),
                                "工作表 <row>",
                            )? {
                                let val = decode_worksheet_attr(attr.value.as_ref(), "<row r>")?;
                                explicit_row = Some(parse_excel_row_ref(&val).ok_or_else(|| {
                                    CommandError::new(
                                        "XLSX_CELL_COORD_INVALID",
                                        "Excel 工作表 <row r> 行号无效或超出合法范围，已停止读取。",
                                    )
                                }));
                            }
                        }
                        let explicit_row = explicit_row.transpose()?;
                        current_row = match explicit_row {
                            Some(row) => row,
                            None => current_row
                                .checked_add(1)
                                .filter(|&row| row <= MAX_EXCEL_ROWS)
                                .ok_or_else(|| {
                                    CommandError::new(
                                        "XLSX_CELL_COORD_INVALID",
                                        "Excel 工作表隐式递推行号超出合法范围，已停止读取。",
                                    )
                                })?,
                        };
                        current_col = 0;
                    }
                    b"c" if sheet_data_depth > 0 => {
                        scanned_cells = scanned_cells.saturating_add(1);
                        if scanned_cells > MAX_SCANNED_RAW_CELLS {
                            return Err(CommandError::new(
                                "XLSX_TOO_MANY_CELLS",
                                format!(
                                    "工作表单元格扫描数量超过 {MAX_SCANNED_RAW_CELLS} 安全上限。"
                                ),
                            ));
                        }
                        if is_start {
                            cell_depth = cell_depth.saturating_add(1);
                            if cell_depth == 1 {
                                t_depth = 0;
                                v_depth = 0;
                                f_depth = 0;
                                cell_t_bytes = 0;
                                cell_v_bytes = 0;
                                cell_f_bytes = 0;
                            }
                        }
                        let mut explicit_col: Option<CommandResult<u32>> = None;
                        for attr in e.attributes() {
                            let attr = attr.map_err(|error| {
                                CommandError::new(
                                    "XLSX_ARCHIVE_INVALID",
                                    format!("Excel 工作表 <c> 属性无效：{error}"),
                                )
                            })?;
                            if match_unbound_unique_attr(
                                attr.key,
                                b"r",
                                explicit_col.is_some(),
                                "工作表 <c>",
                            )? {
                                let val = decode_worksheet_attr(attr.value.as_ref(), "<c r>")?;
                                explicit_col = Some(
                                    parse_excel_cell_or_col_ref(&val)
                                        .map(|(_row_opt, col)| col)
                                        .ok_or_else(|| {
                                            CommandError::new(
                                                "XLSX_CELL_COORD_INVALID",
                                                "Excel 工作表 <c r> 单元格坐标无效或超出合法范围，已停止读取。",
                                            )
                                        }),
                                );
                            }
                        }
                        let explicit_col = explicit_col.transpose()?;
                        current_col = match explicit_col {
                            Some(col) => col,
                            None => current_col
                                .checked_add(1)
                                .filter(|&col| col <= MAX_EXCEL_COLS)
                                .ok_or_else(|| {
                                    CommandError::new(
                                        "XLSX_CELL_COORD_INVALID",
                                        "Excel 工作表隐式递推列号超出合法范围，已停止读取。",
                                    )
                                })?,
                        };
                    }
                    b"t" if is_start && cell_depth > 0 => {
                        t_depth = t_depth.saturating_add(1);
                    }
                    b"v" if is_start && cell_depth > 0 => {
                        v_depth = v_depth.saturating_add(1);
                    }
                    b"f" => {
                        // 仅当公式节点显式携带 `ref` 属性（共享公式/数组公式区间）时执行边界与方向校验；
                        // 普通公式 `<f>SUM(A1:A3)</f>` 不带 `ref` 属性，不触发误杀。
                        let mut ref_result: Option<CommandResult<()>> = None;
                        for attr in e.attributes() {
                            let attr = attr.map_err(|error| {
                                CommandError::new(
                                    "XLSX_ARCHIVE_INVALID",
                                    format!("Excel 工作表 <f> 属性无效：{error}"),
                                )
                            })?;
                            if match_unbound_unique_attr(
                                attr.key,
                                b"ref",
                                ref_result.is_some(),
                                "工作表 <f>",
                            )? {
                                let val = decode_worksheet_attr(attr.value.as_ref(), "<f ref>")?;
                                ref_result = Some(validate_worksheet_dimension_ref(&val));
                            }
                        }
                        if let Some(result) = ref_result {
                            result?;
                        }
                        if is_start && cell_depth > 0 {
                            f_depth = f_depth.saturating_add(1);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                b"sheetData" => {
                    sheet_data_depth = sheet_data_depth.saturating_sub(1);
                    if sheet_data_depth == 0 {
                        cell_depth = 0;
                        t_depth = 0;
                        v_depth = 0;
                        f_depth = 0;
                        cell_t_bytes = 0;
                        cell_v_bytes = 0;
                        cell_f_bytes = 0;
                    }
                }
                b"c" => {
                    cell_depth = cell_depth.saturating_sub(1);
                    if cell_depth == 0 {
                        t_depth = 0;
                        v_depth = 0;
                        f_depth = 0;
                        cell_t_bytes = 0;
                        cell_v_bytes = 0;
                        cell_f_bytes = 0;
                    }
                }
                b"t" => {
                    t_depth = t_depth.saturating_sub(1);
                }
                b"v" => {
                    v_depth = v_depth.saturating_sub(1);
                }
                b"f" => {
                    f_depth = f_depth.saturating_sub(1);
                }
                _ => {}
            },
            Ok(ref text_event @ (Event::Text(_) | Event::CData(_) | Event::GeneralRef(_)))
                if cell_depth > 0 && (t_depth > 0 || v_depth > 0 || f_depth > 0) =>
            {
                let chunk_bytes = match text_event {
                    Event::Text(text) => text.len(),
                    Event::CData(cdata) => cdata.len(),
                    Event::GeneralRef(reference) => match reference.resolve_char_ref() {
                        Ok(Some(ch)) => ch.len_utf8(),
                        Ok(None) => {
                            let raw_ref: &[u8] = reference.as_ref();
                            match raw_ref {
                                b"lt" | b"gt" | b"amp" | b"apos" | b"quot" => 1,
                                other => other.len().max(1),
                            }
                        }
                        Err(_) => reference.len().max(1),
                    },
                    _ => 0,
                };
                if t_depth > 0 {
                    cell_t_bytes = cell_t_bytes.saturating_add(chunk_bytes);
                    if cell_t_bytes > MAX_SINGLE_CELL_RAW_BYTES {
                        return Err(CommandError::new(
                            "XLSX_CELL_TOO_LARGE",
                            format!(
                                "Excel 工作表单个单元格内联文本体积超过 {MAX_SINGLE_CELL_RAW_BYTES} 字节安全上限，已停止读取。"
                            ),
                        ));
                    }
                }
                if v_depth > 0 {
                    cell_v_bytes = cell_v_bytes.saturating_add(chunk_bytes);
                    if cell_v_bytes > MAX_SINGLE_CELL_RAW_BYTES {
                        return Err(CommandError::new(
                            "XLSX_CELL_TOO_LARGE",
                            format!(
                                "Excel 工作表单个单元格值文本体积超过 {MAX_SINGLE_CELL_RAW_BYTES} 字节安全上限，已停止读取。"
                            ),
                        ));
                    }
                }
                if f_depth > 0 {
                    cell_f_bytes = cell_f_bytes.saturating_add(chunk_bytes);
                    if cell_f_bytes > MAX_SINGLE_CELL_RAW_BYTES {
                        return Err(CommandError::new(
                            "XLSX_CELL_TOO_LARGE",
                            format!(
                                "Excel 工作表单个公式文本体积超过 {MAX_SINGLE_CELL_RAW_BYTES} 字节安全上限，已停止读取。"
                            ),
                        ));
                    }
                }
                sheet_text_bytes = sheet_text_bytes.saturating_add(chunk_bytes);
                if sheet_text_bytes > MAX_SCANNED_TEXT_BYTES {
                    return Err(CommandError::new(
                        "XLSX_TEXT_LIMIT_EXCEEDED",
                        format!(
                            "Excel 工作表累计文本与公式体积超过 {MAX_SCANNED_TEXT_BYTES} 字节安全上限，已停止读取。"
                        ),
                    ));
                }
            }
            Ok(Event::Eof) => break,
            Err(error) => {
                return Err(CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    format!("Excel 工作表 XML 格式无效：{error}"),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// 判断归档内路径是否属于工作表、图表表或对话框表的 XML 部件目录（覆盖根目录、`xl/` 及自定义子目录）。
fn is_sheet_like_xml_path(norm_name: &str) -> bool {
    norm_name.ends_with(".xml")
        && (norm_name.starts_with("worksheets/")
            || norm_name.starts_with("xl/worksheets/")
            || norm_name.contains("/worksheets/")
            || norm_name.starts_with("chartsheets/")
            || norm_name.starts_with("xl/chartsheets/")
            || norm_name.contains("/chartsheets/")
            || norm_name.starts_with("dialogsheets/")
            || norm_name.starts_with("xl/dialogsheets/")
            || norm_name.contains("/dialogsheets/"))
}

/// 从工作簿定义 XML 中收集所有 `<sheet>` 元素的关系 ID（`r:id`），
/// 防止通过任意关系类型、External 目标或越界路径绕过工作表预检。
fn collect_workbook_sheet_rids<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
) -> CommandResult<BTreeSet<String>> {
    let part = archive.by_index(index).map_err(|error| {
        CommandError::new(
            "XLSX_ARCHIVE_INVALID",
            format!("无法读取 Excel 工作簿定义部件：{error}"),
        )
    })?;
    let mut reader = XmlReader::from_reader(BufReader::new(
        part.take(MAX_WORKBOOK_PART_BYTES.saturating_add(1)),
    ));
    reader.config_mut().check_end_names = false;
    reader.config_mut().check_comments = false;
    let mut buf = Vec::with_capacity(512);
    let mut rids = BTreeSet::new();
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::DocType(_)) => {
                return Err(CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    "Excel 工作簿定义部件包含不允许的 DOCTYPE 声明，已停止读取。",
                ));
            }
            Ok(Event::Start(ref e) | Event::Empty(ref e))
                if e.local_name().as_ref() == b"sheet" =>
            {
                let mut seen_sheet_id_attr = false;
                for attr in e.attributes() {
                    let attr = attr.map_err(|error| {
                        CommandError::new(
                            "XLSX_ARCHIVE_INVALID",
                            format!("Excel 工作簿 <sheet> 属性无效：{error}"),
                        )
                    })?;
                    let raw_key = attr.key.as_ref();
                    // `xmlns:id` 的 local_name 同样是 `id`，会被 calamine 的 `local_name_matches`
                    // 误判为关系 ID；必须在跳过其他 xmlns 声明前优先拒收。
                    if raw_key == b"xmlns:id" {
                        return Err(CommandError::new(
                            "XLSX_ARCHIVE_INVALID",
                            "Excel 工作簿 <sheet> 包含不允许的 xmlns:id 歧义属性，已停止读取。",
                        ));
                    }
                    if is_xmlns_declaration(raw_key) {
                        continue;
                    }
                    if attr.key.local_name().as_ref() == b"id" {
                        if seen_sheet_id_attr {
                            return Err(CommandError::new(
                                "XLSX_ARCHIVE_INVALID",
                                "Excel 工作簿 <sheet> 包含重复或多前缀的关系 ID 属性，已停止读取。",
                            ));
                        }
                        seen_sheet_id_attr = true;
                        let raw = std::str::from_utf8(attr.value.as_ref()).map_err(|_| {
                            CommandError::new(
                                "XLSX_ARCHIVE_INVALID",
                                "Excel 工作簿 <sheet> 包含非法 UTF-8 关系 ID。",
                            )
                        })?;
                        let value = quick_xml::escape::unescape(raw).map_err(|error| {
                            CommandError::new(
                                "XLSX_ARCHIVE_INVALID",
                                format!("Excel 工作簿 <sheet> 关系 ID 解码失败：{error}"),
                            )
                        })?;
                        let trimmed = value.trim();
                        if trimmed.is_empty() {
                            return Err(CommandError::new(
                                "XLSX_ARCHIVE_INVALID",
                                "Excel 工作簿 <sheet> 关系 ID 不能为空或纯空白，已停止读取。",
                            ));
                        }
                        // 同时存入规范值与原始值，消除空白填充导致与 `.rels` 关联失配的绕过。
                        rids.insert(trimmed.to_owned());
                        if trimmed != value.as_ref() {
                            rids.insert(value.into_owned());
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(error) => {
                return Err(CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    format!("Excel 工作簿定义部件 XML 格式无效：{error}"),
                ));
            }
            _ => {}
        }
    }
    Ok(rids)
}

/// 提取工作簿关系部件中全部 `/worksheet`、`/chartsheet`、`/dialogsheet` 目标
/// 以及所有被 `<sheet r:id="..."/>` 直接引用的目标，并强制禁止 `TargetMode="External"` 或非规范属性。
fn extract_sheet_rels_targets<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    referenced_sheet_rids: &BTreeSet<String>,
) -> CommandResult<Vec<String>> {
    extract_rels_targets(archive, index, |id, trimmed_id, rel_type_lower| {
        let is_sheet_rel = rel_type_lower.is_some_and(|t| {
            matches!(
                t.rsplit('/').next(),
                Some("worksheet" | "chartsheet" | "dialogsheet")
            )
        });
        is_sheet_rel
            || referenced_sheet_rids.contains(id)
            || referenced_sheet_rids.contains(trimmed_id)
    })
}

/// 发现并完整流式预检工作簿内全部工作表、图表表与对话框表的合法性
/// （头部边界、`<dimension>`、共享公式 `<f ref>` 与全部行列坐标）。
fn preflight_worksheets<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    part_indices: &HashMap<String, usize>,
    _part_actual_bytes: &[u64],
) -> CommandResult<()> {
    let mut candidate_indices = BTreeSet::new();
    for (norm_name, &index) in part_indices {
        if is_sheet_like_xml_path(norm_name) {
            candidate_indices.insert(index);
        }
    }

    let workbook_rels = collect_workbook_rels_paths(archive, part_indices)?;
    for (base_dir, rels_path) in workbook_rels {
        let mut referenced_sheet_rids = BTreeSet::new();
        let rels_prefix = format!("{base_dir}_rels/");
        if let Some(wb_name) = rels_path
            .strip_prefix(&rels_prefix)
            .and_then(|rest| rest.strip_suffix(".rels"))
        {
            let wb_path = format!("{base_dir}{wb_name}");
            if let Some(&wb_idx) = part_indices.get(&wb_path) {
                referenced_sheet_rids = collect_workbook_sheet_rids(archive, wb_idx)?;
            }
        }
        let Some(&rels_idx) = part_indices.get(&rels_path) else {
            continue;
        };
        for target in extract_sheet_rels_targets(archive, rels_idx, &referenced_sheet_rids)? {
            let resolved = resolve_opc_relative_target(&base_dir, &target).ok_or_else(|| {
                CommandError::new(
                    "XLSX_ARCHIVE_INVALID",
                    "Excel 工作簿关系部件包含越界的工作表目标路径，已停止读取。",
                )
            })?;
            if let Some(&target_idx) = part_indices.get(&resolved) {
                candidate_indices.insert(target_idx);
            }
        }
    }

    for index in candidate_indices {
        validate_worksheet_part(archive, index)?;
    }
    Ok(())
}
