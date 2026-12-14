use std::collections::{BTreeMap, HashSet};

use sqlx::{QueryBuilder, Sqlite, SqlitePool};

use super::{
    models::{
        CommandError, CommandResult, QuestionApi, RandomDrawAnalysisApi, RandomDrawRequestApi,
        RandomDrawScopeApi,
    },
    question_types,
    question_usage::{
        UsageConstraint, push_usage_constraint, resolve_usage_constraint, validate_usage_filter,
    },
    questions::{canonical_uuid, load_questions_by_ids},
};

const MAX_TAGS: usize = 100;
const MAX_SCOPE_IDS: usize = 1_000;
const MAX_QUESTIONS: u32 = 1_000;

fn validate_ids(values: &[String], label: &str, maximum: usize) -> CommandResult<()> {
    if values.len() > maximum {
        return Err(CommandError::validation(format!(
            "{label}数量超过安全上限（{maximum}）。"
        )));
    }
    let mut unique = HashSet::with_capacity(values.len());
    for value in values {
        let id = canonical_uuid(value, label)?;
        if !unique.insert(id) {
            return Err(CommandError::validation(format!("{label}不能重复。")));
        }
    }
    Ok(())
}

fn validate_scope(scope: &RandomDrawScopeApi) -> CommandResult<()> {
    validate_ids(&scope.subject_ids, "学科标识", MAX_SCOPE_IDS)?;
    validate_ids(&scope.unit_ids, "单元标识", MAX_SCOPE_IDS)?;
    validate_ids(&scope.chapter_ids, "章节标识", MAX_SCOPE_IDS)?;
    validate_ids(&scope.tag_ids, "标签标识", MAX_TAGS)?;
    validate_ids(&scope.excluded_question_ids, "已选题目标识", MAX_SCOPE_IDS)?;
    if !matches!(scope.tag_match_mode.as_str(), "any" | "all") {
        return Err(CommandError::validation("标签匹配方式无效。"));
    }
    validate_usage_filter(&scope.usage)?;
    Ok(())
}

fn push_scope(
    builder: &mut QueryBuilder<'_, Sqlite>,
    scope: &RandomDrawScopeApi,
    usage_constraint: UsageConstraint,
) {
    builder.push(" AND q.deleted_at_ms IS NULL");
    // 统一过滤已停用题型，确保统计分析与按总题量抽题均不包含停用题型题目。
    builder.push(
        " AND EXISTS (SELECT 1 FROM question_types draw_qt_def WHERE draw_qt_def.code = q.question_type AND draw_qt_def.is_enabled = 1)",
    );
    if !scope.subject_ids.is_empty() {
        builder.push(" AND q.subject_id IN (");
        let mut separated = builder.separated(", ");
        for subject_id in &scope.subject_ids {
            separated.push_bind(subject_id.clone());
        }
        separated.push_unseparated(")");
    }
    if !scope.chapter_ids.is_empty() {
        builder.push(" AND q.chapter_id IN (");
        let mut separated = builder.separated(", ");
        for chapter_id in &scope.chapter_ids {
            separated.push_bind(chapter_id.clone());
        }
        separated.push_unseparated(")");
    }
    if !scope.unit_ids.is_empty() {
        builder.push(" AND q.unit_id IN (");
        let mut separated = builder.separated(", ");
        for unit_id in &scope.unit_ids {
            separated.push_bind(unit_id.clone());
        }
        separated.push_unseparated(")");
    }
    if scope.tag_match_mode == "any" && !scope.tag_ids.is_empty() {
        builder.push(" AND (");
        for (index, tag_id) in scope.tag_ids.iter().enumerate() {
            if index > 0 {
                builder.push(" OR ");
            }
            builder
                .push("EXISTS (SELECT 1 FROM question_tags draw_qt WHERE draw_qt.question_id = q.id AND draw_qt.tag_id = ")
                .push_bind(tag_id.clone())
                .push(")");
        }
        builder.push(")");
    } else {
        for tag_id in &scope.tag_ids {
            builder
                .push(" AND EXISTS (SELECT 1 FROM question_tags draw_qt WHERE draw_qt.question_id = q.id AND draw_qt.tag_id = ")
                .push_bind(tag_id.clone())
                .push(")");
        }
    }
    if !scope.excluded_question_ids.is_empty() {
        builder.push(" AND q.id NOT IN (");
        let mut separated = builder.separated(", ");
        for question_id in &scope.excluded_question_ids {
            separated.push_bind(question_id.clone());
        }
        separated.push_unseparated(")");
    }
    push_usage_constraint(builder, usage_constraint);
}

