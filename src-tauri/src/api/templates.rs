//! 受管 Word 模板目录服务与导入/预览/区域配置业务编排。
//!
//! 本模块统一承载受管模板目录的事务性 SQLite 读写、操作日志写入，以及模板导入、
//! 配置预览、排版预览、区域配置、文件可用性核验与托管副本清理等完整业务编排。

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sqlx::{FromRow, Sqlite, SqlitePool, Transaction};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use crate::{
    db::Database,
    docx::{
        AnchorKind, Diagnostic, DiagnosticSeverity, DocxLimits, PackageKind, TemplateAnchor,
        TemplateRegionConfiguration, TemplateRegionPlacement, TemplateStyleProfile,
        TemplateStyleSelection, configure_template_package, preview_template_configuration,
        preview_template_layout,
    },
    infra::{is_symlink_or_reparse_point, lower_hex, now_millis_i64 as now_millis},
};

use super::{
    models::{
        CommandError, CommandResult, ConfigureTemplateRegionsRequestApi, DocxDiagnosticApi,
        TemplateAnchorApi, TemplateByteSpanApi, TemplateConfigurationParagraphApi,
        TemplateConfigurationPreviewApi, TemplateImportResultApi, TemplateLayoutPreviewApi,
        TemplateLayoutSummaryApi, TemplateRegionPlacementApi, TemplateStyleSamplesApi,
        WordTemplateApi,
    },
    templates_core::{self, is_managed_template_file_name},
};

const TEMPLATE_NAME_MAX_CHARS: usize = 120;
const ORIGINAL_FILE_NAME_MAX_CHARS: usize = 255;

/// Metadata produced by the filesystem import core and committed only after
/// the managed copy has been durably created.
#[derive(Clone, Debug)]
pub(crate) struct NewTemplateRecord {
    pub name: String,
    /// Base name only. An external absolute path must never enter SQLite.
    pub original_file_name: String,
    /// A backend-generated, single-component name relative to templates/.
    pub file_rel_path: String,
    pub file_sha256: [u8; 32],
    pub file_byte_size: u64,
    /// Import accepts `ready`, `warning`, or the API-only
    /// `needs_configuration` value. The latter is persisted as `warning`.
    pub analysis_status: String,
    pub analysis_schema_version: u32,
    pub analysis: Value,
    pub parser_version: String,
}

#[derive(Clone, Debug)]
pub(crate) struct ConfiguredTemplateRecord {
    pub original_file_name: String,
    pub file_rel_path: String,
    pub file_sha256: [u8; 32],
    pub file_byte_size: u64,
    pub analysis_status: String,
    pub analysis_schema_version: u32,
    pub analysis: Value,
    pub parser_version: String,
}

/// A catalogue row paired with its private managed file name. Commands use
/// the private value to check file availability, then return only `template`.
#[derive(Clone, Debug)]
pub(crate) struct TemplateCatalogRecord {
    pub template: WordTemplateApi,
    pub managed_file_name: String,
    pub file_sha256: [u8; 32],
    pub analysis: Value,
}

#[derive(Debug, FromRow)]
struct TemplateRow {
    id: String,
    name: String,
    file_rel_path: String,
    file_sha256: Vec<u8>,
    file_byte_size: i64,
    analysis_status: String,
    analysis_schema_version: i64,
    analysis_json: String,
    parser_version: String,
    row_version: i64,
    created_at_ms: i64,
    updated_at_ms: i64,
    last_verified_at_ms: Option<i64>,
    is_default: i64,
}

#[derive(Debug, FromRow)]
struct DeleteRow {
    name: String,
    file_rel_path: String,
    row_version: i64,
    is_default: i64,
}

pub(crate) async fn list_templates(pool: &SqlitePool) -> CommandResult<Vec<TemplateCatalogRecord>> {
    let rows = sqlx::query_as::<_, TemplateRow>(
        "SELECT wt.id, wt.name, wt.file_rel_path, wt.file_sha256, wt.file_byte_size, \
                wt.analysis_status, wt.analysis_schema_version, wt.analysis_json, \
                wt.parser_version, wt.row_version, wt.created_at_ms, wt.updated_at_ms, \
                wt.last_verified_at_ms, \
                CASE WHEN settings.default_template_id = wt.id THEN 1 ELSE 0 END AS is_default \
         FROM word_templates wt CROSS JOIN app_settings settings \
         WHERE settings.singleton_id = 1 \
         ORDER BY is_default DESC, wt.updated_at_ms DESC, wt.id",
    )
    .fetch_all(pool)
    .await
    .map_err(CommandError::database)?;

    rows.into_iter().map(catalog_record_from_row).collect()
}

pub(crate) async fn get_template(
    pool: &SqlitePool,
    id: &str,
) -> CommandResult<Option<TemplateCatalogRecord>> {
    validate_id(id)?;
    let row = fetch_template_row(pool, id)
        .await
        .map_err(CommandError::database)?;
    row.map(catalog_record_from_row).transpose()
}

