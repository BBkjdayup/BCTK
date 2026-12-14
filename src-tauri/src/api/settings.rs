use sqlx::{FromRow, SqlitePool};

use crate::infra::now_millis_i64 as now_millis;

use super::{
    models::{AppSettingsApi, CommandError, CommandResult},
    questions::canonical_uuid,
    templates::ensure_unique_questions_anchor_json,
};

const MIN_RETENTION_DAYS: u32 = 1;
const MAX_RETENTION_DAYS: u32 = 3_650;

#[derive(Debug, FromRow)]
struct SettingsRow {
    default_export_directory: Option<String>,
    default_template_id: Option<String>,
    export_filename_pattern: String,
    optional_confirmations_json: String,
    recent_unused_days: Option<i64>,
    recent_added_days: Option<i64>,
    recent_used_days: Option<i64>,
    recycle_retention_days: i64,
    recycle_policy: String,
    automatic_backup_enabled: i64,
    automatic_backup_interval_days: i64,
    automatic_backup_retention_count: i64,
}

pub async fn get_settings(pool: &SqlitePool) -> CommandResult<AppSettingsApi> {
    let row = sqlx::query_as::<_, SettingsRow>(
        "SELECT default_export_directory, default_template_id, export_filename_pattern, \
         optional_confirmations_json, recent_unused_days, recent_added_days, recent_used_days, \
         recycle_retention_days, recycle_policy, automatic_backup_enabled, \
         automatic_backup_interval_days, automatic_backup_retention_count \
         FROM app_settings WHERE singleton_id = 1",
    )
    .fetch_one(pool)
    .await
    .map_err(CommandError::database)?;
    let optional_confirmations =
        serde_json::from_str::<serde_json::Value>(&row.optional_confirmations_json)
            .ok()
            .and_then(|value| value.get("enabled").and_then(serde_json::Value::as_bool))
            .unwrap_or(true);
    Ok(AppSettingsApi {
        default_export_directory: row.default_export_directory.unwrap_or_default(),
        default_template_id: row.default_template_id,
        export_filename_pattern: row.export_filename_pattern,
        optional_confirmations,
        recent_unused_days: row
            .recent_unused_days
            .unwrap_or(90)
            .try_into()
            .unwrap_or(90),
        recent_added_days: row.recent_added_days.unwrap_or(30).try_into().unwrap_or(30),
        recent_used_days: row.recent_used_days.unwrap_or(30).try_into().unwrap_or(30),
        recycle_retention_days: row.recycle_retention_days.try_into().unwrap_or(30),
        recycle_policy: row.recycle_policy,
        automatic_backup_enabled: row.automatic_backup_enabled != 0,
        automatic_backup_interval_days: row.automatic_backup_interval_days.try_into().unwrap_or(7),
        automatic_backup_retention_count: row
            .automatic_backup_retention_count
            .try_into()
            .unwrap_or(5),
    })
}