pub async fn analyze(
    pool: &SqlitePool,
    scope: &RandomDrawScopeApi,
) -> CommandResult<RandomDrawAnalysisApi> {
    validate_scope(scope)?;
    let usage_constraint = resolve_usage_constraint(&scope.usage)?;
    let mut builder = QueryBuilder::<Sqlite>::new(
        "SELECT q.question_type, COUNT(*) FROM questions q WHERE 1 = 1",
    );
    push_scope(&mut builder, scope, usage_constraint);
    builder.push(" GROUP BY q.question_type ORDER BY q.question_type");
    let rows = builder
        .build_query_as::<(String, i64)>()
        .fetch_all(pool)
        .await
        .map_err(CommandError::database)?;

    let mut available_total = 0_u32;
    let mut available_by_type = BTreeMap::new();
    for (question_type, count) in rows {
        let count = u32::try_from(count)
            .map_err(|_| CommandError::database("随机抽题候选数量超过支持范围。"))?;
        available_total = available_total
            .checked_add(count)
            .ok_or_else(|| CommandError::database("随机抽题候选总数超过支持范围。"))?;
        available_by_type.insert(question_type, count);
    }
    Ok(RandomDrawAnalysisApi {
        available_total,
        available_by_type,
    })
}

async fn candidate_ids(
    pool: &SqlitePool,
    scope: &RandomDrawScopeApi,
    usage_constraint: UsageConstraint,
    question_type: Option<&str>,
    limit: u32,
) -> CommandResult<Vec<String>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut builder = QueryBuilder::<Sqlite>::new("SELECT q.id FROM questions q WHERE 1 = 1");
    push_scope(&mut builder, scope, usage_constraint);
    if let Some(question_type) = question_type {
        builder
            .push(" AND q.question_type = ")
            .push_bind(question_type.to_owned());
    }
    builder
        .push(" ORDER BY RANDOM() LIMIT ")
        .push_bind(i64::from(limit));
    builder
        .build_query_scalar::<String>()
        .fetch_all(pool)
        .await
        .map_err(CommandError::database)
}

