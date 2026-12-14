//! 受管 Word 试卷模板与文档录入模板 API 模型。

use serde::{Deserialize, Serialize};

use crate::docx::{
    TemplateFontTheme, TemplateLayoutBlock, TemplatePageSetup, TemplateStyleProfile,
};

use super::DocxDiagnosticApi;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum DocumentEntryOptionStyleApi {
    #[serde(rename = "letter_dot")]
    Dot,
    #[serde(rename = "letter_comma")]
    Comma,
    #[serde(rename = "letter_parentheses")]
    Parentheses,
    #[serde(rename = "letter_brackets")]
    Brackets,
}

fn default_enabled() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentEntryTemplateConfigApi {
    pub schema_version: u32,
    pub type_marker: String,
    pub stem_marker: String,
    pub answer_marker: String,
    pub explanation_marker: String,
    pub option_style: DocumentEntryOptionStyleApi,
    pub question_separator: String,
    pub compatible_default_markers: bool,
    #[serde(default = "default_enabled")]
    pub recognize_question_numbers: bool,
    #[serde(default = "default_enabled")]
    pub strip_recognized_question_numbers: bool,
    pub stem_prompt: String,
    pub option_prompt: String,
    pub answer_prompt: String,
    pub explanation_prompt: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentEntryTemplateApi {
    pub id: String,
    pub name: String,
    pub config: DocumentEntryTemplateConfigApi,
    pub is_built_in: bool,
    pub is_default: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveDocumentEntryTemplateRequestApi {
    pub id: Option<String>,
    pub name: String,
    pub config: DocumentEntryTemplateConfigApi,
    pub set_as_default: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateByteSpanApi {
    pub start: u64,
    pub end: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateAnchorApi {
    pub name: String,
    pub kind: String,
    pub part_name: String,
    pub replacement_span: TemplateByteSpanApi,
    pub container_span: TemplateByteSpanApi,
    pub paragraph_index: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateLayoutSummaryApi {
    pub paper_label: String,
    pub orientation: String,
    pub column_count: u32,
    pub has_side_seal: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WordTemplateApi {
    pub id: String,
    pub name: String,
    /// The original display file name, never a client-controlled managed path.
    pub file_name: String,
    pub file_sha256_hex: String,
    pub file_byte_size: u64,
    pub analysis_status: String,
    pub analysis_schema_version: u32,
    pub parser_version: String,
    pub row_version: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_verified_at: Option<i64>,
    pub is_default: bool,
    pub file_available: bool,
    pub region_configured: bool,
    pub package_kind: String,
    pub anchors: Vec<TemplateAnchorApi>,
    pub diagnostics: Vec<DocxDiagnosticApi>,
    #[serde(default)]
    pub builtin_key: Option<String>,
    #[serde(default)]
    pub layout_summary: Option<TemplateLayoutSummaryApi>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreBuiltinTemplatesResultApi {
    pub added_count: u32,
    pub templates: Vec<WordTemplateApi>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateImportResultApi {
    pub imported: bool,
    pub template: Option<WordTemplateApi>,
    pub diagnostics: Vec<DocxDiagnosticApi>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateRegionPlacementApi {
    pub mode: String,
    #[serde(default)]
    pub paragraph_index: Option<u32>,
    #[serde(default)]
    pub end_paragraph_index: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateStyleSamplesApi {
    #[serde(default)]
    pub section_heading_paragraph_index: Option<u32>,
    #[serde(default)]
    pub question_paragraph_index: Option<u32>,
    #[serde(default)]
    pub option_paragraph_index: Option<u32>,
    #[serde(default)]
    pub answer_paragraph_index: Option<u32>,
    #[serde(default)]
    pub explanation_paragraph_index: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigureTemplateRegionsRequestApi {
    pub template_id: String,
    pub base_row_version: i64,
    pub questions: TemplateRegionPlacementApi,
    #[serde(default)]
    pub style_samples: Option<TemplateStyleSamplesApi>,
    #[serde(default)]
    pub title: Option<TemplateRegionPlacementApi>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateConfigurationParagraphApi {
    pub index: u32,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateConfigurationPreviewApi {
    pub template_id: String,
    pub template_name: String,
    pub row_version: i64,
    pub paragraphs: Vec<TemplateConfigurationParagraphApi>,
    pub has_questions_anchor: bool,
    pub has_title_anchor: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateLayoutPreviewApi {
    pub template_id: String,
    pub template_name: String,
    pub row_version: i64,
    pub page: TemplatePageSetup,
    pub blocks: Vec<TemplateLayoutBlock>,
    pub font_theme: TemplateFontTheme,
    pub page_number_format: Option<String>,
    pub style_profile: Option<TemplateStyleProfile>,
}