/// Commits a successfully analyzed managed file to SQLite. If this returns an
/// error, the command layer must remove the managed file created beforehand.
pub(crate) async fn commit_import_template(
    pool: &SqlitePool,
    record: NewTemplateRecord,
    app_version: &str,
) -> CommandResult<TemplateCatalogRecord> {
    validate_app_version(app_version)?;
    let (name, name_key) = validated_name(&record.name)?;
    validate_original_file_name(&record.original_file_name)?;
    if !is_managed_template_file_name(&record.file_rel_path) {
        return Err(CommandError::new(
            "TEMPLATE_FILE_REFERENCE_UNSAFE",
            "模板内部文件名无效，已取消写入数据库。",
        ));
    }
    if record.analysis_schema_version == 0 {
        return Err(CommandError::validation("模板分析结构版本必须大于零。"));
    }
    if record.parser_version.trim().is_empty() {
        return Err(CommandError::validation("模板解析器版本不能为空。"));
    }
    let file_byte_size = i64::try_from(record.file_byte_size)
        .map_err(|_| CommandError::validation("模板文件过大，无法安全写入本地数据库。"))?;

    let mut analysis = normalized_analysis(record.analysis, &record.original_file_name)?;
    let needs_configuration = analysis_needs_configuration(&analysis);
    set_analysis_flag(&mut analysis, "needsConfiguration", needs_configuration)?;
    let stored_status = stored_analysis_status(&record.analysis_status, needs_configuration)?;
    let analysis_json = serde_json::to_string(&analysis).map_err(|error| {
        CommandError::new(
            "TEMPLATE_ANALYSIS_INVALID",
            format!("模板分析结果无法保存：{error}"),
        )
    })?;
    let id = Uuid::now_v7().to_string();
    let now = now_millis();

    let mut transaction = pool.begin().await.map_err(CommandError::database)?;
    if template_name_exists(&mut transaction, &name_key, None).await? {
        return Err(name_conflict());
    }

    sqlx::query(
        "INSERT INTO word_templates (id, name, name_key, file_rel_path, file_sha256, \
         file_byte_size, analysis_status, analysis_schema_version, analysis_json, \
         parser_version, row_version, created_at_ms, updated_at_ms, last_verified_at_ms) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&name)
    .bind(&name_key)
    .bind(&record.file_rel_path)
    .bind(record.file_sha256.as_slice())
    .bind(file_byte_size)
    .bind(stored_status)
    .bind(i64::from(record.analysis_schema_version))
    .bind(&analysis_json)
    .bind(record.parser_version.trim())
    .bind(now)
    .bind(now)
    .bind(now)
    .execute(&mut *transaction)
    .await
    .map_err(map_template_write_error)?;

    write_log(
        &mut transaction,
        now,
        "template.import",
        Some(&id),
        "导入并登记 Word 模板",
        json!({
            "name": name,
            "originalFileName": record.original_file_name,
            "managedFileName": record.file_rel_path,
            "fileByteSize": record.file_byte_size,
            "analysisStatus": stored_status,
            "needsConfiguration": needs_configuration,
        }),
        app_version,
    )
    .await?;
    transaction.commit().await.map_err(CommandError::database)?;

    get_template(pool, &id)
        .await?
        .ok_or_else(|| CommandError::database("模板导入提交后未能重新读取记录。"))
}

pub(crate) async fn rename_template(
    pool: &SqlitePool,
    id: &str,
    requested_name: &str,
    base_row_version: i64,
    app_version: &str,
) -> CommandResult<TemplateCatalogRecord> {
    validate_id(id)?;
    validate_base_version(base_row_version)?;
    validate_app_version(app_version)?;
    let (name, name_key) = validated_name(requested_name)?;
    let now = now_millis();
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;

    let current = sqlx::query_as::<_, (String, i64)>(
        "SELECT name, row_version FROM word_templates WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(CommandError::database)?
    .ok_or_else(not_found)?;
    if current.1 != base_row_version {
        return Err(version_conflict());
    }
    if template_name_exists(&mut transaction, &name_key, Some(id)).await? {
        return Err(name_conflict());
    }

    let result = sqlx::query(
        "UPDATE word_templates SET name = ?, name_key = ?, row_version = row_version + 1, \
         updated_at_ms = ? WHERE id = ? AND row_version = ?",
    )
    .bind(&name)
    .bind(&name_key)
    .bind(now)
    .bind(id)
    .bind(base_row_version)
    .execute(&mut *transaction)
    .await
    .map_err(map_template_write_error)?;
    if result.rows_affected() != 1 {
        return Err(version_conflict());
    }

    write_log(
        &mut transaction,
        now,
        "template.rename",
        Some(id),
        "重命名 Word 模板",
        json!({
            "oldName": current.0,
            "newName": name,
            "baseRowVersion": base_row_version,
            "rowVersion": base_row_version.saturating_add(1),
        }),
        app_version,
    )
    .await?;
    transaction.commit().await.map_err(CommandError::database)?;

    get_template(pool, id)
        .await?
        .ok_or_else(|| CommandError::database("模板重命名后未能重新读取记录。"))
}

pub(crate) async fn commit_template_configuration(
    pool: &SqlitePool,
    id: &str,
    base_row_version: i64,
    record: ConfiguredTemplateRecord,
    app_version: &str,
) -> CommandResult<TemplateCatalogRecord> {
    validate_id(id)?;
    validate_base_version(base_row_version)?;
    validate_app_version(app_version)?;
    validate_original_file_name(&record.original_file_name)?;
    if !is_managed_template_file_name(&record.file_rel_path) {
        return Err(CommandError::new(
            "TEMPLATE_FILE_REFERENCE_UNSAFE",
            "新模板副本的内部文件名无效，已取消配置。",
        ));
    }
    if record.analysis_schema_version == 0 || record.parser_version.trim().is_empty() {
        return Err(CommandError::validation("模板配置分析版本无效。"));
    }
    let file_byte_size = i64::try_from(record.file_byte_size)
        .map_err(|_| CommandError::validation("配置后的模板文件过大。"))?;
    let mut analysis = normalized_analysis(record.analysis, &record.original_file_name)?;
    if analysis_needs_configuration(&analysis) {
        return Err(CommandError::new(
            "TEMPLATE_CONFIGURATION_INCOMPLETE",
            "配置后的模板仍然缺少题目替换区域。",
        ));
    }
    set_analysis_flag(&mut analysis, "needsConfiguration", false)?;
    let stored_status = stored_analysis_status(&record.analysis_status, false)?;
    let analysis_json = serde_json::to_string(&analysis).map_err(|error| {
        CommandError::new(
            "TEMPLATE_ANALYSIS_INVALID",
            format!("配置后的模板分析结果无法保存：{error}"),
        )
    })?;
    let now = now_millis();
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;
    let current = sqlx::query_as::<_, (String, i64)>(
        "SELECT name, row_version FROM word_templates WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(CommandError::database)?
    .ok_or_else(not_found)?;
    if current.1 != base_row_version {
        return Err(version_conflict());
    }

    let result = sqlx::query(
        "UPDATE word_templates SET file_rel_path = ?, file_sha256 = ?, file_byte_size = ?, \
         analysis_status = ?, analysis_schema_version = ?, analysis_json = ?, parser_version = ?, \
         row_version = row_version + 1, updated_at_ms = ?, last_verified_at_ms = ? \
         WHERE id = ? AND row_version = ?",
    )
    .bind(&record.file_rel_path)
    .bind(record.file_sha256.as_slice())
    .bind(file_byte_size)
    .bind(stored_status)
    .bind(i64::from(record.analysis_schema_version))
    .bind(analysis_json)
    .bind(record.parser_version.trim())
    .bind(now)
    .bind(now)
    .bind(id)
    .bind(base_row_version)
    .execute(&mut *transaction)
    .await
    .map_err(map_template_write_error)?;
    if result.rows_affected() != 1 {
        return Err(version_conflict());
    }
    write_log(
        &mut transaction,
        now,
        "template.configure_regions",
        Some(id),
        "配置 Word 模板替换区域",
        json!({
            "name": current.0,
            "managedFileName": record.file_rel_path,
            "baseRowVersion": base_row_version,
            "rowVersion": base_row_version.saturating_add(1),
        }),
        app_version,
    )
    .await?;
    transaction.commit().await.map_err(CommandError::database)?;
    get_template(pool, id)
        .await?
        .ok_or_else(|| CommandError::database("模板配置后未能重新读取记录。"))
}

/// 在事务内校验乐观锁版本并删除模板目录记录，提交成功后返回被删除的托管文件名。
/// 调用方只能在数据库删除提交成功后再删除对应磁盘文件，绝不可在提交前移走有效文件。
pub(crate) async fn commit_delete_template(
    pool: &SqlitePool,
    id: &str,
    base_row_version: i64,
    app_version: &str,
) -> CommandResult<String> {
    validate_id(id)?;
    validate_base_version(base_row_version)?;
    validate_app_version(app_version)?;
    let now = now_millis();
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;
    let current = sqlx::query_as::<_, DeleteRow>(
        "SELECT wt.name, wt.file_rel_path, wt.row_version, \
                CASE WHEN settings.default_template_id = wt.id THEN 1 ELSE 0 END AS is_default \
         FROM word_templates wt CROSS JOIN app_settings settings \
         WHERE settings.singleton_id = 1 AND wt.id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(CommandError::database)?
    .ok_or_else(not_found)?;
    if current.row_version != base_row_version {
        return Err(version_conflict());
    }
    if !is_managed_template_file_name(&current.file_rel_path) {
        return Err(CommandError::new(
            "TEMPLATE_FILE_REFERENCE_UNSAFE",
            "数据库中的模板文件引用不安全，已停止删除。",
        ));
    }

    let result = sqlx::query("DELETE FROM word_templates WHERE id = ? AND row_version = ?")
        .bind(id)
        .bind(base_row_version)
        .execute(&mut *transaction)
        .await
        .map_err(CommandError::database)?;
    if result.rows_affected() != 1 {
        return Err(version_conflict());
    }

    write_log(
        &mut transaction,
        now,
        "template.delete",
        Some(id),
        "删除 Word 模板目录记录",
        json!({
            "name": current.name,
            "managedFileName": current.file_rel_path,
            "baseRowVersion": base_row_version,
            "wasDefault": current.is_default == 1,
        }),
        app_version,
    )
    .await?;
    transaction.commit().await.map_err(CommandError::database)?;
    Ok(current.file_rel_path)
}

pub(crate) async fn set_default_template(
    pool: &SqlitePool,
    id: &str,
    base_row_version: i64,
    app_version: &str,
) -> CommandResult<TemplateCatalogRecord> {
    validate_id(id)?;
    validate_base_version(base_row_version)?;
    validate_app_version(app_version)?;
    let now = now_millis();
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;

    let current = sqlx::query_as::<_, (String, i64, String)>(
        "SELECT name, row_version, analysis_json FROM word_templates WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(CommandError::database)?
    .ok_or_else(not_found)?;
    if current.1 != base_row_version {
        return Err(version_conflict());
    }
    ensure_unique_questions_anchor_json(&current.2)?;
    let previous: Option<String> =
        sqlx::query_scalar("SELECT default_template_id FROM app_settings WHERE singleton_id = 1")
            .fetch_one(&mut *transaction)
            .await
            .map_err(CommandError::database)?;

    let result = sqlx::query(
        "UPDATE app_settings SET default_template_id = ?, updated_at_ms = ? \
         WHERE singleton_id = 1",
    )
    .bind(id)
    .bind(now)
    .execute(&mut *transaction)
    .await
    .map_err(CommandError::database)?;
    if result.rows_affected() != 1 {
        return Err(CommandError::database("应用设置记录不存在。"));
    }

    write_log(
        &mut transaction,
        now,
        "template.set_default",
        Some(id),
        "设置默认 Word 模板",
        json!({
            "name": current.0,
            "previousTemplateId": previous,
            "baseRowVersion": base_row_version,
        }),
        app_version,
    )
    .await?;
    transaction.commit().await.map_err(CommandError::database)?;

    get_template(pool, id)
        .await?
        .ok_or_else(|| CommandError::database("设置默认模板后未能重新读取记录。"))
}

/// Records a non-fatal filesystem cleanup problem after the database delete
/// has already committed. Callers may deliberately treat an error from this
/// function as best-effort because the primary delete transaction is final.
pub(crate) async fn record_template_cleanup_warning(
    pool: &SqlitePool,
    id: &str,
    error_message: &str,
    app_version: &str,
) -> CommandResult<()> {
    validate_id(id)?;
    validate_app_version(app_version)?;
    let message = error_message.trim();
    if message.is_empty() {
        return Err(CommandError::validation("模板清理错误信息不能为空。"));
    }
    let message = message.chars().take(4_000).collect::<String>();
    let details = json!({ "error": message }).to_string();
    sqlx::query(
        "INSERT INTO operation_logs (id, occurred_at_ms, level, action, entity_type, entity_id, \
         outcome, summary, details_json, error_code, app_version) \
         VALUES (?, ?, 'warning', 'template.delete.cleanup', 'word_template', ?, 'partial', \
         '模板目录记录已删除，但托管文件清理未完成', ?, 'TEMPLATE_FILE_CLEANUP_FAILED', ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(now_millis())
    .bind(id)
    .bind(details)
    .bind(app_version)
    .execute(pool)
    .await
    .map_err(CommandError::database)?;
    Ok(())
}

async fn fetch_template_row(
    pool: &SqlitePool,
    id: &str,
) -> Result<Option<TemplateRow>, sqlx::Error> {
    sqlx::query_as::<_, TemplateRow>(
        "SELECT wt.id, wt.name, wt.file_rel_path, wt.file_sha256, wt.file_byte_size, \
                wt.analysis_status, wt.analysis_schema_version, wt.analysis_json, \
                wt.parser_version, wt.row_version, wt.created_at_ms, wt.updated_at_ms, \
                wt.last_verified_at_ms, \
                CASE WHEN settings.default_template_id = wt.id THEN 1 ELSE 0 END AS is_default \
         FROM word_templates wt CROSS JOIN app_settings settings \
         WHERE settings.singleton_id = 1 AND wt.id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

fn catalog_record_from_row(row: TemplateRow) -> CommandResult<TemplateCatalogRecord> {
    if !is_managed_template_file_name(&row.file_rel_path) {
        return Err(CommandError::new(
            "TEMPLATE_FILE_REFERENCE_UNSAFE",
            format!("模板“{}”的内部文件引用不安全。", row.name),
        ));
    }
    let file_sha256: [u8; 32] = row
        .file_sha256
        .as_slice()
        .try_into()
        .map_err(|_| corrupted_analysis("模板文件哈希长度无效。"))?;
    let analysis: Value = serde_json::from_str(&row.analysis_json)
        .map_err(|error| corrupted_analysis(format!("分析 JSON 无法读取：{error}")))?;
    let anchors = analysis_array::<TemplateAnchorApi>(&analysis, "anchors")?;
    let mut diagnostics = analysis_array::<DocxDiagnosticApi>(&analysis, "diagnostics")?;
    let required_fields = [
        ("originalFileName", "original_file_name"),
        ("packageKind", "package_kind"),
        ("archiveBytes", "archive_bytes"),
        ("partCount", "part_count"),
        ("totalUncompressedBytes", "total_uncompressed_bytes"),
        ("anchors", "anchors"),
        ("diagnostics", "diagnostics"),
    ];
    let missing_fields = required_fields
        .into_iter()
        .filter(|(camel, snake)| analysis.get(*camel).is_none() && analysis.get(*snake).is_none())
        .map(|(camel, _)| camel)
        .collect::<Vec<_>>();
    if !missing_fields.is_empty() {
        diagnostics.push(DocxDiagnosticApi {
            severity: "warning".to_owned(),
            code: "TEMPLATE_ANALYSIS_FIELD_MISSING".to_owned(),
            part_name: None,
            message: format!(
                "旧模板分析记录缺少字段：{}；已使用安全默认值。",
                missing_fields.join(", ")
            ),
            suggested_action: Some("重新导入该模板以刷新分析信息。".to_owned()),
        });
    }
    let region_configured = !anchors.is_empty();
    // The API-only state is always derived from the authoritative anchor
    // collection. SQLite stores this case as `warning` because schema 0005
    // intentionally has no `needs_configuration` value.
    let needs_configuration = !region_configured;
    let analysis_status = if needs_configuration {
        "needs_configuration".to_owned()
    } else {
        row.analysis_status
    };
    let package_kind = analysis
        .get("packageKind")
        .or_else(|| analysis.get("package_kind"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let candidate_file_name = analysis
        .get("originalFileName")
        .or_else(|| analysis.get("original_file_name"))
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned);
    let file_name = match candidate_file_name {
        Some(name) if is_safe_original_file_name(&name) => name,
        Some(_) => {
            diagnostics.push(DocxDiagnosticApi {
                severity: "warning".to_owned(),
                code: "TEMPLATE_ORIGINAL_FILENAME_INVALID".to_owned(),
                part_name: None,
                message: "模板记录中的原文件名无效，已使用安全显示名称。".to_owned(),
                suggested_action: Some("重新导入该模板以刷新分析信息。".to_owned()),
            });
            fallback_display_file_name(&row.name, &row.file_rel_path)
        }
        None => fallback_display_file_name(&row.name, &row.file_rel_path),
    };
    let file_byte_size = u64::try_from(row.file_byte_size)
        .map_err(|_| corrupted_analysis("模板文件大小为负数。"))?;
    let analysis_schema_version = u32::try_from(row.analysis_schema_version)
        .map_err(|_| corrupted_analysis("模板分析结构版本超出支持范围。"))?;
    let builtin_key = analysis
        .get("builtinKey")
        .or_else(|| analysis.get("builtin_key"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let layout_summary = analysis
        .get("layoutSummary")
        .or_else(|| analysis.get("layout_summary"))
        .filter(|value| !value.is_null())
        .and_then(|value| serde_json::from_value::<TemplateLayoutSummaryApi>(value.clone()).ok());

    Ok(TemplateCatalogRecord {
        managed_file_name: row.file_rel_path,
        file_sha256,
        analysis,
        template: WordTemplateApi {
            id: row.id,
            name: row.name,
            file_name,
            file_sha256_hex: lower_hex(&file_sha256),
            file_byte_size,
            analysis_status,
            analysis_schema_version,
            parser_version: row.parser_version,
            row_version: row.row_version,
            created_at: row.created_at_ms,
            updated_at: row.updated_at_ms,
            last_verified_at: row.last_verified_at_ms,
            is_default: row.is_default == 1,
            // The command layer checks the private managed file name and may
            // flip this to false before serializing the API response.
            file_available: true,
            region_configured,
            package_kind,
            anchors,
            diagnostics,
            builtin_key,
            layout_summary,
        },
    })
}

fn normalized_analysis(mut analysis: Value, original_file_name: &str) -> CommandResult<Value> {
    let object = analysis.as_object_mut().ok_or_else(|| {
        CommandError::new(
            "TEMPLATE_ANALYSIS_INVALID",
            "模板分析结果必须是一个 JSON 对象。",
        )
    })?;
    object.insert(
        "originalFileName".to_owned(),
        Value::String(original_file_name.to_owned()),
    );
    object.entry("anchors").or_insert_with(|| json!([]));
    object.entry("diagnostics").or_insert_with(|| json!([]));
    if !object.get("anchors").is_some_and(Value::is_array)
        || !object.get("diagnostics").is_some_and(Value::is_array)
    {
        return Err(CommandError::new(
            "TEMPLATE_ANALYSIS_INVALID",
            "模板分析结果中的 anchors 和 diagnostics 必须是数组。",
        ));
    }
    Ok(analysis)
}

fn set_analysis_flag(analysis: &mut Value, key: &str, value: bool) -> CommandResult<()> {
    analysis
        .as_object_mut()
        .ok_or_else(|| corrupted_analysis("模板分析结果不是 JSON 对象。"))?
        .insert(key.to_owned(), Value::Bool(value));
    Ok(())
}

fn analysis_needs_configuration(analysis: &Value) -> bool {
    analysis
        .get("anchors")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty)
}

/// 校验模板分析 JSON 中包含且仅包含一个 `ZT_QUESTIONS` 题目替换区域锚点。
pub(super) fn ensure_unique_questions_anchor_json(analysis_json: &str) -> CommandResult<()> {
    let analysis: Value = serde_json::from_str(analysis_json)
        .map_err(|error| corrupted_analysis(format!("分析 JSON 无法读取：{error}")))?;
    if !has_unique_questions_anchor(&analysis)? {
        return Err(CommandError::new(
            "TEMPLATE_CONFIGURATION_REQUIRED",
            "请先为模板配置唯一的题目替换区域，再设为默认模板。",
        ));
    }
    Ok(())
}

fn has_unique_questions_anchor(analysis: &Value) -> CommandResult<bool> {
    Ok(analysis_array::<TemplateAnchorApi>(analysis, "anchors")?
        .into_iter()
        .filter(|anchor| anchor.name.trim().eq_ignore_ascii_case("ZT_QUESTIONS"))
        .count()
        == 1)
}

fn stored_analysis_status(status: &str, needs_configuration: bool) -> CommandResult<&'static str> {
    match status.trim() {
        "ready" if !needs_configuration => Ok("ready"),
        "ready" | "warning" | "needs_configuration" => Ok("warning"),
        _ => Err(CommandError::validation(
            "导入模板的分析状态只能是 ready、warning 或 needs_configuration。",
        )),
    }
}

fn analysis_array<T: DeserializeOwned>(analysis: &Value, key: &str) -> CommandResult<Vec<T>> {
    let value = analysis.get(key).cloned().unwrap_or_else(|| json!([]));
    serde_json::from_value(value)
        .map_err(|error| corrupted_analysis(format!("模板分析字段 {key} 无法读取：{error}")))
}

pub(super) fn validated_name(value: &str) -> CommandResult<(String, String)> {
    let normalized = value.trim().nfkc().collect::<String>();
    let normalized = normalized.trim().to_owned();
    if normalized.is_empty() {
        return Err(CommandError::validation("模板名称不能为空。"));
    }
    if normalized.chars().count() > TEMPLATE_NAME_MAX_CHARS {
        return Err(CommandError::validation(format!(
            "模板名称不能超过 {TEMPLATE_NAME_MAX_CHARS} 个字符。"
        )));
    }
    if normalized.chars().any(char::is_control) {
        return Err(CommandError::validation("模板名称不能包含控制字符。"));
    }
    let key = normalize_name_key(&normalized);
    Ok((normalized, key))
}

fn normalize_name_key(value: &str) -> String {
    value.trim().nfkc().flat_map(char::to_lowercase).collect()
}

fn validate_original_file_name(value: &str) -> CommandResult<()> {
    if !is_safe_original_file_name(value) {
        return Err(CommandError::validation(
            "模板原文件名无效；只能保存不含路径的文件名。",
        ));
    }
    Ok(())
}

fn is_safe_original_file_name(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty()
        && trimmed == value
        && trimmed.chars().count() <= ORIGINAL_FILE_NAME_MAX_CHARS
        && Path::new(trimmed)
            .file_name()
            .and_then(|name| name.to_str())
            == Some(trimmed)
        && !trimmed.contains('/')
        && !trimmed.contains('\\')
        && !trimmed.chars().any(char::is_control)
}

/// 校验 36 字符规范小写模板 UUID，拒绝无连字符、花括号或含大写字母的非规范表示。
fn validate_id(id: &str) -> CommandResult<()> {
    crate::infra::parse_strict_canonical_uuid(id)
        .map(|_| ())
        .ok_or_else(|| CommandError::validation("模板 ID 无效。"))
}

fn validate_base_version(version: i64) -> CommandResult<()> {
    if version < 1 {
        Err(CommandError::validation("模板行版本必须大于零。"))
    } else {
        Ok(())
    }
}

fn validate_app_version(version: &str) -> CommandResult<()> {
    if version.trim().is_empty() {
        Err(CommandError::validation("应用版本不能为空。"))
    } else {
        Ok(())
    }
}

pub(super) async fn template_name_exists(
    transaction: &mut Transaction<'_, Sqlite>,
    name_key: &str,
    excluding_id: Option<&str>,
) -> CommandResult<bool> {
    let exists: i64 = if let Some(id) = excluding_id {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM word_templates WHERE name_key = ? AND id <> ?)",
        )
        .bind(name_key)
        .bind(id)
        .fetch_one(&mut **transaction)
        .await
        .map_err(CommandError::database)?
    } else {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM word_templates WHERE name_key = ?)")
            .bind(name_key)
            .fetch_one(&mut **transaction)
            .await
            .map_err(CommandError::database)?
    };
    Ok(exists == 1)
}

pub(super) async fn write_log(
    transaction: &mut Transaction<'_, Sqlite>,
    now: i64,
    action: &str,
    entity_id: Option<&str>,
    summary: &str,
    details: Value,
    app_version: &str,
) -> CommandResult<()> {
    let details_json = serde_json::to_string(&details).map_err(CommandError::database)?;
    sqlx::query(
        "INSERT INTO operation_logs (id, occurred_at_ms, level, action, entity_type, entity_id, \
         outcome, summary, details_json, app_version) \
         VALUES (?, ?, 'info', ?, 'word_template', ?, 'success', ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(now)
    .bind(action)
    .bind(entity_id)
    .bind(summary)
    .bind(details_json)
    .bind(app_version)
    .execute(&mut **transaction)
    .await
    .map_err(CommandError::database)?;
    Ok(())
}

pub(super) fn map_template_write_error(error: sqlx::Error) -> CommandError {
    if let sqlx::Error::Database(database) = &error {
        let message = database.message();
        if message.contains("word_templates.name_key") {
            return name_conflict();
        }
        if message.contains("word_templates.file_rel_path") {
            return CommandError::new(
                "TEMPLATE_FILE_ALREADY_MANAGED",
                "该内部模板文件已登记，请重新导入。",
            );
        }
    }
    CommandError::database(error)
}

fn fallback_display_file_name(name: &str, managed_file_name: &str) -> String {
    let extension = Path::new(managed_file_name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("docx");
    format!("{name}.{extension}")
}

fn name_conflict() -> CommandError {
    CommandError::new(
        "TEMPLATE_NAME_CONFLICT",
        "已经存在同名模板。名称比较会忽略全角/半角差异和字母大小写。",
    )
}

fn not_found() -> CommandError {
    CommandError::new("TEMPLATE_NOT_FOUND", "找不到指定的模板。")
}

fn version_conflict() -> CommandError {
    CommandError::new(
        "TEMPLATE_VERSION_CONFLICT",
        "该模板已在其他窗口中更新，请刷新模板列表后重试。",
    )
}

fn corrupted_analysis(message: impl Into<String>) -> CommandError {
    CommandError::new("TEMPLATE_CATALOG_CORRUPTED", message)
}

fn template_source_limits() -> DocxLimits {
    DocxLimits {
        allow_mathtype_ole: true,
        ..DocxLimits::default()
    }
}

/// 校验模板导入源路径必须为 `.docx` 扩展名。
pub(crate) fn validated_import_source_path(source_path: &str) -> CommandResult<PathBuf> {
    let source = PathBuf::from(source_path.trim());
    let is_docx = source
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("docx"));
    if !is_docx {
        return Err(CommandError::validation(
            "当前版本只支持导入 .docx 格式的 Word 模板。",
        ));
    }
    Ok(source)
}

/// 解析并校验模板替换区域配置请求参数。
pub(crate) fn parse_region_configuration(
    request: &ConfigureTemplateRegionsRequestApi,
) -> CommandResult<TemplateRegionConfiguration> {
    let question_placement = template_region_placement(&request.questions)?;
    let style_selection = template_style_selection(request.style_samples.as_ref());
    let title_placement = request
        .title
        .as_ref()
        .map(template_region_placement)
        .transpose()?;
    Ok(TemplateRegionConfiguration {
        questions: question_placement,
        styles: style_selection,
        title: title_placement,
    })
}

/// 列出全部模板并逐项核验磁盘托管文件的可用性。
pub(crate) async fn list_verified_templates(
    database: &Database,
) -> CommandResult<Vec<WordTemplateApi>> {
    let records = list_templates(database.pool()).await?;
    verify_template_files(records, database.paths().templates_dir().to_path_buf()).await
}

/// 执行受管 Word 模板导入：解析并落盘托管副本 -> 提交目录事务（失败自动回滚清理副本）-> 核验文件可用性。
pub(crate) async fn import_template(
    database: &Database,
    source: PathBuf,
    name: Option<String>,
    app_version: &str,
) -> CommandResult<TemplateImportResultApi> {
    let templates_dir = database.paths().templates_dir().to_path_buf();
    let worker_templates_dir = templates_dir.clone();
    let (analyzed, layout_summary) = tokio::task::spawn_blocking(move || {
        let limits = template_source_limits();
        let analyzed =
            templates_core::import_managed_template(&source, &worker_templates_dir, &[], &limits)?;
        let layout_summary = analyzed.file.as_ref().and_then(|file| {
            let bytes = templates_core::read_verified_managed_template(
                &worker_templates_dir,
                &file.managed_file_name,
                file.file_byte_size,
                &file.file_sha256,
                &limits,
            )
            .ok()?;
            extract_layout_summary_from_package(&bytes, &limits)
        });
        Ok::<_, templates_core::ManagedTemplateError>((analyzed, layout_summary))
    })
    .await
    .map_err(|error| {
        CommandError::new(
            "TEMPLATE_IMPORT_TASK_FAILED",
            format!("模板导入任务未能正常完成：{error}"),
        )
    })?
    .map_err(managed_template_error)?;

    let diagnostics = analyzed
        .diagnostics
        .iter()
        .map(diagnostic_api)
        .collect::<Vec<_>>();
    if !analyzed.imported {
        return Ok(TemplateImportResultApi {
            imported: false,
            template: None,
            diagnostics,
        });
    }

    let anchors = analyzed
        .anchors
        .iter()
        .map(template_anchor_api)
        .collect::<CommandResult<Vec<_>>>()?;
    let package_kind = package_kind_name(analyzed.package_kind).to_owned();
    let analysis_status = if anchors.is_empty() {
        "needs_configuration"
    } else if analyzed
        .diagnostics
        .iter()
        .any(|item| item.severity == DiagnosticSeverity::Warning)
    {
        "warning"
    } else {
        "ready"
    };
    let mut analysis = json!({
        "originalFileName": analyzed.original_file_name,
        "packageKind": package_kind,
        "archiveBytes": analyzed.archive_bytes,
        "partCount": analyzed.part_count,
        "totalUncompressedBytes": analyzed.total_uncompressed_bytes,
        "anchors": anchors,
        "diagnostics": diagnostics,
    });
    if let Some(summary) = layout_summary
        && let Some(object) = analysis.as_object_mut()
    {
        object.insert(
            "layoutSummary".to_owned(),
            serde_json::to_value(summary).unwrap_or(Value::Null),
        );
    }
    let file = analyzed.file.ok_or_else(|| {
        CommandError::new(
            "TEMPLATE_IMPORT_INCOMPLETE",
            "模板分析已通过，但托管文件信息缺失。",
        )
    })?;
    let display_name = name.unwrap_or_else(|| default_template_name(&analyzed.original_file_name));
    let record = NewTemplateRecord {
        name: display_name,
        original_file_name: analyzed.original_file_name,
        file_rel_path: file.file_rel_path.clone(),
        file_sha256: file.file_sha256,
        file_byte_size: file.file_byte_size,
        analysis_status: analysis_status.to_owned(),
        analysis_schema_version: analyzed.analysis_schema_version,
        analysis,
        parser_version: analyzed.parser_version.to_owned(),
    };

    let committed = match commit_import_template(database.pool(), record, app_version).await {
        Ok(record) => record,
        Err(mut database_error) => {
            let cleanup_dir = templates_dir.clone();
            let managed_name = file.managed_file_name;
            let cleanup = tokio::task::spawn_blocking(move || {
                templates_core::delete_managed_template_file(&cleanup_dir, &managed_name)
            })
            .await;
            match cleanup {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    database_error
                        .message
                        .push_str(&format!(" 托管副本回滚也未完成：{}", error));
                }
                Err(error) => {
                    database_error
                        .message
                        .push_str(&format!(" 托管副本回滚任务未能正常完成：{}", error));
                }
            }
            return Err(database_error);
        }
    };
    let template = verify_template_file(committed, templates_dir).await?;

    Ok(TemplateImportResultApi {
        imported: true,
        template: Some(template),
        diagnostics,
    })
}

/// 生成受管模板的配置段落预览。
pub(crate) async fn get_template_configuration_preview(
    database: &Database,
    id: &str,
) -> CommandResult<TemplateConfigurationPreviewApi> {
    let record = get_template(database.pool(), id)
        .await?
        .ok_or_else(|| CommandError::new("TEMPLATE_NOT_FOUND", "找不到要配置的模板。"))?;
    let template_id = record.template.id.clone();
    let template_name = record.template.name.clone();
    let row_version = record.template.row_version;
    let templates_dir = database.paths().templates_dir().to_path_buf();
    let managed_file_name = record.managed_file_name;
    let expected_size = record.template.file_byte_size;
    let expected_hash = record.file_sha256;
    let preview = tokio::task::spawn_blocking(move || {
        let limits = template_source_limits();
        let bytes = templates_core::read_verified_managed_template(
            &templates_dir,
            &managed_file_name,
            expected_size,
            &expected_hash,
            &limits,
        )?;
        preview_template_configuration(&bytes, &limits)
            .map_err(templates_core::ManagedTemplateError::from)
    })
    .await
    .map_err(|error| {
        CommandError::new(
            "TEMPLATE_CONFIGURATION_PREVIEW_TASK_FAILED",
            format!("模板配置预览任务未能正常完成：{error}"),
        )
    })?
    .map_err(managed_template_error)?;
    let paragraphs = preview
        .paragraphs
        .into_iter()
        .map(|paragraph| {
            Ok(TemplateConfigurationParagraphApi {
                index: u32::try_from(paragraph.index).map_err(|_| {
                    CommandError::new(
                        "TEMPLATE_CONFIGURATION_PARAGRAPH_RANGE_INVALID",
                        "模板段落编号超出支持范围。",
                    )
                })?,
                text: paragraph.text,
            })
        })
        .collect::<CommandResult<Vec<_>>>()?;
    Ok(TemplateConfigurationPreviewApi {
        template_id,
        template_name,
        row_version,
        paragraphs,
        has_questions_anchor: preview.has_questions_anchor,
        has_title_anchor: preview.has_title_anchor,
    })
}

/// 生成已配置模板的试卷排版预览。
pub(crate) async fn get_template_layout_preview(
    database: &Database,
    id: &str,
) -> CommandResult<TemplateLayoutPreviewApi> {
    let record = get_template(database.pool(), id)
        .await?
        .ok_or_else(|| CommandError::new("TEMPLATE_NOT_FOUND", "找不到要预览的模板。"))?;
    if !record.template.region_configured {
        return Err(CommandError::new(
            "TEMPLATE_REGION_NOT_CONFIGURED",
            "这个模板还没有配置试题替换区域，暂时不能用于试卷排版预览。",
        ));
    }

    let style_profile = record
        .analysis
        .get("styleProfile")
        .or_else(|| record.analysis.get("style_profile"))
        .filter(|value| !value.is_null())
        .map(|value| serde_json::from_value::<TemplateStyleProfile>(value.clone()))
        .transpose()
        .map_err(|error| {
            CommandError::new(
                "TEMPLATE_STYLE_PROFILE_CORRUPTED",
                format!("模板样式原型无法读取：{error}"),
            )
        })?;
    if style_profile
        .as_ref()
        .is_some_and(|profile| profile.schema_version != 1)
    {
        return Err(CommandError::new(
            "TEMPLATE_STYLE_PROFILE_VERSION_UNSUPPORTED",
            "模板样式原型版本不受当前程序支持。",
        ));
    }
    let total_style_bytes = style_profile
        .as_ref()
        .map(|profile| {
            profile
                .roles
                .values()
                .map(|prototype| {
                    prototype.paragraph_properties.len() + prototype.run_properties.len()
                })
                .sum::<usize>()
        })
        .unwrap_or_default();
    if total_style_bytes > 512 * 1024 {
        return Err(CommandError::new(
            "TEMPLATE_STYLE_PROFILE_TOO_LARGE",
            "模板样式原型数据异常过大，已停止生成预览。",
        ));
    }

    let template_id = record.template.id.clone();
    let template_name = record.template.name.clone();
    let row_version = record.template.row_version;
    let templates_dir = database.paths().templates_dir().to_path_buf();
    let managed_file_name = record.managed_file_name;
    let expected_size = record.template.file_byte_size;
    let expected_hash = record.file_sha256;
    let preview = tokio::task::spawn_blocking(move || {
        let limits = template_source_limits();
        let bytes = templates_core::read_verified_managed_template(
            &templates_dir,
            &managed_file_name,
            expected_size,
            &expected_hash,
            &limits,
        )?;
        preview_template_layout(&bytes, &limits).map_err(templates_core::ManagedTemplateError::from)
    })
    .await
    .map_err(|error| {
        CommandError::new(
            "TEMPLATE_LAYOUT_PREVIEW_TASK_FAILED",
            format!("模板排版预览任务未能正常完成：{error}"),
        )
    })?
    .map_err(managed_template_error)?;

    Ok(TemplateLayoutPreviewApi {
        template_id,
        template_name,
        row_version,
        page: preview.page,
        blocks: preview.blocks,
        font_theme: preview.font_theme,
        page_number_format: preview.page_number_format,
        style_profile,
    })
}

/// 为受管模板写入题目/标题替换区域锚点与样式原型，落盘新副本、提交事务并清理旧副本。
pub(crate) async fn configure_template_regions(
    database: &Database,
    request: &ConfigureTemplateRegionsRequestApi,
    configuration: TemplateRegionConfiguration,
    app_version: &str,
) -> CommandResult<WordTemplateApi> {
    let current = get_template(database.pool(), &request.template_id)
        .await?
        .ok_or_else(|| CommandError::new("TEMPLATE_NOT_FOUND", "找不到要配置的模板。"))?;
    if current.template.row_version != request.base_row_version {
        return Err(CommandError::new(
            "TEMPLATE_VERSION_CONFLICT",
            "这个模板已在其他窗口中更新，请刷新页面后重试。",
        ));
    }
    let original_file_name = current.template.file_name.clone();
    let old_managed_file_name = current.managed_file_name.clone();
    let templates_dir = database.paths().templates_dir().to_path_buf();
    let worker_templates_dir = templates_dir.clone();
    let expected_size = current.template.file_byte_size;
    let expected_hash = current.file_sha256;
    let configured = tokio::task::spawn_blocking(move || {
        let limits = template_source_limits();
        let bytes = templates_core::read_verified_managed_template(
            &worker_templates_dir,
            &old_managed_file_name,
            expected_size,
            &expected_hash,
            &limits,
        )?;
        let package = configure_template_package(&bytes, &configuration, &limits)?;
        let style_profile = package.style_profile;
        let strict_limits = DocxLimits::default();
        let layout_summary = extract_layout_summary_from_package(&package.bytes, &strict_limits);
        let configured = templates_core::store_configured_managed_template(
            &package.bytes,
            &worker_templates_dir,
            &strict_limits,
        )?;
        Ok::<_, templates_core::ManagedTemplateError>((configured, style_profile, layout_summary))
    })
    .await
    .map_err(|error| {
        CommandError::new(
            "TEMPLATE_CONFIGURATION_TASK_FAILED",
            format!("模板配置任务未能正常完成：{error}"),
        )
    })?
    .map_err(managed_template_error)?;
    let (configured, style_profile, layout_summary) = configured;

    let anchors = configured
        .anchors
        .iter()
        .map(template_anchor_api)
        .collect::<CommandResult<Vec<_>>>()?;
    let diagnostics = configured
        .diagnostics
        .iter()
        .map(diagnostic_api)
        .collect::<Vec<_>>();
    let analysis_status = if configured
        .diagnostics
        .iter()
        .any(|item| item.severity == DiagnosticSeverity::Warning)
    {
        "warning"
    } else {
        "ready"
    };
    let existing_style_profile = current
        .analysis
        .get("styleProfile")
        .or_else(|| current.analysis.get("style_profile"))
        .filter(|value| !value.is_null())
        .and_then(|value| serde_json::from_value::<TemplateStyleProfile>(value.clone()).ok());
    let effective_style_profile = match style_profile {
        Some(mut next) => {
            if next.source_range.is_none()
                && let Some(previous) = existing_style_profile
            {
                // 非样题范围重采样（如 after_paragraph/document_end 仅更新了标题位置）时，
                // 保留原有模板中未被本次采样覆盖的样式角色原型。
                for (role, prototype) in previous.roles {
                    next.roles.entry(role).or_insert(prototype);
                }
            }
            Some(next)
        }
        None => existing_style_profile,
    };
    let mut analysis = json!({
        "originalFileName": original_file_name,
        "packageKind": package_kind_name(configured.package_kind),
        "archiveBytes": configured.archive_bytes,
        "partCount": configured.part_count,
        "totalUncompressedBytes": configured.total_uncompressed_bytes,
        "anchors": anchors,
        "diagnostics": diagnostics,
        "styleProfile": effective_style_profile,
    });
    if let Some(object) = analysis.as_object_mut() {
        if let Some(builtin_key) = current.template.builtin_key.as_ref() {
            object.insert("builtinKey".to_owned(), Value::String(builtin_key.clone()));
        }
        if let Some(summary) = layout_summary {
            object.insert(
                "layoutSummary".to_owned(),
                serde_json::to_value(summary).unwrap_or(Value::Null),
            );
        }
    }
    let new_managed_file_name = configured.file.managed_file_name.clone();
    let configured_record = ConfiguredTemplateRecord {
        original_file_name,
        file_rel_path: configured.file.file_rel_path,
        file_sha256: configured.file.file_sha256,
        file_byte_size: configured.file.file_byte_size,
        analysis_status: analysis_status.to_owned(),
        analysis_schema_version: configured.analysis_schema_version,
        analysis,
        parser_version: configured.parser_version.to_owned(),
    };
    let committed = match commit_template_configuration(
        database.pool(),
        &request.template_id,
        request.base_row_version,
        configured_record,
        app_version,
    )
    .await
    {
        Ok(record) => record,
        Err(mut database_error) => {
            let cleanup_dir = templates_dir.clone();
            let cleanup_name = new_managed_file_name.clone();
            match tokio::task::spawn_blocking(move || {
                templates_core::delete_managed_template_file(&cleanup_dir, &cleanup_name)
            })
            .await
            {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    eprintln!(
                        "警告：模板 {} 区域配置事务失败，回滚删除新托管文件 {new_managed_file_name} 失败：{error}",
                        request.template_id
                    );
                    database_error
                        .message
                        .push_str(&format!(" 新托管副本回滚也未完成：{error}"));
                }
                Err(error) => {
                    eprintln!(
                        "警告：模板 {} 区域配置事务失败，回滚删除新托管文件 {new_managed_file_name} 的后台任务异常：{error}",
                        request.template_id
                    );
                    database_error
                        .message
                        .push_str(&format!(" 新托管副本回滚任务未能正常完成：{error}"));
                }
            }
            return Err(database_error);
        }
    };

    let cleanup_dir = templates_dir.clone();
    let old_name = current.managed_file_name;
    let old_name_for_log = old_name.clone();
    match tokio::task::spawn_blocking(move || {
        templates_core::delete_managed_template_file(&cleanup_dir, &old_name)
    })
    .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => {
            eprintln!(
                "警告：模板 {} 区域配置已提交，但清理旧托管文件 {old_name_for_log} 失败：{error}",
                request.template_id
            );
        }
        Err(error) => {
            eprintln!(
                "警告：模板 {} 区域配置已提交，但清理旧托管文件 {old_name_for_log} 的后台任务异常：{error}",
                request.template_id
            );
        }
    }
    verify_template_file(committed, templates_dir).await
}

/// 重命名受管模板并重新核验托管文件可用性。
pub(crate) async fn rename_and_verify_template(
    database: &Database,
    id: &str,
    name: &str,
    base_row_version: i64,
    app_version: &str,
) -> CommandResult<WordTemplateApi> {
    let record = rename_template(database.pool(), id, name, base_row_version, app_version).await?;
    verify_template_file(record, database.paths().templates_dir().to_path_buf()).await
}

/// 删除受管模板记录，并在数据库提交成功后尽力清理对应磁盘托管文件与记录告警。
pub(crate) async fn delete_template_with_cleanup(
    database: &Database,
    id: &str,
    base_row_version: i64,
    app_version: &str,
) -> CommandResult<()> {
    // 先在数据库事务内校验行版本并提交删除，再清理磁盘托管文件，避免删库失败或并发时误移有效文件。
    let managed_file_name =
        commit_delete_template(database.pool(), id, base_row_version, app_version).await?;
    let templates_dir = database.paths().templates_dir().to_path_buf();
    let cleanup = tokio::task::spawn_blocking(move || {
        templates_core::delete_managed_template_file(&templates_dir, &managed_file_name)
    })
    .await;
    let cleanup_error = match cleanup {
        Ok(Ok(_)) => None,
        Ok(Err(error)) => Some(error.to_string()),
        Err(error) => Some(format!("清理任务未能正常完成：{error}")),
    };
    if let Some(error_message) = cleanup_error {
        eprintln!("警告：模板 {id} 目录记录已删除，但清理托管文件失败：{error_message}");
        if let Err(log_error) =
            record_template_cleanup_warning(database.pool(), id, &error_message, app_version).await
        {
            eprintln!(
                "警告：模板 {id} 托管文件清理告警写入操作日志失败：{}",
                log_error.message
            );
        }
    }
    Ok(())
}

async fn verify_template_files(
    records: Vec<TemplateCatalogRecord>,
    templates_dir: PathBuf,
) -> CommandResult<Vec<WordTemplateApi>> {
    tokio::task::spawn_blocking(move || {
        records
            .into_iter()
            .map(|record| verified_template(record, &templates_dir))
            .collect()
    })
    .await
    .map_err(|error| {
        CommandError::new(
            "TEMPLATE_VERIFY_TASK_FAILED",
            format!("模板文件校验任务未能正常完成：{error}"),
        )
    })
}

async fn verify_template_file(
    record: TemplateCatalogRecord,
    templates_dir: PathBuf,
) -> CommandResult<WordTemplateApi> {
    tokio::task::spawn_blocking(move || verified_template(record, &templates_dir))
        .await
        .map_err(|error| {
            CommandError::new(
                "TEMPLATE_VERIFY_TASK_FAILED",
                format!("模板文件校验任务未能正常完成：{error}"),
            )
        })
}

fn verified_template(mut record: TemplateCatalogRecord, templates_dir: &Path) -> WordTemplateApi {
    let candidate = templates_dir.join(&record.managed_file_name);
    record.template.file_available = fs::symlink_metadata(candidate).is_ok_and(|metadata| {
        metadata.is_file()
            && !is_symlink_or_reparse_point(&metadata)
            && metadata.len() == record.template.file_byte_size
    });
    record.template
}

pub(super) fn diagnostic_api(diagnostic: &Diagnostic) -> DocxDiagnosticApi {
    DocxDiagnosticApi {
        severity: diagnostic.severity.to_string(),
        code: diagnostic.code.to_owned(),
        part_name: diagnostic.part_name.clone(),
        message: diagnostic.message.clone(),
        suggested_action: diagnostic.suggested_action.clone(),
    }
}

pub(super) fn template_anchor_api(anchor: &TemplateAnchor) -> CommandResult<TemplateAnchorApi> {
    let paragraph_index = anchor
        .paragraph_index
        .map(u32::try_from)
        .transpose()
        .map_err(|_| {
            CommandError::new(
                "TEMPLATE_ANALYSIS_RANGE_INVALID",
                "模板锚点的段落编号超出支持范围。",
            )
        })?;
    Ok(TemplateAnchorApi {
        name: anchor.name.clone(),
        kind: match anchor.kind {
            AnchorKind::ContentControl => "content_control",
            AnchorKind::ParagraphMarker => "paragraph_marker",
        }
        .to_owned(),
        part_name: anchor.part_name.clone(),
        replacement_span: TemplateByteSpanApi {
            start: anchor.replacement_span.start as u64,
            end: anchor.replacement_span.end as u64,
        },
        container_span: TemplateByteSpanApi {
            start: anchor.container_span.start as u64,
            end: anchor.container_span.end as u64,
        },
        paragraph_index,
    })
}

fn template_region_placement(
    placement: &TemplateRegionPlacementApi,
) -> CommandResult<TemplateRegionPlacement> {
    let paragraph_index = || {
        placement
            .paragraph_index
            .map(|index| index as usize)
            .ok_or_else(|| CommandError::validation("请选择一个模板段落。"))
    };
    match placement.mode.as_str() {
        "replace_paragraph" => Ok(TemplateRegionPlacement::ReplaceParagraph(paragraph_index()?)),
        "replace_range" => Ok(TemplateRegionPlacement::ReplaceRange {
            start_paragraph: paragraph_index()?,
            end_paragraph: placement
                .end_paragraph_index
                .map(|index| index as usize)
                .ok_or_else(|| CommandError::validation("请选择试题区域的结束段落。"))?,
        }),
        "after_paragraph" => Ok(TemplateRegionPlacement::AfterParagraph(paragraph_index()?)),
        "document_end" => Ok(TemplateRegionPlacement::DocumentEnd),
        _ => Err(CommandError::validation("模板替换区域的放置方式无效。")),
    }
}

fn template_style_selection(samples: Option<&TemplateStyleSamplesApi>) -> TemplateStyleSelection {
    let Some(samples) = samples else {
        return TemplateStyleSelection::default();
    };
    TemplateStyleSelection {
        section_heading: samples
            .section_heading_paragraph_index
            .map(|index| index as usize),
        question: samples.question_paragraph_index.map(|index| index as usize),
        option: samples.option_paragraph_index.map(|index| index as usize),
        answer: samples.answer_paragraph_index.map(|index| index as usize),
        explanation: samples
            .explanation_paragraph_index
            .map(|index| index as usize),
    }
}

pub(super) fn package_kind_name(kind: PackageKind) -> &'static str {
    match kind {
        PackageKind::Document => "document",
        PackageKind::Template => "template",
        PackageKind::Unknown => "unknown",
    }
}

/// 根据模板排版预览提取精简版式摘要（纸张规格、方向、栏数与是否带装订密封线）。
pub(super) fn layout_summary_from_preview(
    preview: &crate::docx::TemplateLayoutPreview,
) -> TemplateLayoutSummaryApi {
    let width = preview.page.width_twips;
    let height = preview.page.height_twips;
    let short_edge = width.min(height);
    let long_edge = width.max(height);
    let matches_size = |expected_short: u32, expected_long: u32, tolerance: u32| {
        short_edge.abs_diff(expected_short) <= tolerance
            && long_edge.abs_diff(expected_long) <= tolerance
    };
    let paper_label = if matches_size(11_906, 16_838, 180) {
        "A4".to_owned()
    } else if matches_size(14_570, 20_636, 300) {
        "B4(8K)".to_owned()
    } else if matches_size(14_740, 20_976, 400) || matches_size(15_307, 21_543, 400) {
        "8K".to_owned()
    } else if matches_size(16_838, 23_811, 180) {
        "A3".to_owned()
    } else if matches_size(9_979, 14_175, 220) {
        "B5".to_owned()
    } else if matches_size(10_433, 14_740, 260) {
        "16K".to_owned()
    } else {
        let width_mm = ((f64::from(width) / 1440.0) * 25.4).round() as u32;
        let height_mm = ((f64::from(height) / 1440.0) * 25.4).round() as u32;
        format!("{width_mm}×{height_mm}mm")
    };
    let orientation = if width > height {
        "landscape"
    } else {
        "portrait"
    }
    .to_owned();
    let column_count = preview.page.column_count.max(1);
    let has_side_seal = preview.blocks.iter().any(|block| block.kind == "sideSeal");
    TemplateLayoutSummaryApi {
        paper_label,
        orientation,
        column_count,
        has_side_seal,
    }
}

/// 尽力从模板 DOCX 字节提取版式摘要，若文档尚未就绪则静默返回 `None`。
pub(super) fn extract_layout_summary_from_package(
    bytes: &[u8],
    limits: &DocxLimits,
) -> Option<TemplateLayoutSummaryApi> {
    let preview = preview_template_layout(bytes, limits).ok()?;
    Some(layout_summary_from_preview(&preview))
}

fn default_template_name(original_file_name: &str) -> String {
    Path::new(original_file_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.trim().is_empty())
        .unwrap_or("未命名模板")
        .to_owned()
}

pub(super) fn managed_template_error(error: templates_core::ManagedTemplateError) -> CommandError {
    CommandError::new(error.code(), format!("模板文件处理失败：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_names_are_trimmed_nfkc_normalized_and_case_folded_for_uniqueness() {
        let (name, key) = validated_name("  Ａ４ 模板  ").unwrap();
        assert_eq!(name, "A4 模板");
        assert_eq!(key, "a4 模板");
    }

    #[test]
    fn anchorless_analysis_is_stored_as_warning_and_exposed_as_configuration_needed() {
        let mut analysis = normalized_analysis(
            json!({ "anchors": [], "diagnostics": [], "packageKind": "document" }),
            "试卷.docx",
        )
        .unwrap();
        assert!(analysis_needs_configuration(&analysis));
        set_analysis_flag(&mut analysis, "needsConfiguration", true).unwrap();
        assert_eq!(stored_analysis_status("ready", true).unwrap(), "warning");
        assert_eq!(analysis["needsConfiguration"], true);
    }

    #[test]
    fn original_file_name_never_accepts_a_path() {
        assert!(validate_original_file_name("试卷.docx").is_ok());
        assert!(validate_original_file_name("../试卷.docx").is_err());
        assert!(validate_original_file_name(r"C:\\Users\\teacher\\试卷.docx").is_err());
    }

    #[test]
    fn camel_case_anchor_json_preserves_replacement_and_container_spans() {
        let analysis = json!({
            "anchors": [{
                "name": "ZT_QUESTIONS",
                "kind": "paragraph_marker",
                "partName": "word/document.xml",
                "replacementSpan": { "start": 12, "end": 34 },
                "containerSpan": { "start": 10, "end": 40 },
                "paragraphIndex": 2
            }]
        });

        let anchors = analysis_array::<TemplateAnchorApi>(&analysis, "anchors").unwrap();
        assert_eq!(anchors.len(), 1);
        assert_eq!(anchors[0].replacement_span.start, 12);
        assert_eq!(anchors[0].replacement_span.end, 34);
        assert_eq!(anchors[0].container_span.start, 10);
        assert_eq!(anchors[0].container_span.end, 40);
        assert_eq!(anchors[0].paragraph_index, Some(2));
    }

    #[test]
    fn default_template_requires_exactly_one_questions_anchor() {
        let anchor = |name: &str| {
            json!({
                "name": name,
                "kind": "paragraph_marker",
                "partName": "word/document.xml",
                "replacementSpan": { "start": 12, "end": 34 },
                "containerSpan": { "start": 10, "end": 40 },
                "paragraphIndex": 2
            })
        };
        assert!(!has_unique_questions_anchor(&json!({ "anchors": [] })).unwrap());
        assert!(!has_unique_questions_anchor(&json!({ "anchors": [anchor("ZT_TITLE")] })).unwrap());
        assert!(
            has_unique_questions_anchor(&json!({ "anchors": [anchor("ZT_QUESTIONS")] })).unwrap()
        );
        assert!(
            !has_unique_questions_anchor(&json!({
                "anchors": [anchor("ZT_QUESTIONS"), anchor("zt_questions")]
            }))
            .unwrap()
        );
    }

    #[tokio::test]
    async fn commit_delete_template_preserves_file_on_version_conflict_and_deletes_db_before_disk()
    {
        use crate::db::remove_test_root;

        let root = std::env::temp_dir().join(format!(
            "zhitiku-template-delete-order-{}",
            Uuid::now_v7().simple()
        ));
        let database = crate::api::open_database(&root, "test").await.unwrap();
        let templates_dir = database.paths().templates_dir().to_path_buf();
        let managed_file_name = format!("{}.docx", Uuid::now_v7());
        let file_path = templates_dir.join(&managed_file_name);
        let file_bytes = b"managed-template-payload";
        fs::write(&file_path, file_bytes).unwrap();

        let imported = commit_import_template(
            database.pool(),
            NewTemplateRecord {
                name: "删除顺序验证模板".to_owned(),
                original_file_name: "删除顺序验证模板.docx".to_owned(),
                file_rel_path: managed_file_name.clone(),
                file_sha256: [0x11; 32],
                file_byte_size: file_bytes.len() as u64,
                analysis_status: "ready".to_owned(),
                analysis_schema_version: 1,
                analysis: json!({
                    "originalFileName": "删除顺序验证模板.docx",
                    "packageKind": "document",
                    "archiveBytes": file_bytes.len(),
                    "partCount": 1,
                    "totalUncompressedBytes": file_bytes.len(),
                    "anchors": [{
                        "name": "ZT_QUESTIONS",
                        "kind": "paragraph_marker",
                        "partName": "word/document.xml",
                        "replacementSpan": { "start": 0, "end": 16 },
                        "containerSpan": { "start": 0, "end": 16 },
                        "paragraphIndex": 0
                    }],
                    "diagnostics": []
                }),
                parser_version: "w1-opc-2".to_owned(),
            },
            "test",
        )
        .await
        .unwrap();

        // 版本冲突时不得删除数据库记录，更不得触动磁盘上的有效托管文件
        let conflict = commit_delete_template(
            database.pool(),
            &imported.template.id,
            imported.template.row_version + 1,
            "test",
        )
        .await
        .expect_err("stale row_version must be rejected");
        assert_eq!(conflict.code, "TEMPLATE_VERSION_CONFLICT");
        assert!(
            get_template(database.pool(), &imported.template.id)
                .await
                .unwrap()
                .is_some(),
            "template row must remain after version conflict"
        );
        assert_eq!(
            fs::read(&file_path).unwrap(),
            file_bytes,
            "managed template file must stay intact after version conflict"
        );

        // 正常删除先提交数据库删除并返回托管文件名，此时磁盘文件仍完整保留直至后续显式清理
        let deleted_file_name = commit_delete_template(
            database.pool(),
            &imported.template.id,
            imported.template.row_version,
            "test",
        )
        .await
        .unwrap();
        assert_eq!(deleted_file_name, managed_file_name);
        assert!(
            get_template(database.pool(), &imported.template.id)
                .await
                .unwrap()
                .is_none(),
            "template row must be deleted once commit_delete_template succeeds"
        );
        assert!(
            file_path.is_file(),
            "disk file must only be deleted after DB commit succeeds"
        );

        assert!(
            templates_core::delete_managed_template_file(&templates_dir, &deleted_file_name)
                .unwrap()
        );
        assert!(!file_path.exists());

        database.close().await;
        drop(database);
        remove_test_root(&root).await;
    }

    #[test]
    fn validate_id_requires_canonical_lowercase_uuid() {
        assert!(validate_id("018f4c1a-1234-7abc-8def-0123456789ab").is_ok());
        for invalid in [
            "018F4C1A-1234-7ABC-8DEF-0123456789AB",
            "018f4c1a12347abc8def0123456789ab",
            "{018f4c1a-1234-7abc-8def-0123456789ab}",
            "invalid",
        ] {
            let err = validate_id(invalid).expect_err("non-canonical template id must be rejected");
            assert_eq!(err.code, "VALIDATION_ERROR", "invalid={invalid}");
        }
    }

    fn sample_template_record(
        managed_file_name: &str,
        file_byte_size: u64,
    ) -> TemplateCatalogRecord {
        TemplateCatalogRecord {
            template: WordTemplateApi {
                id: Uuid::now_v7().to_string(),
                name: "测试模板".to_owned(),
                file_name: "测试模板.docx".to_owned(),
                file_sha256_hex: "00".repeat(32),
                file_byte_size,
                analysis_status: "ready".to_owned(),
                analysis_schema_version: 1,
                parser_version: "test".to_owned(),
                row_version: 1,
                created_at: 1,
                updated_at: 1,
                last_verified_at: None,
                is_default: false,
                file_available: false,
                region_configured: false,
                package_kind: "document".to_owned(),
                anchors: Vec::new(),
                diagnostics: Vec::new(),
                builtin_key: None,
                layout_summary: None,
            },
            managed_file_name: managed_file_name.to_owned(),
            file_sha256: [0u8; 32],
            analysis: json!({}),
        }
    }

    #[test]
    fn verified_template_accepts_regular_file_and_rejects_reparse_point_or_size_mismatch() {
        let scratch = tempfile::tempdir().unwrap();
        let templates_dir = scratch.path().join("templates");
        fs::create_dir(&templates_dir).unwrap();

        let payload = b"template-bytes";
        let real_name = format!("{}.docx", Uuid::now_v7());
        fs::write(templates_dir.join(&real_name), payload).unwrap();

        let ok = verified_template(
            sample_template_record(&real_name, payload.len() as u64),
            &templates_dir,
        );
        assert!(ok.file_available);

        let wrong_size = verified_template(
            sample_template_record(&real_name, payload.len() as u64 + 1),
            &templates_dir,
        );
        assert!(!wrong_size.file_available);

        // 托管文件名位置若被替换为目录联接点/符号链接，必须判定为不可用
        let target_dir = scratch.path().join("outside-dir");
        fs::create_dir(&target_dir).unwrap();
        let linked_name = format!("{}.docx", Uuid::now_v7());
        let linked_path = templates_dir.join(&linked_name);
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&linked_path)
                .arg(&target_dir)
                .status()
                .expect("failed to invoke mklink /J");
            assert!(status.success(), "mklink /J must succeed on NTFS");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(templates_dir.join(&real_name), &linked_path)
                .expect("symlink creation must succeed");
        }

        let linked = verified_template(
            sample_template_record(&linked_name, payload.len() as u64),
            &templates_dir,
        );
        assert!(!linked.file_available);

        #[cfg(windows)]
        let _ = fs::remove_dir(&linked_path);
        #[cfg(not(windows))]
        let _ = fs::remove_file(&linked_path);
    }

    #[tokio::test]
    async fn configure_template_regions_with_after_paragraph_and_document_end_preserves_style_profile_and_side_seal()
     {
        use crate::db::remove_test_root;

        let root = std::env::temp_dir().join(format!(
            "zhitiku-template-preserve-style-{}",
            Uuid::now_v7().simple()
        ));
        let database = crate::api::open_database(&root, "0.1.111-test")
            .await
            .unwrap();
        crate::api::builtin_templates::ensure_builtin_templates_seeded(&database, "0.1.111-test")
            .await
            .unwrap();

        let listed = list_templates(database.pool()).await.unwrap();
        let exam = listed
            .into_iter()
            .find(|item| item.template.builtin_key.as_deref() == Some("standard_exam"))
            .expect("内置标准考试试卷模板应存在");
        let original_profile: TemplateStyleProfile =
            serde_json::from_value(exam.analysis["styleProfile"].clone()).unwrap();
        assert_eq!(original_profile.roles.len(), 6);
        for role in [
            "title",
            "sectionHeading",
            "question",
            "option",
            "answer",
            "explanation",
        ] {
            assert!(original_profile.roles.contains_key(role), "缺少角色 {role}");
        }

        // 先检查配置预览过滤掉了密封线空白锚点段
        let preview = get_template_configuration_preview(&database, &exam.template.id)
            .await
            .unwrap();
        assert!(preview.paragraphs.iter().all(|p| p.index != 0));
        let last_static_index = preview.paragraphs.last().unwrap().index;

        // 1. 使用 after_paragraph 重新配置题目位置，必须完整保留原有 6 角色 styleProfile 与装订密封线
        let after_req = ConfigureTemplateRegionsRequestApi {
            template_id: exam.template.id.clone(),
            base_row_version: exam.template.row_version,
            questions: TemplateRegionPlacementApi {
                mode: "after_paragraph".to_owned(),
                paragraph_index: Some(last_static_index),
                end_paragraph_index: None,
            },
            title: None,
            style_samples: None,
        };
        let after_cfg = parse_region_configuration(&after_req).unwrap();
        let after_updated =
            configure_template_regions(&database, &after_req, after_cfg, "0.1.111-test")
                .await
                .unwrap();

        let after_record = get_template(database.pool(), &exam.template.id)
            .await
            .unwrap()
            .unwrap();
        let after_profile: TemplateStyleProfile =
            serde_json::from_value(after_record.analysis["styleProfile"].clone())
                .expect("after_paragraph 配置后不得将 styleProfile 覆盖为 null");
        assert_eq!(after_profile, original_profile);
        let after_layout = get_template_layout_preview(&database, &exam.template.id)
            .await
            .unwrap();
        assert!(
            after_layout.blocks.iter().any(|b| b.kind == "sideSeal"),
            "after_paragraph 配置后必须保留装订密封线"
        );
        assert_eq!(after_layout.style_profile.as_ref(), Some(&original_profile));

        // 2. 使用 document_end 重新配置题目位置，同样必须完整保留原有 6 角色 styleProfile 与装订密封线
        let end_req = ConfigureTemplateRegionsRequestApi {
            template_id: exam.template.id.clone(),
            base_row_version: after_updated.row_version,
            questions: TemplateRegionPlacementApi {
                mode: "document_end".to_owned(),
                paragraph_index: None,
                end_paragraph_index: None,
            },
            title: None,
            style_samples: None,
        };
        let end_cfg = parse_region_configuration(&end_req).unwrap();
        configure_template_regions(&database, &end_req, end_cfg, "0.1.111-test")
            .await
            .unwrap();

        let end_record = get_template(database.pool(), &exam.template.id)
            .await
            .unwrap()
            .unwrap();
        let end_profile: TemplateStyleProfile =
            serde_json::from_value(end_record.analysis["styleProfile"].clone())
                .expect("document_end 配置后不得将 styleProfile 覆盖为 null");
        assert_eq!(end_profile, original_profile);
        let end_layout = get_template_layout_preview(&database, &exam.template.id)
            .await
            .unwrap();
        assert!(
            end_layout.blocks.iter().any(|b| b.kind == "sideSeal"),
            "document_end 配置后必须保留装订密封线"
        );
        assert_eq!(end_layout.style_profile.as_ref(), Some(&original_profile));

        database.close().await;
        drop(database);
        remove_test_root(&root).await;
    }
}
