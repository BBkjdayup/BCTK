use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Cursor, Read},
    path::{Path, PathBuf},
};

#[cfg(test)]
use crate::docx::raw_copy_with_replacements;
use crate::docx::{
    Diagnostic, DiagnosticSeverity, DocumentTable, DocxError, DocxLimits,
    ExtractedEditableFormulaOccurrence, ExtractedImageOccurrence, ExtractedMathTypeOccurrence,
    FORMULA_PLACEHOLDER, PackageInspection, PackageKind, Paragraph, ParsedDocument, RawCopyExport,
    ScriptKind, ScriptRun, ValidatedPackage, inspect_docx,
    raw_copy_with_replacements_and_additions, read_images_from_package, read_mathtype_from_package,
    read_omml_from_document, unicode_math_text_to_latex,
};

#[cfg(test)]
use super::models::ExportDocxRequestApi;
use super::models::{
    AnalyzeDocxRequestApi, CommandError, CommandResult, DocxAnalysisApi, DocxDiagnosticApi,
    DocxExportResultApi, DocxParagraphApi,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WordFileKind {
    Document,
    Template,
}

const MAX_ANALYSIS_PARAGRAPHS: usize = 50_000;
const MAX_ANALYSIS_VISIBLE_BYTES: usize = 10 * 1024 * 1024;

struct SourcePath {
    canonical: PathBuf,
    display: String,
    file_kind: WordFileKind,
}

struct OutputPath {
    normalized: PathBuf,
    display: String,
    file_kind: WordFileKind,
}

pub(super) struct PreparedWordImportSource {
    pub analysis: DocxAnalysisApi,
    pub source_filename: String,
    pub source_bytes: Vec<u8>,
    pub images: Vec<ExtractedImageOccurrence>,
    pub formulas: Vec<ExtractedEditableFormulaOccurrence>,
    pub tables: Vec<DocumentTable>,
}

#[cfg(test)]
pub(super) fn prepare_word_import(
    request: AnalyzeDocxRequestApi,
) -> CommandResult<PreparedWordImportSource> {
    prepare_word_import_with_task(request, &super::tasks::Context::default())
}

pub(super) fn prepare_word_import_with_task(
    request: AnalyzeDocxRequestApi,
    task: &super::tasks::Context,
) -> CommandResult<PreparedWordImportSource> {
    task.checkpoint("检查 Word 文件结构", 0, None)?;
    let source = validate_source_path(&request.input_path)?;
    if source.file_kind != WordFileKind::Document {
        return Err(CommandError::new(
            "WORD_IMPORT_REQUIRES_DOCX",
            "题库导入只接受 .docx 文档；.dotx 模板请到模板管理中导入。",
        ));
    }
    let source_filename = source
        .canonical
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .ok_or_else(|| {
            CommandError::new(
                "DOCX_SOURCE_FILENAME_INVALID",
                "Word 文件名包含无法安全保存的字符，请重命名后重试。",
            )
        })?;
    let limits = DocxLimits {
        allow_mathtype_ole: true,
        allow_ignored_header_footer_external_images: true,
        ..DocxLimits::default()
    };
    let source_bytes = read_source_bounded(&source.canonical, limits.max_archive_bytes)?;
    let mut package =
        ValidatedPackage::open(&source_bytes, &limits).map_err(import_analysis_error)?;
    let document = package.read_document().map_err(import_analysis_error)?;
    let mut analysis = analyze_document(
        &source,
        u64::try_from(source_bytes.len()).unwrap_or(u64::MAX),
        package.inspection(),
        &document,
    )?;
    if !analysis.is_valid {
        let message = analysis
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.severity == "error")
            .map(|diagnostic| diagnostic.message.clone())
            .unwrap_or_else(|| "Word 文档未通过安全与结构检查。".to_owned());
        return Err(CommandError::new("DOCX_IMPORT_ANALYSIS_REJECTED", message));
    }
    task.checkpoint("提取图片", 0, None)?;
    let mut images = read_images_from_package(&mut package).map_err(|error| {
        let message = diagnostics_from_error(error)
            .into_iter()
            .next()
            .map(|diagnostic| diagnostic.message)
            .unwrap_or_else(|| "无法安全提取 Word 图片。".to_owned());
        CommandError::new("DOCX_IMAGE_EXTRACTION_FAILED", message)
    })?;
    task.checkpoint("读取段落与表格", 0, None)?;
    let tables = document.tables.clone();
    task.checkpoint("转换 Word 原生公式", 0, None)?;
    let native_formulas = read_omml_from_document(&document).map_err(|error| {
        let message = diagnostics_from_error(error)
            .into_iter()
            .next()
            .map(|diagnostic| diagnostic.message)
            .unwrap_or_else(|| "无法安全转换 Word 原生公式。".to_owned());
        CommandError::new("DOCX_OMML_CONVERSION_FAILED", message)
    })?;
    task.checkpoint("转换 MathType 公式", 0, None)?;
    let mathtype_formulas = read_mathtype_from_package(&mut package).map_err(|error| {
        let message = diagnostics_from_error(error)
            .into_iter()
            .next()
            .map(|diagnostic| diagnostic.message)
            .unwrap_or_else(|| "无法安全转换 Word 中的 MathType 公式。".to_owned());
        CommandError::new("DOCX_MATHTYPE_CONVERSION_FAILED", message)
    })?;
    task.checkpoint("整理公式和上下标位置", 0, None)?;
    let final_mathtype_offsets = merge_mathtype_occurrences(&mut analysis, &mathtype_formulas)?;
    let mut formulas =
        normalize_formula_occurrences(native_formulas, mathtype_formulas, &final_mathtype_offsets);
    merge_word_script_runs(
        &mut analysis,
        &document.paragraphs,
        &mut formulas,
        &mut images,
    )?;
    let mut numbering_warnings = Vec::new();
    let labels =
        crate::docx::paragraph_labels(&mut package, &document.paragraphs, &mut numbering_warnings)
            .map_err(import_analysis_error)?;
    analysis
        .diagnostics
        .extend(numbering_warnings.iter().map(DocxDiagnosticApi::from));
    if labels.iter().any(|label| !label.is_empty()) {
        let widths: Vec<_> = labels.iter().map(|s| s.chars().count()).collect();
        for (p, label) in analysis.paragraphs.iter_mut().zip(labels) {
            if let Some(&width) = widths.get(p.index as usize) {
                for range in p.underline_ranges.iter_mut().chain(&mut p.emphasis_ranges) {
                    for offset in range {
                        *offset += width;
                    }
                }
            }
            p.text.insert_str(0, &label);
        }
        for image in &mut images {
            if let Some(&width) = widths.get(image.paragraph_index) {
                image.text_char_offset += width;
            }
        }
        for formula in &mut formulas {
            if let Some(&width) = widths.get(formula.paragraph_index) {
                formula.text_char_offset += width;
            }
        }
        analysis.visible_text = analysis
            .paragraphs
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if analysis.visible_text.len() > MAX_ANALYSIS_VISIBLE_BYTES {
            return Err(CommandError::new(
                "DOCX_VISIBLE_CONTENT_TOO_LARGE",
                "含自动编号的文档超过可见文字上限。",
            ));
        }
    }
    task.checkpoint(
        "文件识别完成",
        analysis.paragraphs.len(),
        Some(analysis.paragraphs.len()),
    )?;
    drop(package);
    Ok(PreparedWordImportSource {
        analysis,
        source_filename,
        source_bytes,
        images,
        formulas,
        tables,
    })
}

fn merge_mathtype_occurrences(
    analysis: &mut DocxAnalysisApi,
    formulas: &[ExtractedMathTypeOccurrence],
) -> CommandResult<Vec<usize>> {
    let mut indices_by_paragraph = BTreeMap::<usize, Vec<usize>>::new();
    let mut final_offsets = vec![0usize; formulas.len()];
    for (index, formula) in formulas.iter().enumerate() {
        indices_by_paragraph
            .entry(formula.paragraph_index)
            .or_default()
            .push(index);
    }
    for (paragraph_index, indices) in indices_by_paragraph {
        let paragraph = analysis
            .paragraphs
            .get_mut(paragraph_index)
            .ok_or_else(|| {
                CommandError::new(
                    "DOCX_MATHTYPE_LOCATION_INVALID",
                    "MathType 公式引用了不存在的 Word 段落，已停止导入。",
                )
            })?;
        let mut indices = indices;
        indices.sort_by_key(|index| formulas[*index].text_char_offset);
        let mut characters = paragraph.text.chars().collect::<Vec<_>>();
        for index in indices {
            let formula = &formulas[index];
            // MathType extraction counts earlier OLE formulas as one logical
            // character, so its offsets already target the final merged text.
            let final_offset = formula.text_char_offset;
            if final_offset > characters.len() {
                return Err(CommandError::new(
                    "DOCX_MATHTYPE_LOCATION_INVALID",
                    "MathType 公式在段落中的位置无效，已停止导入。",
                ));
            }
            characters.insert(final_offset, FORMULA_PLACEHOLDER);
            final_offsets[index] = final_offset;
            paragraph.formula_count = paragraph.formula_count.saturating_add(1);
        }
        paragraph.text = characters.into_iter().collect();
    }
    analysis.formula_count = analysis
        .formula_count
        .saturating_add(u32::try_from(formulas.len()).unwrap_or(u32::MAX));
    analysis.visible_text = analysis
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(final_offsets)
}

