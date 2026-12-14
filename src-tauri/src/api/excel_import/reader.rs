//! 工作表流式稀疏扫描、数字显示格式渲染、表头映射与行列提取。

use std::{collections::BTreeMap, io::Cursor};

use calamine::{Data, DataRef, Reader, Xlsx, XlsxFormulaMetadata};
use unicode_normalization::UnicodeNormalization;

use crate::{
    api::models::{CommandError, CommandResult, ExcelTagSourceApi},
    infra::excel_column_label,
};

use super::{
    MAX_CELL_CHARS, MAX_COLUMNS, MAX_XLSX_SHEETS,
    legacy_compat::{
        distinct_tags, first_distinct_cell, parse_combined_options, split_tags, truncate_chars,
    },
    preflight::{MAX_EXCEL_COLS, MAX_EXCEL_ROWS},
};

pub(super) const MAX_SCANNED_RAW_CELLS: usize = 2_000_000;
pub(super) const MAX_SCANNED_NON_EMPTY_CELLS: usize = 2_000_000;
/// 单个单元格原始字符串允许的最大 UTF-8 字节数（4 MiB，远超 Excel 规范 32,767 字符上限，
/// 既完整保留既有截断诊断逻辑，又避免恶意数十 MB 共享字符串在首次克隆时即触发 OOM）。
pub(super) const MAX_SINGLE_CELL_RAW_BYTES: usize = 4 * 1024 * 1024;
/// 单个工作表流式扫描累计写入稀疏表的文本字节上限（64 MiB），防止共享字符串跨单元格复用放大导致 OOM。
pub(super) const MAX_SCANNED_TEXT_BYTES: usize = 64 * 1024 * 1024;
const MAX_DISPLAY_FORMAT_DECIMALS: usize = 10;
const MAX_EXACT_FLOAT_INT_U128: u128 = 1u128 << 53;
const MAX_FLOAT_SIGNIFICANT_DIGITS: usize = 15;
const MAX_FLOAT_INTEGER_DIGITS: i32 = 16;
#[derive(Default)]
pub(super) struct HeaderMapping {
    pub(super) question_type: Vec<usize>,
    pub(super) subject: Vec<usize>,
    pub(super) chapter: Vec<usize>,
    pub(super) unit: Vec<usize>,
    pub(super) stem: Vec<usize>,
    pub(super) combined_options: Vec<usize>,
    pub(super) option_columns: Vec<(char, usize)>,
    pub(super) answer: Vec<usize>,
    pub(super) explanation: Vec<usize>,
    pub(super) tags: Vec<usize>,
    pub(super) json_tags: Vec<usize>,
    pub(super) has_source: bool,
    pub(super) export_id: Option<usize>,
    pub(super) has_export_usage: bool,
}

impl HeaderMapping {
    pub(super) fn from_row(row: &[Data]) -> Self {
        let mut mapping = Self::default();
        for (column, cell) in row.iter().take(MAX_COLUMNS).enumerate() {
            let raw = cell_text(cell);
            let key = normalized_header(&raw);
            if key.is_empty() {
                continue;
            }
            match key.as_str() {
                "题型" | "类型" | "questiontype" | "type" => {
                    mapping.question_type.push(column);
                }
                "学科" | "科目" | "subject" => {
                    mapping.subject.push(column);
                }
                "单元" | "unit" => {
                    mapping.unit.push(column);
                }
                "章节" | "章" | "chapter" => {
                    mapping.chapter.push(column);
                }
                "题干" | "题目" | "问题" | "题干内容" | "题目内容" | "试题内容" | "stem"
                | "question" | "questioncontent" => {
                    mapping.stem.push(column);
                }
                "选项" | "choices" | "options" => {
                    mapping.combined_options.push(column);
                }
                "答案" | "正确答案" | "参考答案" | "标准答案" | "answer" | "correctanswer" =>
                {
                    mapping.answer.push(column);
                }
                "解析" | "答案解析" | "题目解析" | "解题解析" | "参考解析" | "explanation"
                | "analysis" => {
                    mapping.explanation.push(column);
                }
                "标签" | "标签名称" | "tags" | "tag" => {
                    mapping.tags.push(column);
                }
                "标签(json)" => {
                    mapping.json_tags.push(column);
                }
                "来源" | "来源id" | "题目来源" | "出处" | "参考出处" | "source" | "sourceid" => {
                    mapping.has_source = true
                }
                "题目id" => mapping.export_id = Some(column),
                "最近使用" => mapping.has_export_usage = true,
                _ => {
                    if let Some(label) = option_column_label(&key) {
                        mapping.option_columns.push((label, column));
                    }
                }
            }
        }
        mapping.option_columns.sort_by_key(|(label, _)| *label);
        mapping
    }

