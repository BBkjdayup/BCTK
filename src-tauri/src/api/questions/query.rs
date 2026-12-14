//! 题目分页查询、摘要列表、批量读取与题库导出装载逻辑。

use std::collections::{HashMap, HashSet};

use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection, SqlitePool};

use crate::api::{
    models::{
        CommandError, CommandResult, PageResultApi, QuestionApi, QuestionFiltersApi,
        QuestionOptionApi, QuestionResourceRefApi, QuestionStemSummaryApi, QuestionSummaryApi,
        RichContentApi, TagApi,
    },
    question_usage::{
        UsageConstraint, push_usage_constraint, resolve_usage_constraint, validate_usage_filter,
    },
};

use super::{MAX_TAGS, canonical_uuid, parse_rich};

#[derive(Debug, FromRow)]
struct QuestionRow {
    id: String,
    question_type: String,
    subject_id: String,
    chapter_id: String,
    subject_name: String,
    chapter_name: String,
    stem_json: String,
    answer_json: String,
    explanation_json: String,
    content_version: i64,
    last_used_at_ms: Option<i64>,
    deleted_at_ms: Option<i64>,
    created_at_ms: i64,
    updated_at_ms: i64,
    unit_id: Option<String>,
    unit_name: Option<String>,
}

#[derive(Debug, FromRow)]
struct ExportOptionRow {
    question_id: String,
    id: String,
    position: i64,
    content_json: String,
}

#[derive(Debug, FromRow)]
struct ExportTagRow {
    question_id: String,
    id: String,
    name: String,
    created_at_ms: i64,
    updated_at_ms: i64,
    question_count: i64,
}

#[derive(Debug, FromRow)]
struct ExportResourceRefRow {
    question_id: String,
    node_id: String,
    resource_id: String,
    content_slot: String,
    option_id: Option<String>,
}

async fn hydrate_question(pool: &SqlitePool, row: QuestionRow) -> CommandResult<QuestionApi> {
    hydrate_questions(pool, vec![row])
        .await?
        .pop()
        .ok_or_else(|| CommandError::database("题目批量读取结果为空。"))
}

async fn hydrate_questions(
    pool: &SqlitePool,
    rows: Vec<QuestionRow>,
) -> CommandResult<Vec<QuestionApi>> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let question_ids = rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();

    let mut option_builder = QueryBuilder::<Sqlite>::new(
        "SELECT qo.question_id, qo.id, qo.position, qo.content_json \
         FROM question_options qo WHERE qo.question_id IN (",
    );
    {
        let mut separated = option_builder.separated(", ");
        for id in &question_ids {
            separated.push_bind(id.clone());
        }
        separated.push_unseparated(") ORDER BY qo.question_id, qo.position, qo.id");
    }
    let option_rows = option_builder
        .build_query_as::<ExportOptionRow>()
        .fetch_all(pool)
        .await
        .map_err(CommandError::database)?;

    let mut tag_builder = QueryBuilder::<Sqlite>::new(
        "WITH active_tag_counts AS ( \
             SELECT qt.tag_id, COUNT(*) AS question_count \
             FROM question_tags qt JOIN questions q ON q.id = qt.question_id \
             WHERE q.deleted_at_ms IS NULL GROUP BY qt.tag_id \
         ) \
         SELECT qt.question_id, t.id, t.name, t.created_at_ms, t.updated_at_ms, \
                COALESCE(atc.question_count, 0) AS question_count \
         FROM question_tags qt JOIN tags t ON t.id = qt.tag_id \
         LEFT JOIN active_tag_counts atc ON atc.tag_id = t.id \
         WHERE qt.question_id IN (",
    );
    {
        let mut separated = tag_builder.separated(", ");
        for id in &question_ids {
            separated.push_bind(id.clone());
        }
        separated.push_unseparated(") ORDER BY qt.question_id, t.name, t.id");
    }
    let tag_rows = tag_builder
        .build_query_as::<ExportTagRow>()
        .fetch_all(pool)
        .await
        .map_err(CommandError::database)?;

    let mut resource_builder = QueryBuilder::<Sqlite>::new(
        "SELECT qrr.question_id, qrr.node_id, qrr.resource_id, qrr.content_slot, qrr.option_id \
         FROM question_resource_refs qrr WHERE qrr.question_id IN (",
    );
    {
        let mut separated = resource_builder.separated(", ");
        for id in &question_ids {
            separated.push_bind(id.clone());
        }
        separated.push_unseparated(") ORDER BY qrr.question_id, qrr.created_at_ms, qrr.id");
    }
    let resource_rows = resource_builder
        .build_query_as::<ExportResourceRefRow>()
        .fetch_all(pool)
        .await
        .map_err(CommandError::database)?;

    assemble_questions(rows, option_rows, tag_rows, resource_rows, &HashMap::new())
}