fn normalize_formula_occurrences(
    native_formulas: Vec<ExtractedEditableFormulaOccurrence>,
    mathtype_formulas: Vec<ExtractedMathTypeOccurrence>,
    final_mathtype_offsets: &[usize],
) -> Vec<ExtractedEditableFormulaOccurrence> {
    let mut formulas = native_formulas
        .into_iter()
        .map(|mut occurrence| {
            let mut paragraph_mathtype = mathtype_formulas
                .iter()
                .filter(|candidate| candidate.paragraph_index == occurrence.paragraph_index)
                .collect::<Vec<_>>();
            paragraph_mathtype.sort_by_key(|candidate| candidate.text_char_offset);
            // 第 earlier_count 个 MathType 在合并前文本中的插入位置为
            // `candidate.text_char_offset - earlier_count`；当 MathType 紧邻 OMML 之前时，
            // 二者在合并前坐标系下偏移相等，必须使用 `<=` 才能将后续 OMML 准确后移。
            let preceding_mathtype = paragraph_mathtype
                .iter()
                .enumerate()
                .filter(|(earlier_count, candidate)| {
                    candidate.text_char_offset.saturating_sub(*earlier_count)
                        <= occurrence.text_char_offset
                })
                .count();
            occurrence.text_char_offset = occurrence
                .text_char_offset
                .saturating_add(preceding_mathtype);
            occurrence
        })
        .collect::<Vec<_>>();
    formulas.extend(
        mathtype_formulas
            .into_iter()
            .zip(final_mathtype_offsets.iter().copied())
            .map(
                |(occurrence, text_char_offset)| ExtractedEditableFormulaOccurrence {
                    paragraph_index: occurrence.paragraph_index,
                    text_char_offset,
                    latex: occurrence.latex,
                    source_kind: "mathtype_mtef5".to_owned(),
                    product_version: occurrence.product_version,
                    product_subversion: occurrence.product_subversion,
                },
            ),
    );
    formulas.sort_by_key(|occurrence| (occurrence.paragraph_index, occurrence.text_char_offset));
    formulas
}

#[derive(Clone, Debug)]
struct WordScriptReplacement {
    start: usize,
    end: usize,
    latex: String,
}

fn offset_after_mathtype_insertions(
    original: usize,
    final_insertions: &[usize],
    include_equal: bool,
) -> usize {
    let mut result = original;
    for insertion in final_insertions {
        if *insertion < result || (include_equal && *insertion == result) {
            result += 1;
        }
    }
    result
}

fn preceding_script_base_start(characters: &[char], start: usize, minimum: usize) -> usize {
    if start <= minimum || start > characters.len() {
        return start;
    }
    let last = characters[start - 1];
    let opening = match last {
        ')' => Some('('),
        '）' => Some('（'),
        ']' => Some('['),
        '］' => Some('［'),
        '}' => Some('{'),
        _ => None,
    };
    if let Some(opening) = opening {
        let mut depth = 1usize;
        for index in (minimum..start - 1).rev() {
            if characters[index] == last {
                depth += 1;
            } else if characters[index] == opening {
                depth -= 1;
                if depth == 0 {
                    return index;
                }
            }
        }
        return start;
    }
    if last.is_ascii_digit() {
        let mut index = start - 1;
        while index > minimum && characters[index - 1].is_ascii_digit() {
            index -= 1;
        }
        return index;
    }
    if last.is_alphanumeric() {
        start - 1
    } else {
        start
    }
}

fn offset_after_script_replacements(
    original: usize,
    replacements: &[WordScriptReplacement],
    removed_prefix: &[usize],
) -> CommandResult<usize> {
    let index = replacements.partition_point(|replacement| replacement.start < original);
    if index == 0 {
        return Ok(original);
    }
    let candidate = &replacements[index - 1];
    if original < candidate.end {
        return Err(CommandError::new(
            "DOCX_SCRIPT_RESOURCE_OVERLAP",
            "Word 上下标与图片或公式的位置重叠，无法保证题目正确，已停止导入。",
        ));
    }
    Ok(original.saturating_sub(removed_prefix[index]))
}

/// 将下划线/强调格式区间端点映射到上下标合并后的字符偏移（基于有序不重叠区间与前缀和执行 `O(log R)` 二分查找）。
/// 当端点落在被合并为单个公式占位符的 `[start, end)` 内部时，起点对齐占位符开头、终点对齐占位符末尾，
/// 避免因底数或上标单独带下划线/加粗而误判重叠并中止导入。
fn range_endpoint_after_script_replacements(
    original: usize,
    replacements: &[WordScriptReplacement],
    removed_prefix: &[usize],
    is_start: bool,
) -> usize {
    let index = replacements.partition_point(|replacement| replacement.start < original);
    if index == 0 {
        return original;
    }
    let candidate = &replacements[index - 1];
    if original >= candidate.end {
        original.saturating_sub(removed_prefix[index])
    } else if is_start {
        candidate.start.saturating_sub(removed_prefix[index - 1])
    } else {
        candidate
            .start
            .saturating_add(1)
            .saturating_sub(removed_prefix[index - 1])
    }
}

fn merge_word_script_runs(
    analysis: &mut DocxAnalysisApi,
    source_paragraphs: &[Paragraph],
    formulas: &mut Vec<ExtractedEditableFormulaOccurrence>,
    images: &mut [ExtractedImageOccurrence],
) -> CommandResult<()> {
    let mut mathtype_by_paragraph = BTreeMap::<usize, Vec<usize>>::new();
    for formula in formulas
        .iter()
        .filter(|formula| formula.source_kind == "mathtype_mtef5")
    {
        mathtype_by_paragraph
            .entry(formula.paragraph_index)
            .or_default()
            .push(formula.text_char_offset);
    }
    for positions in mathtype_by_paragraph.values_mut() {
        positions.sort_unstable();
    }
    // 图片提取阶段（`docx::images::parse_image_markers`）已与 `docx::mathtype` 同步计入每个可见
    // MathType 占位符，因此 `images` 坐标已对齐合并后的段落文本，无需在此事后补偿。

    let mut added_formulas = Vec::new();
    for source in source_paragraphs {
        if source.script_runs.is_empty()
            && source.underline_ranges.is_empty()
            && source.emphasis_ranges.is_empty()
        {
            continue;
        }
        let paragraph = analysis.paragraphs.get_mut(source.index).ok_or_else(|| {
            CommandError::new(
                "DOCX_SCRIPT_LOCATION_INVALID",
                "Word 上下标引用了不存在的段落，已停止导入。",
            )
        })?;
        let insertions = mathtype_by_paragraph
            .get(&source.index)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut runs = source
            .script_runs
            .iter()
            .map(|run| ScriptRun {
                start_char_offset: offset_after_mathtype_insertions(
                    run.start_char_offset,
                    insertions,
                    true,
                ),
                end_char_offset: offset_after_mathtype_insertions(
                    run.end_char_offset,
                    insertions,
                    false,
                ),
                kind: run.kind,
            })
            .collect::<Vec<_>>();
        runs.sort_by_key(|run| (run.start_char_offset, run.end_char_offset));
        let mut merged = Vec::<ScriptRun>::new();
        for run in runs {
            if let Some(last) = merged.last_mut()
                && last.kind == run.kind
                && last.end_char_offset == run.start_char_offset
            {
                last.end_char_offset = run.end_char_offset;
            } else {
                merged.push(run);
            }
        }

        let characters = paragraph.text.chars().collect::<Vec<_>>();
        let mut replacements = Vec::<WordScriptReplacement>::with_capacity(merged.len());
        let mut previous_end = 0usize;
        for run in &merged {
            let start = run.start_char_offset;
            let end = run.end_char_offset;
            if start >= end || end > characters.len() {
                return Err(CommandError::new(
                    "DOCX_SCRIPT_LOCATION_INVALID",
                    "Word 上下标在段落中的位置无效，已停止导入。",
                ));
            }
            if start < previous_end {
                return Err(CommandError::new(
                    "DOCX_SCRIPT_RESOURCE_OVERLAP",
                    "Word 上下标与其他公式重叠，无法保证题目正确，已停止导入。",
                ));
            }
            let base_start = preceding_script_base_start(&characters, start, previous_end);
            let base = characters[base_start..start].iter().collect::<String>();
            let script = characters[start..end].iter().collect::<String>();
            if script.contains(FORMULA_PLACEHOLDER) || base.contains(FORMULA_PLACEHOLDER) {
                return Err(CommandError::new(
                    "DOCX_SCRIPT_RESOURCE_OVERLAP",
                    "Word 上下标与其他公式重叠，无法保证题目正确，已停止导入。",
                ));
            }
            let base_latex = unicode_math_text_to_latex(&base);
            let base_latex = if base_latex.is_empty() {
                "{}".to_owned()
            } else if base_latex.contains('^') || base_latex.contains('_') {
                format!("{{{base_latex}}}")
            } else {
                base_latex
            };
            let script_latex = unicode_math_text_to_latex(&script);
            let latex = match run.kind {
                ScriptKind::Superscript => format!("{base_latex}^{{{script_latex}}}"),
                ScriptKind::Subscript => format!("{base_latex}_{{{script_latex}}}"),
            };
            replacements.push(WordScriptReplacement {
                start: base_start,
                end,
                latex,
            });
            previous_end = end;
        }
        // `replacements` 天然按 `start` 严格升序且无重叠，预计算扣减前缀和供所有偏移映射 O(log R) 复用。
        let mut removed_prefix = Vec::with_capacity(replacements.len() + 1);
        removed_prefix.push(0usize);
        let mut removed_acc = 0usize;
        for replacement in &replacements {
            removed_acc += replacement.end - replacement.start - 1;
            removed_prefix.push(removed_acc);
        }
        for [start, end] in paragraph
            .underline_ranges
            .iter_mut()
            .chain(&mut paragraph.emphasis_ranges)
        {
            *start = range_endpoint_after_script_replacements(
                offset_after_mathtype_insertions(*start, insertions, true),
                &replacements,
                &removed_prefix,
                true,
            );
            *end = range_endpoint_after_script_replacements(
                offset_after_mathtype_insertions(*end, insertions, false),
                &replacements,
                &removed_prefix,
                false,
            );
        }
        if !replacements.is_empty() {
            for formula in formulas
                .iter_mut()
                .filter(|formula| formula.paragraph_index == source.index)
            {
                formula.text_char_offset = offset_after_script_replacements(
                    formula.text_char_offset,
                    &replacements,
                    &removed_prefix,
                )?;
            }
            for image in images
                .iter_mut()
                .filter(|image| image.paragraph_index == source.index)
            {
                image.text_char_offset = offset_after_script_replacements(
                    image.text_char_offset,
                    &replacements,
                    &removed_prefix,
                )?;
            }
            // 单趟线性重建段落文本，彻底消除倒序 Vec::splice 带来的 O(N^2) 搬移开销。
            let mut new_text = String::with_capacity(paragraph.text.len());
            let mut cursor = 0usize;
            for (index, replacement) in replacements.into_iter().enumerate() {
                new_text.extend(&characters[cursor..replacement.start]);
                new_text.push(FORMULA_PLACEHOLDER);
                cursor = replacement.end;
                added_formulas.push(ExtractedEditableFormulaOccurrence {
                    paragraph_index: source.index,
                    text_char_offset: replacement.start - removed_prefix[index],
                    latex: replacement.latex,
                    source_kind: "word_run_script".to_owned(),
                    product_version: 0,
                    product_subversion: 0,
                });
                paragraph.formula_count = paragraph.formula_count.saturating_add(1);
            }
            new_text.extend(&characters[cursor..]);
            paragraph.text = new_text;
        }
    }
    analysis.formula_count = analysis
        .formula_count
        .saturating_add(u32::try_from(added_formulas.len()).unwrap_or(u32::MAX));
    formulas.extend(added_formulas);
    formulas.sort_by_key(|formula| (formula.paragraph_index, formula.text_char_offset));
    analysis.visible_text = analysis
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(())
}

