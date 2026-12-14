//! 题目批量修改分类/标签与批量撤销快照记录逻辑。

use std::collections::HashSet;

use sqlx::{FromRow, SqlitePool};
use uuid::Uuid;

use crate::{
    api::models::{
        CommandError, CommandResult, QuestionBatchEditRequestApi, QuestionBatchEditResultApi,
        QuestionBatchVersionApi,
    },
    infra::now_millis_i64 as now_millis,
};

use super::{MAX_BATCH_EDIT_QUESTIONS, MAX_TAGS, canonical_uuid};

#[derive(Debug, FromRow)]
struct BatchQuestionRow {
    id: String,
    subject_id: String,
    chapter_id: String,
    content_version: i64,
    last_used_at_ms: Option<i64>,
    deleted_at_ms: Option<i64>,
    unit_id: Option<String>,
}

pub(super) fn validate_batch_edit_request(
    request: &QuestionBatchEditRequestApi,
) -> CommandResult<()> {
    if request.questions.is_empty() {
        return Err(CommandError::new(
            "BATCH_EDIT_EMPTY",
            "请先选择至少一道要修改的题目。",
        ));
    }
    if request.questions.len() > MAX_BATCH_EDIT_QUESTIONS {
        return Err(CommandError::new(
            "BATCH_EDIT_TOO_LARGE",
            format!("一次最多批量修改 {MAX_BATCH_EDIT_QUESTIONS} 道题，请分批操作。"),
        ));
    }

    let mut question_ids = HashSet::with_capacity(request.questions.len());
    for target in &request.questions {
        let id = canonical_uuid(&target.id, "题目标识")?;
        if !question_ids.insert(id) {
            return Err(CommandError::new(
                "BATCH_EDIT_DUPLICATE_ID",
                "批量修改列表中包含重复题目，请重新选择。",
            ));
        }
        if target.expected_content_version < 1 {
            return Err(CommandError::validation(
                "题目版本无效，请刷新题库后重新选择。",
            ));
        }
    }

    if let Some(classification) = &request.classification {
        canonical_uuid(&classification.subject_id, "学科标识")?;
        canonical_uuid(&classification.chapter_id, "章节标识")?;
    }

    if !matches!(request.usage_operation.as_str(), "keep" | "reset_never") {
        return Err(CommandError::validation(
            "最近使用状态操作无效，请重新打开批量编辑窗口。",
        ));
    }

    if !matches!(
        request.tag_operation.mode.as_str(),
        "keep" | "append" | "replace" | "remove"
    ) {
        return Err(CommandError::validation(
            "标签操作无效，请重新打开批量编辑窗口。",
        ));
    }
    if request.tag_operation.tag_ids.len() > MAX_TAGS {
        return Err(CommandError::validation(format!(
            "一次最多选择 {MAX_TAGS} 个标签。"
        )));
    }
    let mut tag_ids = HashSet::with_capacity(request.tag_operation.tag_ids.len());
    for tag_id in &request.tag_operation.tag_ids {
        let id = canonical_uuid(tag_id, "标签标识")?;
        if !tag_ids.insert(id) {
            return Err(CommandError::validation(
                "标签列表中包含重复项，请重新选择。",
            ));
        }
    }
    match request.tag_operation.mode.as_str() {
        "keep" if !request.tag_operation.tag_ids.is_empty() => {
            return Err(CommandError::validation(
                "保持标签不变时不能同时提交标签列表。",
            ));
        }
        "append" | "remove" if request.tag_operation.tag_ids.is_empty() => {
            return Err(CommandError::validation(
                "追加或删除标签时，请至少选择一个标签。",
            ));
        }
        _ => {}
    }

    if request.classification.is_none()
        && request.usage_operation == "keep"
        && request.tag_operation.mode == "keep"
    {
        return Err(CommandError::new(
            "BATCH_EDIT_NO_CHANGES",
            "尚未选择任何要修改的项目。",
        ));
    }
    Ok(())
}