fn assemble_questions(
    rows: Vec<QuestionRow>,
    option_rows: Vec<ExportOptionRow>,
    tag_rows: Vec<ExportTagRow>,
    resource_rows: Vec<ExportResourceRefRow>,
    question_type_names: &HashMap<String, String>,
) -> CommandResult<Vec<QuestionApi>> {
    let mut options_by_question = HashMap::<String, Vec<QuestionOptionApi>>::new();
    for option in option_rows {
        options_by_question
            .entry(option.question_id)
            .or_default()
            .push(QuestionOptionApi {
                id: option.id,
                position: u32::try_from(option.position).unwrap_or_default(),
                content: parse_rich(&option.content_json)?,
            });
    }
    let mut tags_by_question = HashMap::<String, Vec<TagApi>>::new();
    for tag in tag_rows {
        tags_by_question
            .entry(tag.question_id)
            .or_default()
            .push(TagApi {
                id: tag.id,
                name: tag.name,
                question_count: tag.question_count,
                created_at: tag.created_at_ms,
                updated_at: tag.updated_at_ms,
            });
    }
    let mut resources_by_question = HashMap::<String, Vec<QuestionResourceRefApi>>::new();
    for resource in resource_rows {
        resources_by_question
            .entry(resource.question_id)
            .or_default()
            .push(QuestionResourceRefApi {
                node_id: resource.node_id,
                resource_id: resource.resource_id,
                content_slot: resource.content_slot,
                option_id: resource.option_id,
            });
    }

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row.id.clone();
        let question_type = row.question_type.clone();
        items.push(QuestionApi {
            id: row.id,
            question_type: row.question_type,
            question_type_name: question_type_names.get(&question_type).cloned(),
            stem: parse_rich(&row.stem_json)?,
            options: options_by_question.remove(&id).unwrap_or_default(),
            answer: parse_rich(&row.answer_json)?,
            explanation: parse_rich(&row.explanation_json)?,
            subject_id: row.subject_id,
            chapter_id: row.chapter_id,
            subject_name: row.subject_name,
            chapter_name: row.chapter_name,
            unit_id: row.unit_id,
            unit_name: row.unit_name,
            tags: tags_by_question.remove(&id).unwrap_or_default(),
            resource_refs: resources_by_question.remove(&id).unwrap_or_default(),
            last_used_at: row.last_used_at_ms,
            deleted_at: row.deleted_at_ms,
            created_at: row.created_at_ms,
            updated_at: row.updated_at_ms,
            content_version: row.content_version,
        });
    }
    Ok(items)
}

fn push_filters<'args>(
    builder: &mut QueryBuilder<'args, Sqlite>,
    filters: &'args QuestionFiltersApi,
    usage_constraint: UsageConstraint,
) {
    if filters.deleted {
        builder.push(" AND q.deleted_at_ms IS NOT NULL");
    } else {
        builder.push(" AND q.deleted_at_ms IS NULL");
    }
    if !filters.keyword.trim().is_empty() {
        let literal = filters
            .keyword
            .trim()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{literal}%");
        builder
            .push(" AND (q.stem_plain LIKE ")
            .push_bind(pattern.clone())
            .push(" ESCAPE '\\' OR q.options_plain LIKE ")
            .push_bind(pattern.clone())
            .push(" ESCAPE '\\' OR q.answer_plain LIKE ")
            .push_bind(pattern.clone())
            .push(" ESCAPE '\\' OR q.explanation_plain LIKE ")
            .push_bind(pattern.clone())
            .push(" ESCAPE '\\' OR q.tags_plain LIKE ")
            .push_bind(pattern)
            .push(" ESCAPE '\\')");
    }
    if let Some(subject_id) = &filters.subject_id {
        builder
            .push(" AND q.subject_id = ")
            .push_bind(subject_id.clone());
    }
    if let Some(unit_id) = &filters.unit_id {
        builder.push(" AND q.unit_id = ").push_bind(unit_id.clone());
    }
    if filters.unassigned_unit {
        builder.push(" AND q.unit_id IS NULL");
    }
    if let Some(chapter_id) = &filters.chapter_id {
        builder
            .push(" AND q.chapter_id = ")
            .push_bind(chapter_id.clone());
    }
    if let Some(question_type) = &filters.question_type {
        builder
            .push(" AND q.question_type = ")
            .push_bind(question_type.clone());
    }
    push_usage_constraint(builder, usage_constraint);
    if filters.tag_match_mode == "any" && !filters.tag_ids.is_empty() {
        builder.push(" AND (");
        for (index, tag_id) in filters.tag_ids.iter().enumerate() {
            if index > 0 {
                builder.push(" OR ");
            }
            builder
                .push("EXISTS (SELECT 1 FROM question_tags filter_qt WHERE filter_qt.question_id = q.id AND filter_qt.tag_id = ")
                .push_bind(tag_id.clone())
                .push(")");
        }
        builder.push(")");
    } else {
        for tag_id in &filters.tag_ids {
            builder
                .push(" AND EXISTS (SELECT 1 FROM question_tags filter_qt WHERE filter_qt.question_id = q.id AND filter_qt.tag_id = ")
                .push_bind(tag_id.clone())
                .push(")");
        }
    }
}