fn import_analysis_error(error: DocxError) -> CommandError {
    let message = diagnostics_from_error(error)
        .into_iter()
        .next()
        .map(|diagnostic| diagnostic.message)
        .unwrap_or_else(|| "Word 文档未通过安全与结构检查。".to_owned());
    CommandError::new("DOCX_IMPORT_ANALYSIS_REJECTED", message)
}

fn analyze_document(
    source: &SourcePath,
    archive_bytes: u64,
    inspection: &PackageInspection,
    parsed: &ParsedDocument,
) -> CommandResult<DocxAnalysisApi> {
    let visible_bytes = parsed.paragraphs.iter().fold(0usize, |total, paragraph| {
        total.saturating_add(paragraph.logical_text.len().saturating_add(1))
    });
    if parsed.paragraphs.len() > MAX_ANALYSIS_PARAGRAPHS
        || visible_bytes > MAX_ANALYSIS_VISIBLE_BYTES
    {
        return Ok(empty_analysis(
            &source.display,
            archive_bytes,
            package_kind_name(inspection.package_kind),
            saturating_u32(inspection.parts.len()),
            inspection.total_uncompressed_bytes,
            vec![synthetic_diagnostic(
                "DOCX_VISIBLE_CONTENT_TOO_LARGE",
                Some("word/document.xml".to_owned()),
                format!(
                    "文档包含 {} 个段落、约 {} MB 可见文字，超过单次导入审查上限，请拆分文档后再导入。",
                    parsed.paragraphs.len(),
                    visible_bytes.div_ceil(1024 * 1024)
                ),
            )],
        ));
    }

    let paragraphs = parsed
        .paragraphs
        .iter()
        .map(|paragraph| DocxParagraphApi {
            index: saturating_u32(paragraph.index),
            text: paragraph.logical_text.clone(),
            underline_ranges: paragraph.underline_ranges.clone(),
            underline_styles: paragraph.underline_styles.clone(),
            emphasis_ranges: paragraph.emphasis_ranges.clone(),
            emphasis_styles: paragraph.emphasis_styles.clone(),
            formula_count: saturating_u32(paragraph.math_fragment_indices.len()),
        })
        .collect::<Vec<_>>();
    let visible_text = parsed
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.logical_text.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    Ok(DocxAnalysisApi {
        marked_export_fields: parsed.marked_export_fields,
        empty_field_paragraphs: parsed.empty_field_paragraphs.clone(),
        source_path: source.display.clone(),
        archive_bytes,
        package_kind: package_kind_name(inspection.package_kind).to_owned(),
        is_valid: true,
        visible_text,
        paragraph_count: saturating_u32(paragraphs.len()),
        formula_count: saturating_u32(parsed.math_fragments.len()),
        part_count: saturating_u32(inspection.parts.len()),
        total_uncompressed_bytes: inspection.total_uncompressed_bytes,
        paragraphs,
        diagnostics: parsed
            .diagnostics
            .iter()
            .map(DocxDiagnosticApi::from)
            .collect(),
    })
}

/// Legacy path-based exporter retained only as a regression harness. Production
/// exports use hash-verified managed template bytes instead.
#[cfg(test)]
pub(super) fn export(request: ExportDocxRequestApi) -> CommandResult<DocxExportResultApi> {
    let source = validate_source_path(&request.template_path)?;
    let output = validate_output_path(&request.output_path)?;
    if same_windows_path(&source.canonical, &output.normalized) {
        return Err(CommandError::new(
            "DOCX_OUTPUT_EQUALS_SOURCE",
            "导出位置不能与原模板相同，请选择一个新的文件名。",
        ));
    }

    let limits = DocxLimits::default();
    if request
        .document_xml
        .as_ref()
        .is_some_and(|xml| xml.len() as u64 > limits.max_xml_part_bytes)
    {
        return Err(CommandError::new(
            "DOCX_REPLACEMENT_TOO_LARGE",
            format!(
                "document.xml 内容超过 {} 字节的安全上限。",
                limits.max_xml_part_bytes
            ),
        ));
    }

    let template_bytes = read_source_bounded(&source.canonical, limits.max_archive_bytes)?;
    let inspection = match inspect_docx(Cursor::new(&template_bytes), &limits) {
        Ok(inspection) => inspection,
        Err(error) => {
            return Ok(failed_export(
                &source.display,
                &output.display,
                "unknown",
                0,
                diagnostics_from_error(error),
            ));
        }
    };

    if !inspection.is_acceptable() {
        return Ok(failed_export(
            &source.display,
            &output.display,
            package_kind_name(inspection.package_kind),
            saturating_u32(inspection.parts.len()),
            inspection
                .diagnostics
                .iter()
                .map(DocxDiagnosticApi::from)
                .collect(),
        ));
    }
    validate_package_extension(&source, &output, inspection.package_kind)?;

    let mut replacements = BTreeMap::new();
    if let Some(document_xml) = request.document_xml {
        replacements.insert("word/document.xml".to_owned(), document_xml.into_bytes());
    }

    let temporary_path = temporary_output_path(&output.normalized)?;
    let temporary_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary_path)
        .map_err(|error| {
            CommandError::new(
                "DOCX_TEMP_FILE_CREATE_FAILED",
                format!("无法在导出目录创建临时文件：{error}"),
            )
        })?;

    let export_result = raw_copy_with_replacements(
        Cursor::new(&template_bytes),
        temporary_file,
        &replacements,
        &limits,
    );
    let RawCopyExport {
        output: output_file,
        summary,
    } = match export_result {
        Ok(exported) => exported,
        Err(error) => {
            remove_temporary_file(&temporary_path);
            return Ok(failed_export(
                &source.display,
                &output.display,
                package_kind_name(inspection.package_kind),
                saturating_u32(inspection.parts.len()),
                diagnostics_from_error(error),
            ));
        }
    };

    if let Err(error) = output_file.sync_all() {
        drop(output_file);
        remove_temporary_file(&temporary_path);
        return Err(CommandError::new(
            "DOCX_EXPORT_FLUSH_FAILED",
            format!("导出文件写入磁盘失败：{error}"),
        ));
    }
    drop(output_file);

    let verification_file = File::open(&temporary_path).map_err(|error| {
        remove_temporary_file(&temporary_path);
        CommandError::new(
            "DOCX_EXPORT_VERIFY_OPEN_FAILED",
            format!("无法重新打开导出临时文件进行安全校验：{error}"),
        )
    })?;
    let verification = match inspect_docx(verification_file, &limits) {
        Ok(verification) => verification,
        Err(error) => {
            remove_temporary_file(&temporary_path);
            return Ok(failed_export(
                &source.display,
                &output.display,
                package_kind_name(inspection.package_kind),
                saturating_u32(inspection.parts.len()),
                diagnostics_from_error(error),
            ));
        }
    };
    if !verification.is_acceptable() || verification.package_kind != inspection.package_kind {
        let mut diagnostics = verification
            .diagnostics
            .iter()
            .map(DocxDiagnosticApi::from)
            .collect::<Vec<_>>();
        if verification.package_kind != inspection.package_kind {
            diagnostics.push(synthetic_diagnostic(
                "DOCX_EXPORT_PACKAGE_KIND_CHANGED",
                Some("[Content_Types].xml".to_owned()),
                "导出文件的 Word 包类型与模板不一致。",
            ));
        }
        remove_temporary_file(&temporary_path);
        return Ok(failed_export(
            &source.display,
            &output.display,
            package_kind_name(inspection.package_kind),
            saturating_u32(inspection.parts.len()),
            diagnostics,
        ));
    }

    if path_entry_exists(&output.normalized)? {
        remove_temporary_file(&temporary_path);
        return Err(CommandError::new(
            "DOCX_OUTPUT_ALREADY_EXISTS",
            "导出目标已经存在。首期为避免误覆盖，请选择新的文件名。",
        ));
    }
    if let Err(error) = fs::rename(&temporary_path, &output.normalized) {
        remove_temporary_file(&temporary_path);
        return Err(CommandError::new(
            "DOCX_EXPORT_COMMIT_FAILED",
            format!("无法把临时文件保存到目标位置：{error}"),
        ));
    }

    Ok(DocxExportResultApi {
        exported: true,
        template_path: source.display,
        output_path: output.display,
        package_kind: package_kind_name(inspection.package_kind).to_owned(),
        output_bytes: Some(summary.output_bytes),
        input_parts: saturating_u32(summary.input_parts),
        raw_copied_parts: saturating_u32(summary.raw_copied_parts),
        rewritten_parts: summary.rewritten_parts,
        diagnostics: inspection
            .diagnostics
            .iter()
            .map(DocxDiagnosticApi::from)
            .collect(),
    })
}