/// Atomically updates question metadata. Every target and every referenced
/// taxonomy row is validated before the first mutation; dropping the
/// transaction on any later error rolls the entire batch back.
pub async fn batch_edit_questions(
    pool: &SqlitePool,
    request: &QuestionBatchEditRequestApi,
    app_version: &str,
) -> CommandResult<QuestionBatchEditResultApi> {
    validate_batch_edit_request(request)?;
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;

    if let Some(classification) = &request.classification {
        let classification_exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM chapters WHERE id = ? AND subject_id = ?")
                .bind(&classification.chapter_id)
                .bind(&classification.subject_id)
                .fetch_one(&mut *transaction)
                .await
                .map_err(CommandError::database)?;
        if classification_exists != 1 {
            return Err(CommandError::new(
                "BATCH_CLASSIFICATION_INVALID",
                "所选学科和章节已经不存在或不匹配，请刷新后重试。",
            ));
        }
    }

    if let Some(classification) = &request.classification {
        crate::api::taxonomy::validate_unit(
            &mut transaction,
            &classification.chapter_id,
            classification.unit_id.as_deref(),
        )
        .await?;
    }

    for tag_id in &request.tag_operation.tag_ids {
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tags WHERE id = ?")
            .bind(tag_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(CommandError::database)?;
        if exists != 1 {
            return Err(CommandError::new(
                "BATCH_TAG_NOT_FOUND",
                "所选标签已经不存在，请刷新后重试。",
            ));
        }
    }

    // Validate the complete target set before changing any relationship or
    // question row. This is what gives a stale item an all-or-nothing result.
    let mut rows = Vec::with_capacity(request.questions.len());
    for target in &request.questions {
        let row = sqlx::query_as::<_, BatchQuestionRow>(
            "SELECT id, subject_id, chapter_id, unit_id, content_version, last_used_at_ms, deleted_at_ms \
             FROM questions WHERE id = ?",
        )
        .bind(&target.id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(CommandError::database)?
        .ok_or_else(|| {
            CommandError::new(
                "QUESTION_NOT_FOUND",
                "选中的题目中有题目已经不存在，本次修改未执行。",
            )
        })?;
        if row.deleted_at_ms.is_some() {
            return Err(CommandError::new(
                "QUESTION_IN_RECYCLE",
                "选中的题目中有题目已进入回收站，本次修改未执行。",
            ));
        }
        if row.content_version != target.expected_content_version {
            return Err(CommandError::new(
                "CONTENT_CONFLICT",
                "选中的题目中有题目已在其他窗口被修改，本次修改未执行；请刷新后重试。",
            ));
        }
        rows.push(row);
    }

    let now = now_millis();
    let mut before = Vec::with_capacity(rows.len());
    for row in &rows {
        crate::api::question_history::capture(&mut transaction, &row.id).await?;
        before.push(
            crate::api::question_history::before(
                &mut transaction,
                &row.id,
                request.usage_operation == "reset_never",
            )
            .await?,
        );
    }
    let mut versions = Vec::with_capacity(rows.len());
    for (row, target) in rows.iter().zip(&request.questions) {
        match request.tag_operation.mode.as_str() {
            "replace" => {
                sqlx::query("DELETE FROM question_tags WHERE question_id = ?")
                    .bind(&row.id)
                    .execute(&mut *transaction)
                    .await
                    .map_err(CommandError::database)?;
                for tag_id in &request.tag_operation.tag_ids {
                    sqlx::query(
                        "INSERT INTO question_tags (question_id, tag_id, created_at_ms) VALUES (?, ?, ?)",
                    )
                    .bind(&row.id)
                    .bind(tag_id)
                    .bind(now)
                    .execute(&mut *transaction)
                    .await
                    .map_err(CommandError::database)?;
                }
            }
            "append" => {
                for tag_id in &request.tag_operation.tag_ids {
                    sqlx::query(
                        "INSERT OR IGNORE INTO question_tags (question_id, tag_id, created_at_ms) VALUES (?, ?, ?)",
                    )
                    .bind(&row.id)
                    .bind(tag_id)
                    .bind(now)
                    .execute(&mut *transaction)
                    .await
                    .map_err(CommandError::database)?;
                }
            }
            "remove" => {
                for tag_id in &request.tag_operation.tag_ids {
                    sqlx::query("DELETE FROM question_tags WHERE question_id = ? AND tag_id = ?")
                        .bind(&row.id)
                        .bind(tag_id)
                        .execute(&mut *transaction)
                        .await
                        .map_err(CommandError::database)?;
                }
            }
            "keep" => {}
            _ => unreachable!("tag mode was validated"),
        }

        let tag_names = sqlx::query_scalar::<_, String>(
            "SELECT t.name FROM tags t JOIN question_tags qt ON qt.tag_id = t.id \
             WHERE qt.question_id = ? ORDER BY t.name, t.id",
        )
        .bind(&row.id)
        .fetch_all(&mut *transaction)
        .await
        .map_err(CommandError::database)?;
        if tag_names.len() > MAX_TAGS {
            return Err(CommandError::validation(format!(
                "题目最多允许 {MAX_TAGS} 个标签，本次修改未执行。"
            )));
        }
        let tags_plain = tag_names.join(" ");
        let unit_id = request
            .classification
            .as_ref()
            .map(|c| c.unit_id.as_deref())
            .unwrap_or(row.unit_id.as_deref());
        let (subject_id, chapter_id) = request
            .classification
            .as_ref()
            .map(|classification| {
                (
                    classification.subject_id.as_str(),
                    classification.chapter_id.as_str(),
                )
            })
            .unwrap_or((row.subject_id.as_str(), row.chapter_id.as_str()));
        let last_used_at = if request.usage_operation == "reset_never" {
            None
        } else {
            row.last_used_at_ms
        };
        let affected = sqlx::query(
            "UPDATE questions SET subject_id = ?, chapter_id = ?, unit_id = ?, last_used_at_ms = ?, \
             tags_plain = ?, content_version = content_version + 1, updated_at_ms = ? \
             WHERE id = ? AND content_version = ? AND deleted_at_ms IS NULL",
        )
        .bind(subject_id)
        .bind(chapter_id)
        .bind(unit_id)
        .bind(last_used_at)
        .bind(tags_plain)
        .bind(now)
        .bind(&row.id)
        .bind(target.expected_content_version)
        .execute(&mut *transaction)
        .await
        .map_err(CommandError::database)?;
        if affected.rows_affected() != 1 {
            return Err(CommandError::new(
                "CONTENT_CONFLICT",
                "执行批量修改时检测到版本冲突，本次修改已全部撤销。",
            ));
        }
        crate::api::question_history::capture(&mut transaction, &row.id).await?;
        versions.push(QuestionBatchVersionApi {
            id: row.id.clone(),
            content_version: row.content_version.saturating_add(1),
        });
    }

    let details = serde_json::json!({
        "updatedCount": versions.len(),
        "classificationChanged": request.classification.is_some(),
        "usageOperation": request.usage_operation,
        "tagOperation": request.tag_operation.mode,
        "tagCount": request.tag_operation.tag_ids.len(),
    })
    .to_string();
    sqlx::query(
        "INSERT INTO operation_logs (id, occurred_at_ms, level, action, entity_type, outcome, \
         summary, details_json, app_version) VALUES (?, ?, 'info', 'question.batch_edit', \
         'question', 'success', '批量编辑题目', ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(now)
    .bind(details)
    .bind(app_version)
    .execute(&mut *transaction)
    .await
    .map_err(CommandError::database)?;

    let undo_id = crate::api::question_history::record_batch(&mut transaction, &before).await?;
    transaction.commit().await.map_err(CommandError::database)?;
    Ok(QuestionBatchEditResultApi {
        undo_id: Some(undo_id),
        updated_count: u32::try_from(versions.len()).unwrap_or(u32::MAX),
        questions: versions,
    })
}