pub async fn list_questions(
    pool: &SqlitePool,
    filters: &QuestionFiltersApi,
) -> CommandResult<PageResultApi<QuestionApi>> {
    let page = question_page(pool, filters, false).await?;
    Ok(PageResultApi {
        items: hydrate_questions(pool, page.items).await?,
        total: page.total,
        page: page.page,
        page_size: page.page_size,
    })
}

pub async fn list_question_summaries(
    pool: &SqlitePool,
    filters: &QuestionFiltersApi,
) -> CommandResult<PageResultApi<QuestionSummaryApi>> {
    let page = question_page(pool, filters, true).await?;
    let mut tags = HashMap::<String, Vec<TagApi>>::new();
    if !page.items.is_empty() {
        let mut query = QueryBuilder::<Sqlite>::new(
            "SELECT qt.question_id, t.id, t.name, t.created_at_ms, t.updated_at_ms, (SELECT COUNT(*) FROM question_tags counts JOIN questions q ON q.id=counts.question_id WHERE counts.tag_id=t.id AND q.deleted_at_ms IS NULL) AS question_count FROM question_tags qt JOIN tags t ON t.id=qt.tag_id WHERE qt.question_id IN (",
        );
        let mut ids = query.separated(",");
        for row in &page.items {
            ids.push_bind(&row.id);
        }
        ids.push_unseparated(") ORDER BY t.name,t.id");
        for row in query
            .build_query_as::<ExportTagRow>()
            .fetch_all(pool)
            .await
            .map_err(CommandError::database)?
        {
            tags.entry(row.question_id).or_default().push(TagApi {
                id: row.id,
                name: row.name,
                question_count: row.question_count,
                created_at: row.created_at_ms,
                updated_at: row.updated_at_ms,
            });
        }
    }
    let items = page
        .items
        .into_iter()
        .map(|row| {
            Ok(QuestionSummaryApi {
                tags: tags.remove(&row.id).unwrap_or_default(),
                id: row.id,
                question_type: row.question_type,
                stem: parse_rich(&row.stem_json)?,
                subject_id: row.subject_id,
                chapter_id: row.chapter_id,
                subject_name: row.subject_name,
                chapter_name: row.chapter_name,
                unit_id: row.unit_id,
                unit_name: row.unit_name,
                last_used_at: row.last_used_at_ms,
                deleted_at: row.deleted_at_ms,
                created_at: row.created_at_ms,
                updated_at: row.updated_at_ms,
                content_version: row.content_version,
            })
        })
        .collect::<CommandResult<Vec<_>>>()?;
    Ok(PageResultApi {
        items,
        total: page.total,
        page: page.page,
        page_size: page.page_size,
    })
}