/// Writes a document from bytes that were already read and hash-verified from
/// the private managed-template directory. Unlike the legacy helper, this API
/// has no template path input and cannot race a second template read.
#[cfg(test)]
pub(super) fn export_managed_template_bytes(
    template_bytes: Vec<u8>,
    output_path: String,
    document_xml: Vec<u8>,
) -> CommandResult<DocxExportResultApi> {
    export_managed_template_bytes_with_parts(
        template_bytes,
        output_path,
        document_xml,
        BTreeMap::new(),
        BTreeMap::new(),
    )
}

pub(super) fn export_managed_template_bytes_with_parts(
    template_bytes: Vec<u8>,
    output_path: String,
    document_xml: Vec<u8>,
    mut replacement_parts: BTreeMap<String, Vec<u8>>,
    addition_parts: BTreeMap<String, Vec<u8>>,
) -> CommandResult<DocxExportResultApi> {
    let output = validate_output_path(&output_path)?;
    if output.file_kind != WordFileKind::Document {
        return Err(CommandError::new(
            "DOCX_OUTPUT_TYPE_UNSUPPORTED",
            "受管试卷模板只能导出为 .docx 文件。",
        ));
    }
    let limits = DocxLimits::default();
    if template_bytes.len() as u64 > limits.max_archive_bytes {
        return Err(CommandError::new(
            "DOCX_ARCHIVE_TOO_LARGE",
            "受管模板超过 DOCX 安全大小上限。",
        ));
    }
    if document_xml.len() as u64 > limits.max_xml_part_bytes {
        return Err(CommandError::new(
            "DOCX_REPLACEMENT_TOO_LARGE",
            format!(
                "document.xml 内容超过 {} 字节的安全上限。",
                limits.max_xml_part_bytes
            ),
        ));
    }

    let inspection = match inspect_docx(Cursor::new(&template_bytes), &limits) {
        Ok(inspection) => inspection,
        Err(error) => {
            return Ok(failed_export(
                "managed-template",
                &output.display,
                "unknown",
                0,
                diagnostics_from_error(error),
            ));
        }
    };
    if !inspection.is_acceptable() {
        return Ok(failed_export(
            "managed-template",
            &output.display,
            package_kind_name(inspection.package_kind),
            saturating_u32(inspection.parts.len()),
            inspection
                .diagnostics
                .iter()
                .map(DocxDiagnosticApi::from)
                .collect(),
        ));
    }
    if inspection.package_kind != PackageKind::Document {
        return Ok(failed_export(
            "managed-template",
            &output.display,
            package_kind_name(inspection.package_kind),
            saturating_u32(inspection.parts.len()),
            vec![synthetic_diagnostic(
                "PAPER_EXPORT_TEMPLATE_KIND_UNSUPPORTED",
                Some("[Content_Types].xml".to_owned()),
                "试卷导出只支持 DOCX 文档模板，不支持 DOTX 或未知包类型。",
            )],
        ));
    }

    replacement_parts.insert("word/document.xml".to_owned(), document_xml);
    let temporary_path = temporary_output_path(&output.normalized)?;
    let temporary_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary_path)
        .map_err(|error| {
            CommandError::new(
                "DOCX_TEMP_FILE_CREATE_FAILED",
                format!("无法在导出目录创建临时文件：{error}"),
            )
        })?;
    let RawCopyExport {
        output: output_file,
        summary,
    } = match raw_copy_with_replacements_and_additions(
        Cursor::new(&template_bytes),
        temporary_file,
        &replacement_parts,
        &addition_parts,
        &limits,
    ) {
        Ok(exported) => exported,
        Err(error) => {
            remove_temporary_file(&temporary_path);
            return Ok(failed_export(
                "managed-template",
                &output.display,
                "document",
                saturating_u32(inspection.parts.len()),
                diagnostics_from_error(error),
            ));
        }
    };

    if let Err(error) = output_file.sync_all() {
        drop(output_file);
        remove_temporary_file(&temporary_path);
        return Err(CommandError::new(
            "DOCX_EXPORT_FLUSH_FAILED",
            format!("导出文件写入磁盘失败：{error}"),
        ));
    }
    drop(output_file);

    let verification_file = File::open(&temporary_path).map_err(|error| {
        remove_temporary_file(&temporary_path);
        CommandError::new(
            "DOCX_EXPORT_VERIFY_OPEN_FAILED",
            format!("无法重新打开导出临时文件进行安全校验：{error}"),
        )
    })?;
    let verification = match inspect_docx(verification_file, &limits) {
        Ok(verification) => verification,
        Err(error) => {
            remove_temporary_file(&temporary_path);
            return Ok(failed_export(
                "managed-template",
                &output.display,
                "document",
                saturating_u32(inspection.parts.len()),
                diagnostics_from_error(error),
            ));
        }
    };
    if !verification.is_acceptable() || verification.package_kind != PackageKind::Document {
        let mut diagnostics = verification
            .diagnostics
            .iter()
            .map(DocxDiagnosticApi::from)
            .collect::<Vec<_>>();
        if verification.package_kind != PackageKind::Document {
            diagnostics.push(synthetic_diagnostic(
                "DOCX_EXPORT_PACKAGE_KIND_CHANGED",
                Some("[Content_Types].xml".to_owned()),
                "导出文件不再是有效的 DOCX 文档包。",
            ));
        }
        remove_temporary_file(&temporary_path);
        return Ok(failed_export(
            "managed-template",
            &output.display,
            "document",
            saturating_u32(inspection.parts.len()),
            diagnostics,
        ));
    }

    if path_entry_exists(&output.normalized)? {
        remove_temporary_file(&temporary_path);
        return Err(CommandError::new(
            "DOCX_OUTPUT_ALREADY_EXISTS",
            "导出目标已经存在。为避免误覆盖，请选择新的文件名。",
        ));
    }
    if let Err(error) = fs::rename(&temporary_path, &output.normalized) {
        remove_temporary_file(&temporary_path);
        return Err(CommandError::new(
            "DOCX_EXPORT_COMMIT_FAILED",
            format!("无法把临时文件保存到目标位置：{error}"),
        ));
    }

    Ok(DocxExportResultApi {
        exported: true,
        template_path: "managed-template".to_owned(),
        output_path: output.display,
        package_kind: "document".to_owned(),
        output_bytes: Some(summary.output_bytes),
        input_parts: saturating_u32(summary.input_parts),
        raw_copied_parts: saturating_u32(summary.raw_copied_parts),
        rewritten_parts: summary.rewritten_parts,
        diagnostics: inspection
            .diagnostics
            .iter()
            .map(DocxDiagnosticApi::from)
            .collect(),
    })
}

impl From<&Diagnostic> for DocxDiagnosticApi {
    fn from(diagnostic: &Diagnostic) -> Self {
        Self {
            severity: severity_name(diagnostic.severity).to_owned(),
            code: diagnostic.code.to_owned(),
            part_name: diagnostic.part_name.clone(),
            message: diagnostic.message.clone(),
            suggested_action: diagnostic.suggested_action.clone(),
        }
    }
}

fn empty_analysis(
    source_path: &str,
    archive_bytes: u64,
    package_kind: &str,
    part_count: u32,
    total_uncompressed_bytes: u64,
    diagnostics: Vec<DocxDiagnosticApi>,
) -> DocxAnalysisApi {
    DocxAnalysisApi {
        marked_export_fields: false,
        empty_field_paragraphs: Vec::new(),
        source_path: source_path.to_owned(),
        archive_bytes,
        package_kind: package_kind.to_owned(),
        is_valid: false,
        visible_text: String::new(),
        paragraph_count: 0,
        formula_count: 0,
        part_count,
        total_uncompressed_bytes,
        paragraphs: Vec::new(),
        diagnostics,
    }
}

fn failed_export(
    template_path: &str,
    output_path: &str,
    package_kind: &str,
    input_parts: u32,
    diagnostics: Vec<DocxDiagnosticApi>,
) -> DocxExportResultApi {
    DocxExportResultApi {
        exported: false,
        template_path: template_path.to_owned(),
        output_path: output_path.to_owned(),
        package_kind: package_kind.to_owned(),
        output_bytes: None,
        input_parts,
        raw_copied_parts: 0,
        rewritten_parts: Vec::new(),
        diagnostics,
    }
}

pub(super) fn diagnostics_from_error(error: DocxError) -> Vec<DocxDiagnosticApi> {
    match error {
        DocxError::Rejected { diagnostics } => {
            diagnostics.iter().map(DocxDiagnosticApi::from).collect()
        }
        DocxError::Xml {
            part_name,
            position,
            message,
        } => vec![synthetic_diagnostic(
            "DOCX_XML_INVALID",
            Some(part_name),
            format!("XML 在第 {position} 字节附近无效：{message}"),
        )],
        DocxError::Image { part_name, message } => vec![synthetic_diagnostic(
            "DOCX_IMAGE_INVALID",
            Some(part_name.clone()),
            format!("文档中的{part_name}无法导入：{message}"),
        )],
        DocxError::LimitExceeded {
            resource,
            limit,
            actual,
        } => vec![synthetic_diagnostic(
            "DOCX_LIMIT_EXCEEDED",
            None,
            format!("{resource} 超过安全上限：上限 {limit}，实际 {actual}。"),
        )],
        DocxError::Zip(error) => vec![synthetic_diagnostic(
            "DOCX_ZIP_INVALID",
            None,
            format!("文件不是有效的 DOCX ZIP 包：{error}"),
        )],
        DocxError::Io(error) => vec![synthetic_diagnostic(
            "DOCX_PACKAGE_IO_FAILED",
            None,
            format!("读取 DOCX 包时发生错误：{error}"),
        )],
    }
}

fn synthetic_diagnostic(
    code: impl Into<String>,
    part_name: Option<String>,
    message: impl Into<String>,
) -> DocxDiagnosticApi {
    DocxDiagnosticApi {
        severity: "error".to_owned(),
        code: code.into(),
        part_name,
        message: message.into(),
        suggested_action: None,
    }
}

