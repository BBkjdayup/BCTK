//! Word / Excel 题库导入解析、导入草稿与覆写提交 API 模型。

use serde::{Deserialize, Serialize};

use super::{DocxDiagnosticApi, QuestionDraftApi, QuestionDuplicateCandidateApi};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExcelTagSourceApi {
    pub label: String,
    pub raw: String,
    pub names: Vec<String>,
    pub legacy_export: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WordImportDraftItemApi {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_option_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_tag_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_column_review: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_column_review: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tag_sources: Vec<ExcelTagSourceApi>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved_excel_type: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_tag_names: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub excel_answer_column_review_required: bool,
    pub id: String,
    pub ordinal: u32,
    pub selected: bool,
    pub payload: QuestionDraftApi,
    pub status: String,
    pub diagnostic: Option<String>,
    pub duplicate_kind: String,
    pub candidate: Option<QuestionDuplicateCandidateApi>,
    pub action: Option<String>,
    pub needs_check: bool,
    pub check_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved_unit_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WordImportDraftPayloadApi {
    pub schema_version: u32,
    pub source_file_name: String,
    pub source_file_size: u64,
    pub parser_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(alias = "excelAnswerReviewVersion")]
    pub choice_answer_review_version: Option<u32>,
    #[serde(default)]
    pub import_session_id: Option<String>,
    #[serde(default)]
    pub source_item_count: Option<u32>,
    #[serde(default)]
    pub omitted_item_count: u32,
    pub active_item_id: Option<String>,
    pub items: Vec<WordImportDraftItemApi>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WordImportDraftRecordApi {
    pub id: String,
    pub payload: WordImportDraftPayloadApi,
    pub autosaved_at: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportedQuestionOverwriteItemApi {
    /// Stable ID of the source import item. It is echoed in the lightweight result.
    pub client_id: String,
    pub draft: QuestionDraftApi,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportedQuestionOverwriteRequestApi {
    /// Stable UUID retained by the caller while retrying an uncertain response.
    pub operation_id: String,
    pub items: Vec<ImportedQuestionOverwriteItemApi>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedQuestionOverwriteResultItemApi {
    pub client_id: String,
    pub question_id: String,
    pub content_version: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedQuestionOverwriteResultApi {
    pub operation_id: String,
    pub updated_count: u32,
    pub items: Vec<ImportedQuestionOverwriteResultItemApi>,
    pub replayed: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzeDocxRequestApi {
    pub input_path: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocxParagraphApi {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub underline_ranges: Vec<[usize; 2]>,
    #[serde(default)]
    pub underline_styles: Vec<String>,
    #[serde(default)]
    pub emphasis_ranges: Vec<[usize; 2]>,
    #[serde(default)]
    pub emphasis_styles: Vec<String>,
    pub index: u32,
    pub text: String,
    pub formula_count: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocxAnalysisApi {
    #[serde(default)]
    pub marked_export_fields: bool,
    #[serde(default)]
    pub empty_field_paragraphs: Vec<usize>,
    pub source_path: String,
    pub archive_bytes: u64,
    pub package_kind: String,
    pub is_valid: bool,
    pub visible_text: String,
    pub paragraph_count: u32,
    pub formula_count: u32,
    pub part_count: u32,
    pub total_uncompressed_bytes: u64,
    pub paragraphs: Vec<DocxParagraphApi>,
    pub diagnostics: Vec<DocxDiagnosticApi>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocxImageOccurrenceApi {
    pub node_id: String,
    pub resource_id: String,
    pub paragraph_index: u32,
    pub text_char_offset: u32,
    pub original_filename: Option<String>,
    pub mime_type: String,
    pub byte_size: u64,
    pub width_px: u32,
    pub height_px: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocxFormulaOccurrenceApi {
    pub node_id: String,
    pub paragraph_index: u32,
    pub text_char_offset: u32,
    pub latex: String,
    pub source_kind: String,
    pub product_version: u8,
    pub product_subversion: u8,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocxTableCellApi {
    pub col_span: usize,
    pub row_span: usize,
    pub grid_column: usize,
    pub paragraph_indices: Vec<u32>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocxTableOccurrenceApi {
    #[serde(default)]
    pub hidden_paragraphs: Vec<usize>,
    pub table_index: u32,
    pub rows: Vec<Vec<DocxTableCellApi>>,
    pub width_px: Option<u32>,
    pub column_widths_px: Vec<u32>,
    pub row_min_heights_px: Vec<Option<u32>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BeginWordImportResultApi {
    pub analysis: DocxAnalysisApi,
    pub draft: WordImportDraftRecordApi,
    pub images: Vec<DocxImageOccurrenceApi>,
    pub formulas: Vec<DocxFormulaOccurrenceApi>,
    pub tables: Vec<DocxTableOccurrenceApi>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExcelImportRequestApi {
    pub input_path: String,
    #[serde(default)]
    pub sheet_name: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcelWorkbookInspectionApi {
    pub source_path: String,
    pub source_file_name: String,
    pub source_file_size: u64,
    pub sheet_names: Vec<String>,
    pub default_sheet_name: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcelTypeColumnConflictApi {
    pub names: Vec<String>,
    pub note: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcelImportRowApi {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub type_column_conflict: Option<ExcelTypeColumnConflictApi>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_option_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_tag_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_column_review: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_column_review: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tag_sources: Vec<ExcelTagSourceApi>,
    pub option_review_required: bool,
    #[serde(default)]
    pub answer_review_required: bool,
    pub row_number: u32,
    pub question_type: String,
    pub subject_name: String,
    pub chapter_name: String,
    pub stem: String,
    pub options: Vec<String>,
    pub answer: String,
    pub explanation: String,
    pub tag_names: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_name: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcelImportAnalysisApi {
    pub source_path: String,
    pub source_file_name: String,
    pub source_file_size: u64,
    pub selected_sheet_name: String,
    pub sheet_names: Vec<String>,
    pub header_row_number: u32,
    pub source_item_count: u32,
    pub omitted_item_count: u32,
    pub formula_cell_count: u32,
    pub rows: Vec<ExcelImportRowApi>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BeginExcelImportResultApi {
    pub analysis: ExcelImportAnalysisApi,
    pub draft: WordImportDraftRecordApi,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcelImportTemplateResultApi {
    pub output_path: String,
    pub output_filename: String,
    pub output_bytes: u64,
}