async fn question_page(
    pool: &SqlitePool,
    filters: &QuestionFiltersApi,
    summary: bool,
) -> CommandResult<PageResultApi<QuestionRow>> {
    if filters.tag_ids.len() > MAX_TAGS {
        return Err(CommandError::validation(format!(
            "一次最多筛选 {MAX_TAGS} 个标签。"
        )));
    }
    if !matches!(filters.tag_match_mode.as_str(), "any" | "all") {
        return Err(CommandError::validation("标签匹配方式无效。"));
    }
    validate_usage_filter(&filters.usage)?;
    if filters.tag_ids.iter().collect::<HashSet<_>>().len() != filters.tag_ids.len() {
        return Err(CommandError::validation("筛选标签不能重复。"));
    }
    let page = filters.page.max(1);
    let page_size = filters.page_size.clamp(1, 100);
    let offset = (u64::from(page) - 1).saturating_mul(u64::from(page_size));
    let offset = i64::try_from(offset).unwrap_or(i64::MAX);
    let usage_constraint = resolve_usage_constraint(&filters.usage)?;

    let mut count_builder =
        QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM questions q WHERE 1 = 1");
    push_filters(&mut count_builder, filters, usage_constraint);
    let total: i64 = count_builder
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .map_err(CommandError::database)?;

    let content = if summary {
        "json_object('schemaVersion',1,'html',COALESCE(json_extract(q.stem_json,'$.html'),''),'plainText',q.stem_plain) AS stem_json, '{}' AS answer_json, '{}' AS explanation_json"
    } else {
        "q.stem_json, q.answer_json, q.explanation_json"
    };
    let mut rows_builder = QueryBuilder::<Sqlite>::new(format!(
        "SELECT q.id, q.question_type, q.subject_id, q.chapter_id, q.unit_id, \
                s.name AS subject_name, c.name AS chapter_name, (SELECT name FROM units WHERE id=q.unit_id) AS unit_name, \
                {content}, q.content_version, \
                q.last_used_at_ms, q.deleted_at_ms, q.created_at_ms, q.updated_at_ms \
         FROM questions q \
         JOIN subjects s ON s.id = q.subject_id \
         JOIN chapters c ON c.id = q.chapter_id \
         WHERE 1 = 1",
    ));
    push_filters(&mut rows_builder, filters, usage_constraint);
    rows_builder
        .push(" ORDER BY ")
        .push(if filters.deleted {
            "q.deleted_at_ms DESC"
        } else {
            "q.updated_at_ms DESC"
        })
        .push(", q.id LIMIT ")
        .push_bind(i64::from(page_size))
        .push(" OFFSET ")
        .push_bind(offset);

    let rows = rows_builder
        .build_query_as::<QuestionRow>()
        .fetch_all(pool)
        .await
        .map_err(CommandError::database)?;

    Ok(PageResultApi {
        items: rows,
        total,
        page,
        page_size,
    })
}

pub(crate) async fn load_questions_by_ids(
    pool: &SqlitePool,
    ordered_ids: &[String],
) -> CommandResult<Vec<QuestionApi>> {
    if ordered_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut builder = QueryBuilder::<Sqlite>::new(
        "SELECT q.id, q.question_type, q.subject_id, q.chapter_id, q.unit_id, \
                s.name AS subject_name, c.name AS chapter_name, (SELECT name FROM units WHERE id=q.unit_id) AS unit_name, \
                q.stem_json, q.answer_json, q.explanation_json, q.content_version, \
                q.last_used_at_ms, q.deleted_at_ms, q.created_at_ms, q.updated_at_ms \
         FROM questions q JOIN subjects s ON s.id = q.subject_id \
         JOIN chapters c ON c.id = q.chapter_id WHERE q.id IN (",
    );
    {
        let mut separated = builder.separated(", ");
        for id in ordered_ids {
            separated.push_bind(id.clone());
        }
        separated.push_unseparated(")");
    }
    let rows = builder
        .build_query_as::<QuestionRow>()
        .fetch_all(pool)
        .await
        .map_err(CommandError::database)?;
    let mut by_id = hydrate_questions(pool, rows)
        .await?
        .into_iter()
        .map(|question| (question.id.clone(), question))
        .collect::<HashMap<_, _>>();
    ordered_ids
        .iter()
        .map(|id| {
            by_id
                .remove(id)
                .ok_or_else(|| CommandError::database("所选题目无法重新读取，请刷新列表后重试。"))
        })
        .collect()
}