    pub(super) fn is_complete(&self) -> bool {
        !self.question_type.is_empty() && !self.stem.is_empty() && !self.answer.is_empty()
    }

    pub(super) fn tag_names(
        &self,
        legacy: &str,
        json: &str,
        row_number: usize,
    ) -> CommandResult<Vec<String>> {
        if !json.is_empty() {
            let names: Vec<String> = serde_json::from_str(json).map_err(|_| {
                CommandError::validation(format!(
                    "Excel 第 {row_number} 行的标签（JSON）需要填写字符串数组。"
                ))
            })?;
            return Ok(distinct_tags(names.iter().map(String::as_str)));
        }
        Ok(self.legacy_tags(legacy))
    }

    pub(super) fn tag_sources(
        &self,
        header: &[Data],
        row: &[Data],
        start_column: usize,
        row_number: usize,
    ) -> CommandResult<Vec<ExcelTagSourceApi>> {
        let mut sources = Vec::new();
        for (columns, json) in [(&self.json_tags, true), (&self.tags, false)] {
            for &column in columns {
                let raw = cell_at(row, Some(column));
                if raw.is_empty() {
                    continue;
                }
                let names = if json {
                    self.tag_names("", &raw, row_number)?
                } else {
                    self.legacy_tags(&raw)
                };
                sources.push(ExcelTagSourceApi {
                    label: format!(
                        "第 {} 列 · {}",
                        start_column + column + 1,
                        cell_at(header, Some(column))
                    ),
                    raw,
                    names,
                    legacy_export: !json && self.export_id.is_some() && self.has_export_usage,
                });
            }
        }
        Ok(sources)
    }

    fn legacy_tags(&self, value: &str) -> Vec<String> {
        if self.export_id.is_some() && self.has_export_usage {
            distinct_tags(value.split('、'))
        } else {
            split_tags(value)
        }
    }

    pub(super) fn options(&self, row: &[Data], combined: &str) -> (Vec<String>, bool, bool) {
        let mut conflict = false;
        let separate = positioned_options(self.option_columns.chunk_by(|a, b| a.0 == b.0).map(
            |columns| {
                let (text, disagree) =
                    first_distinct_cell(columns.iter().map(|&(_, i)| option_cell_at(row, Some(i))));
                conflict |= disagree;
                (columns[0].0, text)
            },
        ));
        if separate.is_empty() {
            let (options, ambiguous) = parse_combined_options(combined);
            (options, ambiguous, conflict)
        } else {
            if !combined.trim().is_empty() {
                conflict |= parse_combined_options(combined).0 != separate;
            }
            (separate, false, conflict)
        }
    }