fn validate_source_path(raw_path: &str) -> CommandResult<SourcePath> {
    let requested = absolute_path(raw_path, "DOCX_SOURCE_PATH_INVALID", "源文件")?;
    let file_kind = word_file_kind(&requested).ok_or_else(|| {
        CommandError::new(
            "DOCX_FILE_TYPE_UNSUPPORTED",
            "首期只支持 .docx 和 .dotx 文件。启用宏的 .docm/.dotm 文件不会处理。",
        )
    })?;
    let canonical = fs::canonicalize(&requested).map_err(|error| {
        let code = if error.kind() == std::io::ErrorKind::NotFound {
            "DOCX_FILE_NOT_FOUND"
        } else {
            "DOCX_FILE_UNREADABLE"
        };
        CommandError::new(code, format!("无法访问所选 Word 文件：{error}"))
    })?;
    let metadata = fs::metadata(&canonical).map_err(|error| {
        CommandError::new(
            "DOCX_FILE_UNREADABLE",
            format!("无法读取所选 Word 文件信息：{error}"),
        )
    })?;
    if !metadata.is_file() {
        return Err(CommandError::new(
            "DOCX_SOURCE_NOT_FILE",
            "所选路径不是普通文件。",
        ));
    }
    Ok(SourcePath {
        display: display_path(&canonical),
        canonical,
        file_kind,
    })
}

fn validate_output_path(raw_path: &str) -> CommandResult<OutputPath> {
    let requested = absolute_path(raw_path, "DOCX_OUTPUT_PATH_INVALID", "导出文件")?;
    let file_kind = word_file_kind(&requested).ok_or_else(|| {
        CommandError::new(
            "DOCX_OUTPUT_TYPE_UNSUPPORTED",
            "导出文件名必须以 .docx 或 .dotx 结尾。",
        )
    })?;
    if path_entry_exists(&requested)? {
        return Err(CommandError::new(
            "DOCX_OUTPUT_ALREADY_EXISTS",
            "导出目标已经存在。首期为避免误覆盖，请选择新的文件名。",
        ));
    }
    let file_name = requested
        .file_name()
        .ok_or_else(|| CommandError::new("DOCX_OUTPUT_PATH_INVALID", "导出文件名不能为空。"))?;
    let parent = requested
        .parent()
        .ok_or_else(|| CommandError::new("DOCX_OUTPUT_PATH_INVALID", "导出目录无效。"))?;
    let canonical_parent = fs::canonicalize(parent).map_err(|error| {
        CommandError::new(
            "DOCX_OUTPUT_DIRECTORY_UNAVAILABLE",
            format!("导出目录不存在或无法访问：{error}"),
        )
    })?;
    if !canonical_parent.is_dir() {
        return Err(CommandError::new(
            "DOCX_OUTPUT_DIRECTORY_INVALID",
            "导出文件的上级路径不是文件夹。",
        ));
    }
    let normalized = canonical_parent.join(file_name);
    Ok(OutputPath {
        display: display_path(&normalized),
        normalized,
        file_kind,
    })
}

#[cfg(test)]
fn validate_package_extension(
    source: &SourcePath,
    output: &OutputPath,
    package_kind: PackageKind,
) -> CommandResult<()> {
    let expected = match package_kind {
        PackageKind::Document => WordFileKind::Document,
        PackageKind::Template => WordFileKind::Template,
        PackageKind::Unknown => {
            return Err(CommandError::new(
                "DOCX_PACKAGE_KIND_UNKNOWN",
                "无法确定模板是 DOCX 文档还是 DOTX 模板。",
            ));
        }
    };
    if source.file_kind != expected {
        return Err(CommandError::new(
            "DOCX_SOURCE_EXTENSION_MISMATCH",
            "源文件扩展名与包内 Word 内容类型不一致，为避免生成损坏文件已停止导出。",
        ));
    }
    if output.file_kind != expected {
        let extension = match expected {
            WordFileKind::Document => ".docx",
            WordFileKind::Template => ".dotx",
        };
        return Err(CommandError::new(
            "DOCX_OUTPUT_EXTENSION_MISMATCH",
            format!("当前模板必须导出为 {extension}，首期不会自动转换 DOCX/DOTX 类型。"),
        ));
    }
    Ok(())
}

fn absolute_path(raw_path: &str, code: &str, label: &str) -> CommandResult<PathBuf> {
    if raw_path.trim().is_empty() {
        return Err(CommandError::new(code, format!("{label}路径不能为空。")));
    }
    let path = PathBuf::from(raw_path);
    if !path.is_absolute() {
        return Err(CommandError::new(
            code,
            format!("{label}必须使用完整绝对路径。"),
        ));
    }
    Ok(path)
}

fn word_file_kind(path: &Path) -> Option<WordFileKind> {
    let extension = path.extension()?.to_str()?;
    if extension.eq_ignore_ascii_case("docx") {
        Some(WordFileKind::Document)
    } else if extension.eq_ignore_ascii_case("dotx") {
        Some(WordFileKind::Template)
    } else {
        None
    }
}

fn open_source(path: &Path) -> CommandResult<File> {
    File::open(path).map_err(|error| {
        CommandError::new(
            "DOCX_FILE_UNREADABLE",
            format!("无法打开所选 Word 文件：{error}"),
        )
    })
}

fn read_source_bounded(path: &Path, limit: u64) -> CommandResult<Vec<u8>> {
    let file = open_source(path)?;
    let declared_size = file
        .metadata()
        .map(|metadata| metadata.len())
        .map_err(|error| {
            CommandError::new(
                "DOCX_FILE_UNREADABLE",
                format!("无法读取 Word 文件大小：{error}"),
            )
        })?;
    if declared_size > limit {
        return Err(CommandError::new(
            "DOCX_FILE_TOO_LARGE",
            format!("Word 文件为 {declared_size} 字节，超过 {limit} 字节的安全上限。"),
        ));
    }
    let capacity = usize::try_from(declared_size).unwrap_or(0);
    let mut bytes = Vec::with_capacity(capacity);
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| {
            CommandError::new(
                "DOCX_FILE_READ_FAILED",
                format!("读取 Word 文件失败：{error}"),
            )
        })?;
    if bytes.len() as u64 > limit {
        return Err(CommandError::new(
            "DOCX_FILE_TOO_LARGE",
            format!("Word 文件读取结果超过 {limit} 字节的安全上限。"),
        ));
    }
    Ok(bytes)
}

fn temporary_output_path(output: &Path) -> CommandResult<PathBuf> {
    let parent = output
        .parent()
        .ok_or_else(|| CommandError::new("DOCX_OUTPUT_PATH_INVALID", "导出目录无效。"))?;
    let file_name = output
        .file_name()
        .ok_or_else(|| CommandError::new("DOCX_OUTPUT_PATH_INVALID", "导出文件名不能为空。"))?;
    Ok(parent.join(format!(
        ".{}.zhitiku-{}.tmp",
        file_name.to_string_lossy(),
        uuid::Uuid::now_v7()
    )))
}

fn path_entry_exists(path: &Path) -> CommandResult<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(CommandError::new(
            "DOCX_PATH_CHECK_FAILED",
            format!("无法检查路径是否已经存在：{error}"),
        )),
    }
}

fn remove_temporary_file(path: &Path) {
    let _ = fs::remove_file(path);
}

#[cfg(test)]
fn same_windows_path(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

fn display_path(path: &Path) -> String {
    let value = path.to_string_lossy();
    if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = value.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        value.into_owned()
    }
}

fn package_kind_name(kind: PackageKind) -> &'static str {
    match kind {
        PackageKind::Document => "document",
        PackageKind::Template => "template",
        PackageKind::Unknown => "unknown",
    }
}

fn severity_name(severity: DiagnosticSeverity) -> &'static str {
    match severity {
        DiagnosticSeverity::Info => "info",
        DiagnosticSeverity::Warning => "warning",
        DiagnosticSeverity::Error => "error",
    }
}