pub(crate) async fn list_active_questions_for_export(
    connection: &mut SqliteConnection,
) -> CommandResult<Vec<QuestionApi>> {
    let question_type_names =
        sqlx::query_as::<_, (String, String)>("SELECT code, name FROM question_types")
            .fetch_all(&mut *connection)
            .await
            .map_err(CommandError::database)?
            .into_iter()
            .collect::<HashMap<_, _>>();

    let rows = sqlx::query_as::<_, QuestionRow>(
        "SELECT q.id, q.question_type, q.subject_id, q.chapter_id, q.unit_id, \
                s.name AS subject_name, c.name AS chapter_name, (SELECT name FROM units WHERE id=q.unit_id) AS unit_name, \
                q.stem_json, q.answer_json, q.explanation_json, q.content_version, \
                q.last_used_at_ms, q.deleted_at_ms, q.created_at_ms, q.updated_at_ms \
         FROM questions q \
         JOIN subjects s ON s.id = q.subject_id \
         JOIN chapters c ON c.id = q.chapter_id \
         JOIN question_types qt ON qt.code = q.question_type \
         WHERE q.deleted_at_ms IS NULL \
         ORDER BY s.sort_order, s.id, c.sort_order, c.id, qt.sort_order, qt.code, \
                  q.created_at_ms, q.id",
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(CommandError::database)?;

    let option_rows = sqlx::query_as::<_, ExportOptionRow>(
        "SELECT qo.question_id, qo.id, qo.position, qo.content_json \
         FROM question_options qo JOIN questions q ON q.id = qo.question_id \
         WHERE q.deleted_at_ms IS NULL ORDER BY qo.question_id, qo.position, qo.id",
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(CommandError::database)?;
    let tag_rows = sqlx::query_as::<_, ExportTagRow>(
        "WITH active_tag_counts AS ( \
             SELECT qt.tag_id, COUNT(*) AS question_count \
             FROM question_tags qt JOIN questions q ON q.id = qt.question_id \
             WHERE q.deleted_at_ms IS NULL GROUP BY qt.tag_id \
         ) \
         SELECT qt.question_id, t.id, t.name, t.created_at_ms, t.updated_at_ms, \
                COALESCE(atc.question_count, 0) AS question_count \
         FROM question_tags qt \
         JOIN questions q ON q.id = qt.question_id \
         JOIN tags t ON t.id = qt.tag_id \
         LEFT JOIN active_tag_counts atc ON atc.tag_id = t.id \
         WHERE q.deleted_at_ms IS NULL \
         ORDER BY qt.question_id, t.name, t.id",
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(CommandError::database)?;
    let resource_rows = sqlx::query_as::<_, ExportResourceRefRow>(
        "SELECT qrr.question_id, qrr.node_id, qrr.resource_id, qrr.content_slot, qrr.option_id \
         FROM question_resource_refs qrr JOIN questions q ON q.id = qrr.question_id \
         WHERE q.deleted_at_ms IS NULL \
         ORDER BY qrr.question_id, qrr.created_at_ms, qrr.id",
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(CommandError::database)?;

    assemble_questions(
        rows,
        option_rows,
        tag_rows,
        resource_rows,
        &question_type_names,
    )
}

pub async fn get_question_stem_summaries(
    pool: &SqlitePool,
    ids: &[String],
) -> CommandResult<Vec<QuestionStemSummaryApi>> {
    if ids.len() > 32 {
        return Err(CommandError::validation("每次最多读取 32 道题干。"));
    }
    let ids = ids
        .iter()
        .map(|id| canonical_uuid(id, "题目标识"))
        .collect::<CommandResult<HashSet<_>>>()?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    // Transfer only rendering data, without editor documents or answers.
    // Preserve complete HTML/LaTeX; clamp after rendering instead of truncating source.
    let mut query = QueryBuilder::<Sqlite>::new(
        "SELECT id, content_version, COALESCE(json_extract(stem_json, '$.html'), ''), stem_plain \
         FROM questions WHERE deleted_at_ms IS NULL AND id IN (",
    );
    let mut separated = query.separated(", ");
    for id in &ids {
        separated.push_bind(id);
    }
    separated.push_unseparated(")");
    let rows = query
        .build_query_as::<(String, i64, String, String)>()
        .fetch_all(pool)
        .await
        .map_err(CommandError::database)?;
    Ok(rows
        .into_iter()
        .map(
            |(id, content_version, html, plain_text)| QuestionStemSummaryApi {
                id,
                content_version,
                stem: RichContentApi {
                    schema_version: 1,
                    editor: None,
                    editor_version: None,
                    document: None,
                    html,
                    plain_text,
                    source_ooxml: None,
                },
            },
        )
        .collect())
}

pub async fn get_question(pool: &SqlitePool, id: &str) -> CommandResult<Option<QuestionApi>> {
    let row = sqlx::query_as::<_, QuestionRow>(
        "SELECT q.id, q.question_type, q.subject_id, q.chapter_id, q.unit_id, \
                s.name AS subject_name, c.name AS chapter_name, (SELECT name FROM units WHERE id=q.unit_id) AS unit_name, \
                q.stem_json, q.answer_json, q.explanation_json, q.content_version, \
                q.last_used_at_ms, q.deleted_at_ms, q.created_at_ms, q.updated_at_ms \
         FROM questions q JOIN subjects s ON s.id = q.subject_id \
         JOIN chapters c ON c.id = q.chapter_id WHERE q.id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(CommandError::database)?;

    match row {
        Some(row) => Ok(Some(hydrate_question(pool, row).await?)),
        None => Ok(None),
    }
}
