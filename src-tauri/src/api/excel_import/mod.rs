//! Excel 题库工作簿解析、流式安全预检、历史兼容识别与模板导出模块。

use std::{collections::HashSet, fs, path::PathBuf};

use calamine::Data;
use unicode_normalization::UnicodeNormalization;

use super::models::{
    CommandError, CommandResult, ExcelImportAnalysisApi, ExcelImportRequestApi, ExcelImportRowApi,
    ExcelWorkbookInspectionApi,
};

mod legacy_compat;
mod preflight;
mod reader;
mod template;
#[cfg(test)]
mod tests;

pub(super) use legacy_compat::{LITERAL_DIGESTS, truncation_literal_digest};
use legacy_compat::{
    TRUNCATED, export_format, first_distinct_cell, literal_digests, without_empty_placeholder,
};
#[cfg(test)]
use legacy_compat::{parse_combined_options, push_literal_digest_line, split_tags};
use preflight::preflight_archive;
#[cfg(test)]
use preflight::{MAX_SHARED_STRINGS_UNIQUE_COUNT, MAX_WORKBOOK_DEFINED_NAMES};
use reader::{
    HeaderMapping, MAX_SCANNED_NON_EMPTY_CELLS, MAX_SCANNED_RAW_CELLS, ScannedWorksheet, cell_at,
    default_sheet_name, open_xlsx, option_cell_at, safe_sheet_names, scan_worksheet_with_limits,
};
#[cfg(test)]
use reader::{
    MAX_SINGLE_CELL_RAW_BYTES, apply_display_format, apply_display_format_with_id,
    is_unmapped_general_format, parse_decimal_float, scan_worksheet_with_text_limits,
};
#[cfg(test)]
use template::MAX_TEMPLATE_BYTES;
pub(super) use template::create_template;

pub(super) const EXCEL_IMPORT_PARSER_VERSION: &str = "xlsx-text-v23";
pub(super) const LOSSLESS_EXPORT_APP: &str = "TK试题题库 (lossless-2)";
pub(super) const TAG_LIST_HEADER: &str = "标签（JSON）";
const MAX_XLSX_SOURCE_BYTES: u64 = 100 * 1024 * 1024;
const MAX_XLSX_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_XLSX_PARTS: usize = 4_096;
const MAX_XLSX_SHEETS: usize = 20;
const MAX_IMPORT_ITEMS: usize = 5_000;
const MAX_HEADER_SEARCH_ROWS: usize = 20;
const MAX_COLUMNS: usize = 128;
const MAX_CELL_CHARS: usize = 32_767;
pub(super) struct PreparedExcelImportSource {
    pub analysis: ExcelImportAnalysisApi,
    pub source_filename: String,
    pub source_bytes: Vec<u8>,
}

struct LoadedWorkbook {
    display_path: String,
    filename: String,
    bytes: Vec<u8>,
}

pub(super) fn inspect_workbook(input_path: String) -> CommandResult<ExcelWorkbookInspectionApi> {
    let loaded = load_workbook(&input_path)?;
    let workbook = open_xlsx(&loaded.bytes)?;
    let sheet_names = safe_sheet_names(&workbook)?;
    let default_sheet_name = default_sheet_name(&sheet_names).to_owned();
    Ok(ExcelWorkbookInspectionApi {
        source_path: loaded.display_path,
        source_file_name: loaded.filename,
        source_file_size: u64::try_from(loaded.bytes.len()).unwrap_or(u64::MAX),
        sheet_names,
        default_sheet_name,
    })
}

