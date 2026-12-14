//! 单题保存、导入新增/覆写、回收站迁移与彻底删除逻辑。

use std::collections::HashSet;

use sqlx::{QueryBuilder, Sqlite, SqliteConnection, SqlitePool};
use uuid::Uuid;

use crate::{
    api::{
        content_identity,
        models::{
            CommandError, CommandResult, ImportedQuestionOverwriteRequestApi,
            ImportedQuestionOverwriteResultApi, ImportedQuestionOverwriteResultItemApi,
            QuestionApi, QuestionDraftApi,
        },
        resources,
    },
    infra::{is_sqlite_unique_violation, now_millis_i64 as now_millis},
};

use super::{
    MAX_IMPORTED_QUESTION_OVERWRITES, canonical_uuid,
    duplicate::{import_request_hash, imported_overwrite_request_hash},
    query::get_question,
    validate_and_dedup_question_ids, validate_draft,
};

async fn save_question_in_connection(
    transaction: &mut SqliteConnection,
    draft: &QuestionDraftApi,
    app_version: &str,
    preferred_create_id: Option<&str>,
) -> CommandResult<String> {
    let behavior = sqlx::query_scalar::<_, String>(
        "SELECT behavior FROM question_types WHERE code = ? AND is_enabled = 1",
    )
    .bind(&draft.question_type)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(CommandError::database)?
    .ok_or_else(|| CommandError::validation("所选题型不存在或已经停用。"))?;
    validate_draft(draft, &behavior)?;
    let source_options = &draft.options;
    let normalized_draft = content_identity::normalize_search_fields(draft);
    let draft = &normalized_draft;
    let resource_hashes = content_identity::resource_hashes(transaction, &[draft]).await?;

    let classification_exists: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM chapters WHERE id = ? AND subject_id = ?")
            .bind(&draft.chapter_id)
            .bind(&draft.subject_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(CommandError::database)?;
    if classification_exists != 1 {
        return Err(CommandError::validation(
            "请选择有效且相互匹配的学科和章节。",
        ));
    }

    crate::api::taxonomy::validate_unit(transaction, &draft.chapter_id, draft.unit_id.as_deref())
        .await?;

    let mut tag_names = Vec::with_capacity(draft.tag_ids.len());
    for tag_id in &draft.tag_ids {
        let name = sqlx::query_scalar::<_, String>("SELECT name FROM tags WHERE id = ?")
            .bind(tag_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(CommandError::database)?
            .ok_or_else(|| CommandError::validation("所选标签已经不存在，请刷新后重试。"))?;
        tag_names.push(name);
    }

    let stem_json = serde_json::to_string(&draft.stem).map_err(CommandError::database)?;
    let answer_json = serde_json::to_string(&draft.answer).map_err(CommandError::database)?;
    let explanation_json =
        serde_json::to_string(&draft.explanation).map_err(CommandError::database)?;
    let content_schema_version = draft
        .options
        .iter()
        .map(|option| option.content.schema_version)
        .chain([
            draft.stem.schema_version,
            draft.answer.schema_version,
            draft.explanation.schema_version,
        ])
        .max()
        .unwrap_or(1);
    let options_plain = draft
        .options
        .iter()
        .map(|option| option.content.plain_text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let tags_plain = tag_names.join(" ");
    let fingerprint = content_identity::fingerprint(draft, &resource_hashes);
    let now = now_millis();
    let requested_question_id = match draft.question_id.as_deref() {
        Some(requested_id) => Some(canonical_uuid(requested_id, "题目标识")?),
        None => {
            if draft.base_content_version.is_some() {
                return Err(CommandError::validation(
                    "新增题目不能携带旧题目的内容版本。",
                ));
            }
            None
        }
    };
    let preferred_create_id = preferred_create_id
        .map(|id| canonical_uuid(id, "导入题目标识"))
        .transpose()?;
    let stable_import_request_hash = preferred_create_id
        .as_ref()
        .map(|_| import_request_hash(draft))
        .transpose()?;
    let question_id = requested_question_id.unwrap_or_else(|| {
        preferred_create_id
            .clone()
            .unwrap_or_else(|| Uuid::now_v7().to_string())
    });
    let mut option_ids = HashSet::with_capacity(draft.options.len());
    for option in &draft.options {
        let option_id = Uuid::parse_str(&option.id)
            .map(|id| id.to_string())
            .map_err(|_| CommandError::validation("选项 ID 无效，请重新打开题目后重试。"))?;
        if option_id != option.id || !option_ids.insert(option_id) {
            return Err(CommandError::validation(
                "选项 ID 必须使用规范 UUID，且同一道题中不能重复。",
            ));
        }
    }
    let resource_refs = resources::reconcile_question_resource_refs(
        &draft.stem,
        &draft.options,
        &draft.answer,
        &draft.explanation,
        &draft.resource_refs,
    )?;
    resources::validate_resource_refs(&mut *transaction, &resource_refs, &option_ids).await?;
    resources::validate_question_resource_ref_consistency(
        &draft.stem,
        &draft.options,
        &draft.answer,
        &draft.explanation,
        &resource_refs,
    )?;

    let existing = sqlx::query_as::<_, (i64, Option<i64>)>(
        "SELECT content_version, deleted_at_ms FROM questions WHERE id = ?",
    )
    .bind(&question_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(CommandError::database)?;

    let next_version = if let Some((current_version, deleted_at)) = existing {
        if deleted_at.is_some() {
            return Err(CommandError::new(
                "QUESTION_IN_RECYCLE",
                "这道题已经进入回收站，不能被编辑或覆盖；请先恢复后再操作。",
            ));
        }
        if draft.question_id.is_none() && preferred_create_id.is_some() {
            let recorded_details = sqlx::query_scalar::<_, String>(
                "SELECT details_json FROM operation_logs \
                 WHERE entity_type = 'question' AND entity_id = ? \
                   AND action = 'question.import.create' AND outcome = 'success' \
                 ORDER BY occurred_at_ms DESC, id DESC LIMIT 1",
            )
            .bind(&question_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(CommandError::database)?;
            let recorded_hash = recorded_details.as_deref().and_then(|details| {
                serde_json::from_str::<serde_json::Value>(details)
                    .ok()?
                    .get("requestHash")?
                    .as_str()
                    .map(str::to_owned)
            });
            if recorded_hash.as_deref() == stable_import_request_hash.as_deref() {
                return Ok(question_id);
            }
            return Err(CommandError::new(
                "IMPORT_ID_CONFLICT",
                "导入题目标识已被其他内容占用，请重新选择源文件后再试。",
            ));
        }
        let expected_version = draft.base_content_version.ok_or_else(|| {
            CommandError::new(
                "CONTENT_VERSION_REQUIRED",
                "编辑已有题目时缺少版本信息，请重新打开后再保存。",
            )
        })?;
        if expected_version != current_version {
            return Err(CommandError::new(
                "CONTENT_CONFLICT",
                "这道题已在其他窗口被修改，请重新打开后再保存。",
            ));
        }
        crate::api::question_history::capture(transaction, &question_id).await?;
        let affected = sqlx::query(
            "UPDATE questions SET question_type = ?, subject_id = ?, chapter_id = ?, unit_id = ?, content_schema_version = ?, \
             stem_json = ?, answer_json = ?, explanation_json = ?, stem_plain = ?, \
             options_plain = ?, answer_plain = ?, explanation_plain = ?, tags_plain = ?, \
             exact_fingerprint = ?, fingerprint_version = ?, fingerprint_comparable = ?, content_version = content_version + 1, updated_at_ms = ? \
             WHERE id = ? AND content_version = ? AND deleted_at_ms IS NULL",
        )
        .bind(&draft.question_type)
        .bind(&draft.subject_id)
        .bind(&draft.chapter_id)
        .bind(&draft.unit_id)
        .bind(i64::from(content_schema_version))
        .bind(&stem_json)
        .bind(&answer_json)
        .bind(&explanation_json)
        .bind(&draft.stem.plain_text)
        .bind(&options_plain)
        .bind(&draft.answer.plain_text)
        .bind(&draft.explanation.plain_text)
        .bind(&tags_plain)
        .bind(&fingerprint)
        .bind(content_identity::FINGERPRINT_VERSION)
        .bind(content_identity::comparable(draft, &resource_hashes))
        .bind(now)
        .bind(&question_id)
        .bind(current_version)
        .execute(&mut *transaction)
        .await
        .map_err(CommandError::database)?;
        if affected.rows_affected() != 1 {
            return Err(CommandError::new(
                "CONTENT_CONFLICT",
                "保存时检测到内容冲突，请重新打开题目。",
            ));
        }
        current_version + 1
    } else {
        if draft.question_id.is_some() {
            return Err(CommandError::new(
                "QUESTION_NOT_FOUND",
                "要编辑的题目已经不存在，请返回题库刷新后重试。",
            ));
        }
        sqlx::query(
            "INSERT INTO questions (id, question_type, subject_id, chapter_id, unit_id, content_schema_version, \
             stem_json, answer_json, explanation_json, stem_plain, options_plain, answer_plain, \
             explanation_plain, tags_plain, fingerprint_version, exact_fingerprint, fingerprint_comparable, content_version, \
             created_at_ms, updated_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(&question_id).bind(&draft.question_type).bind(&draft.subject_id).bind(&draft.chapter_id).bind(&draft.unit_id)
        .bind(i64::from(content_schema_version))
        .bind(&stem_json).bind(&answer_json).bind(&explanation_json)
        .bind(&draft.stem.plain_text).bind(&options_plain).bind(&draft.answer.plain_text)
        .bind(&draft.explanation.plain_text).bind(&tags_plain).bind(content_identity::FINGERPRINT_VERSION).bind(&fingerprint)
        .bind(content_identity::comparable(draft, &resource_hashes))
        .bind(now).bind(now)
        .execute(&mut *transaction).await.map_err(CommandError::database)?;
        1
    };

    sqlx::query("DELETE FROM question_options WHERE question_id = ?")
        .bind(&question_id)
        .execute(&mut *transaction)
        .await
        .map_err(CommandError::database)?;
    for (position, option) in draft.options.iter().enumerate() {
        // Keep the original line endings and edge spaces in the saved option when
        // its supplied text agrees with the rendered content. The search column
        // continues to use the text derived from the rich content.
        let source = &source_options[position].content;
        let content = if source.plain_text != option.content.plain_text
            && source
                .plain_text
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .trim()
                == option.content.plain_text
        {
            source
        } else {
            &option.content
        };
        let content_json = serde_json::to_string(content).map_err(CommandError::database)?;
        sqlx::query(
            "INSERT INTO question_options (id, question_id, position, content_json, plain_text, created_at_ms, updated_at_ms) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&option.id)
        .bind(&question_id)
        .bind(i64::try_from(position).unwrap_or(0))
        .bind(content_json)
        .bind(&option.content.plain_text)
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .map_err(|error| {
            if is_sqlite_unique_violation(&error) {
                CommandError::validation(
                    "题目选项 ID 已被其他题目占用，请重新生成后再保存。",
                )
            } else {
                CommandError::database(error)
            }
        })?;
    }

    sqlx::query("DELETE FROM question_tags WHERE question_id = ?")
        .bind(&question_id)
        .execute(&mut *transaction)
        .await
        .map_err(CommandError::database)?;
    for tag_id in &draft.tag_ids {
        sqlx::query(
            "INSERT INTO question_tags (question_id, tag_id, created_at_ms) VALUES (?, ?, ?)",
        )
        .bind(&question_id)
        .bind(tag_id)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .map_err(CommandError::database)?;
    }

    resources::replace_question_resource_refs(&mut *transaction, &question_id, &resource_refs, now)
        .await?;

    let is_import_create = next_version == 1 && stable_import_request_hash.is_some();
    let action = if is_import_create {
        "question.import.create"
    } else if next_version == 1 {
        "question.create"
    } else {
        "question.update"
    };
    let details_json = stable_import_request_hash
        .as_ref()
        .filter(|_| is_import_create)
        .map(|request_hash| serde_json::json!({ "requestHash": request_hash }).to_string())
        .unwrap_or_else(|| "{}".to_owned());
    sqlx::query(
        "INSERT INTO operation_logs (id, occurred_at_ms, level, action, entity_type, entity_id, \
         outcome, summary, details_json, app_version) VALUES (?, ?, 'info', ?, 'question', ?, 'success', ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string()).bind(now).bind(action).bind(&question_id)
    .bind(if is_import_create { "批量导入题目" } else if next_version == 1 { "新增题目" } else { "编辑题目" })
    .bind(details_json).bind(app_version)
    .execute(&mut *transaction).await.map_err(CommandError::database)?;

    crate::api::question_history::capture(transaction, &question_id).await?;
    Ok(question_id)
}

pub async fn save_question(
    pool: &SqlitePool,
    draft: &QuestionDraftApi,
    app_version: &str,
) -> CommandResult<QuestionApi> {
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;
    let question_id =
        save_question_in_connection(&mut transaction, draft, app_version, None).await?;
    transaction.commit().await.map_err(CommandError::database)?;
    get_question(pool, &question_id)
        .await?
        .ok_or_else(|| CommandError::database("保存后无法重新读取题目。"))
}

pub async fn save_imported_questions(
    pool: &SqlitePool,
    drafts: &[QuestionDraftApi],
    app_version: &str,
) -> CommandResult<Vec<String>> {
    if drafts.is_empty() {
        return Err(CommandError::validation("请至少导入一道题目。"));
    }
    if drafts.len() > 100 {
        return Err(CommandError::validation(
            "批量导入一次最多保存 100 道题目。",
        ));
    }

    let mut import_ids = HashSet::with_capacity(drafts.len());
    for draft in drafts {
        if draft.question_id.is_some() || draft.base_content_version.is_some() {
            return Err(CommandError::validation(
                "批量新增接口不能用于覆盖已有题目。",
            ));
        }
        let import_id = draft
            .id
            .as_deref()
            .ok_or_else(|| CommandError::validation("批量导入题目缺少稳定标识。"))?;
        let canonical = canonical_uuid(import_id, "导入题目标识")?;
        if !import_ids.insert(canonical) {
            return Err(CommandError::validation("批量导入包含重复的题目标识。"));
        }
    }

    let mut transaction = pool.begin().await.map_err(CommandError::database)?;
    let mut question_ids = Vec::with_capacity(drafts.len());
    for draft in drafts {
        question_ids.push(
            save_question_in_connection(&mut transaction, draft, app_version, draft.id.as_deref())
                .await?,
        );
    }
    transaction.commit().await.map_err(CommandError::database)?;
    Ok(question_ids)
}

pub(super) fn validate_imported_question_overwrite_request(
    request: &ImportedQuestionOverwriteRequestApi,
) -> CommandResult<()> {
    let operation_id = canonical_uuid(&request.operation_id, "批量覆盖操作标识")?;
    if operation_id != request.operation_id {
        return Err(CommandError::validation(
            "批量覆盖操作标识格式无效，请重新发起导入。",
        ));
    }
    if request.items.is_empty() {
        return Err(CommandError::new(
            "IMPORT_OVERWRITE_EMPTY",
            "请至少选择一道要覆盖的题目。",
        ));
    }
    if request.items.len() > MAX_IMPORTED_QUESTION_OVERWRITES {
        return Err(CommandError::new(
            "IMPORT_OVERWRITE_TOO_LARGE",
            format!("一次最多覆盖 {MAX_IMPORTED_QUESTION_OVERWRITES} 道题，请分批导入。"),
        ));
    }

    let mut client_ids = HashSet::with_capacity(request.items.len());
    let mut question_ids = HashSet::with_capacity(request.items.len());
    for item in &request.items {
        let client_id = canonical_uuid(&item.client_id, "导入条目标识")?;
        if client_id != item.client_id || !client_ids.insert(client_id) {
            return Err(CommandError::new(
                "IMPORT_OVERWRITE_DUPLICATE_CLIENT_ID",
                "批量覆盖包含无效或重复的导入条目标识。",
            ));
        }

        let question_id = item.draft.question_id.as_deref().ok_or_else(|| {
            CommandError::new(
                "IMPORT_OVERWRITE_TARGET_REQUIRED",
                "批量覆盖中的题目缺少原题标识，请重新查重后再试。",
            )
        })?;
        let canonical_question_id = canonical_uuid(question_id, "原题标识")?;
        if canonical_question_id != question_id {
            return Err(CommandError::validation(
                "批量覆盖中的原题标识格式无效，请重新查重后再试。",
            ));
        }
        if !question_ids.insert(canonical_question_id) {
            return Err(CommandError::new(
                "IMPORT_OVERWRITE_DUPLICATE_TARGET",
                "同一批次不能多次覆盖同一道原题，请先处理源文件中的重复项。",
            ));
        }

        if item
            .draft
            .base_content_version
            .is_none_or(|version| version < 1)
        {
            return Err(CommandError::new(
                "IMPORT_OVERWRITE_VERSION_REQUIRED",
                "批量覆盖中的题目缺少有效版本，请重新查重后再试。",
            ));
        }
    }
    Ok(())
}

/// Atomically overwrites a set of unique existing questions selected during an
/// import review. A durable operation receipt makes retries after an uncertain
/// frontend response safe: the same operation and payload returns the original
/// lightweight result, while reusing the operation ID for different content is
/// rejected.
pub async fn save_imported_question_overwrites(
    pool: &SqlitePool,
    request: &ImportedQuestionOverwriteRequestApi,
    app_version: &str,
) -> CommandResult<ImportedQuestionOverwriteResultApi> {
    validate_imported_question_overwrite_request(request)?;
    let request_hash = imported_overwrite_request_hash(request)?;
    let now = now_millis();
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;

    let reservation = sqlx::query(
        "INSERT OR IGNORE INTO question_import_overwrite_operations \
         (operation_id, request_sha256_hex, result_json, created_at_ms, completed_at_ms) \
         VALUES (?, ?, NULL, ?, NULL)",
    )
    .bind(&request.operation_id)
    .bind(&request_hash)
    .bind(now)
    .execute(&mut *transaction)
    .await
    .map_err(CommandError::database)?;

    if reservation.rows_affected() == 0 {
        let stored = sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT request_sha256_hex, result_json \
             FROM question_import_overwrite_operations WHERE operation_id = ?",
        )
        .bind(&request.operation_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(CommandError::database)?
        .ok_or_else(|| CommandError::database("批量覆盖操作登记在读取时意外消失，请稍后重试。"))?;
        if stored.0 != request_hash {
            return Err(CommandError::new(
                "IMPORT_OVERWRITE_OPERATION_CONFLICT",
                "这个批量覆盖操作标识已经用于其他内容，请重新发起导入。",
            ));
        }
        let result_json = stored.1.ok_or_else(|| {
            CommandError::new(
                "IMPORT_OVERWRITE_IN_PROGRESS",
                "这批覆盖仍在处理中，请稍后使用同一操作标识重试。",
            )
        })?;
        let mut result = serde_json::from_str::<ImportedQuestionOverwriteResultApi>(&result_json)
            .map_err(|error| {
            CommandError::new(
                "IMPORT_OVERWRITE_RECEIPT_INVALID",
                format!("批量覆盖完成记录无法读取：{error}"),
            )
        })?;
        if result.operation_id != request.operation_id || result.items.len() != request.items.len()
        {
            return Err(CommandError::new(
                "IMPORT_OVERWRITE_RECEIPT_INVALID",
                "批量覆盖完成记录与当前请求不一致，请联系维护人员检查数据。",
            ));
        }
        transaction
            .rollback()
            .await
            .map_err(CommandError::database)?;
        result.replayed = true;
        return Ok(result);
    }

    let mut items = Vec::with_capacity(request.items.len());
    for item in &request.items {
        let question_id =
            save_question_in_connection(&mut transaction, &item.draft, app_version, None).await?;
        let content_version = item
            .draft
            .base_content_version
            .unwrap_or_default()
            .saturating_add(1);
        items.push(ImportedQuestionOverwriteResultItemApi {
            client_id: item.client_id.clone(),
            question_id,
            content_version,
        });
    }

    let result = ImportedQuestionOverwriteResultApi {
        operation_id: request.operation_id.clone(),
        updated_count: u32::try_from(items.len()).unwrap_or(u32::MAX),
        items,
        replayed: false,
    };
    let result_json = serde_json::to_string(&result).map_err(CommandError::database)?;
    let completed = sqlx::query(
        "UPDATE question_import_overwrite_operations \
         SET result_json = ?, completed_at_ms = MAX(created_at_ms, ?) \
         WHERE operation_id = ? AND request_sha256_hex = ? AND result_json IS NULL",
    )
    .bind(result_json)
    .bind(now_millis().max(now))
    .bind(&request.operation_id)
    .bind(&request_hash)
    .execute(&mut *transaction)
    .await
    .map_err(CommandError::database)?;
    if completed.rows_affected() != 1 {
        return Err(CommandError::database(
            "批量覆盖已写入，但无法登记完成状态；本次事务已撤销。",
        ));
    }

    transaction.commit().await.map_err(CommandError::database)?;
    Ok(result)
}

pub async fn set_deleted(
    pool: &SqlitePool,
    ids: &[String],
    deleted: bool,
    app_version: &str,
) -> CommandResult<()> {
    const BATCH_SIZE: usize = 500;
    if ids.is_empty() {
        return Ok(());
    }
    let normalized_ids = validate_and_dedup_question_ids(ids)?;
    let now = now_millis();
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;
    let mut affected = 0_u64;
    for chunk in normalized_ids.chunks(BATCH_SIZE) {
        let mut builder = QueryBuilder::<Sqlite>::new("UPDATE questions SET deleted_at_ms = ");
        if deleted {
            builder.push_bind(now);
        } else {
            builder.push("NULL");
        }
        builder
            .push(", updated_at_ms = ")
            .push_bind(now)
            .push(" WHERE id IN (");
        let mut separated = builder.separated(", ");
        for id in chunk {
            separated.push_bind(id.clone());
        }
        separated.push_unseparated(")");
        // 仅更新目标状态尚未匹配的记录，避免重复删除/恢复污染 deleted_at_ms 或 updated_at_ms。
        if deleted {
            builder.push(" AND deleted_at_ms IS NULL");
        } else {
            builder.push(" AND deleted_at_ms IS NOT NULL");
        }
        affected = affected.saturating_add(
            builder
                .build()
                .execute(&mut *transaction)
                .await
                .map_err(CommandError::database)?
                .rows_affected(),
        );
    }
    let action = if deleted {
        "question.recycle"
    } else {
        "question.restore"
    };
    let summary = if deleted {
        "题目移入回收站"
    } else {
        "从回收站恢复题目"
    };
    let details = serde_json::json!({
        "requestedCount": normalized_ids.len(),
        "affectedCount": affected,
    })
    .to_string();
    sqlx::query(
        "INSERT INTO operation_logs (id, occurred_at_ms, level, action, entity_type, outcome, \
         summary, details_json, app_version) VALUES (?, ?, 'info', ?, 'question', 'success', ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(now)
    .bind(action)
    .bind(summary)
    .bind(details)
    .bind(app_version)
    .execute(&mut *transaction)
    .await
    .map_err(CommandError::database)?;
    transaction.commit().await.map_err(CommandError::database)?;
    Ok(())
}

pub async fn permanently_delete(
    pool: &SqlitePool,
    ids: &[String],
    app_version: &str,
) -> CommandResult<()> {
    const BATCH_SIZE: usize = 500;
    if ids.is_empty() {
        return Ok(());
    }
    let normalized_ids = validate_and_dedup_question_ids(ids)?;
    let now = now_millis();
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;
    let mut affected = 0_u64;
    for chunk in normalized_ids.chunks(BATCH_SIZE) {
        let mut builder = QueryBuilder::<Sqlite>::new(
            "DELETE FROM questions WHERE deleted_at_ms IS NOT NULL AND id IN (",
        );
        let mut separated = builder.separated(", ");
        for id in chunk {
            separated.push_bind(id.clone());
        }
        separated.push_unseparated(")");
        affected = affected.saturating_add(
            builder
                .build()
                .execute(&mut *transaction)
                .await
                .map_err(CommandError::database)?
                .rows_affected(),
        );
    }
    let details = serde_json::json!({
        "requestedCount": normalized_ids.len(),
        "deletedCount": affected,
    })
    .to_string();
    sqlx::query(
        "INSERT INTO operation_logs (id, occurred_at_ms, level, action, entity_type, outcome, \
         summary, details_json, app_version) VALUES (?, ?, 'warning', 'question.delete_permanently', \
         'question', 'success', '永久删除回收站题目', ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(now)
    .bind(details)
    .bind(app_version)
    .execute(&mut *transaction)
    .await
    .map_err(CommandError::database)?;
    transaction.commit().await.map_err(CommandError::database)?;
    Ok(())
}
