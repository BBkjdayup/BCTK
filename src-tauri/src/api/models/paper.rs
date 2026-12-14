//! 试卷、随机抽题与题库/试卷导出 API 模型。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{DocxDiagnosticApi, QuestionApi, default_page, default_tag_match_mode, default_usage};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomaticGenerationConfigDto {
    #[serde(default, alias = "subject_id")]
    pub subject_id: Option<String>,
    #[serde(default, alias = "chapter_ids")]
    pub chapter_ids: Vec<String>,
    #[serde(default, alias = "question_type_counts")]
    pub question_type_counts: BTreeMap<String, u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RandomDrawScopeApi {
    #[serde(default)]
    pub subject_ids: Vec<String>,
    #[serde(default)]
    pub chapter_ids: Vec<String>,
    #[serde(default)]
    pub tag_ids: Vec<String>,
    #[serde(default = "default_tag_match_mode")]
    pub tag_match_mode: String,
    #[serde(default = "default_usage")]
    pub usage: String,
    #[serde(default)]
    pub excluded_question_ids: Vec<String>,
    #[serde(default)]
    pub unit_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RandomDrawAnalysisApi {
    pub available_total: u32,
    pub available_by_type: BTreeMap<String, u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RandomDrawRequestApi {
    pub scope: RandomDrawScopeApi,
    /// One of `total` or `by_type`.
    pub count_mode: String,
    #[serde(default)]
    pub total_count: u32,
    #[serde(default)]
    pub question_type_counts: BTreeMap<String, u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperItemApi {
    pub id: String,
    pub source_question_id: Option<String>,
    pub position: u32,
    pub snapshot: QuestionApi,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperApi {
    pub id: String,
    pub title: String,
    pub composition_mode: String,
    #[serde(default)]
    pub generation_config: Option<AutomaticGenerationConfigDto>,
    pub status: String,
    pub items: Vec<PaperItemApi>,
    pub export_content_mode: String,
    pub subject_summary_text: String,
    #[serde(default)]
    pub preferred_template_id: Option<String>,
    #[serde(default)]
    pub layout: Option<serde_json::Value>,
    #[serde(default)]
    pub layout_updated_at: Option<i64>,
    pub row_version: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub saved_at: Option<i64>,
    pub last_saved_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperRecoveryApi {
    pub paper: PaperApi,
    pub revision: String,
    pub autosaved_at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperSummaryApi {
    pub id: String,
    pub title: String,
    pub composition_mode: String,
    pub status: String,
    pub subject_summary_text: String,
    pub question_count: i64,
    pub row_version: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub saved_at: Option<i64>,
    pub last_saved_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PaperDeleteRequestApi {
    pub id: String,
    pub base_row_version: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperFiltersApi {
    #[serde(default)]
    pub keyword: String,
    #[serde(default = "default_paper_status")]
    pub status: String,
    #[serde(default = "default_page")]
    pub page: u32,
    #[serde(default = "default_paper_page_size")]
    pub page_size: u32,
}

fn default_paper_status() -> String {
    "all".to_owned()
}

fn default_paper_page_size() -> u32 {
    50
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportPaperDocxRequestApi {
    pub paper_id: String,
    pub expected_paper_row_version: i64,
    #[serde(default)]
    pub template_id: String,
    pub output_path: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub content_mode: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperDocxExportResultApi {
    pub exported: bool,
    pub export_run_id: Option<String>,
    pub paper_id: String,
    pub paper_row_version: i64,
    pub template_id: String,
    pub template_name: String,
    pub content_mode: String,
    pub output_path: String,
    pub output_filename: String,
    pub output_bytes: Option<u64>,
    pub rewritten_parts: Vec<String>,
    pub diagnostics: Vec<DocxDiagnosticApi>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionBankExportResultApi {
    pub format: String,
    pub output_path: String,
    pub output_filename: String,
    pub output_bytes: u64,
    pub question_count: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg(test)]
pub struct ExportDocxRequestApi {
    pub template_path: String,
    pub output_path: String,
    /// Optional complete replacement for `word/document.xml`.
    /// No other package part can be replaced through the Tauri command.
    #[serde(default)]
    pub document_xml: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocxExportResultApi {
    pub exported: bool,
    pub template_path: String,
    pub output_path: String,
    pub package_kind: String,
    pub output_bytes: Option<u64>,
    pub input_parts: u32,
    pub raw_copied_parts: u32,
    pub rewritten_parts: Vec<String>,
    pub diagnostics: Vec<DocxDiagnosticApi>,
}