#[cfg(test)]
pub(super) fn prepare_import(
    request: ExcelImportRequestApi,
) -> CommandResult<PreparedExcelImportSource> {
    prepare_import_with_task(request, &super::tasks::Context::default())
}
pub(super) fn prepare_import_with_task(
    request: ExcelImportRequestApi,
    task: &super::tasks::Context,
) -> CommandResult<PreparedExcelImportSource> {
    task.checkpoint("检查 Excel 文件结构", 0, None)?;
    let loaded = load_workbook(&request.input_path)?;
    let mut workbook = open_xlsx(&loaded.bytes)?;
    let sheet_names = safe_sheet_names(&workbook)?;
    let selected_sheet_name = match request.sheet_name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => sheet_names
            .iter()
            .find(|candidate| candidate.as_str() == name)
            .cloned()
            .ok_or_else(|| {
                CommandError::validation("所选 Excel 工作表已经不存在，请重新选择文件。")
            })?,
        _ => default_sheet_name(&sheet_names).to_owned(),
    };
    task.checkpoint("读取 Excel 工作表", 0, None)?;
    // 流式读取工作表单元格与公式元数据，按实际非空单元格稀疏存储并在列跨度或扫描数超限时立即拒绝，
    // 防止恶意或异常远端单元格（如 A1 + XFD1048576）或巨量空单元格导致 OOM 或 CPU 耗尽。
    let ScannedWorksheet {
        sparse_rows,
        min_col,
        max_col,
        format_notes,
        formula_cell_count,
    } = scan_worksheet_with_limits(
        &mut workbook,
        &selected_sheet_name,
        task,
        MAX_SCANNED_RAW_CELLS,
        MAX_SCANNED_NON_EMPTY_CELLS,
        MAX_SCANNED_RAW_CELLS,
    )?;
    let (Some(min_col), Some(max_col), Some(&min_row)) =
        (min_col, max_col, sparse_rows.keys().next())
    else {
        return Err(CommandError::new(
            "XLSX_HEADER_NOT_FOUND",
            "前 20 行中没有找到完整表头。至少需要“题型、题干（或题干内容）、答案（或正确答案）”三列。",
        ));
    };
    let start_column = min_col as usize;
    let sheet_width = (max_col.saturating_sub(min_col) as usize).saturating_add(1);
    let materialize_row = |entries: &[(u32, Data)]| -> Vec<Data> {
        let mut dense = vec![Data::Empty; sheet_width];
        for (col_idx, data) in entries {
            let relative = col_idx.saturating_sub(min_col) as usize;
            if let Some(slot) = dense.get_mut(relative) {
                *slot = data.clone();
            }
        }
        dense
    };
    let header_search_end = min_row.saturating_add(MAX_HEADER_SEARCH_ROWS as u32);
    let (header_row_idx, header_vec, headers) = sparse_rows
        .range(..header_search_end)
        .find_map(|(&row_idx, entries)| {
            let dense = materialize_row(entries);
            let mapping = HeaderMapping::from_row(&dense);
            mapping.is_complete().then_some((row_idx, dense, mapping))
        })
        .ok_or_else(|| {
            CommandError::new(
                "XLSX_HEADER_NOT_FOUND",
                "前 20 行中没有找到完整表头。至少需要“题型、题干（或题干内容）、答案（或正确答案）”三列。",
            )
        })?;
    let export_format = export_format(&loaded.bytes);
    let literals = literal_digests(&loaded.bytes);
    let historical_export = headers.export_id.is_some()
        && headers.has_export_usage
        && matches!(export_format, None | Some(0));
    let legacy_placeholders = historical_export
        && !headers.combined_options.is_empty()
        && headers.option_columns.is_empty();
    let header = header_vec.as_slice();
    let export_history = headers.export_id.is_some()
        && (headers.has_export_usage
            || ["创建时间", "更新时间"].iter().all(|name| {
                header
                    .iter()
                    .any(|c| matches!(c, Data::String(v) if v.trim() == *name))
            }));
    // Worksheet columns survive copying an old sheet into a newer workbook.
    let check_truncation = export_format == Some(2)
        || (export_history && (export_format != Some(1) || !headers.combined_options.is_empty()))
        || (export_format == Some(0) && (headers.export_id.is_some() || headers.has_export_usage));
    let historical_columns = !headers.subject.is_empty()
        && ["序号", "创建时间", "更新时间"].iter().all(|name| {
            header
                .iter()
                .any(|cell| matches!(cell, Data::String(v) if v.trim() == *name))
        });
    let mut parsed_rows = Vec::new();
    let mut source_item_count = 0usize;
    let total_data_rows = sparse_rows
        .range((
            std::ops::Bound::Excluded(header_row_idx),
            std::ops::Bound::Unbounded,
        ))
        .count();
    for (seen_index, (&row_idx, entries)) in sparse_rows
        .range((
            std::ops::Bound::Excluded(header_row_idx),
            std::ops::Bound::Unbounded,
        ))
        .enumerate()
    {
        if seen_index % 32 == 0 {
            task.checkpoint("识别 Excel 题目行", seen_index, Some(total_data_rows))?;
        }
        let row_vec = materialize_row(entries);
        let row = row_vec.as_slice();
        let row_number = (row_idx as usize).saturating_add(1);
        let mut field_notes = Vec::new();
        if let Some(notes) = format_notes.get(&row_idx) {
            for &(col, ref note) in notes {
                let c = col as usize - start_column;
                if headers
                    .question_type
                    .iter()
                    .chain(&headers.subject)
                    .chain(&headers.chapter)
                    .chain(&headers.unit)
                    .chain(&headers.stem)
                    .chain(&headers.answer)
                    .chain(&headers.explanation)
                    .chain(&headers.tags)
                    .chain(&headers.json_tags)
                    .chain(&headers.combined_options)
                    .chain(headers.option_columns.iter().map(|(_, c)| c))
                    .any(|&field| field == c)
                {
                    field_notes.push(note.clone());
                }
            }
        }
        let legacy_layout = historical_columns && !headers.combined_options.is_empty();
        let id = cell_at(row, headers.export_id);
        let unverified_marker = |c: usize| {
            let Some(Data::String(raw)) = row.get(c) else {
                return false;
            };
            raw.contains(TRUNCATED)
                && !truncation_literal_digest(
                    &selected_sheet_name,
                    row_number,
                    start_column + c + 1,
                    &id,
                    &cell_at(header, Some(c)),
                    raw,
                )
                .is_some_and(|hash| literals.contains(&hash))
        };
        let historical_row = check_truncation || (legacy_layout && !headers.has_source);
        let truncated_cell = |c: usize| {
            if !historical_row || !unverified_marker(c) {
                return false;
            }
            let raw = option_cell_at(row, Some(c));
            // An attribution column on an external workbook is compatible with a teacher quoting a message.
            // Old global literal hashes are ambiguous even on their original dedicated-column sheet.
            let external_quote = headers.has_source
                && export_format.is_none()
                && !raw.trim_end().ends_with(TRUNCATED);
            let old_literal = export_format == Some(2) && headers.combined_options.is_empty() && {
                use sha2::{Digest, Sha256};
                literals.contains(&format!("{:x}", Sha256::digest(raw.as_bytes())))
            };
            !external_quote && !old_literal
        };
        {
            let marked: Vec<_> = headers
                .question_type
                .iter()
                .chain(&headers.subject)
                .chain(&headers.chapter)
                .chain(&headers.unit)
                .chain(&headers.stem)
                .chain(&headers.answer)
                .chain(&headers.explanation)
                .chain(&headers.combined_options)
                .chain(headers.option_columns.iter().map(|(_, c)| c))
                .filter(|&&c| unverified_marker(c) && !truncated_cell(c))
                .map(|&c| {
                    format!(
                        "{}：{}",
                        cell_at(header, Some(c)),
                        option_cell_at(row, Some(c))
                    )
                })
                .collect();
            if !marked.is_empty() {
                field_notes.push(format!(
                    "来源单元格含截断标记。请对照原题补齐内容，或确认这是题目原文后保留。\n{}",
                    marked.join("\n")
                ));
            }
        }
        let mut type_column_conflict = None;
        let mut read_field = |label: &str, columns: &[usize]| {
            let (value, mut conflict) = first_distinct_cell(columns.iter().map(|&c| {
                if matches!(label, "题干" | "解析") {
                    option_cell_at(row, Some(c))
                } else {
                    cell_at(row, Some(c))
                }
            }));
            if conflict && label == "题型" {
                let key = |text: &str| {
                    text.nfkc()
                        .flat_map(char::to_lowercase)
                        .filter(|c| !c.is_whitespace())
                        .collect::<String>()
                };
                let first = key(&value);
                conflict = columns
                    .iter()
                    .map(|&c| cell_at(row, Some(c)))
                    .any(|s| !s.is_empty() && key(&s) != first);
            }
            let truncated = columns.iter().copied().any(truncated_cell);
            if conflict || truncated {
                let sources = columns
                    .iter()
                    .filter_map(|&c| {
                        let raw = cell_at(row, Some(c));
                        (!raw.is_empty()).then(|| {
                            format!(
                                "第 {} 列 · {}　{}",
                                start_column + c + 1,
                                cell_at(header, Some(c)),
                                raw
                            )
                        })
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let reason = if truncated {
                    "旧表内容已截断，请补全"
                } else {
                    "来源列不一致，请核对"
                };
                let note = format!("{label}（{reason}）\n{sources}");
                if label == "题型" && !truncated {
                    type_column_conflict = Some(super::models::ExcelTypeColumnConflictApi {
                        names: columns
                            .iter()
                            .map(|&c| cell_at(row, Some(c)))
                            .filter(|s| !s.is_empty())
                            .collect(),
                        note,
                    });
                } else {
                    field_notes.push(note);
                }
                return String::new();
            }
            value
        };
        let question_type = read_field("题型", &headers.question_type);
        let subject_name = read_field("科目", &headers.subject);
        let chapter_name = read_field("章节", &headers.chapter);
        let unit_name = (!headers.unit.is_empty()).then(|| read_field("单元", &headers.unit));
        let stem = read_field("题干", &headers.stem);
        let explanation = read_field("解析", &headers.explanation);
        let answer_text = |column| {
            let value = option_cell_at(row, column);
            if legacy_placeholders {
                without_empty_placeholder(&value)
            } else {
                value
            }
        };
        let (answer, answer_review_required) =
            first_distinct_cell(headers.answer.iter().map(|i| answer_text(Some(*i))));
        let explanation = if legacy_placeholders {
            without_empty_placeholder(&explanation)
        } else {
            explanation
        };
        let truncated_answer = headers.answer.iter().copied().any(truncated_cell);
        let answer_review_required = answer_review_required || truncated_answer;
        let (combined_options, combined_conflict) = first_distinct_cell(
            headers
                .combined_options
                .iter()
                .map(|i| option_cell_at(row, Some(*i))),
        );
        let tag_cells_empty = headers
            .tags
            .iter()
            .chain(&headers.json_tags)
            .all(|&column| cell_at(row, Some(column)).is_empty());
        if [
            &question_type,
            &subject_name,
            &chapter_name,
            unit_name.as_deref().unwrap_or_default(),
            &stem,
            &answer,
            &explanation,
            &combined_options,
        ]
        .iter()
        .all(|value| value.trim().is_empty())
            && type_column_conflict.is_none()
            && field_notes.is_empty()
            && tag_cells_empty
            && headers
                .option_columns
                .iter()
                .all(|(_, column)| cell_at(row, Some(*column)).trim().is_empty())
        {
            continue;
        }
        source_item_count += 1;
        if parsed_rows.len() >= MAX_IMPORT_ITEMS {
            continue;
        }
        let (mut options, ambiguous, option_conflict) = headers.options(row, &combined_options);
        let truncated_options = headers
            .combined_options
            .iter()
            .copied()
            .chain(headers.option_columns.iter().map(|(_, c)| *c))
            .any(truncated_cell);
        if truncated_options {
            field_notes.push("旧表选项已截断，请按原题补齐选项并核对答案。".to_owned());
            // A truncated combined column may have lost whole options after the last visible item.
            // Retain all original columns below and require an explicit key after reconstruction.
            for text in &mut options {
                if text.ends_with("…（内容已截断）") {
                    text.clear();
                }
            }
        }
        let answer_review_required = answer_review_required || truncated_options;
        let mut seen = HashSet::new();
        let duplicate_text = options
            .iter()
            .map(|text| text.trim())
            .filter(|text| !text.is_empty())
            .any(|text| !seen.insert(text));
        let option_review_required = ambiguous
            || duplicate_text
            || option_conflict
            || combined_conflict
            || truncated_options;
        let source_option_text = if option_conflict || combined_conflict || answer_review_required {
            Some(headers.source_columns(header, row))
        } else if ambiguous {
            Some(combined_options)
        } else if duplicate_text {
            Some(
                options
                    .iter()
                    .enumerate()
                    .map(|(i, text)| format!("{}. {text}", char::from(b'A' + i as u8)))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        } else {
            None
        };
        let sources = headers.tag_sources(header, row, start_column, row_number)?;
        let tag_names = sources
            .first()
            .map(|source| source.names.clone())
            .unwrap_or_default();
        let keys = |names: &[String]| {
            names
                .iter()
                .map(|name| name.nfkc().collect::<String>().to_lowercase())
                .collect::<HashSet<_>>()
        };
        let preferred = keys(&tag_names);
        let json_count = headers
            .json_tags
            .iter()
            .filter(|&&column| !cell_at(row, Some(column)).is_empty())
            .count();
        let joined = tag_names.join("、");
        let oversized = sources.iter().any(|s| {
            s.names
                .iter()
                .any(|name| name.nfkc().count() > super::taxonomy::TAG_NAME_MAX)
        });
        let conflict = oversized
            || sources.iter().enumerate().skip(1).any(|(index, source)| {
                let legacy_display_of_json =
                    json_count > 0 && index >= json_count && source.raw == joined;
                keys(&source.names) != preferred && !legacy_display_of_json
            });
        let tag_column_review = conflict.then(|| {
            sources
                .iter()
                .map(|s| format!("{}　{}", s.label, s.raw))
                .collect::<Vec<_>>()
                .join("\n")
        });
        let legacy_tag_text = sources
            .first()
            .filter(|s| !conflict && json_count == 0 && s.legacy_export && s.raw.contains('、'))
            .map(|s| s.raw.clone());
        parsed_rows.push(ExcelImportRowApi {
            type_column_conflict,
            row_number: u32::try_from(row_number).unwrap_or(u32::MAX),
            question_type,
            subject_name,
            chapter_name,
            unit_name,
            stem,
            options,
            source_option_text,
            field_column_review: (!field_notes.is_empty()).then(|| field_notes.join("\n\n")),
            tag_column_review,
            tag_sources: if conflict { sources } else { Vec::new() },
            legacy_tag_text,
            option_review_required,
            answer_review_required,
            answer: if answer_review_required {
                String::new()
            } else {
                answer
            },
            explanation,
            tag_names,
        });
    }
    if source_item_count == 0 {
        return Err(CommandError::new(
            "XLSX_NO_QUESTION_ROWS",
            "表头下方没有找到题目数据。请填写后重新导入。",
        ));
    }
    let omitted_item_count = source_item_count.saturating_sub(parsed_rows.len());
    let mut warnings = Vec::new();
    let ambiguous = parsed_rows
        .iter()
        .filter(|row| row.option_review_required || row.answer_review_required)
        .count();
    if ambiguous > 0 {
        warnings.push(format!(
            "有 {ambiguous} 行选项或答案存在歧义，已保留来源内容，请逐题对照原表核对列值、选项和答案。"
        ));
    }
    if formula_cell_count > 0 {
        warnings.push(format!(
            "所选工作表含 {formula_cell_count} 个公式单元格；软件不会执行公式，只读取文件中已保存的显示值。"
        ));
    }
    if omitted_item_count > 0 {
        warnings.push(format!(
            "工作表共有 {source_item_count} 行题目，本次只载入前 {MAX_IMPORT_ITEMS} 行；请拆分文件后导入剩余内容。"
        ));
    }
    let source_file_size = u64::try_from(loaded.bytes.len()).unwrap_or(u64::MAX);
    Ok(PreparedExcelImportSource {
        analysis: ExcelImportAnalysisApi {
            source_path: loaded.display_path,
            source_file_name: loaded.filename.clone(),
            source_file_size,
            selected_sheet_name,
            sheet_names,
            header_row_number: u32::try_from((header_row_idx as usize).saturating_add(1))
                .unwrap_or(u32::MAX),
            source_item_count: u32::try_from(source_item_count).unwrap_or(u32::MAX),
            omitted_item_count: u32::try_from(omitted_item_count).unwrap_or(u32::MAX),
            formula_cell_count: u32::try_from(formula_cell_count).unwrap_or(u32::MAX),
            rows: parsed_rows,
            warnings,
        },
        source_filename: loaded.filename,
        source_bytes: loaded.bytes,
    })
}

fn load_workbook(input_path: &str) -> CommandResult<LoadedWorkbook> {
    let requested = PathBuf::from(input_path.trim());
    if input_path.trim().is_empty() || !requested.is_absolute() {
        return Err(CommandError::validation(
            "Excel 导入文件必须使用非空的绝对路径。",
        ));
    }
    if !requested
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xlsx"))
    {
        return Err(CommandError::validation(
            "题库 Excel 导入只接受 .xlsx 文件。",
        ));
    }
    let requested_metadata = fs::symlink_metadata(&requested).map_err(|error| {
        CommandError::new(
            "XLSX_SOURCE_UNAVAILABLE",
            format!("Excel 文件不存在或无法访问：{error}"),
        )
    })?;
    if requested_metadata.file_type().is_symlink() || !requested_metadata.is_file() {
        return Err(CommandError::new(
            "XLSX_SOURCE_UNSAFE",
            "所选 Excel 来源不是安全的真实文件。",
        ));
    }
    if requested_metadata.len() == 0 || requested_metadata.len() > MAX_XLSX_SOURCE_BYTES {
        return Err(CommandError::new(
            "XLSX_SOURCE_SIZE_INVALID",
            "Excel 文件必须大于 0 字节且不超过 100 MB。",
        ));
    }
    let canonical = fs::canonicalize(&requested).map_err(|error| {
        CommandError::new(
            "XLSX_SOURCE_UNAVAILABLE",
            format!("无法定位 Excel 文件：{error}"),
        )
    })?;
    let bytes = fs::read(&canonical).map_err(|error| {
        CommandError::new(
            "XLSX_SOURCE_READ_FAILED",
            format!("无法读取 Excel 文件：{error}"),
        )
    })?;
    preflight_archive(&bytes)?;
    let filename = canonical
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .ok_or_else(|| CommandError::validation("Excel 文件名包含无法安全保存的字符。"))?;
    Ok(LoadedWorkbook {
        display_path: canonical.to_string_lossy().into_owned(),
        filename,
        bytes,
    })
}