    pub(super) fn source_columns(&self, header: &[Data], row: &[Data]) -> String {
        let mut columns: Vec<_> = self
            .answer
            .iter()
            .chain(&self.combined_options)
            .chain(self.option_columns.iter().map(|(_, column)| column))
            .copied()
            .collect();
        columns.sort_unstable();
        columns
            .into_iter()
            .filter_map(|column| {
                let value = option_cell_at(row, Some(column));
                (!value.trim().is_empty())
                    .then(|| format!("{}　{}", cell_at(header, Some(column)), value))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn data_ref_to_owned(value: DataRef<'_>) -> Data {
    match value {
        DataRef::Int(v) => Data::Int(v),
        DataRef::Float(v) => Data::Float(v),
        DataRef::String(v) => Data::String(v),
        DataRef::SharedString(v) => Data::String(v.to_owned()),
        DataRef::Bool(v) => Data::Bool(v),
        DataRef::DateTime(v) => Data::DateTime(v),
        DataRef::DateTimeIso(v) => Data::DateTimeIso(v),
        DataRef::DurationIso(v) => Data::DurationIso(v),
        DataRef::Error(v) => Data::Error(v),
        DataRef::Empty => Data::Empty,
    }
}

pub(super) fn is_unmapped_general_format(code: Option<&str>, format_id: Option<u32>) -> bool {
    // 仅 1..164 区间为 OOXML 内置非 General 数字格式 ID；
    // numFmtId >= 164 且工作簿显式声明 formatCode="General" 属于合法自定义格式，不应误拦。
    code.is_some_and(|c| c.eq_ignore_ascii_case("general"))
        && format_id.is_some_and(|id| (1..164).contains(&id))
}

/// 将 Rust `f64::to_string()` 输出的最短精确十进制字符串（支持普通小数与科学计数法）
/// 解析为 `(negative, trimmed_significant_digits, exp10)`，使精确值为 `(-1)^neg * int(digits) * 10^exp10`。
pub(super) fn parse_decimal_float(raw: &str) -> Option<(bool, Vec<u8>, i32)> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let (negative, unsigned) = if let Some(rest) = raw.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = raw.strip_prefix('+') {
        (false, rest)
    } else {
        (false, raw)
    };
    let (mantissa, explicit_exp) = match unsigned.find(['e', 'E']) {
        Some(pos) => {
            let exp_str = &unsigned[pos + 1..];
            let exp = exp_str.parse::<i32>().ok()?;
            (&unsigned[..pos], exp)
        }
        None => (unsigned, 0),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => {
            if f.contains('.') {
                return None;
            }
            (i, f)
        }
        None => (mantissa, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    let mut digits = Vec::with_capacity(int_part.len() + frac_part.len());
    for byte in int_part.bytes().chain(frac_part.bytes()) {
        if !byte.is_ascii_digit() {
            return None;
        }
        digits.push(byte - b'0');
    }
    let mut exp10 = explicit_exp.checked_sub(i32::try_from(frac_part.len()).ok()?)?;
    // 去除前导零
    let first_nonzero = digits.iter().position(|&d| d != 0);
    let Some(start) = first_nonzero else {
        return Some((false, Vec::new(), 0));
    };
    digits.drain(..start);
    // 去除尾随零，同时递增十进制指数
    while digits.last() == Some(&0) {
        digits.pop();
        exp10 = exp10.checked_add(1)?;
    }
    Some((negative, digits, exp10))
}

/// 基于十进制字符串解析与纯十进制整数移位执行精确 half-away-from-zero 舍入，
/// 彻底消除 `0.145 * 100` / `1.005 * 100` 等 IEEE-754 二进制乘方偏差。
fn format_decimal_float(
    n: f64,
    int_width: usize,
    dec_width: usize,
    is_percent: bool,
) -> Option<String> {
    if !n.is_finite() || dec_width > MAX_DISPLAY_FORMAT_DECIMALS {
        return None;
    }
    let raw = n.to_string();
    let (negative, digits, exp10) = parse_decimal_float(&raw)?;
    if digits.is_empty() {
        return Some(format_fixed_decimal(
            false, 0, 0, int_width, dec_width, is_percent,
        ));
    }
    if digits.len() > MAX_FLOAT_SIGNIFICANT_DIGITS {
        return None;
    }
    let percent_shift = if is_percent { 2i32 } else { 0i32 };
    let value_exp = exp10.checked_add(percent_shift)?;
    let sig_len = i32::try_from(digits.len()).ok()?;
    let int_digits = sig_len.checked_add(value_exp)?;
    if int_digits > MAX_FLOAT_INTEGER_DIGITS {
        return None;
    }
    let shift_exp = value_exp.checked_add(i32::try_from(dec_width).ok()?)?;
    let total_units: u128 = if shift_exp >= 0 {
        let total_digits = sig_len.checked_add(shift_exp)?;
        if total_digits > MAX_FLOAT_INTEGER_DIGITS {
            return None;
        }
        let mut acc = 0u128;
        for &d in &digits {
            acc = acc.checked_mul(10)?.checked_add(u128::from(d))?;
        }
        let scale = 10u128.checked_pow(u32::try_from(shift_exp).ok()?)?;
        acc.checked_mul(scale)?
    } else {
        let drop_count = usize::try_from(shift_exp.checked_neg()?).ok()?;
        if drop_count > digits.len() {
            0
        } else if drop_count == digits.len() {
            u128::from(digits[0] >= 5)
        } else {
            let keep_len = digits.len() - drop_count;
            let mut acc = 0u128;
            for &d in &digits[..keep_len] {
                acc = acc.checked_mul(10)?.checked_add(u128::from(d))?;
            }
            if digits[keep_len] >= 5 {
                acc.checked_add(1)?
            } else {
                acc
            }
        }
    };
    if total_units >= MAX_EXACT_FLOAT_INT_U128 {
        return None;
    }
    let negative = negative && total_units != 0;
    let decimal_scale = 10u128.pow(u32::try_from(dec_width).ok()?);
    let int_part = total_units / decimal_scale;
    let frac_part = total_units % decimal_scale;
    Some(format_fixed_decimal(
        negative, int_part, frac_part, int_width, dec_width, is_percent,
    ))
}

/// 统计非负整数剥离十进制尾随零后的有效数字位数（0 视为 0 位），用于对齐 Excel 15 位有效数字显示上限。
fn decimal_significant_digits(mut value: u128) -> usize {
    if value == 0 {
        return 0;
    }
    while value.is_multiple_of(10) {
        value /= 10;
    }
    let mut digits = 0usize;
    while value > 0 {
        digits += 1;
        value /= 10;
    }
    digits
}

fn format_fixed_decimal(
    negative: bool,
    int_part: u128,
    frac_part: u128,
    int_width: usize,
    dec_width: usize,
    is_percent: bool,
) -> String {
    use std::fmt::Write as _;

    let mut output = String::with_capacity(int_width + dec_width + 4);
    if negative {
        output.push('-');
    }
    let _ = write!(&mut output, "{int_part:0int_width$}");
    if dec_width > 0 {
        output.push('.');
        let _ = write!(&mut output, "{frac_part:0dec_width$}");
    }
    if is_percent {
        output.push('%');
    }
    output
}

#[cfg(test)]
pub(super) fn apply_display_format(value: &mut Data, code: Option<&str>) -> bool {
    apply_display_format_with_id(value, code, None)
}

// 仅对可受界精确格式化的全 '0' / 小数 / 百分比格式在纯 Rust 下渲染显示文本；
// 超出 IEEE-754 精确整数界、超 10 位小数、未知内置 numFmtId 或依赖区域/日期基准的格式一律转人工复核。
pub(super) fn apply_display_format_with_id(
    value: &mut Data,
    code: Option<&str>,
    format_id: Option<u32>,
) -> bool {
    if matches!(
        value,
        Data::DateTime(_) | Data::DateTimeIso(_) | Data::DurationIso(_)
    ) {
        return false;
    }
    if is_unmapped_general_format(code, format_id) {
        return false;
    }
    let code = code.unwrap_or("General");
    if code.eq_ignore_ascii_case("general") || code == "@" {
        return true;
    }
    match value {
        Data::String(_) => return !code.contains(';') && !code.contains('@'),
        Data::Int(_) | Data::Float(_) => {}
        _ => return true,
    }
    let is_percent = code.ends_with('%');
    let mask = code.strip_suffix('%').unwrap_or(code);
    let (integer, decimal) = mask.split_once('.').unwrap_or((mask, ""));
    if code.len() > 32
        || integer.is_empty()
        || decimal.len() > MAX_DISPLAY_FORMAT_DECIMALS
        || !integer.bytes().all(|b| b == b'0')
        || !decimal.bytes().all(|b| b == b'0')
        || mask.ends_with('.')
    {
        return false;
    }
    match value {
        Data::Int(n) => {
            let scaled = if is_percent {
                let Some(v) = i128::from(*n).checked_mul(100) else {
                    return false;
                };
                v
            } else {
                i128::from(*n)
            };
            let negative = scaled < 0;
            let abs_int = scaled.unsigned_abs();
            if abs_int >= MAX_EXACT_FLOAT_INT_U128
                || decimal_significant_digits(abs_int) > MAX_FLOAT_SIGNIFICANT_DIGITS
            {
                return false;
            }
            *value = Data::String(format_fixed_decimal(
                negative,
                abs_int,
                0,
                integer.len(),
                decimal.len(),
                is_percent,
            ));
            true
        }
        Data::Float(n) => {
            let Some(formatted) =
                format_decimal_float(*n, integer.len(), decimal.len(), is_percent)
            else {
                return false;
            };
            *value = Data::String(formatted);
            true
        }
        _ => unreachable!(),
    }
}

pub(super) struct ScannedWorksheet {
    pub(super) sparse_rows: BTreeMap<u32, Vec<(u32, Data)>>,
    pub(super) min_col: Option<u32>,
    pub(super) max_col: Option<u32>,
    pub(super) format_notes: BTreeMap<u32, Vec<(u32, String)>>,
    pub(super) formula_cell_count: usize,
}

fn data_ref_text_bytes(value: &DataRef<'_>) -> usize {
    match value {
        DataRef::SharedString(v) => v.len(),
        DataRef::String(v) | DataRef::DateTimeIso(v) | DataRef::DurationIso(v) => v.len(),
        _ => 0,
    }
}

fn data_text_bytes(value: &Data) -> usize {
    match value {
        Data::String(v) | Data::DateTimeIso(v) | Data::DurationIso(v) => v.len(),
        _ => 0,
    }
}

pub(super) fn scan_worksheet_with_limits(
    workbook: &mut Xlsx<Cursor<Vec<u8>>>,
    selected_sheet_name: &str,
    task: &crate::api::tasks::Context,
    max_raw_cells: usize,
    max_non_empty_cells: usize,
    max_formula_scan_cells: usize,
) -> CommandResult<ScannedWorksheet> {
    scan_worksheet_with_text_limits(
        workbook,
        selected_sheet_name,
        task,
        max_raw_cells,
        max_non_empty_cells,
        max_formula_scan_cells,
        MAX_SINGLE_CELL_RAW_BYTES,
        MAX_SCANNED_TEXT_BYTES,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn scan_worksheet_with_text_limits(
    workbook: &mut Xlsx<Cursor<Vec<u8>>>,
    selected_sheet_name: &str,
    task: &crate::api::tasks::Context,
    max_raw_cells: usize,
    max_non_empty_cells: usize,
    max_formula_scan_cells: usize,
    max_single_cell_raw_bytes: usize,
    max_scanned_text_bytes: usize,
) -> CommandResult<ScannedWorksheet> {
    let sheet_error = |error| {
        CommandError::new(
            "XLSX_SHEET_READ_FAILED",
            format!("无法读取工作表“{selected_sheet_name}”：{error}"),
        )
    };
    let mut cells = workbook
        .worksheet_cells_reader(selected_sheet_name)
        .map_err(sheet_error)?;
    let mut sparse_rows: BTreeMap<u32, Vec<(u32, Data)>> = BTreeMap::new();
    let mut min_col: Option<u32> = None;
    let mut max_col: Option<u32> = None;
    let mut format_notes: BTreeMap<u32, Vec<(u32, String)>> = BTreeMap::new();
    let mut scanned_raw_cells = 0usize;
    let mut non_empty_cells = 0usize;
    let mut scanned_text_bytes = 0usize;
    while let Some((cell, style_id)) = cells.next_cell_with_style_id().map_err(sheet_error)? {
        scanned_raw_cells += 1;
        if scanned_raw_cells > max_raw_cells {
            return Err(CommandError::new(
                "XLSX_TOO_MANY_CELLS",
                format!("工作表单元格扫描数量超过 {max_raw_cells} 安全上限。"),
            ));
        }
        if scanned_raw_cells.is_multiple_of(2048) {
            task.checkpoint("读取 Excel 工作表", scanned_raw_cells, None)?;
        }
        let (row_idx, col_idx) = cell.get_position();
        if row_idx >= MAX_EXCEL_ROWS || col_idx >= MAX_EXCEL_COLS {
            return Err(CommandError::new(
                "XLSX_CELL_COORD_INVALID",
                format!(
                    "Excel 工作表包含超出合法范围的单元格坐标（第 {} 行、第 {} 列），已停止读取。",
                    u64::from(row_idx) + 1,
                    u64::from(col_idx) + 1
                ),
            ));
        }
        // 在执行 SharedString / String 拥有权克隆前先校验单格上界与累计配额，
        // 阻止恶意数十 MB 共享字符串被跨单元格反复克隆导致内存瞬间耗尽。
        let raw_text_bytes = data_ref_text_bytes(cell.get_value());
        if raw_text_bytes > max_single_cell_raw_bytes {
            return Err(CommandError::new(
                "XLSX_CELL_TOO_LARGE",
                format!(
                    "Excel 工作表单个单元格文本体积超过 {max_single_cell_raw_bytes} 字节安全上限，已停止读取。"
                ),
            ));
        }
        if scanned_text_bytes.saturating_add(raw_text_bytes) > max_scanned_text_bytes {
            return Err(CommandError::new(
                "XLSX_TEXT_LIMIT_EXCEEDED",
                format!(
                    "Excel 工作表累计文本体积超过 {max_scanned_text_bytes} 字节安全上限，已停止读取。"
                ),
            ));
        }
        let mut value = data_ref_to_owned(cell.get_value().clone());
        let style = cells.styles().get(style_id);
        let number_format = style.and_then(|s| s.number_format.as_ref());
        let code = number_format.map(|f| f.format_code.as_str());
        let format_id = number_format.and_then(|f| f.format_id);
        let unknown = style_id != 0 && style.is_none();
        let unmapped_general = is_unmapped_general_format(code, format_id);
        let format_unhandled =
            unknown || !apply_display_format_with_id(&mut value, code, format_id);
        if matches!(value, Data::Empty) {
            continue;
        }
        non_empty_cells += 1;
        if non_empty_cells > max_non_empty_cells {
            return Err(CommandError::new(
                "XLSX_TOO_MANY_CELLS",
                format!("工作表非空单元格数量超过 {max_non_empty_cells} 安全上限。"),
            ));
        }
        let next_min = min_col.map_or(col_idx, |current| current.min(col_idx));
        let next_max = max_col.map_or(col_idx, |current| current.max(col_idx));
        let width = (next_max.saturating_sub(next_min) as usize).saturating_add(1);
        if width > MAX_COLUMNS {
            return Err(CommandError::new(
                "XLSX_TOO_MANY_COLUMNS",
                format!("工作表包含 {width} 列，超过 {MAX_COLUMNS} 列安全上限。"),
            ));
        }
        let format_note = if format_unhandled {
            let col_number = usize::try_from(col_idx)
                .ok()
                .and_then(|c| c.checked_add(1))
                .ok_or_else(|| {
                    CommandError::new(
                        "XLSX_CELL_COORD_INVALID",
                        "Excel 工作表单元格列号超出安全范围，已停止读取。",
                    )
                })?;
            let row_number = u64::from(row_idx) + 1;
            let reference = format!("{}{}", excel_column_label(col_number), row_number);
            let format_desc = if unknown {
                "未知格式".to_owned()
            } else if unmapped_general {
                let id = format_id.expect("unmapped general format must carry non-zero format_id");
                if matches!(
                    value,
                    Data::DateTime(_) | Data::DateTimeIso(_) | Data::DurationIso(_)
                ) {
                    format!("内置日期格式 #{id}")
                } else {
                    format!("内置格式 #{id}")
                }
            } else if matches!(value, Data::DateTimeIso(_))
                && code.is_none_or(|c| c.eq_ignore_ascii_case("general"))
            {
                "ISO 日期时间".to_owned()
            } else if matches!(value, Data::DurationIso(_))
                && code.is_none_or(|c| c.eq_ignore_ascii_case("general"))
            {
                "ISO 时长".to_owned()
            } else {
                code.unwrap_or("未知格式").chars().take(80).collect()
            };
            Some(format!(
                "{reference} 的显示格式“{format_desc}”需要对照原表确认或补全。"
            ))
        } else {
            None
        };
        // 将单元格文本与未处理显示格式说明（format_notes）一并计入累计文本预算，
        // 防止海量带长自定义 formatCode 的短数值单元格脱离 MAX_SCANNED_TEXT_BYTES 预算导致内存膨胀。
        let stored_text_bytes =
            data_text_bytes(&value).saturating_add(format_note.as_ref().map_or(0, String::len));
        scanned_text_bytes = scanned_text_bytes.saturating_add(stored_text_bytes);
        if scanned_text_bytes > max_scanned_text_bytes {
            return Err(CommandError::new(
                "XLSX_TEXT_LIMIT_EXCEEDED",
                format!(
                    "Excel 工作表累计文本体积超过 {max_scanned_text_bytes} 字节安全上限，已停止读取。"
                ),
            ));
        }
        if let Some(note) = format_note {
            format_notes
                .entry(row_idx)
                .or_default()
                .push((col_idx, note));
        }
        min_col = Some(next_min);
        max_col = Some(next_max);
        sparse_rows
            .entry(row_idx)
            .or_default()
            .push((col_idx, value));
    }
    drop(cells);

    // 共享公式可能带空表达式；在独立遍历中提取公式元数据并同样受原始单元格扫描上限保护。
    let mut formulas = workbook
        .worksheet_cells_reader(selected_sheet_name)
        .map_err(sheet_error)?;
    let mut formula_cell_count = 0usize;
    let mut formula_scan = 0usize;
    while let Some(record) = formulas
        .next_cell_with_formula_metadata()
        .map_err(sheet_error)?
    {
        formula_scan += 1;
        if formula_scan > max_formula_scan_cells {
            return Err(CommandError::new(
                "XLSX_TOO_MANY_CELLS",
                format!("工作表公式扫描单元格数量超过 {max_formula_scan_cells} 安全上限。"),
            ));
        }
        if formula_scan.is_multiple_of(2048) {
            task.checkpoint("检查 Excel 公式", formula_scan, None)?;
        }
        if record.pos.0 >= MAX_EXCEL_ROWS || record.pos.1 >= MAX_EXCEL_COLS {
            return Err(CommandError::new(
                "XLSX_CELL_COORD_INVALID",
                format!(
                    "Excel 工作表包含超出合法范围的公式单元格坐标（第 {} 行、第 {} 列），已停止读取。",
                    u64::from(record.pos.0) + 1,
                    u64::from(record.pos.1) + 1
                ),
            ));
        }
        if record.formula.is_some_and(|f| match f {
            XlsxFormulaMetadata::Normal { formula }
            | XlsxFormulaMetadata::Shared { formula, .. } => !formula.trim().is_empty(),
            _ => true,
        }) {
            formula_cell_count += 1;
        }
    }
    drop(formulas);

    Ok(ScannedWorksheet {
        sparse_rows,
        min_col,
        max_col,
        format_notes,
        formula_cell_count,
    })
}

pub(super) fn open_xlsx(bytes: &[u8]) -> CommandResult<Xlsx<Cursor<Vec<u8>>>> {
    Xlsx::new(Cursor::new(bytes.to_vec())).map_err(|error| {
        CommandError::new("XLSX_OPEN_FAILED", format!("Excel 工作簿无法打开：{error}"))
    })
}

pub(super) fn safe_sheet_names<RS: std::io::Read + std::io::Seek>(
    workbook: &Xlsx<RS>,
) -> CommandResult<Vec<String>> {
    let names = workbook.sheet_names();
    if names.is_empty() || names.len() > MAX_XLSX_SHEETS {
        return Err(CommandError::new(
            "XLSX_SHEET_COUNT_INVALID",
            format!("Excel 工作表数量必须在 1 到 {MAX_XLSX_SHEETS} 之间。"),
        ));
    }
    Ok(names)
}

pub(super) fn default_sheet_name(sheet_names: &[String]) -> &str {
    sheet_names
        .iter()
        .find(|name| normalized_header(name) == "题库")
        .or_else(|| sheet_names.first())
        .map(String::as_str)
        .unwrap_or("题库")
}

pub(super) fn cell_at(row: &[Data], column: Option<usize>) -> String {
    column
        .and_then(|index| row.get(index))
        .map(cell_text)
        .unwrap_or_default()
}

pub(super) fn option_cell_at(row: &[Data], column: Option<usize>) -> String {
    match column.and_then(|index| row.get(index)) {
        Some(Data::String(text)) => truncate_chars(text, MAX_CELL_CHARS),
        Some(cell) => cell_text(cell),
        None => String::new(),
    }
}

fn cell_text(cell: &Data) -> String {
    let value = match cell {
        Data::Empty => String::new(),
        Data::String(value) => value.clone(),
        other => other.to_string(),
    };
    truncate_chars(value.trim(), MAX_CELL_CHARS)
}

fn normalized_header(value: &str) -> String {
    value
        .nfkc()
        .flat_map(char::to_lowercase)
        .filter(|character| {
            !character.is_whitespace() && !matches!(character, '_' | '-' | ':' | '：')
        })
        .collect()
}

fn option_column_label(key: &str) -> Option<char> {
    let normalized = key.nfkc().collect::<String>().to_ascii_uppercase();
    for value in [
        normalized.strip_prefix("选项"),
        normalized.strip_suffix("选项"),
        normalized.strip_prefix("OPTION"),
    ]
    .into_iter()
    .flatten()
    {
        let mut chars = value.chars();
        let label = chars.next()?;
        if chars.next().is_none() && label.is_ascii_uppercase() {
            return Some(label);
        }
    }
    None
}

// Both sources are sorted by their original A–Z labels. Trailing unused
// columns are optional, but an interior gap is part of the answer key.
pub(super) fn positioned_options(entries: impl IntoIterator<Item = (char, String)>) -> Vec<String> {
    let mut values = Vec::new();
    for (label, text) in entries {
        if !text.trim().is_empty() {
            values.resize_with(label as usize - 'A' as usize, String::new);
            values.push(text);
        }
    }
    values
}