pub async fn save_settings(
    pool: &SqlitePool,
    settings: &AppSettingsApi,
) -> CommandResult<AppSettingsApi> {
    if settings.export_filename_pattern.trim().is_empty() {
        return Err(CommandError::validation("导出文件命名规则不能为空。"));
    }
    if !(MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&settings.recent_unused_days) {
        return Err(CommandError::validation(format!(
            "最近未使用天数必须在 {MIN_RETENTION_DAYS} 到 {MAX_RETENTION_DAYS} 天之间。"
        )));
    }
    if !(MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&settings.recent_added_days) {
        return Err(CommandError::validation(format!(
            "最近新增天数必须在 {MIN_RETENTION_DAYS} 到 {MAX_RETENTION_DAYS} 天之间。"
        )));
    }
    if !(MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&settings.recent_used_days) {
        return Err(CommandError::validation(format!(
            "最近使用天数必须在 {MIN_RETENTION_DAYS} 到 {MAX_RETENTION_DAYS} 天之间。"
        )));
    }
    if !(MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&settings.recycle_retention_days) {
        return Err(CommandError::validation(format!(
            "回收站参考保留天数必须在 {MIN_RETENTION_DAYS} 到 {MAX_RETENTION_DAYS} 天之间。"
        )));
    }
    if !matches!(
        settings.recycle_policy.as_str(),
        "manual_only" | "remind_only"
    ) {
        return Err(CommandError::validation("回收站清理策略无效。"));
    }
    if !(1..=365).contains(&settings.automatic_backup_interval_days) {
        return Err(CommandError::validation(
            "自动备份间隔必须在 1 到 365 天之间。",
        ));
    }
    if !(1..=50).contains(&settings.automatic_backup_retention_count) {
        return Err(CommandError::validation(
            "自动备份保留份数必须在 1 到 50 份之间。",
        ));
    }
    let default_template_id = settings
        .default_template_id
        .as_deref()
        .map(|id| canonical_uuid(id, "默认模板 ID"))
        .transpose()?;

    let now = now_millis();
    let confirmations =
        serde_json::json!({ "enabled": settings.optional_confirmations }).to_string();
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;
    // 在事务内校验默认模板存在且具备唯一 ZT_QUESTIONS 题目替换区域，避免绕过模板约束或撞外键错误。
    if let Some(template_id) = default_template_id.as_deref() {
        let analysis_json = sqlx::query_scalar::<_, String>(
            "SELECT analysis_json FROM word_templates WHERE id = ?",
        )
        .bind(template_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(CommandError::database)?
        .ok_or_else(|| CommandError::new("TEMPLATE_NOT_FOUND", "找不到指定的默认模板。"))?;
        ensure_unique_questions_anchor_json(&analysis_json)?;
    }
    sqlx::query(
        "UPDATE app_settings SET default_export_directory = ?, default_template_id = ?, \
         export_filename_pattern = ?, optional_confirmations_json = ?, recent_unused_days = ?, \
         recent_added_days = ?, recent_used_days = ?, recycle_retention_days = ?, \
         recycle_policy = ?, automatic_backup_enabled = ?, \
         automatic_backup_interval_days = ?, automatic_backup_retention_count = ?, \
         updated_at_ms = ? WHERE singleton_id = 1",
    )
    .bind(settings.default_export_directory.trim())
    .bind(default_template_id.as_deref())
    .bind(settings.export_filename_pattern.trim())
    .bind(confirmations)
    .bind(i64::from(settings.recent_unused_days))
    .bind(i64::from(settings.recent_added_days))
    .bind(i64::from(settings.recent_used_days))
    .bind(i64::from(settings.recycle_retention_days))
    .bind(&settings.recycle_policy)
    .bind(i64::from(settings.automatic_backup_enabled))
    .bind(i64::from(settings.automatic_backup_interval_days))
    .bind(i64::from(settings.automatic_backup_retention_count))
    .bind(now)
    .execute(&mut *transaction)
    .await
    .map_err(CommandError::database)?;
    transaction.commit().await.map_err(CommandError::database)?;
    get_settings(pool).await
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use uuid::Uuid;

    use crate::db::remove_test_root;

    use super::*;

    fn valid_settings() -> AppSettingsApi {
        AppSettingsApi {
            default_export_directory: String::new(),
            default_template_id: None,
            export_filename_pattern: "{title}_{date}".to_owned(),
            optional_confirmations: true,
            recent_unused_days: 90,
            recent_added_days: 30,
            recent_used_days: 30,
            recycle_retention_days: 30,
            recycle_policy: "remind_only".to_owned(),
            automatic_backup_enabled: true,
            automatic_backup_interval_days: 7,
            automatic_backup_retention_count: 5,
        }
    }

    async fn insert_template_with_anchors(
        pool: &SqlitePool,
        name: &str,
        anchors: serde_json::Value,
    ) -> String {
        let id = Uuid::now_v7().to_string();
        let file_rel_path = format!("{}.docx", Uuid::now_v7());
        let analysis = json!({
            "originalFileName": format!("{name}.docx"),
            "packageKind": "document",
            "archiveBytes": 128,
            "partCount": 1,
            "totalUncompressedBytes": 128,
            "anchors": anchors,
            "diagnostics": []
        })
        .to_string();
        sqlx::query(
            "INSERT INTO word_templates (\
                id, name, name_key, file_rel_path, file_sha256, file_byte_size, \
                analysis_status, analysis_schema_version, analysis_json, parser_version, \
                row_version, created_at_ms, updated_at_ms, last_verified_at_ms\
             ) VALUES (?, ?, ?, ?, zeroblob(32), 128, 'ready', 1, ?, 'w1-opc-2', 1, 0, 0, NULL)",
        )
        .bind(&id)
        .bind(name)
        .bind(name.to_lowercase())
        .bind(&file_rel_path)
        .bind(analysis)
        .execute(pool)
        .await
        .unwrap();
        id
    }

    #[tokio::test]
    async fn save_settings_rejects_out_of_range_day_fields() {
        let root =
            std::env::temp_dir().join(format!("zhitiku-settings-days-{}", Uuid::now_v7().simple()));
        let database = crate::api::open_database(&root, "test").await.unwrap();

        let mut cases = Vec::new();
        for invalid_value in [0_u32, 3_651_u32] {
            let mut s = valid_settings();
            s.recent_unused_days = invalid_value;
            cases.push(s);

            let mut s = valid_settings();
            s.recent_added_days = invalid_value;
            cases.push(s);

            let mut s = valid_settings();
            s.recent_used_days = invalid_value;
            cases.push(s);

            let mut s = valid_settings();
            s.recycle_retention_days = invalid_value;
            cases.push(s);
        }

        for invalid in cases {
            let error = save_settings(database.pool(), &invalid)
                .await
                .expect_err("out-of-range positive day settings must be rejected");
            assert_eq!(error.code, "VALIDATION_ERROR");
        }

        database.close().await;
        drop(database);
        remove_test_root(&root).await;
    }

    #[tokio::test]
    async fn save_settings_validates_default_template_existence_uuid_and_questions_anchor() {
        let root = std::env::temp_dir().join(format!(
            "zhitiku-settings-template-{}",
            Uuid::now_v7().simple()
        ));
        let database = crate::api::open_database(&root, "test").await.unwrap();

        let anchor = |name: &str| {
            json!({
                "name": name,
                "kind": "paragraph_marker",
                "partName": "word/document.xml",
                "replacementSpan": { "start": 0, "end": 16 },
                "containerSpan": { "start": 0, "end": 16 },
                "paragraphIndex": 0
            })
        };

        let unconfigured_id =
            insert_template_with_anchors(database.pool(), "未配置区域模板", json!([])).await;
        let duplicate_anchor_id = insert_template_with_anchors(
            database.pool(),
            "重复题目锚点模板",
            json!([anchor("ZT_QUESTIONS"), anchor("zt_questions")]),
        )
        .await;
        let ready_id = insert_template_with_anchors(
            database.pool(),
            "可用默认模板",
            json!([anchor("ZT_QUESTIONS")]),
        )
        .await;

        // 1. 不存在的模板 ID 必须返回明确业务错误而非底层外键错误
        let mut missing_settings = valid_settings();
        missing_settings.default_template_id = Some(Uuid::now_v7().to_string());
        let missing_err = save_settings(database.pool(), &missing_settings)
            .await
            .expect_err("nonexistent default template must be rejected");
        assert_eq!(missing_err.code, "TEMPLATE_NOT_FOUND");

        // 2. 非规范大写 UUID 必须被拒绝
        let mut uppercase_settings = valid_settings();
        uppercase_settings.default_template_id = Some(ready_id.to_uppercase());
        let uppercase_err = save_settings(database.pool(), &uppercase_settings)
            .await
            .expect_err("non-canonical uppercase template UUID must be rejected");
        assert_eq!(uppercase_err.code, "VALIDATION_ERROR");

        // 3. 缺少或重复 ZT_QUESTIONS 锚点的模板不能设为默认模板
        for invalid_id in [&unconfigured_id, &duplicate_anchor_id] {
            let mut invalid_template_settings = valid_settings();
            invalid_template_settings.default_template_id = Some(invalid_id.clone());
            let err = save_settings(database.pool(), &invalid_template_settings)
                .await
                .expect_err("template without unique ZT_QUESTIONS anchor must be rejected");
            assert_eq!(err.code, "TEMPLATE_CONFIGURATION_REQUIRED");
        }

        // 4. 合法且含唯一 ZT_QUESTIONS 锚点的模板可保存并回读，清空为 None 也可保存
        let mut ok_settings = valid_settings();
        ok_settings.default_template_id = Some(ready_id.clone());
        let saved = save_settings(database.pool(), &ok_settings).await.unwrap();
        assert_eq!(
            saved.default_template_id.as_deref(),
            Some(ready_id.as_str())
        );

        let cleared = save_settings(database.pool(), &valid_settings())
            .await
            .unwrap();
        assert_eq!(cleared.default_template_id, None);

        database.close().await;
        drop(database);
        remove_test_root(&root).await;
    }
}