pub async fn draw(
    pool: &SqlitePool,
    request: &RandomDrawRequestApi,
) -> CommandResult<Vec<QuestionApi>> {
    validate_scope(&request.scope)?;
    let usage_constraint = resolve_usage_constraint(&request.scope.usage)?;
    let mut ordered_ids = Vec::new();
    match request.count_mode.as_str() {
        "total" => {
            if request.total_count == 0 || request.total_count > MAX_QUESTIONS {
                return Err(CommandError::validation(format!(
                    "随机抽题总数必须是 1 到 {MAX_QUESTIONS}。"
                )));
            }
            if request
                .question_type_counts
                .values()
                .any(|count| *count > 0)
            {
                return Err(CommandError::validation(
                    "按总题量抽取时不能同时提交分题型数量。",
                ));
            }
            ordered_ids = candidate_ids(
                pool,
                &request.scope,
                usage_constraint,
                None,
                request.total_count,
            )
            .await?;
        }
        "by_type" => {
            if request.total_count != 0 {
                return Err(CommandError::validation("按题型抽取时不能同时提交总题量。"));
            }
            let total = request
                .question_type_counts
                .values()
                .try_fold(0_u32, |sum, count| sum.checked_add(*count))
                .ok_or_else(|| CommandError::validation("随机抽题总数超过支持范围。"))?;
            if total == 0 || total > MAX_QUESTIONS {
                return Err(CommandError::validation(format!(
                    "随机抽题总数必须是 1 到 {MAX_QUESTIONS}。"
                )));
            }
            for (question_type, count) in &request.question_type_counts {
                if *count == 0 {
                    continue;
                }
                question_types::behavior(pool, question_type).await?;
                ordered_ids.extend(
                    candidate_ids(
                        pool,
                        &request.scope,
                        usage_constraint,
                        Some(question_type),
                        *count,
                    )
                    .await?,
                );
            }
        }
        _ => {
            return Err(CommandError::validation(
                "随机抽题方式无效，请重新打开窗口。",
            ));
        }
    }
    load_questions_by_ids(pool, &ordered_ids).await
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use crate::db::remove_test_root;

    use super::{
        super::{
            models::{
                QuestionDraftApi, RandomDrawRequestApi, RandomDrawScopeApi, RichContentApi,
                SaveQuestionTypeRequestApi,
            },
            question_types, questions, taxonomy,
        },
        analyze, draw,
    };

    fn rich(text: &str) -> RichContentApi {
        RichContentApi {
            schema_version: 1,
            editor: None,
            editor_version: None,
            document: None,
            html: format!("<p>{text}</p>"),
            plain_text: text.to_owned(),
            source_ooxml: None,
        }
    }

    fn draft_for_type(
        question_type: &str,
        stem: &str,
        answer: &str,
        subject_id: &str,
        chapter_id: &str,
    ) -> QuestionDraftApi {
        QuestionDraftApi {
            unit_id: None,
            answer_review_required: false,
            id: None,
            question_id: None,
            question_type: question_type.to_owned(),
            stem: rich(stem),
            options: Vec::new(),
            answer: rich(answer),
            explanation: rich(""),
            subject_id: subject_id.to_owned(),
            chapter_id: chapter_id.to_owned(),
            tag_ids: Vec::new(),
            resource_refs: Vec::new(),
            base_content_version: None,
        }
    }

    #[tokio::test]
    async fn disabled_question_type_is_excluded_from_analyze_and_total_draw() {
        let root = std::env::temp_dir().join(format!(
            "zhitiku-random-draw-disabled-type-{}",
            Uuid::now_v7().simple()
        ));
        let database = crate::api::open_database(&root, "test").await.unwrap();
        let pool = database.pool();

        let subject_id = taxonomy::create_subject(pool, "抽题测试学科", "test")
            .await
            .unwrap();
        let chapter_id = taxonomy::create_chapter(pool, &subject_id, "抽题测试章节", "test")
            .await
            .unwrap();

        let active_q = questions::save_question(
            pool,
            &draft_for_type(
                "short_answer",
                "启用题型简答题",
                "答案1",
                &subject_id,
                &chapter_id,
            ),
            "test",
        )
        .await
        .unwrap();
        questions::save_question(
            pool,
            &draft_for_type(
                "fill_blank",
                "待停用填空题一",
                "填空1",
                &subject_id,
                &chapter_id,
            ),
            "test",
        )
        .await
        .unwrap();
        questions::save_question(
            pool,
            &draft_for_type(
                "fill_blank",
                "待停用填空题二",
                "填空2",
                &subject_id,
                &chapter_id,
            ),
            "test",
        )
        .await
        .unwrap();

        let fill_blank = question_types::list(pool)
            .await
            .unwrap()
            .into_iter()
            .find(|item| item.code == "fill_blank")
            .expect("built-in fill_blank type must exist");
        question_types::save(
            pool,
            &SaveQuestionTypeRequestApi {
                code: Some(fill_blank.code),
                name: fill_blank.name,
                behavior: fill_blank.behavior,
                aliases: fill_blank.aliases,
                default_options: fill_blank.default_options,
                is_enabled: false,
            },
        )
        .await
        .unwrap();

        let scope = RandomDrawScopeApi {
            subject_ids: vec![subject_id],
            chapter_ids: vec![chapter_id],
            unit_ids: Vec::new(),
            tag_ids: Vec::new(),
            tag_match_mode: "any".to_owned(),
            usage: "all".to_owned(),
            excluded_question_ids: Vec::new(),
        };

        let analysis = analyze(pool, &scope).await.unwrap();
        assert_eq!(analysis.available_total, 1);
        assert_eq!(analysis.available_by_type.get("short_answer"), Some(&1));
        assert!(!analysis.available_by_type.contains_key("fill_blank"));

        let drawn = draw(
            pool,
            &RandomDrawRequestApi {
                scope,
                count_mode: "total".to_owned(),
                total_count: 10,
                question_type_counts: Default::default(),
            },
        )
        .await
        .unwrap();
        assert_eq!(drawn.len(), 1);
        assert_eq!(drawn[0].id, active_q.id);
        assert_eq!(drawn[0].question_type, "short_answer");

        database.close().await;
        drop(database);
        remove_test_root(&root).await;
    }
}
