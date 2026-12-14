//! 分类体系、启动引导、系统设置、受管图片资源及备份/恢复/数据目录迁移 API 模型。

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterApi {
    pub id: String,
    pub subject_id: String,
    pub name: String,
    pub sort_order: i64,
    pub question_count: i64,
    pub last_accessed_at: Option<i64>,
    #[serde(default)]
    pub units: Vec<UnitApi>,
}

#[derive(Clone, Debug, Deserialize, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct UnitApi {
    pub id: String,
    pub chapter_id: String,
    pub name: String,
    pub sort_order: i64,
    pub question_count: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubjectApi {
    pub id: String,
    pub name: String,
    pub sort_order: i64,
    pub question_count: i64,
    pub last_accessed_at: Option<i64>,
    pub chapters: Vec<ChapterApi>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagApi {
    pub id: String,
    pub name: String,
    pub question_count: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaxonomyOrderItemApi {
    pub id: String,
    pub sort_order: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionTypeDefinitionApi {
    pub code: String,
    pub name: String,
    pub behavior: String,
    pub aliases: Vec<String>,
    pub default_options: Vec<String>,
    pub is_builtin: bool,
    pub is_enabled: bool,
    pub sort_order: i64,
    pub question_count: i64,
    pub paper_item_count: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveQuestionTypeRequestApi {
    pub code: Option<String>,
    pub name: String,
    pub behavior: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub default_options: Vec<String>,
    pub is_enabled: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryCapabilitiesApi {
    pub can_retry: bool,
    pub can_open_data_dir: bool,
    pub can_rescue_restore: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapDataApi {
    pub initialized: bool,
    pub data_root: String,
    pub subjects: Vec<SubjectApi>,
    pub tags: Vec<TagApi>,
    pub question_types: Vec<QuestionTypeDefinitionApi>,
    pub pending_draft_count: i64,
    pub database_healthy: bool,
    pub database_error: Option<String>,
    pub app_version: String,
    pub database_error_code: Option<String>,
    pub database_error_summary: Option<String>,
    pub startup_log_path: Option<String>,
    pub recovery_capabilities: RecoveryCapabilitiesApi,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettingsApi {
    pub default_export_directory: String,
    pub default_template_id: Option<String>,
    pub export_filename_pattern: String,
    pub optional_confirmations: bool,
    pub recent_unused_days: u32,
    pub recent_added_days: u32,
    pub recent_used_days: u32,
    pub recycle_retention_days: u32,
    pub recycle_policy: String,
    pub automatic_backup_enabled: bool,
    pub automatic_backup_interval_days: u32,
    pub automatic_backup_retention_count: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRecordApi {
    pub id: String,
    pub backup_kind: String,
    pub status: String,
    pub display_filename: String,
    pub format_version: u32,
    pub database_schema_version: u32,
    pub source_database_uuid: String,
    pub source_app_version: String,
    pub archive_sha256_hex: Option<String>,
    pub manifest_sha256_hex: Option<String>,
    pub archive_byte_size: Option<u64>,
    pub payload_file_count: u64,
    pub payload_byte_size: u64,
    pub created_at: i64,
    pub completed_at: Option<i64>,
    /// `None` means the user saved outside the managed backup directory, so
    /// the catalogue deliberately does not retain the external absolute path.
    pub file_available: Option<bool>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupInspectionApi {
    pub format_version: u32,
    pub created_at: i64,
    pub source_app_version: String,
    pub database_schema_version: u32,
    pub source_database_uuid: String,
    pub archive_sha256_hex: String,
    pub manifest_sha256_hex: String,
    pub archive_byte_size: u64,
    pub payload_byte_size: u64,
    pub payload_file_count: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupCreateResultApi {
    pub output_path: String,
    pub record: BackupRecordApi,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomaticBackupRunApi {
    pub outcome: String,
    pub message: String,
    pub record: Option<BackupRecordApi>,
    pub pruned_count: u32,
    pub last_backup_at: Option<i64>,
    pub next_due_at: Option<i64>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestoreDataSummaryApi {
    pub database_uuid: String,
    pub database_schema_version: i64,
    pub question_count: u64,
    pub paper_count: u64,
    pub template_count: u64,
    pub resource_count: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePlanApi {
    pub restore_token: String,
    pub expires_at: i64,
    pub source_display_filename: String,
    pub archive_inspection: BackupInspectionApi,
    pub current_summary: Option<RestoreDataSummaryApi>,
    pub incoming_summary: RestoreDataSummaryApi,
    pub current_database_healthy: bool,
    pub warnings: Vec<String>,
    pub automatic_pre_restore_backup_required: bool,
    pub requires_restart: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleRestoreRequestApi {
    pub restore_token: String,
    pub expected_archive_sha256_hex: String,
    pub confirmed_current_data_replacement: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreScheduledApi {
    pub operation_id: String,
    pub pre_restore_backup_filename: Option<String>,
    pub requires_restart: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestoreResultApi {
    pub operation_id: String,
    pub outcome: String,
    pub restored_database_uuid: Option<String>,
    pub pre_restore_backup_filename: Option<String>,
    pub summary: Option<RestoreDataSummaryApi>,
    pub duration_ms: i64,
    pub warnings: Vec<String>,
    pub error_message: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataMovePlanApi {
    pub move_token: String,
    pub expires_at: i64,
    pub source_data_root: String,
    pub target_data_root: String,
    pub estimated_file_count: u64,
    pub estimated_byte_size: u64,
    pub warnings: Vec<String>,
    pub requires_restart: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleDataMoveRequestApi {
    pub move_token: String,
    pub expected_source_data_root: String,
    pub expected_target_data_root: String,
    pub confirmed_keep_old_data: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataMoveScheduledApi {
    pub operation_id: String,
    pub source_data_root: String,
    pub target_data_root: String,
    pub copied_file_count: u64,
    pub copied_byte_size: u64,
    pub requires_restart: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DataMoveResultApi {
    pub operation_id: String,
    pub outcome: String,
    pub active_data_root: String,
    pub retained_data_root: String,
    pub copied_file_count: u64,
    pub copied_byte_size: u64,
    pub duration_ms: i64,
    pub warnings: Vec<String>,
    pub error_message: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedImagePayloadApi {
    pub resource_id: String,
    pub mime_type: String,
    pub data_base64: String,
    pub width_px: Option<i64>,
    pub height_px: Option<i64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoreManagedImageInputApi {
    pub data_base64: String,
    pub original_filename: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoreManagedImagesRequestApi {
    pub images: Vec<StoreManagedImageInputApi>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadWpsClipboardImagesRequestApi {
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WpsClipboardImagePayloadApi {
    pub path: String,
    pub mime_type: String,
    pub data_base64: String,
    pub width_px: u32,
    pub height_px: u32,
}
