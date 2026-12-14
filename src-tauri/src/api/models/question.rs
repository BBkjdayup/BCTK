//! 题目本体、草稿、查重、筛选与批量编辑 API 模型。

use serde::{Deserialize, Serialize};

use super::{
    DocumentEntryTemplateConfigApi, RichContentApi, TagApi, default_page, default_tag_match_mode,
    default_usage,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionOptionApi {
    pub id: String,
    pub position: u32,
    pub content: RichContentApi,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionResourceRefApi {
    pub node_id: String,
    pub resource_id: String,
    pub content_slot: String,
    #[serde(default)]
    pub option_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionApi {
    pub id: String,
    #[serde(rename = "type")]
    pub question_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_type_name: Option<String>,
    pub stem: RichContentApi,
    pub options: Vec<QuestionOptionApi>,
    pub answer: RichContentApi,
    pub explanation: RichContentApi,
    pub subject_id: String,
    pub chapter_id: String,
    pub subject_name: String,
    pub chapter_name: String,
    pub tags: Vec<TagApi>,
    #[serde(default)]
    pub resource_refs: Vec<QuestionResourceRefApi>,
    pub last_used_at: Option<i64>,
    pub deleted_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub content_version: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_name: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionSummaryApi {
    pub id: String,
    #[serde(rename = "type")]
    pub question_type: String,
    pub stem: RichContentApi,
    pub subject_id: String,
    pub chapter_id: String,
    pub subject_name: String,
    pub chapter_name: String,
    pub tags: Vec<TagApi>,
    pub last_used_at: Option<i64>,
    pub deleted_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub content_version: i64,
    pub unit_id: Option<String>,
    pub unit_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionDraftApi {
    #[serde(default, skip_serializing_if = "is_false")]
    pub answer_review_required: bool,
    pub id: Option<String>,
    pub question_id: Option<String>,
    #[serde(rename = "type")]
    pub question_type: String,
    pub stem: RichContentApi,
    pub options: Vec<QuestionOptionApi>,
    pub answer: RichContentApi,
    pub explanation: RichContentApi,
    pub subject_id: String,
    pub chapter_id: String,
    #[serde(default)]
    pub tag_ids: Vec<String>,
    #[serde(default)]
    pub resource_refs: Vec<QuestionResourceRefApi>,
    pub base_content_version: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionDraftRecordApi {
    pub id: String,
    pub draft_key: String,
    pub draft_kind: String,
    pub target_question_id: Option<String>,
    pub base_content_version: Option<i64>,
    pub payload_schema_version: u32,
    pub payload: QuestionDraftApi,
    pub autosaved_at: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub stale: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentQuestionDraftItemApi {
    pub id: String,
    pub ordinal: u32,
    pub payload: QuestionDraftApi,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentQuestionDraftPayloadApi {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<DocumentQuestionDraftItemApi>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_name_snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_config_snapshot: Option<DocumentEntryTemplateConfigApi>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<RichContentApi>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentQuestionDraftRecordApi {
    pub id: String,
    pub payload: DocumentQuestionDraftPayloadApi,
    pub autosaved_at: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionDuplicateCandidateApi {
    pub id: String,
    #[serde(rename = "type")]
    pub question_type: String,
    pub stem_preview: String,
    pub subject_name: String,
    pub chapter_name: String,
    pub similarity_percent: u32,
    pub content_version: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ordinal: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionDuplicateCheckApi {
    /// `exact` uses the persisted SHA-256 fingerprint, `suspected` uses the
    /// bounded NFKC character-bigram Dice score, and `none` is below the
    /// documented threshold.
    pub status: String,
    pub candidate: Option<QuestionDuplicateCandidateApi>,
    pub evaluated_candidate_count: u32,
    pub suspected_threshold_percent: u32,
    pub similarity_method: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionDuplicateBatchEntryApi {
    pub client_id: String,
    pub draft: QuestionDraftApi,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionDuplicateBatchRequestApi {
    pub items: Vec<QuestionDuplicateBatchEntryApi>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub scan_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionDuplicateBatchItemResultApi {
    pub client_id: String,
    pub exact_fingerprint: String,
    pub check: QuestionDuplicateCheckApi,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionDuplicateBatchResultApi {
    pub items: Vec<QuestionDuplicateBatchItemResultApi>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionDuplicateScanRequestApi {
    pub subject_id: String,
    #[serde(default)]
    pub chapter_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<String>,
    #[serde(default)]
    pub unassigned_unit: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IgnoreQuestionDuplicateRequestApi {
    pub first_question_id: String,
    pub first_content_version: i64,
    pub second_question_id: String,
    pub second_content_version: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionDuplicateMemberApi {
    pub id: String,
    #[serde(rename = "type")]
    pub question_type: String,
    pub stem_preview: String,
    pub subject_id: String,
    pub chapter_id: String,
    pub subject_name: String,
    pub chapter_name: String,
    pub content_version: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub unit_id: Option<String>,
    pub unit_name: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionStemSummaryApi {
    pub id: String,
    pub content_version: i64,
    pub stem: RichContentApi,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionDuplicateGroupApi {
    pub id: String,
    pub duplicate_kind: String,
    pub similarity_percent: u32,
    pub members: Vec<QuestionDuplicateMemberApi>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionDuplicateScanResultApi {
    pub scanned_question_count: u32,
    pub compared_question_count: u32,
    pub suspected_threshold_percent: u32,
    pub exact_groups: Vec<QuestionDuplicateGroupApi>,
    pub suspected_groups: Vec<QuestionDuplicateGroupApi>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionFiltersApi {
    #[serde(default)]
    pub keyword: String,
    pub subject_id: Option<String>,
    pub chapter_id: Option<String>,
    #[serde(rename = "type")]
    pub question_type: Option<String>,
    #[serde(default)]
    pub tag_ids: Vec<String>,
    #[serde(default = "default_tag_match_mode")]
    pub tag_match_mode: String,
    #[serde(default = "default_usage")]
    pub usage: String,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default = "default_page")]
    pub page: u32,
    #[serde(default = "default_page_size")]
    pub page_size: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<String>,
    #[serde(default)]
    pub unassigned_unit: bool,
}

fn default_page_size() -> u32 {
    20
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionBatchTargetApi {
    pub id: String,
    pub expected_content_version: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionBatchClassificationApi {
    pub subject_id: String,
    pub chapter_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionBatchTagOperationApi {
    /// One of `keep`, `append`, `replace`, or `remove`.
    pub mode: String,
    #[serde(default)]
    pub tag_ids: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionBatchEditRequestApi {
    pub questions: Vec<QuestionBatchTargetApi>,
    pub classification: Option<QuestionBatchClassificationApi>,
    /// `keep` preserves the timestamp; `reset_never` clears it.
    pub usage_operation: String,
    pub tag_operation: QuestionBatchTagOperationApi,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionBatchVersionApi {
    pub id: String,
    pub content_version: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionBatchEditResultApi {
    pub undo_id: Option<String>,
    pub updated_count: u32,
    pub questions: Vec<QuestionBatchVersionApi>,
}