fn saturating_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_word_numbering_uses_separate_instances_for_each_questions_options() {
        for (name, expected) in [
            (
                "auto-questions.docx",
                [
                    "1. 哪个数更大？",
                    "A. 一",
                    "B. 二",
                    "2. 哪个数更小？",
                    "A. 三",
                    "B. 四",
                ],
            ),
            (
                "auto-options.docx",
                [
                    "1. 哪个数更大？",
                    "A. 一",
                    "B. 二",
                    "2. 哪个数更小？",
                    "A. 三",
                    "B. 四",
                ],
            ),
        ] {
            let file = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name);
            let prepared = prepare_word_import(AnalyzeDocxRequestApi {
                input_path: file.to_string_lossy().into_owned(),
            })
            .unwrap();
            let paragraphs: Vec<_> = prepared
                .analysis
                .paragraphs
                .iter()
                .map(|p| p.text.as_str())
                .collect();
            let numbered: Vec<_> = paragraphs
                .iter()
                .copied()
                .filter(|p| p.starts_with(['1', '2', 'A', 'B']))
                .collect();
            assert_eq!(numbered, expected, "{name}");
        }
    }

    #[test]
    fn word_layout_matches_printed_numbering_marks_and_header_grid() {
        let load = |name: &str| {
            prepare_word_import(AnalyzeDocxRequestApi {
                input_path: Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures")
                    .join(name)
                    .to_string_lossy()
                    .into_owned(),
            })
            .unwrap()
        };
        let numbered = load("review25-numbering-restart.docx").analysis;
        assert_eq!(
            numbered
                .diagnostics
                .iter()
                .filter(|d| d.code == "DOCX_NUMBERING_RESTART_AMBIGUOUS")
                .count(),
            1
        );
        assert!(
            numbered
                .diagnostics
                .iter()
                .any(|d| d.code == "DOCX_NUMBERING_RESTART_AMBIGUOUS"
                    && d.message.contains("第 7 段"))
        );
        let unsupported = load("unsupported-word-numbering.docx").analysis;
        assert!(
            unsupported
                .diagnostics
                .iter()
                .any(|d| d.code == "DOCX_NUMBERING_REVIEW" && d.message.contains("第 1 段"))
        );
        assert!(unsupported.paragraphs.iter().any(|p| p.text == "B. 洞庭湖"));
        for (name, expected) in [("bold", "bold"), ("strike", "strike")] {
            let rows = load(&format!("review25-{name}.docx")).analysis.paragraphs;
            assert!(rows[2].emphasis_ranges.is_empty());
            assert_eq!(rows[3].emphasis_styles, [expected]);
        }
        for (name, first, second) in [
            ("blank-line-kind", "blank solid", "blank double"),
            ("heavy-line", "dotted", "dotted-heavy"),
        ] {
            let rows = load(&format!("review25-{name}.docx")).analysis.paragraphs;
            assert_eq!(rows[2].underline_styles, [first]);
            assert_eq!(rows[3].underline_styles, [second]);
        }
        let styled = load("review25-paragraph-style.docx").analysis.paragraphs;
        assert!(styled[2].underline_ranges.is_empty());
        assert!(styled[3].underline_styles.iter().any(|s| s == "solid"));
        let hidden = load("review25-img-hmerge-content.docx");
        let hidden_index = hidden
            .analysis
            .paragraphs
            .iter()
            .find(|p| p.text.contains("旧值"))
            .unwrap()
            .index as usize;
        assert!(hidden.tables[0].hidden_paragraphs.contains(&hidden_index));
        assert!(
            hidden.tables[0]
                .rows
                .iter()
                .flatten()
                .all(|cell| !cell.paragraph_indices.contains(&hidden_index))
        );
        let style = load("review24-audit-underline-style.docx")
            .analysis
            .paragraphs;
        assert!(style[2].underline_ranges.is_empty());
        assert_eq!(style[3].underline_styles, ["solid"]);
        let kind = load("review24-audit-underline-kind.docx")
            .analysis
            .paragraphs;
        assert_eq!(kind[2].underline_styles, ["solid"]);
        assert_eq!(kind[3].underline_styles, ["double"]);
        let grid = load("review24-img-audit-grid-before.docx").tables.remove(0);
        assert_eq!(grid.rows[1].len(), 3);
        assert_eq!(grid.rows[1][2].grid_column, 2);
        let horizontal = load("review24-img-audit-hmerge.docx").tables.remove(0);
        assert_eq!(horizontal.rows[0].len(), 2);
        assert_eq!(horizontal.rows[0][0].col_span, 2);
        let chinese = load("review24-audit-chinese-99.docx").analysis.paragraphs;
        assert!(chinese.iter().any(|p| p.text == "一百〇一、 丙"));
        let underlines = load("underline-choices.docx").analysis.paragraphs;
        assert_eq!(underlines[2].underline_ranges, [[3, 4]]);
        assert_eq!(underlines[3].underline_ranges, [[4, 5]]);
        let table = load("img-merged-table.docx").tables.remove(0);
        assert_eq!(table.rows[0][0].col_span, 2);
        assert_eq!(table.rows[0][1].grid_column, 2);
        assert_eq!(table.rows[2][2].grid_column, 2);
        for (name, expected) in [
            ("chinese-section.docx", vec!["一、 单选题"]),
            ("legal-steps.docx", vec!["I. 目录", "1.1. 要求"]),
            ("omitted-start.docx", vec!["0. 甲", "1. 乙", "2. 丙"]),
        ] {
            let analysis = load(name).analysis;
            for text in expected {
                assert!(
                    analysis.paragraphs.iter().any(|p| p.text == text),
                    "{name}: {text}: {}",
                    analysis.visible_text
                );
            }
        }
    }

    #[test]
    fn recognizes_only_non_macro_word_extensions() {
        assert_eq!(
            word_file_kind(Path::new("paper.DOCX")),
            Some(WordFileKind::Document)
        );
        assert_eq!(
            word_file_kind(Path::new("template.dotx")),
            Some(WordFileKind::Template)
        );
        assert_eq!(word_file_kind(Path::new("macro.docm")), None);
        assert_eq!(word_file_kind(Path::new("archive.zip")), None);
    }

    #[test]
    fn compares_windows_paths_without_ascii_case_sensitivity() {
        assert!(same_windows_path(
            Path::new(r"C:\Papers\Exam.docx"),
            Path::new(r"c:\papers\EXAM.DOCX")
        ));
    }

    #[test]
    fn legacy_export_harness_rejects_empty_paths_before_writing() {
        let error = export(ExportDocxRequestApi {
            template_path: String::new(),
            output_path: String::new(),
            document_xml: None,
        })
        .unwrap_err();
        assert_eq!(error.code, "DOCX_SOURCE_PATH_INVALID");

        let error =
            export_managed_template_bytes(Vec::new(), String::new(), Vec::new()).unwrap_err();
        assert_eq!(error.code, "DOCX_OUTPUT_PATH_INVALID");
    }

    #[test]
    fn serializes_new_models_with_camel_case_fields() {
        let value = serde_json::to_value(AnalyzeDocxRequestApi {
            input_path: r"C:\paper.docx".to_owned(),
        })
        .unwrap();
        assert_eq!(value["inputPath"], r"C:\paper.docx");
        assert!(value.get("input_path").is_none());
    }

    #[test]
    fn converts_word_run_scripts_to_editable_formulas_and_rebases_later_images() {
        let xml = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p>
          <w:r><w:t>x</w:t></w:r><w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:t>2</w:t></w:r>
          <w:r><w:t> A</w:t></w:r><w:r><w:rPr><w:vertAlign w:val="subscript"/></w:rPr><w:t>1</w:t></w:r>
        </w:p></w:body></w:document>"#;
        let parsed = crate::docx::parse_document_xml(xml, &DocxLimits::default()).unwrap();
        let mut analysis = DocxAnalysisApi {
            marked_export_fields: false,
            empty_field_paragraphs: Vec::new(),
            source_path: "sample.docx".to_owned(),
            archive_bytes: 0,
            package_kind: "document".to_owned(),
            is_valid: true,
            visible_text: "x2 A1".to_owned(),
            paragraph_count: 1,
            formula_count: 0,
            part_count: 1,
            total_uncompressed_bytes: 0,
            paragraphs: vec![DocxParagraphApi {
                index: 0,
                text: "x2 A1".to_owned(),
                underline_ranges: vec![],
                underline_styles: vec![],
                emphasis_ranges: vec![],
                emphasis_styles: vec![],
                formula_count: 0,
            }],
            diagnostics: Vec::new(),
        };
        let mut formulas = Vec::new();
        let mut images = vec![ExtractedImageOccurrence {
            paragraph_index: 0,
            text_char_offset: 5,
            relationship_id: "rId1".to_owned(),
            original_filename: Some("figure.png".to_owned()),
            mime_type: "image/png".to_owned(),
            byte_size: 1,
            width_px: 1,
            height_px: 1,
            bytes: vec![0],
        }];
        merge_word_script_runs(
            &mut analysis,
            &parsed.paragraphs,
            &mut formulas,
            &mut images,
        )
        .unwrap();
        assert_eq!(
            analysis.paragraphs[0].text,
            format!("{FORMULA_PLACEHOLDER} {FORMULA_PLACEHOLDER}")
        );
        assert_eq!(
            formulas
                .iter()
                .map(|formula| formula.latex.as_str())
                .collect::<Vec<_>>(),
            vec!["x^{2}", "A_{1}"]
        );
        assert_eq!(
            formulas
                .iter()
                .map(|formula| formula.text_char_offset)
                .collect::<Vec<_>>(),
            vec![0, 2]
        );
        assert_eq!(images[0].text_char_offset, 3);
    }

    #[test]
    fn merges_thousands_of_script_runs_and_emphasis_ranges_in_linear_log_time() {
        use std::time::Instant;

        // 单段落包含 4,000 个带下划线的上下标项（例如 `x² ` 重复 4,000 次），
        // 验证 O(N + R log R) 线性重建与二分偏移映射在毫秒/亚秒级完成且偏移精确。
        let count = 4_000usize;
        let mut xml = String::with_capacity(count * 128 + 256);
        xml.push_str(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p>"#,
        );
        for _ in 0..count {
            xml.push_str(
                r#"<w:r><w:t>x</w:t></w:r><w:r><w:rPr><w:u w:val="single"/><w:vertAlign w:val="superscript"/></w:rPr><w:t>2</w:t></w:r><w:r><w:t xml:space="preserve"> </w:t></w:r>"#,
            );
        }
        xml.push_str("</w:p></w:body></w:document>");

        let started = Instant::now();
        let parsed =
            crate::docx::parse_document_xml(xml.as_bytes(), &DocxLimits::default()).unwrap();
        let mut analysis = DocxAnalysisApi {
            marked_export_fields: false,
            empty_field_paragraphs: Vec::new(),
            source_path: "many-scripts.docx".to_owned(),
            archive_bytes: 0,
            package_kind: "document".to_owned(),
            is_valid: true,
            visible_text: parsed.paragraphs[0].logical_text.clone(),
            paragraph_count: 1,
            formula_count: 0,
            part_count: 1,
            total_uncompressed_bytes: 0,
            paragraphs: vec![DocxParagraphApi {
                index: 0,
                text: parsed.paragraphs[0].logical_text.clone(),
                underline_ranges: parsed.paragraphs[0].underline_ranges.clone(),
                underline_styles: parsed.paragraphs[0].underline_styles.clone(),
                emphasis_ranges: parsed.paragraphs[0].emphasis_ranges.clone(),
                emphasis_styles: parsed.paragraphs[0].emphasis_styles.clone(),
                formula_count: 0,
            }],
            diagnostics: Vec::new(),
        };
        let mut formulas = Vec::new();
        let mut images = vec![ExtractedImageOccurrence {
            paragraph_index: 0,
            text_char_offset: count * 3,
            relationship_id: "rIdTail".to_owned(),
            original_filename: Some("tail.png".to_owned()),
            mime_type: "image/png".to_owned(),
            byte_size: 1,
            width_px: 1,
            height_px: 1,
            bytes: vec![0],
        }];
        merge_word_script_runs(
            &mut analysis,
            &parsed.paragraphs,
            &mut formulas,
            &mut images,
        )
        .unwrap();
        assert!(
            started.elapsed().as_secs() < 2,
            "海量上下标 run 合并耗时过长：{:?}",
            started.elapsed()
        );
        assert_eq!(formulas.len(), count);
        assert_eq!(formulas[0].text_char_offset, 0);
        assert_eq!(formulas[count - 1].text_char_offset, (count - 1) * 2);
        assert_eq!(images[0].text_char_offset, count * 2);
        assert_eq!(analysis.paragraphs[0].underline_ranges[0], [0, 1]);
        assert_eq!(
            analysis.paragraphs[0].underline_ranges[count - 1],
            [(count - 1) * 2, (count - 1) * 2 + 1]
        );
    }

    /// Opt-in harness for locally supplied compatibility documents. Keeping
    /// the source files outside the repository avoids shipping real exams as
    /// test data while still exercising package validation, paragraph parsing
    /// and image extraction against the exact files that exposed a regression.
    #[test]
    #[ignore = "set ZHITIKU_WORD_IMPORT_FIXTURES to a platform path list"]
    fn prepares_external_word_import_regression_fixtures() {
        let fixture_list = std::env::var_os("ZHITIKU_WORD_IMPORT_FIXTURES")
            .expect("ZHITIKU_WORD_IMPORT_FIXTURES must contain DOCX paths");
        let paths = std::env::split_paths(&fixture_list).collect::<Vec<_>>();
        assert!(!paths.is_empty(), "at least one DOCX fixture is required");
        let analysis_output =
            std::env::var_os("ZHITIKU_WORD_IMPORT_ANALYSIS_DIR").map(PathBuf::from);
        let prepared_output =
            std::env::var_os("ZHITIKU_WORD_IMPORT_PREPARED_DIR").map(PathBuf::from);
        if let Some(output) = &analysis_output {
            std::fs::create_dir_all(output)
                .unwrap_or_else(|error| panic!("{}: {error}", output.display()));
        }
        if let Some(output) = &prepared_output {
            std::fs::create_dir_all(output)
                .unwrap_or_else(|error| panic!("{}: {error}", output.display()));
        }

        for (index, path) in paths.into_iter().enumerate() {
            let prepared = prepare_word_import(AnalyzeDocxRequestApi {
                input_path: path.to_string_lossy().into_owned(),
            })
            .unwrap_or_else(|error| panic!("{}: {}", path.display(), error.message));
            assert!(
                prepared.analysis.is_valid,
                "{} did not produce a valid analysis",
                path.display()
            );
            if let Some(output) = &analysis_output {
                let json = serde_json::to_vec(&prepared.analysis)
                    .expect("DOCX analysis must serialize for the bridge regression");
                std::fs::write(output.join(format!("analysis-{index}.json")), json)
                    .unwrap_or_else(|error| panic!("{}: {error}", output.display()));
            }
            if let Some(output) = &prepared_output {
                let images = prepared
                    .images
                    .iter()
                    .enumerate()
                    .map(|(image_index, image)| {
                        serde_json::json!({
                            "nodeId": format!("10000000-0000-4000-8000-{image_index:012x}"),
                            "resourceId": format!("20000000-0000-4000-8000-{image_index:012x}"),
                            "paragraphIndex": image.paragraph_index,
                            "textCharOffset": image.text_char_offset,
                            "originalFilename": image.original_filename,
                            "mimeType": image.mime_type,
                            "byteSize": image.byte_size,
                            "widthPx": image.width_px,
                            "heightPx": image.height_px,
                        })
                    })
                    .collect::<Vec<_>>();
                let formulas = prepared
                    .formulas
                    .iter()
                    .enumerate()
                    .map(|(formula_index, formula)| {
                        serde_json::json!({
                            "nodeId": format!("30000000-0000-4000-8000-{formula_index:012x}"),
                            "paragraphIndex": formula.paragraph_index,
                            "textCharOffset": formula.text_char_offset,
                            "latex": formula.latex,
                            "sourceKind": formula.source_kind,
                            "productVersion": formula.product_version,
                            "productSubversion": formula.product_subversion,
                        })
                    })
                    .collect::<Vec<_>>();
                let tables = prepared
                    .tables
                    .iter()
                    .map(|table| {
                        serde_json::json!({
                            "tableIndex": table.index,
                            "widthPx": table.width_px,
                            "columnWidthsPx": table.column_widths_px,
                            "rowMinHeightsPx": table.row_min_heights_px,
                            "rows": table.rows.iter().map(|row| {
                                row.iter().map(|cell| serde_json::json!({
                                    "paragraphIndices": cell.paragraph_indices,
                                })).collect::<Vec<_>>()
                            }).collect::<Vec<_>>(),
                        })
                    })
                    .collect::<Vec<_>>();
                let regression_fixture = serde_json::json!({
                    "analysis": &prepared.analysis,
                    "images": images,
                    "formulas": formulas,
                    "tables": tables,
                });
                let json = serde_json::to_vec(&regression_fixture)
                    .expect("prepared Word fixture should serialize");
                std::fs::write(output.join(format!("prepared-{index}.json")), json)
                    .unwrap_or_else(|error| panic!("{}: {error}", output.display()));
            }
        }
    }

    #[test]
    #[ignore = "set ZHITIKU_MATHTYPE_DOCX to the supplied MathType exam path"]
    fn prepares_supplied_mathtype_exam_as_editable_formulas() {
        let path = std::env::var("ZHITIKU_MATHTYPE_DOCX")
            .expect("ZHITIKU_MATHTYPE_DOCX must contain a DOCX path");
        let prepared = prepare_word_import(AnalyzeDocxRequestApi { input_path: path })
            .unwrap_or_else(|error| panic!("{}", error.message));
        assert!(prepared.analysis.is_valid);
        assert_eq!(prepared.formulas.len(), 138);
        assert_eq!(
            prepared
                .formulas
                .iter()
                .filter(|formula| formula.source_kind == "mathtype_mtef5")
                .count(),
            135
        );
        let native_formulas = prepared
            .formulas
            .iter()
            .filter(|formula| formula.source_kind == "word_omml")
            .collect::<Vec<_>>();
        assert_eq!(native_formulas.len(), 3);
        assert_eq!(
            native_formulas
                .iter()
                .map(|formula| (
                    formula.paragraph_index,
                    formula.text_char_offset,
                    formula.latex.as_str(),
                ))
                .collect::<Vec<_>>(),
            vec![
                (57, 5, r"\triangle ABC"),
                (
                    62,
                    8,
                    r"\sin \alpha \cos \alpha ,\quad \sin \alpha -\cos \alpha",
                ),
                (93, 10, "A(8,-6)"),
            ]
        );
        assert_eq!(prepared.analysis.formula_count, 138);
        let five_point_table = prepared
            .tables
            .iter()
            .find(|table| {
                table.rows.len() == 2
                    && table.rows.iter().all(|row| row.len() == 6)
                    && table.rows[0][0].paragraph_indices == vec![68]
            })
            .expect("question 28 should retain its 2 x 6 five-point table");
        assert_eq!(
            five_point_table
                .rows
                .iter()
                .flat_map(|row| row.iter())
                .flat_map(|cell| cell.paragraph_indices.iter().copied())
                .collect::<Vec<_>>(),
            (68..=79).collect::<Vec<_>>()
        );
        assert_eq!(
            prepared
                .analysis
                .visible_text
                .chars()
                .filter(|character| *character == FORMULA_PLACEHOLDER)
                .count(),
            138
        );
        assert!(
            prepared
                .formulas
                .iter()
                .all(|formula| !formula.latex.is_empty() && !formula.latex.contains("{}"))
        );

        if let Some(output_path) = std::env::var_os("ZHITIKU_MATHTYPE_PREPARED_OUTPUT") {
            let images = prepared
                .images
                .iter()
                .enumerate()
                .map(|(index, image)| {
                    serde_json::json!({
                        "nodeId": format!("10000000-0000-4000-8000-{index:012x}"),
                        "resourceId": format!("20000000-0000-4000-8000-{index:012x}"),
                        "paragraphIndex": image.paragraph_index,
                        "textCharOffset": image.text_char_offset,
                        "originalFilename": image.original_filename,
                        "mimeType": image.mime_type,
                        "byteSize": image.byte_size,
                        "widthPx": image.width_px,
                        "heightPx": image.height_px,
                    })
                })
                .collect::<Vec<_>>();
            let formulas = prepared
                .formulas
                .iter()
                .enumerate()
                .map(|(index, formula)| {
                    serde_json::json!({
                        "nodeId": format!("30000000-0000-4000-8000-{index:012x}"),
                        "paragraphIndex": formula.paragraph_index,
                        "textCharOffset": formula.text_char_offset,
                        "latex": formula.latex,
                        "sourceKind": formula.source_kind,
                        "productVersion": formula.product_version,
                        "productSubversion": formula.product_subversion,
                    })
                })
                .collect::<Vec<_>>();
            let tables = prepared
                .tables
                .iter()
                .map(|table| {
                    serde_json::json!({
                        "tableIndex": table.index,
                        "rows": table.rows.iter().map(|row| {
                            row.iter().map(|cell| serde_json::json!({
                                "paragraphIndices": cell.paragraph_indices,
                            })).collect::<Vec<_>>()
                        }).collect::<Vec<_>>(),
                    })
                })
                .collect::<Vec<_>>();
            let regression_fixture = serde_json::json!({
                "analysis": &prepared.analysis,
                "images": images,
                "formulas": formulas,
                "tables": tables,
            });
            std::fs::write(
                PathBuf::from(output_path),
                serde_json::to_vec(&regression_fixture)
                    .expect("prepared Word fixture should serialize"),
            )
            .expect("prepared Word fixture should be written");
        }
    }

    #[test]
    fn normalize_formula_occurrences_handles_adjacent_mathtype_and_omml() {
        let make_analysis = |paragraphs: Vec<&str>| DocxAnalysisApi {
            marked_export_fields: false,
            empty_field_paragraphs: Vec::new(),
            source_path: "test.docx".to_owned(),
            archive_bytes: 0,
            package_kind: "document".to_owned(),
            is_valid: true,
            visible_text: paragraphs.join("\n"),
            paragraph_count: u32::try_from(paragraphs.len()).unwrap(),
            formula_count: u32::try_from(
                paragraphs
                    .iter()
                    .map(|p| p.chars().filter(|&c| c == FORMULA_PLACEHOLDER).count())
                    .sum::<usize>(),
            )
            .unwrap(),
            part_count: 1,
            total_uncompressed_bytes: 0,
            paragraphs: paragraphs
                .into_iter()
                .enumerate()
                .map(|(index, text)| DocxParagraphApi {
                    underline_ranges: Vec::new(),
                    underline_styles: Vec::new(),
                    emphasis_ranges: Vec::new(),
                    emphasis_styles: Vec::new(),
                    index: u32::try_from(index).unwrap(),
                    formula_count: u32::try_from(
                        text.chars().filter(|&c| c == FORMULA_PLACEHOLDER).count(),
                    )
                    .unwrap(),
                    text: text.to_owned(),
                })
                .collect(),
            diagnostics: Vec::new(),
        };
        let omml = |paragraph_index: usize, text_char_offset: usize, latex: &str| {
            ExtractedEditableFormulaOccurrence {
                paragraph_index,
                text_char_offset,
                latex: latex.to_owned(),
                source_kind: "word_omml".to_owned(),
                product_version: 0,
                product_subversion: 0,
            }
        };
        let mt = |paragraph_index: usize, text_char_offset: usize, latex: &str| {
            ExtractedMathTypeOccurrence {
                paragraph_index,
                text_char_offset,
                relationship_id: format!("r{paragraph_index}_{text_char_offset}"),
                latex: latex.to_owned(),
                product_version: 5,
                product_subversion: 0,
            }
        };

        // 段落 0: [MT1][OMML]（紧邻开头，合并前仅含 OMML 占位符）
        // 段落 1: [MT1][MT2][OMML]（两个连续 MathType 紧邻 OMML）
        // 段落 2: "已知"[MT1][OMML1][MT2][OMML2]"则"（交错紧邻）
        // 段落 3: [OMML][MT1]（OMML 在前、MathType 在后，不得误移 OMML）
        let p0 = FORMULA_PLACEHOLDER.to_string();
        let p1 = FORMULA_PLACEHOLDER.to_string();
        let p2 = format!("已知{FORMULA_PLACEHOLDER}{FORMULA_PLACEHOLDER}则");
        let p3 = FORMULA_PLACEHOLDER.to_string();
        let mut analysis = make_analysis(vec![&p0, &p1, &p2, &p3]);

        let native_formulas = vec![
            omml(0, 0, "O0"),
            omml(1, 0, "O1"),
            omml(2, 2, "O2a"),
            omml(2, 3, "O2b"),
            omml(3, 0, "O3"),
        ];
        let mathtype_formulas = vec![
            mt(0, 0, "M0"),
            mt(1, 0, "M1a"),
            mt(1, 1, "M1b"),
            mt(2, 2, "M2a"),
            mt(2, 4, "M2b"),
            mt(3, 1, "M3"),
        ];

        let final_offsets = merge_mathtype_occurrences(&mut analysis, &mathtype_formulas).unwrap();
        let normalized =
            normalize_formula_occurrences(native_formulas, mathtype_formulas, &final_offsets);

        let summary = normalized
            .iter()
            .map(|f| (f.paragraph_index, f.text_char_offset, f.latex.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            summary,
            vec![
                (0, 0, "M0"),
                (0, 1, "O0"),
                (1, 0, "M1a"),
                (1, 1, "M1b"),
                (1, 2, "O1"),
                (2, 2, "M2a"),
                (2, 3, "O2a"),
                (2, 4, "M2b"),
                (2, 5, "O2b"),
                (3, 0, "O3"),
                (3, 1, "M3"),
            ]
        );

        // 核验每段合并后文本中的所有 `\u{FFFC}` 占位符位置与公式偏移一一对应，无残留、无冲突
        for paragraph in &analysis.paragraphs {
            let p_idx = paragraph.index as usize;
            let placeholder_offsets = paragraph
                .text
                .chars()
                .enumerate()
                .filter_map(|(offset, ch)| (ch == FORMULA_PLACEHOLDER).then_some(offset))
                .collect::<Vec<_>>();
            let formula_offsets = normalized
                .iter()
                .filter(|f| f.paragraph_index == p_idx)
                .map(|f| f.text_char_offset)
                .collect::<Vec<_>>();
            assert_eq!(
                placeholder_offsets, formula_offsets,
                "第 {p_idx} 段占位符偏移必须与规范化公式偏移精确一一对应"
            );
        }
    }

    #[test]
    fn preserves_exact_image_and_mathtype_relative_order_before_and_after_formulas() {
        use std::io::Write;
        use zip::{ZipWriter, write::SimpleFileOptions};

        // 段落 0: "甲" [图1] [MT1]          -> 必须保持 [图1] 在 [MT1] 之前（offset 均为 1）
        // 段落 1: "乙" [MT2] [图2]          -> 必须保持 [MT2] 在 [图2] 之前（MT2=1, 图2=2）
        // 段落 2: x² [图3] [MT3] [图4]      -> 合并 Word 上下标后仍保持 x²(0), 图3(1), MT3(1), 图4(2)
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p>
      <w:r><w:t>甲</w:t></w:r>
      <w:r><w:drawing><a:blip r:embed="rImg"/></w:drawing></w:r>
      <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rMt1"/></w:object></w:r>
    </w:p>
    <w:p>
      <w:r><w:t>乙</w:t></w:r>
      <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rMt2"/></w:object></w:r>
      <w:r><w:drawing><a:blip r:embed="rImg"/></w:drawing></w:r>
    </w:p>
    <w:p>
      <w:r><w:t>x</w:t></w:r>
      <w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:t>2</w:t></w:r>
      <w:r><w:drawing><a:blip r:embed="rImg"/></w:drawing></w:r>
      <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rMt3"/></w:object></w:r>
      <w:r><w:drawing><a:blip r:embed="rImg"/></w:drawing></w:r>
    </w:p>
  </w:body>
</w:document>"#;

        let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Default Extension="bin" ContentType="application/vnd.openxmlformats-officedocument.oleObject"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;

        let root_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

        let doc_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pixel.png"/>
  <Relationship Id="rMt1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
  <Relationship Id="rMt2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
  <Relationship Id="rMt3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
</Relationships>"#;

        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 1, 1);
            encoder.set_color(png::ColorType::Rgb);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[255, 255, 255])
                .unwrap();
        }
        let mut ole_cursor = Cursor::new(Vec::new());
        {
            let mut comp = cfb::CompoundFile::create(&mut ole_cursor).unwrap();
            let mut stream = comp.create_stream("/Equation Native").unwrap();
            let mut payload = vec![0u8; 28];
            payload[0] = 28;
            payload
                .extend_from_slice(&[5, 1, 0, 7, 0, b'T', 0, 1, 1, 0, 2, 0, 0x81, b'y', 0, 0, 0]);
            stream.write_all(&payload).unwrap();
        }
        let ole_bytes = ole_cursor.into_inner();

        let dir = tempfile::tempdir().unwrap();
        let docx_path = dir.path().join("image-mathtype-order.docx");
        {
            let file = File::create(&docx_path).unwrap();
            let mut zip = ZipWriter::new(file);
            let options = SimpleFileOptions::default();
            for (name, bytes) in [
                ("[Content_Types].xml", content_types.as_bytes()),
                ("_rels/.rels", root_rels.as_bytes()),
                ("word/document.xml", doc_xml.as_bytes()),
                ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
                ("word/media/pixel.png", png_bytes.as_slice()),
                ("word/embeddings/oleObject1.bin", ole_bytes.as_slice()),
            ] {
                zip.start_file(name, options).unwrap();
                zip.write_all(bytes).unwrap();
            }
            zip.finish().unwrap();
        }

        let prepared = prepare_word_import(AnalyzeDocxRequestApi {
            input_path: docx_path.to_string_lossy().into_owned(),
        })
        .unwrap();

        assert_eq!(
            prepared.analysis.paragraphs[0].text,
            format!("甲{FORMULA_PLACEHOLDER}")
        );
        assert_eq!(
            prepared.analysis.paragraphs[1].text,
            format!("乙{FORMULA_PLACEHOLDER}")
        );
        assert_eq!(
            prepared.analysis.paragraphs[2].text,
            format!("{FORMULA_PLACEHOLDER}{FORMULA_PLACEHOLDER}")
        );

        let image_positions: Vec<(usize, usize)> = prepared
            .images
            .iter()
            .map(|img| (img.paragraph_index, img.text_char_offset))
            .collect();
        let formula_positions: Vec<(usize, usize, &str)> = prepared
            .formulas
            .iter()
            .map(|f| {
                (
                    f.paragraph_index,
                    f.text_char_offset,
                    f.source_kind.as_str(),
                )
            })
            .collect();

        // 段落 0: 图1(1) 在 MT1(1) 之前；段落 1: 图2(2) 在 MT2(1) 之后；
        // 段落 2: x²(0), 图3(1) 在 MT3(1) 之前，图4(2) 在 MT3(1) 之后。
        assert_eq!(image_positions, vec![(0, 1), (1, 2), (2, 1), (2, 2)]);
        assert_eq!(
            formula_positions,
            vec![
                (0, 1, "mathtype_mtef5"),
                (1, 1, "mathtype_mtef5"),
                (2, 0, "word_run_script"),
                (2, 1, "mathtype_mtef5"),
            ]
        );
    }
}
