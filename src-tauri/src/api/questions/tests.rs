use std::collections::{HashMap, HashSet};

use sqlx::SqlitePool;

use crate::{
    api::{
        content_identity,
        models::{
            IgnoreQuestionDuplicateRequestApi, ImportedQuestionOverwriteRequestApi, QuestionApi,
            QuestionBatchEditRequestApi, QuestionDuplicateBatchRequestApi,
            QuestionDuplicateScanRequestApi, QuestionFiltersApi, QuestionOptionApi,
        },
    },
    infra::now_millis_i64 as now_millis,
};

use crate::db::remove_test_root;

use super::*;

fn rich(html: &str, plain_text: &str) -> RichContentApi {
    RichContentApi {
        schema_version: 1,
        editor: None,
        editor_version: None,
        document: None,
        html: html.to_owned(),
        plain_text: plain_text.to_owned(),
        source_ooxml: None,
    }
}

#[test]
fn rich_content_v2_accepts_tiptap_json_and_keeps_compatibility_caches() {
    let content = RichContentApi {
        schema_version: 2,
        editor: Some("tiptap".to_owned()),
        editor_version: Some("3.28.0".to_owned()),
        document: Some(serde_json::json!({
            "type": "doc",
            "content": [{
                "type": "paragraph",
                "content": [{ "type": "text", "text": "题干" }]
            }]
        })),
        html: "<p>题干</p>".to_owned(),
        plain_text: "题干".to_owned(),
        source_ooxml: None,
    };

    assert!(validate_rich_content("题干", &content, false).is_ok());
}

fn draft(stem: &str, answer: &str) -> QuestionDraftApi {
    QuestionDraftApi {
        unit_id: None,
        answer_review_required: false,
        id: None,
        question_id: None,
        question_type: "short_answer".to_owned(),
        stem: rich(&format!("<p>{stem}</p>"), stem),
        options: Vec::new(),
        answer: rich(&format!("<p>{answer}</p>"), answer),
        explanation: rich("", ""),
        subject_id: Uuid::nil().to_string(),
        chapter_id: Uuid::nil().to_string(),
        tag_ids: Vec::new(),
        resource_refs: Vec::new(),
        base_content_version: None,
    }
}

#[tokio::test]
async fn duplicate_merge_validates_every_version_and_undo_preserves_classification() {
    use super::super::duplicate_merge::{self, MergeRequest};
    use super::super::models::QuestionBatchTargetApi;
    let root = test_root("duplicate-merge");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject, chapter) = insert_test_classification(pool, "保留学科", "章节").await;
    let (other_subject, other_chapter) = insert_test_classification(pool, "另一学科", "章节").await;
    let old_tag = insert_test_tag(pool, "期中").await;
    let other_tag = insert_test_tag(pool, "重点").await;
    let mut a = draft("重复题", "答案");
    a.subject_id = subject.clone();
    a.chapter_id = chapter.clone();
    a.tag_ids = vec![old_tag.clone()];
    let first = save_question(pool, &a, "test").await.unwrap();
    let mut b = a.clone();
    b.subject_id = other_subject.clone();
    b.chapter_id = other_chapter;
    b.tag_ids = vec![other_tag.clone()];
    let second = save_question(pool, &b, "test").await.unwrap();
    let mut request = MergeRequest {
        keeper_id: first.id.clone(),
        duplicate_kind: "exact".into(),
        members: vec![
            QuestionBatchTargetApi {
                id: first.id.clone(),
                expected_content_version: 1,
            },
            QuestionBatchTargetApi {
                id: second.id.clone(),
                expected_content_version: 2,
            },
        ],
    };
    assert_eq!(
        duplicate_merge::merge(pool, &request, "test")
            .await
            .unwrap_err()
            .code,
        "CONTENT_CONFLICT"
    );
    assert!(
        get_question(pool, &second.id)
            .await
            .unwrap()
            .unwrap()
            .deleted_at
            .is_none()
    );
    assert_eq!(
        get_question(pool, &first.id)
            .await
            .unwrap()
            .unwrap()
            .tags
            .len(),
        1
    );
    request.members[1].expected_content_version = 1;
    let receipt = duplicate_merge::merge(pool, &request, "test")
        .await
        .unwrap();
    let kept = get_question(pool, &first.id).await.unwrap().unwrap();
    assert_eq!(kept.tags.len(), 2);
    assert_eq!(kept.subject_id, subject);
    assert_eq!(kept.chapter_id, chapter);
    assert!(
        get_question(pool, &second.id)
            .await
            .unwrap()
            .unwrap()
            .deleted_at
            .is_some()
    );
    assert_eq!(
        duplicate_merge::latest(pool).await.unwrap().unwrap().id,
        receipt.id
    );
    duplicate_merge::undo(pool, &receipt.id, "test")
        .await
        .unwrap();
    let restored = get_question(pool, &first.id).await.unwrap().unwrap();
    assert_eq!(restored.tags[0].id, old_tag);
    assert_eq!(restored.tags.len(), 1);
    assert_eq!(restored.content_version, 3);
    let second_restored = get_question(pool, &second.id).await.unwrap().unwrap();
    assert_eq!(second_restored.subject_id, other_subject);
    assert!(second_restored.deleted_at.is_none());
    assert_eq!(second_restored.tags[0].id, other_tag);
    assert!(
        duplicate_merge::undo(pool, &receipt.id, "test")
            .await
            .is_err()
    );
    request
        .members
        .iter_mut()
        .for_each(|m| m.expected_content_version = 3);
    request.keeper_id = Uuid::now_v7().to_string();
    assert!(
        duplicate_merge::merge(pool, &request, "test")
            .await
            .is_err()
    );
    request.keeper_id = first.id.clone();
    let receipt = duplicate_merge::merge(pool, &request, "test")
        .await
        .unwrap();
    sqlx::query("UPDATE questions SET content_version=content_version+1 WHERE id=?")
        .bind(&first.id)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        duplicate_merge::undo(pool, &receipt.id, "test")
            .await
            .unwrap_err()
            .code,
        "CONTENT_CONFLICT"
    );
    assert!(
        get_question(pool, &second.id)
            .await
            .unwrap()
            .unwrap()
            .deleted_at
            .is_some()
    );
    database.close().await;
    remove_test_root(&root).await;
}

#[tokio::test]
async fn duplicate_merge_rejects_distinct_content_and_excess_tags_without_partial_changes() {
    use super::super::duplicate_merge::{self, MergeRequest};
    use super::super::models::QuestionBatchTargetApi;
    let root = test_root("duplicate-merge-limits");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let worker_db = database.clone();
    let assertions = tokio::spawn(async move {
        let pool = worker_db.pool();
        let (subject, chapter) = insert_test_classification(pool, "合并限制", "章节").await;
        let mut a = draft("第一题", "答案");
        a.subject_id = subject;
        a.chapter_id = chapter;
        for n in 0..100 {
            a.tag_ids
                .push(insert_test_tag(pool, &format!("标签{n}")).await);
        }
        let first = save_question(pool, &a, "test").await.unwrap();
        let mut b = a.clone();
        b.stem = rich("<p>第二题</p>", "第二题");
        b.tag_ids = vec![insert_test_tag(pool, "第101个标签").await];
        let second = save_question(pool, &b, "test").await.unwrap();
        let mut request = MergeRequest {
            keeper_id: first.id.clone(),
            duplicate_kind: "exact".into(),
            members: vec![
                QuestionBatchTargetApi {
                    id: first.id.clone(),
                    expected_content_version: 1,
                },
                QuestionBatchTargetApi {
                    id: second.id.clone(),
                    expected_content_version: 1,
                },
            ],
        };
        assert_eq!(
            duplicate_merge::merge(pool, &request, "test")
                .await
                .unwrap_err()
                .code,
            "CONTENT_CONFLICT"
        );
        request.duplicate_kind = "suspected".into();
        assert!(
            duplicate_merge::merge(pool, &request, "test")
                .await
                .unwrap_err()
                .message
                .contains("100")
        );
        assert_eq!(
            get_question(pool, &first.id)
                .await
                .unwrap()
                .unwrap()
                .content_version,
            1
        );
        assert!(
            get_question(pool, &second.id)
                .await
                .unwrap()
                .unwrap()
                .deleted_at
                .is_none()
        );
    })
    .await;
    database.close().await;
    let closed = database.pool().is_closed()
        && matches!(
            database.pool().acquire().await,
            Err(sqlx::Error::PoolClosed)
        );
    drop(database);
    remove_test_root(&root).await;
    assert!(!root.exists(), "SQLite and sidecars must be removed");
    assertions.unwrap();
    assert!(closed, "Closed SQLite pool must reject new acquisitions");
}

#[tokio::test]
async fn manual_tag_filters_match_summary_and_full_pages_with_combined_scope() {
    let root = test_root("manual-tag-filters");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject, chapter) = insert_test_classification(pool, "标签筛选", "第一章").await;
    let (other_subject, other_chapter) =
        insert_test_classification(pool, "其他学科", "第一章").await;
    let first_tag = insert_test_tag(pool, "重点").await;
    let second_tag = insert_test_tag(pool, "易错").await;
    let mut saved = Vec::new();
    for (index, selected_tags) in [
        vec![first_tag.clone()],
        vec![second_tag.clone()],
        vec![first_tag.clone(), second_tag.clone()],
        vec![first_tag.clone(), second_tag.clone()],
        vec![first_tag.clone(), second_tag.clone()],
        vec![],
        vec![first_tag.clone(), second_tag.clone()],
    ]
    .into_iter()
    .enumerate()
    {
        let mut value = draft(&format!("标签候选{index}"), "测试答案");
        value.subject_id = subject.clone();
        value.chapter_id = chapter.clone();
        value.tag_ids = selected_tags;
        if index == 3 {
            value.question_type = "fill_blank".to_owned();
        }
        if index == 4 {
            value.subject_id = other_subject.clone();
            value.chapter_id = other_chapter.clone();
        }
        saved.push(save_question(pool, &value, "test").await.unwrap());
    }
    sqlx::query("UPDATE questions SET deleted_at_ms = ? WHERE id = ?")
        .bind(now_millis())
        .bind(&saved[6].id)
        .execute(pool)
        .await
        .unwrap();
    let mut filters: QuestionFiltersApi = serde_json::from_value(serde_json::json!({
        "keyword": "", "tagIds": [first_tag, second_tag], "tagMatchMode": "all",
        "usage": "all", "deleted": false, "page": 1, "pageSize": 100
    }))
    .unwrap();
    for (mode, expected) in [("all", vec![2, 3, 4]), ("any", vec![0, 1, 2, 3, 4])] {
        filters.tag_match_mode = mode.to_owned();
        let summary = list_question_summaries(pool, &filters).await.unwrap();
        let full = list_questions(pool, &filters).await.unwrap();
        let expected_ids: HashSet<_> = expected.iter().map(|i| saved[*i].id.clone()).collect();
        assert_eq!(summary.total as usize, expected_ids.len());
        assert_eq!(full.total, summary.total);
        assert_eq!(
            summary
                .items
                .iter()
                .map(|q| q.id.clone())
                .collect::<HashSet<_>>(),
            expected_ids
        );
        assert_eq!(
            full.items
                .iter()
                .map(|q| q.id.clone())
                .collect::<HashSet<_>>(),
            expected_ids
        );
        for item in &summary.items {
            let original = saved.iter().find(|q| q.id == item.id).unwrap();
            assert_eq!(item.tags.len(), original.tags.len());
        }
    }
    filters.subject_id = Some(subject);
    filters.chapter_id = Some(chapter);
    filters.page_size = 2;
    let first_page = list_question_summaries(pool, &filters).await.unwrap();
    filters.page = 2;
    let second_page = list_question_summaries(pool, &filters).await.unwrap();
    assert_eq!(first_page.total, 4);
    assert_eq!(second_page.total, 4);
    assert_eq!(first_page.items.len(), 2);
    assert_eq!(second_page.items.len(), 2);
    assert_eq!(
        first_page
            .items
            .iter()
            .chain(&second_page.items)
            .map(|q| &q.id)
            .collect::<HashSet<_>>()
            .len(),
        4
    );

    filters.page = 1;
    filters.keyword = "标签候选".to_owned();
    filters.question_type = Some("short_answer".to_owned());
    filters.tag_match_mode = "all".to_owned();
    let combined = list_question_summaries(pool, &filters).await.unwrap();
    assert_eq!(combined.total, 1);
    assert_eq!(combined.items[0].id, saved[2].id);
    filters.tag_ids.truncate(1);
    assert_eq!(
        list_question_summaries(pool, &filters).await.unwrap().total,
        2
    );
    filters.tag_ids.clear();
    assert_eq!(
        list_question_summaries(pool, &filters).await.unwrap().total,
        4
    );
    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn keyword_search_matches_literal_punctuation_in_lists_and_picker() {
    let root = test_root("literal-keyword");
    let db = crate::api::open_database(&root, "test").await.unwrap();
    let pool = db.pool();
    let (subject, chapter) = insert_test_classification(pool, "科", "章").await;
    for stem in ["100%", "100克", "beta__x", "betaABx", r"a\b"] {
        let mut item = draft(stem, "答案");
        item.subject_id = subject.clone();
        item.chapter_id = chapter.clone();
        save_question(pool, &item, "test").await.unwrap();
    }
    for keyword in ["100%", "%", "_", "beta__x", r"\"] {
        let filter: QuestionFiltersApi =
            serde_json::from_value(serde_json::json!({"keyword":keyword})).unwrap();
        assert_eq!(
            list_questions(pool, &filter).await.unwrap().total,
            1,
            "{keyword}"
        );
        assert_eq!(
            list_question_summaries(pool, &filter).await.unwrap().total,
            1,
            "{keyword}"
        );
    }
    db.close().await;
    drop(db);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn optional_units_preserve_scope_history_and_atomic_classification() {
    let root = test_root("optional-units");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject, chapter) = insert_test_classification(pool, "单元学科", "章节一").await;
    let (_, other_chapter) = insert_test_classification(pool, "其他学科", "章节二").await;
    let unit = super::super::taxonomy::create_unit(pool, &chapter, "第一单元", "test")
        .await
        .unwrap();
    let other_unit = super::super::taxonomy::create_unit(pool, &other_chapter, "第一单元", "test")
        .await
        .unwrap();
    assert!(
        super::super::taxonomy::create_unit(pool, &chapter, " 第一单元 ", "test")
            .await
            .is_err()
    );
    let tag = insert_test_tag(pool, "单元重点").await;
    let mut value = draft("单元候选", "答案");
    value.subject_id = subject.clone();
    value.chapter_id = chapter.clone();
    value.tag_ids = vec![tag.clone()];
    let unassigned = save_question(pool, &value, "test").await.unwrap();
    value.unit_id = Some(unit.clone());
    let assigned = save_question(pool, &value, "test").await.unwrap();
    assert_eq!(assigned.unit_name.as_deref(), Some("第一单元"));

    value.unit_id = Some(other_unit.clone());
    assert!(save_question(pool, &value, "test").await.is_err());
    assert!(
        sqlx::query("UPDATE questions SET unit_id=? WHERE id=?")
            .bind(&other_unit)
            .bind(&unassigned.id)
            .execute(pool)
            .await
            .is_err()
    );
    let mut filters: QuestionFiltersApi = serde_json::from_value(serde_json::json!({
        "keyword":"单元候选", "subjectId":subject, "chapterId":chapter,
        "unitId":unit, "tagIds":[tag], "type":"short_answer", "deleted":false
    }))
    .unwrap();
    let summary = list_question_summaries(pool, &filters).await.unwrap();
    let full = list_questions(pool, &filters).await.unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.items[0].id, assigned.id);
    assert_eq!(full.items[0].unit_id, Some(unit.clone()));
    filters.unit_id = None;
    filters.unassigned_unit = true;
    assert_eq!(
        list_questions(pool, &filters).await.unwrap().items[0].id,
        unassigned.id
    );
    filters.unassigned_unit = false;
    assert_eq!(list_questions(pool, &filters).await.unwrap().total, 2);

    let scope = serde_json::from_value(
        serde_json::json!({ "subjectIds":[subject], "chapterIds":[chapter], "unitIds":[unit] }),
    )
    .unwrap();
    assert_eq!(
        super::super::random_draw::analyze(pool, &scope)
            .await
            .unwrap()
            .available_total,
        1
    );
    let snapshot = serde_json::to_value(&assigned).unwrap();
    super::super::taxonomy::update_unit(pool, &unit, "重命名单元", "test")
        .await
        .unwrap();
    assert_eq!(
        get_question(pool, &assigned.id)
            .await
            .unwrap()
            .unwrap()
            .unit_name
            .as_deref(),
        Some("重命名单元")
    );
    assert_eq!(
        serde_json::from_value::<QuestionApi>(snapshot)
            .unwrap()
            .unit_name
            .as_deref(),
        Some("第一单元")
    );

    let request: QuestionBatchEditRequestApi = serde_json::from_value(serde_json::json!({
        "questions":[{"id":assigned.id,"expectedContentVersion":1}],
        "classification":{"subjectId":subject,"chapterId":chapter,"unitId":null},
        "usageOperation":"keep","tagOperation":{"mode":"keep","tagIds":[]}
    }))
    .unwrap();
    batch_edit_questions(pool, &request, "test").await.unwrap();
    assert!(
        get_question(pool, &assigned.id)
            .await
            .unwrap()
            .unwrap()
            .unit_id
            .is_none()
    );
    let history = super::super::question_history::list(pool, &assigned.id)
        .await
        .unwrap();
    let old = history
        .iter()
        .find(|item| item["contentVersion"] == 1)
        .unwrap();
    assert_eq!(
        super::super::question_history::detail(pool, old["id"].as_str().unwrap())
            .await
            .unwrap()
            .unit_id
            .as_deref(),
        Some(unit.as_str())
    );
    let batches = super::super::question_history::batches(pool).await.unwrap();
    super::super::question_history::undo(pool, batches[0]["id"].as_str().unwrap(), "test")
        .await
        .unwrap();
    assert_eq!(
        get_question(pool, &assigned.id)
            .await
            .unwrap()
            .unwrap()
            .unit_id
            .as_deref(),
        Some(unit.as_str())
    );
    assert!(
        super::super::taxonomy::delete_unit(pool, &unit, "test")
            .await
            .is_err()
    );
    sqlx::query("UPDATE questions SET deleted_at_ms=1 WHERE id=?")
        .bind(&assigned.id)
        .execute(pool)
        .await
        .unwrap();
    assert!(
        super::super::taxonomy::delete_unit(pool, &unit, "test")
            .await
            .is_err()
    );
    assert!(
        super::super::taxonomy::delete_chapter(pool, &other_chapter, "test")
            .await
            .is_err()
    );
    super::super::taxonomy::delete_unit(pool, &other_unit, "test")
        .await
        .unwrap();
    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn question_summaries_keep_formula_html_and_details_load_in_requested_order() {
    let root = test_root("question-summary-contract");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject, chapter) = insert_test_classification(pool, "摘要契约", "章节").await;
    let mut a = draft("公式", "长答案");
    a.subject_id = subject;
    a.chapter_id = chapter;
    a.stem = rich("<p><span data-latex='\\frac{1}{2}'></span></p>", "公式");
    a.answer = rich(
        &format!("<p>{}</p>", "长答案".repeat(5000)),
        &"长答案".repeat(5000),
    );
    let first = save_question(pool, &a, "test").await.unwrap();
    let second = save_question(pool, &a, "test").await.unwrap();
    let filters:QuestionFiltersApi=serde_json::from_value(serde_json::json!({"keyword":"","tagIds":[],"tagMatchMode":"all","deleted":false,"page":1,"pageSize":100,"sortBy":"updatedAt","sortDirection":"desc"})).unwrap();
    let summary = list_question_summaries(pool, &filters).await.unwrap();
    let full = list_questions(pool, &filters).await.unwrap();
    let small = serde_json::to_value(&summary).unwrap();
    assert_eq!(summary.total, 2);
    assert!(summary.items[0].stem.html.contains("\\frac{1}{2}"));
    for field in ["answer", "explanation", "options", "resourceRefs"] {
        assert!(small["items"][0].get(field).is_none());
    }
    assert!(small["items"][0]["stem"].get("document").is_none());
    assert!(
        serde_json::to_vec(&summary).unwrap().len() * 10 < serde_json::to_vec(&full).unwrap().len()
    );
    let loaded = load_questions_by_ids(pool, &[first.id.clone(), second.id.clone()])
        .await
        .unwrap();
    assert_eq!(loaded[0].id, first.id);
    assert_eq!(loaded[1].id, second.id);
    assert_eq!(loaded[0].answer.html, first.answer.html);
    let scan_id = Uuid::now_v7().to_string();
    cancel_question_duplicate_scan(&scan_id).unwrap();
    let request = QuestionDuplicateScanRequestApi {
        unassigned_unit: false,
        unit_id: None,
        subject_id: first.subject_id.clone(),
        chapter_id: None,
    };
    assert_eq!(
        scan_question_duplicates_with_cancel(pool, &request, Some(&scan_id))
            .await
            .unwrap_err()
            .code,
        "DUPLICATE_SCAN_CANCELLED"
    );
    database.close().await;
    remove_test_root(&root).await;
}

#[tokio::test]
#[ignore = "synthetic 1k/10k/50k local database benchmark"]
async fn benchmark_question_summary_payloads() {
    use std::time::Instant;
    let root = test_root("question-summary-benchmark");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject, chapter) = insert_test_classification(pool, "性能构造题库", "章节").await;
    let mut value = draft("含公式的题干", "答案内容");
    value.subject_id = subject;
    value.chapter_id = chapter;
    value.stem = rich("<p>求值 <span data-latex='x^2+1'></span></p>", "求值 x^2+1");
    value.answer = rich(
        &format!("<p>{}</p>", "答案内容".repeat(128)),
        &"答案内容".repeat(128),
    );
    value.explanation = value.answer.clone();
    let seed = save_question(pool, &value, "test").await.unwrap();
    let filters: QuestionFiltersApi =
        serde_json::from_value(serde_json::json!({"page":1,"pageSize":100})).unwrap();
    let mut previous = 1;
    for total in [1_000, 10_000, 50_000] {
        sqlx::query("WITH RECURSIVE n(x) AS (SELECT ? UNION ALL SELECT x+1 FROM n WHERE x<?) INSERT INTO questions(id,question_type,subject_id,chapter_id,stem_json,answer_json,explanation_json,stem_plain,answer_plain,explanation_plain,fingerprint_version,exact_fingerprint,fingerprint_comparable,content_version,created_at_ms,updated_at_ms) SELECT printf('00000000-0000-4000-8000-%012d',n.x),q.question_type,q.subject_id,q.chapter_id,q.stem_json,q.answer_json,q.explanation_json,q.stem_plain,q.answer_plain,q.explanation_plain,q.fingerprint_version,q.exact_fingerprint,q.fingerprint_comparable,1,q.created_at_ms,q.updated_at_ms FROM n CROSS JOIN questions q WHERE q.id=?")
            .bind(previous+1).bind(total).bind(&seed.id).execute(pool).await.unwrap();
        previous = total;
        let mut full_times = Vec::new();
        let mut summary_times = Vec::new();
        let mut preview_times = Vec::new();
        let mut full_bytes = 0;
        let mut summary_bytes = 0;
        for _ in 0..5 {
            let start = Instant::now();
            let full = list_questions(pool, &filters).await.unwrap();
            full_bytes = serde_json::to_vec(&full).unwrap().len();
            full_times.push(start.elapsed().as_micros());
            let start = Instant::now();
            let summary = list_question_summaries(pool, &filters).await.unwrap();
            summary_bytes = serde_json::to_vec(&summary).unwrap().len();
            summary_times.push(start.elapsed().as_micros());
            assert_eq!(summary.total, total as i64);
            let start = Instant::now();
            assert!(
                get_question(pool, &summary.items[0].id)
                    .await
                    .unwrap()
                    .is_some()
            );
            preview_times.push(start.elapsed().as_micros());
        }
        full_times.sort();
        summary_times.sort();
        preview_times.sort();
        println!(
            "SUMMARY_BENCH rows={total} full_bytes={full_bytes} summary_bytes={summary_bytes} full_us={} summary_us={} preview_us={}",
            full_times[2], summary_times[2], preview_times[2]
        );
        assert!(summary_bytes * 5 < full_bytes);
    }
    database.close().await;
    remove_test_root(&root).await;
}

#[tokio::test]
async fn all_creation_paths_store_real_timestamps_and_edits_keep_creation_time() {
    let root = test_root("question-creation-timestamps");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject, chapter) = insert_test_classification(pool, "时间", "写入").await;
    let mut value = draft("单题录入", "答案");
    value.subject_id = subject;
    value.chapter_id = chapter;
    let before = now_millis();
    let single = save_question(pool, &value, "test").await.unwrap();
    value.id = Some(Uuid::now_v7().to_string());
    value.stem = rich("<p>文件导入</p>", "文件导入");
    let imported = save_imported_questions(pool, &[value.clone()], "test")
        .await
        .unwrap();
    let after = now_millis();

    for id in [&single.id, &imported[0]] {
        let (created, updated, comparable, version): (i64, i64, bool, i64) = sqlx::query_as(
            "SELECT created_at_ms, updated_at_ms, fingerprint_comparable, content_version FROM questions WHERE id = ?",
        ).bind(id).fetch_one(pool).await.unwrap();
        assert!(
            (before..=after).contains(&created),
            "{id}: created_at_ms={created}"
        );
        assert_eq!(created, updated);
        assert!(comparable);
        assert_eq!(version, 1);
        let read = get_question(pool, id).await.unwrap().unwrap();
        assert_eq!(read.created_at, created);
    }

    // No clock sleeps: set a known valid historical timestamp in this test
    // database, then prove editing preserves it while refreshing updated_at.
    let original_creation = before - 86_400_000;
    sqlx::query("UPDATE questions SET created_at_ms = ?, updated_at_ms = ? WHERE id = ?")
        .bind(original_creation)
        .bind(original_creation)
        .bind(&single.id)
        .execute(pool)
        .await
        .unwrap();
    value.id = None;
    value.question_id = Some(single.id);
    value.base_content_version = Some(single.content_version);
    let edit_before = now_millis();
    let edited = save_question(pool, &value, "test").await.unwrap();
    assert_eq!(edited.created_at, original_creation);
    assert!((edit_before..=now_millis()).contains(&edited.updated_at));
    assert_eq!(edited.content_version, 2);
    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[test]
fn rejects_executable_rich_content() {
    let script = rich("<p>题目</p><script>alert(1)</script>", "题目");
    assert!(validate_rich_content("题干", &script, false).is_err());

    let event = rich("<img src='x'\n onerror = 'alert(1)'>", "图片");
    assert!(validate_rich_content("题干", &event, false).is_err());
}

#[test]
fn accepts_basic_formatting() {
    let content = rich("<p><strong>教育</strong>是什么？</p>", "教育是什么？");
    assert!(validate_rich_content("题干", &content, false).is_ok());
}

#[test]
fn rejects_reserved_duplicate_fingerprint_separators() {
    let content = rich("<p>题目</p>", "题目\u{1f}答案");
    assert!(validate_rich_content("题干", &content, false).is_err());
}

#[test]
fn exact_fingerprint_folds_width_and_whitespace_but_preserves_case() {
    let first = draft("ＡＢＣ 教育", "答案 A");
    let second = draft("ABC\u{0085}教育", "答案A");
    assert_eq!(
        normalized_fingerprint(&first),
        normalized_fingerprint(&second)
    );

    let changed_stem = draft("abc 教育", "答案 A");
    assert_ne!(
        normalized_fingerprint(&first),
        normalized_fingerprint(&changed_stem)
    );
    let changed_answer_case = draft("ABC 教育", "答案 a");
    assert_ne!(
        normalized_fingerprint(&first),
        normalized_fingerprint(&changed_answer_case)
    );
    let changed_answer = draft("ABC 教育", "答案 B");
    assert_ne!(
        normalized_fingerprint(&first),
        normalized_fingerprint(&changed_answer)
    );
}

#[test]
fn prefixed_literals_and_word_boundaries_have_distinct_fingerprints() {
    for (a, b) in [
        ("now here", "nowhere"),
        ("len(r'a b')", "len(r'ab')"),
        ("len(f' a')", "len(f'a')"),
    ] {
        assert_ne!(
            normalized_fingerprint(&draft(a, "A")),
            normalized_fingerprint(&draft(b, "A"))
        );
    }
    let mut a = draft("步骤", "A");
    a.stem.html = "<ol start=3><li>步骤</li></ol>".into();
    let mut b = a.clone();
    b.stem.html = "<ol start=8><li>步骤</li></ol>".into();
    assert_ne!(normalized_fingerprint(&a), normalized_fingerprint(&b));
}

#[test]
fn quotes_preserve_internal_spacing_in_stems_and_answers() {
    let compact = draft(r#"输出 len("ab")"#, r#""AB""#);
    let spaced_stem = draft(r#"输出 len("a b")"#, r#""AB""#);
    let spaced_answer = draft(r#"输出 len("ab")"#, r#""A B""#);
    assert_ne!(
        normalized_fingerprint(&compact),
        normalized_fingerprint(&spaced_stem)
    );
    assert_ne!(
        normalized_fingerprint(&compact),
        normalized_fingerprint(&spaced_answer)
    );
}

#[test]
fn exact_identity_retains_the_matched_literal_choice() {
    let mut first = draft("词组", "AB CD");
    first.question_type = "single_choice".into();
    first.options = ["AB CD", "ABCD"]
        .iter()
        .enumerate()
        .map(|(i, text)| QuestionOptionApi {
            id: Uuid::now_v7().to_string(),
            position: i as u32,
            content: rich(&format!("<p>{text}</p>"), text),
        })
        .collect();
    let mut second = first.clone();
    second.answer = rich("<p>ABCD</p>", "ABCD");
    assert_ne!(
        normalized_fingerprint(&first),
        normalized_fingerprint(&second)
    );
}

#[test]
fn acceptance_image_hashes_and_math_structure_define_exact_identity() {
    let mut first = draft("图示题", "A");
    first.stem.html = "<p>图示题<img data-resource-id='one' src='asset://old'></p>".into();
    let mut second = first.clone();
    second.stem.html = "<p>图示题<img data-resource-id='two' src='asset://new'></p>".into();
    let mut hashes = HashMap::from([
        ("one".into(), "same-sha256".into()),
        ("two".into(), "same-sha256".into()),
    ]);
    assert_eq!(
        content_identity::fingerprint(&first, &hashes),
        content_identity::fingerprint(&second, &hashes)
    );
    hashes.insert("two".into(), "different-sha256".into());
    assert_ne!(
        content_identity::fingerprint(&first, &hashes),
        content_identity::fingerprint(&second, &hashes)
    );
    assert!(!content_identity::comparable(&first, &HashMap::new()));
    first.stem = rich("<p><span data-latex='x'></span></p>", "");
    second.stem = rich("<p><span data-latex='X'></span></p>", "");
    assert_ne!(
        normalized_fingerprint(&first),
        normalized_fingerprint(&second)
    );
    first.stem = rich("<p>x<sup>2</sup></p>", "x2");
    second.stem = rich("<p>x2</p>", "x2");
    assert_ne!(
        normalized_fingerprint(&first),
        normalized_fingerprint(&second)
    );
    first.stem = rich("<table><tr><td>A</td><td>B</td></tr></table>", "AB");
    second.stem = rich("<table><tr><td>AB</td></tr></table>", "AB");
    assert_ne!(
        normalized_fingerprint(&first),
        normalized_fingerprint(&second)
    );
}

#[test]
fn acceptance_empty_structures_and_unreviewed_answers_are_rejected() {
    for html in [
        "<p><br></p>",
        "<table><tr><td> </td></tr></table>",
        "<p><span data-latex=' '></span></p>",
    ] {
        assert!(validate_rich_content("答案", &rich(html, "stale cache"), false).is_err());
    }
    let mut value = draft("题干", "答案");
    value.answer_review_required = true;
    let serialized = serde_json::to_string(&value).unwrap();
    let recovered: QuestionDraftApi = serde_json::from_str(&serialized).unwrap();
    assert!(recovered.answer_review_required);
    assert!(validate_draft(&recovered, "short_answer").is_err());
}

#[tokio::test]
async fn acceptance_formula_save_reopen_and_legacy_fingerprint_rebuild() {
    let root = test_root("acceptance-fingerprint-upgrade");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject, chapter) = insert_test_classification(pool, "验收", "公式").await;
    let mut value = draft("求导", "");
    value.subject_id = subject;
    value.chapter_id = chapter;
    value.answer = rich("<p><span data-latex='2x'></span></p>", "");
    let saved = save_question(pool, &value, "test").await.unwrap();
    assert_eq!(saved.answer.plain_text, "2x");
    let json = serde_json::to_string(&saved.answer).unwrap();
    sqlx::query("UPDATE questions SET fingerprint_version = 1, fingerprint_comparable = 0, answer_plain = '', exact_fingerprint = zeroblob(32) WHERE id = ?")
        .bind(&saved.id).execute(pool).await.unwrap();
    let mut connection = pool.acquire().await.unwrap();
    assert_eq!(
        content_identity::rebuild_pending(&mut connection, None)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        content_identity::rebuild_pending(&mut connection, None)
            .await
            .unwrap(),
        0
    );
    let row = sqlx::query_as::<_, (i64, i64, String, String, i64, i64)>(
        "SELECT fingerprint_version, fingerprint_comparable, answer_plain, answer_json, content_version, updated_at_ms FROM questions WHERE id = ?")
        .bind(&saved.id).fetch_one(&mut *connection).await.unwrap();
    assert_eq!(
        (row.0, row.1, row.2.as_str()),
        (content_identity::FINGERPRINT_VERSION, 1, "2x")
    );
    assert_eq!(row.3, json);
    assert_eq!((row.4, row.5), (saved.content_version, saved.updated_at));
    drop(connection);
    assert_eq!(
        check_question_duplicate(pool, &value).await.unwrap().status,
        "exact"
    );
    value.answer = rich("<p><span data-latex='3x^2'></span></p>", "");
    assert_ne!(
        check_question_duplicate(pool, &value).await.unwrap().status,
        "exact"
    );
    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn stem_summaries_preserve_formula_source_and_only_return_live_rendering_data() {
    let root = test_root("stem-summary-formulas");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject, chapter) = insert_test_classification(pool, "摘要", "公式").await;
    let latex = format!(r"\frac{{{}b}}{{\sqrt{{x_1}}}}", "a+".repeat(100));
    let html = format!(r#"<p><span data-latex="{latex}"></span>求值</p>"#);
    let mut value = draft("公式求值", "答案不应进入摘要");
    value.subject_id = subject;
    value.chapter_id = chapter;
    value.stem = rich(&html, "公式求值");
    let saved = save_question(pool, &value, "test").await.unwrap();
    // Simulate editor-only metadata without coupling this read API to a specific editor.
    sqlx::query("UPDATE questions SET stem_json = json_set(stem_json, '$.document', json('{\"privateEditorData\":true}'), '$.sourceOoxml', 'editor-only') WHERE id = ?")
        .bind(&saved.id).execute(pool).await.unwrap();
    let rows = get_question_stem_summaries(
        pool,
        &[
            saved.id.clone(),
            saved.id.clone(),
            Uuid::now_v7().to_string(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].stem.html, saved.stem.html);
    assert!(rows[0].stem.html.contains(&latex));
    assert_eq!(rows[0].content_version, saved.content_version);
    assert!(rows[0].stem.document.is_none());
    assert!(rows[0].stem.source_ooxml.is_none());
    assert!(
        !serde_json::to_string(&rows)
            .unwrap()
            .contains("答案不应进入摘要")
    );
    assert!(
        get_question_stem_summaries(pool, &[])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        get_question_stem_summaries(pool, &vec![saved.id.clone(); 33])
            .await
            .is_err()
    );
    assert!(
        get_question_stem_summaries(pool, &["invalid-id".into()])
            .await
            .is_err()
    );
    sqlx::query("UPDATE questions SET deleted_at_ms = 1 WHERE id = ?")
        .bind(&saved.id)
        .execute(pool)
        .await
        .unwrap();
    assert!(
        get_question_stem_summaries(pool, &[saved.id])
            .await
            .unwrap()
            .is_empty()
    );
    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[test]
fn unicode_bigram_dice_marks_small_edits_as_close_and_unrelated_text_as_low() {
    let original = similarity_text_from_draft(&draft(
        "教育的本质属性是有目的地培养人的社会活动",
        "有目的地培养人的社会活动",
    ));
    let small_edit = similarity_text_from_draft(&draft(
        "教育的本质属性是有计划地培养人的社会活动",
        "有目的地培养人的社会活动",
    ));
    let unrelated =
        similarity_text_from_draft(&draft("光合作用产生氧气需要哪些条件", "光照、水和二氧化碳"));

    assert!(
        character_bigram_dice_percent(&original, &small_edit)
            >= SUSPECTED_DUPLICATE_THRESHOLD_PERCENT
    );
    assert!(
        character_bigram_dice_percent(&original, &unrelated)
            < SUSPECTED_DUPLICATE_THRESHOLD_PERCENT
    );
}

#[test]
fn similarity_normalization_has_a_hard_per_field_character_limit() {
    let long_stem = "题".repeat(MAX_SIMILARITY_FIELD_CHARS + 1_000);
    let normalized = similarity_text_from_draft(&draft(&long_stem, "答案"));
    assert_eq!(
        normalized.len(),
        MAX_SIMILARITY_FIELD_CHARS + 2 + "答案".chars().count()
    );
}

#[test]
fn duplicate_scan_cancellation_is_visible_to_cooperative_checks() {
    let scan_id = Uuid::now_v7().to_string();
    ensure_duplicate_scan_active(Some(&scan_id)).unwrap();
    cancel_question_duplicate_scan(&scan_id).unwrap();
    assert_eq!(
        ensure_duplicate_scan_active(Some(&scan_id))
            .unwrap_err()
            .code,
        "DUPLICATE_SCAN_CANCELLED"
    );
}

#[test]
fn import_duplicate_check_bounds_work_for_twelve_hundred_rows() {
    let items = (0..1_200)
        .map(
            |index| super::super::models::QuestionDuplicateBatchEntryApi {
                client_id: Uuid::now_v7().to_string(),
                draft: draft(
                    &format!("第 {index} 道批量导入压力题，唯一校验值 {index}"),
                    &format!("第 {index} 道压力题答案"),
                ),
            },
        )
        .collect::<Vec<_>>();
    let result = check_import_duplicates(
        &QuestionDuplicateBatchRequestApi {
            items,
            mode: Some("import".to_owned()),
            scan_id: None,
        },
        None,
    )
    .unwrap();
    assert_eq!(result.items.len(), 1_200);
    assert!(result.items.iter().all(|item| {
        item.check.evaluated_candidate_count <= u32::try_from(MAX_DUPLICATE_CANDIDATES).unwrap()
    }));
}

#[test]
fn batch_request_requires_an_operation_and_unique_targets() {
    let question_id = Uuid::now_v7().to_string();
    let no_changes = QuestionBatchEditRequestApi {
        questions: vec![super::super::models::QuestionBatchTargetApi {
            id: question_id.clone(),
            expected_content_version: 1,
        }],
        classification: None,
        usage_operation: "keep".to_owned(),
        tag_operation: super::super::models::QuestionBatchTagOperationApi {
            mode: "keep".to_owned(),
            tag_ids: Vec::new(),
        },
    };
    assert_eq!(
        validate_batch_edit_request(&no_changes).unwrap_err().code,
        "BATCH_EDIT_NO_CHANGES"
    );

    let duplicate = QuestionBatchEditRequestApi {
        questions: vec![
            super::super::models::QuestionBatchTargetApi {
                id: question_id.clone(),
                expected_content_version: 1,
            },
            super::super::models::QuestionBatchTargetApi {
                id: question_id,
                expected_content_version: 1,
            },
        ],
        usage_operation: "reset_never".to_owned(),
        ..no_changes
    };
    assert_eq!(
        validate_batch_edit_request(&duplicate).unwrap_err().code,
        "BATCH_EDIT_DUPLICATE_ID"
    );
}

#[test]
fn imported_overwrite_request_rejects_duplicate_targets_before_writing() {
    let question_id = Uuid::now_v7().to_string();
    let mut first = draft("第一份导入内容", "答案一");
    first.question_id = Some(question_id.clone());
    first.base_content_version = Some(1);
    let mut second = draft("第二份导入内容", "答案二");
    second.question_id = Some(question_id);
    second.base_content_version = Some(1);
    let request = ImportedQuestionOverwriteRequestApi {
        operation_id: Uuid::now_v7().to_string(),
        items: vec![
            super::super::models::ImportedQuestionOverwriteItemApi {
                client_id: Uuid::now_v7().to_string(),
                draft: first,
            },
            super::super::models::ImportedQuestionOverwriteItemApi {
                client_id: Uuid::now_v7().to_string(),
                draft: second,
            },
        ],
    };

    assert_eq!(
        validate_imported_question_overwrite_request(&request)
            .unwrap_err()
            .code,
        "IMPORT_OVERWRITE_DUPLICATE_TARGET"
    );
}

fn test_root(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "zhitiku-question-{name}-{}",
        Uuid::now_v7().simple()
    ))
}

async fn insert_test_classification(
    pool: &SqlitePool,
    subject_name: &str,
    chapter_name: &str,
) -> (String, String) {
    let subject_id = Uuid::now_v7().to_string();
    let chapter_id = Uuid::now_v7().to_string();
    let now = now_millis();
    sqlx::query(
        "INSERT INTO subjects (id, name, name_key, sort_order, created_at_ms, updated_at_ms) \
         VALUES (?, ?, ?, 0, ?, ?)",
    )
    .bind(&subject_id)
    .bind(subject_name)
    .bind(subject_name)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chapters (id, subject_id, name, name_key, sort_order, created_at_ms, updated_at_ms) \
         VALUES (?, ?, ?, ?, 0, ?, ?)",
    )
    .bind(&chapter_id)
    .bind(&subject_id)
    .bind(chapter_name)
    .bind(chapter_name)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await
    .unwrap();
    (subject_id, chapter_id)
}

async fn insert_test_tag(pool: &SqlitePool, name: &str) -> String {
    let id = Uuid::now_v7().to_string();
    let now = now_millis();
    sqlx::query(
        "INSERT INTO tags (id, name, name_key, created_at_ms, updated_at_ms) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(name)
    .bind(name)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn random_draw_analyzes_tags_excludes_selected_and_hydrates_only_drawn_questions() {
    let root = test_root("random-draw");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject_id, chapter_id) =
        insert_test_classification(pool, "随机抽题学科", "随机抽题章节").await;
    let first_tag = insert_test_tag(pool, "第一标签").await;
    let second_tag = insert_test_tag(pool, "第二标签").await;

    let mut first_draft = draft("第一道候选题", "答案一");
    first_draft.subject_id = subject_id.clone();
    first_draft.chapter_id = chapter_id.clone();
    first_draft.tag_ids = vec![first_tag.clone()];
    let first = save_question(pool, &first_draft, "test").await.unwrap();

    let mut second_draft = draft("第二道候选题", "答案二");
    second_draft.subject_id = subject_id.clone();
    second_draft.chapter_id = chapter_id.clone();
    second_draft.tag_ids = vec![second_tag.clone()];
    save_question(pool, &second_draft, "test").await.unwrap();

    let mut shared_draft = draft("共同标签候选题", "答案三");
    shared_draft.subject_id = subject_id.clone();
    shared_draft.chapter_id = chapter_id.clone();
    shared_draft.tag_ids = vec![first_tag.clone(), second_tag.clone()];
    save_question(pool, &shared_draft, "test").await.unwrap();

    let scope = super::super::models::RandomDrawScopeApi {
        unit_ids: Vec::new(),
        subject_ids: vec![subject_id],
        chapter_ids: vec![chapter_id],
        tag_ids: vec![first_tag, second_tag],
        tag_match_mode: "any".to_owned(),
        usage: "all".to_owned(),
        excluded_question_ids: vec![first.id],
    };
    let analysis = super::super::random_draw::analyze(pool, &scope)
        .await
        .unwrap();
    assert_eq!(analysis.available_total, 2);
    assert_eq!(analysis.available_by_type.get("short_answer"), Some(&2));

    let request = super::super::models::RandomDrawRequestApi {
        scope,
        count_mode: "by_type".to_owned(),
        total_count: 0,
        question_type_counts: [("short_answer".to_owned(), 2)].into_iter().collect(),
    };
    let selected = super::super::random_draw::draw(pool, &request)
        .await
        .unwrap();
    assert_eq!(selected.len(), 2);
    assert!(
        selected
            .iter()
            .all(|question| question.question_type_name.is_none())
    );
    assert!(
        selected
            .iter()
            .all(|question| !question.stem.plain_text.is_empty())
    );

    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn random_draw_combines_multiple_subject_scopes() {
    let root = test_root("random-draw-multiple-subjects");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (first_subject, first_chapter) =
        insert_test_classification(pool, "随机抽题第一学科", "共同章节名").await;
    let (second_subject, second_chapter) =
        insert_test_classification(pool, "随机抽题第二学科", "共同章节名").await;

    let mut first_draft = draft("第一学科候选题", "答案一");
    first_draft.subject_id = first_subject.clone();
    first_draft.chapter_id = first_chapter;
    save_question(pool, &first_draft, "test").await.unwrap();

    let mut second_draft = draft("第二学科候选题", "答案二");
    second_draft.subject_id = second_subject.clone();
    second_draft.chapter_id = second_chapter;
    save_question(pool, &second_draft, "test").await.unwrap();

    let combined_scope = super::super::models::RandomDrawScopeApi {
        unit_ids: Vec::new(),
        subject_ids: vec![first_subject.clone(), second_subject.clone()],
        chapter_ids: vec![],
        tag_ids: vec![],
        tag_match_mode: "any".to_owned(),
        usage: "all".to_owned(),
        excluded_question_ids: vec![],
    };
    let combined = super::super::random_draw::analyze(pool, &combined_scope)
        .await
        .unwrap();
    assert_eq!(combined.available_total, 2);

    let single_scope = super::super::models::RandomDrawScopeApi {
        subject_ids: vec![second_subject],
        ..combined_scope
    };
    let single = super::super::random_draw::analyze(pool, &single_scope)
        .await
        .unwrap();
    assert_eq!(single.available_total, 1);

    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn random_draw_filters_candidates_by_usage_status() {
    let root = test_root("random-draw-usage-status");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject_id, chapter_id) =
        insert_test_classification(pool, "使用状态学科", "使用状态章节").await;

    let mut never_draft = draft("从未使用候选题", "答案一");
    never_draft.subject_id = subject_id.clone();
    never_draft.chapter_id = chapter_id.clone();
    save_question(pool, &never_draft, "test").await.unwrap();

    let mut old_draft = draft("很久未使用候选题", "答案二");
    old_draft.subject_id = subject_id.clone();
    old_draft.chapter_id = chapter_id.clone();
    let old = save_question(pool, &old_draft, "test").await.unwrap();

    let mut today_draft = draft("今天使用候选题", "答案三");
    today_draft.subject_id = subject_id.clone();
    today_draft.chapter_id = chapter_id.clone();
    let today = save_question(pool, &today_draft, "test").await.unwrap();

    let current_time = now_millis();
    sqlx::query("UPDATE questions SET last_used_at_ms = ? WHERE id = ?")
        .bind(current_time.saturating_sub(400 * 86_400_000))
        .bind(&old.id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE questions SET last_used_at_ms = ? WHERE id = ?")
        .bind(current_time)
        .bind(&today.id)
        .execute(pool)
        .await
        .unwrap();

    let mut scope = super::super::models::RandomDrawScopeApi {
        unit_ids: Vec::new(),
        subject_ids: vec![subject_id.clone()],
        chapter_ids: vec![chapter_id.clone()],
        tag_ids: vec![],
        tag_match_mode: "any".to_owned(),
        usage: "all".to_owned(),
        excluded_question_ids: vec![],
    };
    assert_eq!(
        super::super::random_draw::analyze(pool, &scope)
            .await
            .unwrap()
            .available_total,
        3
    );

    scope.usage = "never".to_owned();
    assert_eq!(
        super::super::random_draw::analyze(pool, &scope)
            .await
            .unwrap()
            .available_total,
        1
    );

    for usage in [
        "unused_this_semester",
        "unused_this_month",
        "unused_this_week",
        "unused_today",
    ] {
        scope.usage = usage.to_owned();
        let random_draw_total = super::super::random_draw::analyze(pool, &scope)
            .await
            .unwrap()
            .available_total;
        let question_bank_total = list_questions(
            pool,
            &QuestionFiltersApi {
                unassigned_unit: false,
                unit_id: None,
                keyword: String::new(),
                subject_id: Some(subject_id.clone()),
                chapter_id: Some(chapter_id.clone()),
                question_type: None,
                tag_ids: vec![],
                tag_match_mode: "any".to_owned(),
                usage: usage.to_owned(),
                deleted: false,
                page: 1,
                page_size: 100,
            },
        )
        .await
        .unwrap()
        .total;
        assert_eq!(
            random_draw_total, 2,
            "unexpected candidate count for {usage}"
        );
        assert_eq!(
            i64::from(random_draw_total),
            question_bank_total,
            "question bank and random draw disagree for {usage}"
        );
    }

    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn batch_edit_is_atomic_and_refreshes_searchable_tags() {
    let root = test_root("batch-edit");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (old_subject, old_chapter) = insert_test_classification(pool, "原学科", "原章节").await;
    let (new_subject, new_chapter) = insert_test_classification(pool, "新学科", "新章节").await;
    let old_tag = insert_test_tag(pool, "旧标签").await;
    let new_tag = insert_test_tag(pool, "新标签").await;

    let mut first_draft = draft("第一道题", "第一答案");
    first_draft.subject_id = old_subject.clone();
    first_draft.chapter_id = old_chapter.clone();
    first_draft.tag_ids = vec![old_tag.clone()];
    let first = save_question(pool, &first_draft, "test").await.unwrap();

    let mut second_draft = draft("第二道题", "第二答案");
    second_draft.subject_id = old_subject.clone();
    second_draft.chapter_id = old_chapter.clone();
    second_draft.tag_ids = vec![old_tag];
    let second = save_question(pool, &second_draft, "test").await.unwrap();
    sqlx::query("UPDATE questions SET last_used_at_ms = 123 WHERE id IN (?, ?)")
        .bind(&first.id)
        .bind(&second.id)
        .execute(pool)
        .await
        .unwrap();

    let request = QuestionBatchEditRequestApi {
        questions: vec![
            super::super::models::QuestionBatchTargetApi {
                id: first.id.clone(),
                expected_content_version: first.content_version,
            },
            super::super::models::QuestionBatchTargetApi {
                id: second.id.clone(),
                expected_content_version: second.content_version + 1,
            },
        ],
        classification: Some(super::super::models::QuestionBatchClassificationApi {
            unit_id: None,
            subject_id: new_subject.clone(),
            chapter_id: new_chapter.clone(),
        }),
        usage_operation: "reset_never".to_owned(),
        tag_operation: super::super::models::QuestionBatchTagOperationApi {
            mode: "replace".to_owned(),
            tag_ids: vec![new_tag.clone()],
        },
    };
    let error = batch_edit_questions(pool, &request, "test")
        .await
        .unwrap_err();
    assert_eq!(error.code, "CONTENT_CONFLICT");
    let unchanged = get_question(pool, &first.id).await.unwrap().unwrap();
    assert_eq!(unchanged.subject_id, old_subject);
    assert_eq!(unchanged.content_version, first.content_version);
    assert_eq!(unchanged.tags[0].name, "旧标签");
    assert_eq!(unchanged.last_used_at, Some(123));

    let mut valid_request = request;
    valid_request.questions[1].expected_content_version = second.content_version;
    let result = batch_edit_questions(pool, &valid_request, "test")
        .await
        .unwrap();
    assert_eq!(result.updated_count, 2);
    let updated = get_question(pool, &first.id).await.unwrap().unwrap();
    assert_eq!(updated.subject_id, new_subject);
    assert_eq!(updated.chapter_id, new_chapter);
    assert_eq!(updated.tags[0].id, new_tag);
    assert_eq!(updated.last_used_at, None);
    assert_eq!(updated.content_version, first.content_version + 1);

    let searchable: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM question_fts \
         WHERE rowid = (SELECT local_id FROM questions WHERE id = ?) \
         AND question_fts MATCH '新标签'",
    )
    .bind(&first.id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(searchable, 1);

    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn imported_overwrite_batch_is_atomic_and_idempotent() {
    let root = test_root("import-overwrite");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject_id, chapter_id) =
        insert_test_classification(pool, "覆盖导入学科", "覆盖导入章节").await;

    let mut first_original = draft("第一道原题", "第一答案");
    first_original.subject_id = subject_id.clone();
    first_original.chapter_id = chapter_id.clone();
    let first = save_question(pool, &first_original, "test").await.unwrap();

    let mut second_original = draft("第二道原题", "第二答案");
    second_original.subject_id = subject_id.clone();
    second_original.chapter_id = chapter_id.clone();
    let second = save_question(pool, &second_original, "test").await.unwrap();

    let mut first_overwrite = draft("第一道覆盖题", "覆盖答案一");
    first_overwrite.subject_id = subject_id.clone();
    first_overwrite.chapter_id = chapter_id.clone();
    first_overwrite.question_id = Some(first.id.clone());
    first_overwrite.base_content_version = Some(first.content_version);

    let mut second_overwrite = draft("第二道覆盖题", "覆盖答案二");
    second_overwrite.subject_id = subject_id;
    second_overwrite.chapter_id = chapter_id;
    second_overwrite.question_id = Some(second.id.clone());
    second_overwrite.base_content_version = Some(second.content_version + 1);

    let mut request = ImportedQuestionOverwriteRequestApi {
        operation_id: Uuid::now_v7().to_string(),
        items: vec![
            super::super::models::ImportedQuestionOverwriteItemApi {
                client_id: Uuid::now_v7().to_string(),
                draft: first_overwrite,
            },
            super::super::models::ImportedQuestionOverwriteItemApi {
                client_id: Uuid::now_v7().to_string(),
                draft: second_overwrite,
            },
        ],
    };

    let stale_error = save_imported_question_overwrites(pool, &request, "test")
        .await
        .unwrap_err();
    assert_eq!(stale_error.code, "CONTENT_CONFLICT");
    let unchanged_first = get_question(pool, &first.id).await.unwrap().unwrap();
    assert_eq!(unchanged_first.stem.plain_text, "第一道原题");
    assert_eq!(unchanged_first.content_version, first.content_version);
    let receipt_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM question_import_overwrite_operations WHERE operation_id = ?",
    )
    .bind(&request.operation_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(receipt_count, 0);

    request.items[1].draft.base_content_version = Some(second.content_version);
    let first_result = save_imported_question_overwrites(pool, &request, "test")
        .await
        .unwrap();
    assert!(!first_result.replayed);
    assert_eq!(first_result.updated_count, 2);
    assert_eq!(
        first_result.items[0].content_version,
        first.content_version + 1
    );
    assert_eq!(
        get_question(pool, &first.id)
            .await
            .unwrap()
            .unwrap()
            .stem
            .plain_text,
        "第一道覆盖题"
    );

    let replay = save_imported_question_overwrites(pool, &request, "test")
        .await
        .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.items, first_result.items);
    assert_eq!(
        get_question(pool, &first.id)
            .await
            .unwrap()
            .unwrap()
            .content_version,
        first.content_version + 1
    );

    let mut reused_operation = request;
    reused_operation.items[0].draft.explanation = rich("<p>不同内容</p>", "不同内容");
    let conflict = save_imported_question_overwrites(pool, &reused_operation, "test")
        .await
        .unwrap_err();
    assert_eq!(conflict.code, "IMPORT_OVERWRITE_OPERATION_CONFLICT");

    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn batch_duplicate_check_reuses_bank_data_and_finds_in_batch_exact_matches() {
    let root = test_root("duplicate-batch");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject_id, chapter_id) =
        insert_test_classification(pool, "批量查重学科", "批量查重章节").await;

    let mut existing = draft(
        "交换机如何根据地址表转发数据帧",
        "根据目的 MAC 地址查表转发",
    );
    existing.subject_id = subject_id.clone();
    existing.chapter_id = chapter_id.clone();
    let saved = save_question(pool, &existing, "test").await.unwrap();

    let mut new_draft = draft("光合作用需要哪些基本条件", "光照、水和二氧化碳");
    new_draft.subject_id = subject_id.clone();
    new_draft.chapter_id = chapter_id.clone();
    let request = QuestionDuplicateBatchRequestApi {
        items: vec![
            super::super::models::QuestionDuplicateBatchEntryApi {
                client_id: Uuid::now_v7().to_string(),
                draft: existing.clone(),
            },
            super::super::models::QuestionDuplicateBatchEntryApi {
                client_id: Uuid::now_v7().to_string(),
                draft: new_draft.clone(),
            },
            super::super::models::QuestionDuplicateBatchEntryApi {
                client_id: Uuid::now_v7().to_string(),
                draft: new_draft,
            },
        ],
        mode: Some("full".to_owned()),
        scan_id: None,
    };
    let result = check_question_duplicates_batch(pool, &request)
        .await
        .unwrap();
    assert_eq!(result.items.len(), 3);
    assert_eq!(result.items[0].check.status, "exact");
    assert_eq!(
        result.items[0]
            .check
            .candidate
            .as_ref()
            .map(|candidate| candidate.id.as_str()),
        Some(saved.id.as_str())
    );
    assert_eq!(result.items[1].check.status, "none");
    assert_eq!(result.items[2].check.status, "exact");
    let in_batch = result.items[2].check.candidate.as_ref().unwrap();
    assert_eq!(in_batch.source_kind.as_deref(), Some("import-item"));
    assert_eq!(in_batch.id, request.items[1].client_id);
    assert_eq!(in_batch.content_version, 0);

    let mut stress_items = Vec::new();
    for index in 0..MAX_DUPLICATE_BATCH_ITEMS {
        let mut item = draft(
            &format!("批量压力测试题目 {index}"),
            &format!("批量压力测试答案 {index}"),
        );
        item.subject_id = subject_id.clone();
        item.chapter_id = chapter_id.clone();
        stress_items.push(super::super::models::QuestionDuplicateBatchEntryApi {
            client_id: Uuid::now_v7().to_string(),
            draft: item,
        });
    }
    let stress = check_question_duplicates_batch(
        pool,
        &QuestionDuplicateBatchRequestApi {
            items: stress_items,
            mode: Some("exact".to_owned()),
            scan_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(stress.items.len(), MAX_DUPLICATE_BATCH_ITEMS);
    assert!(
        stress
            .items
            .iter()
            .all(|item| item.check.evaluated_candidate_count <= 1)
    );

    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn import_duplicate_check_finds_similar_items_across_database_batch_boundaries() {
    let root = test_root("duplicate-import-batch");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject_id, chapter_id) =
        insert_test_classification(pool, "导入查重学科", "导入查重章节").await;

    let mut items = Vec::new();
    let mut first = draft(
        "某学校网络管理员需要为教学楼配置访问控制策略并限制访客访问服务器",
        "在边界设备配置访问控制列表并只允许指定网段",
    );
    first.subject_id = subject_id.clone();
    first.chapter_id = chapter_id.clone();
    let first_id = Uuid::now_v7().to_string();
    items.push(super::super::models::QuestionDuplicateBatchEntryApi {
        client_id: first_id.clone(),
        draft: first,
    });
    for index in 0..100 {
        let mut filler = draft(
            &format!("批次边界填充题目 {index}，内容彼此独立"),
            &format!("填充答案 {index}"),
        );
        filler.subject_id = subject_id.clone();
        filler.chapter_id = chapter_id.clone();
        items.push(super::super::models::QuestionDuplicateBatchEntryApi {
            client_id: Uuid::now_v7().to_string(),
            draft: filler,
        });
    }
    let mut similar = draft(
        "某学校网络管理员需要为教学楼配置访问控制策略并禁止访客访问服务器",
        "在边界设备配置访问控制列表并只允许指定网段",
    );
    similar.subject_id = subject_id;
    similar.chapter_id = chapter_id;
    items.push(super::super::models::QuestionDuplicateBatchEntryApi {
        client_id: Uuid::now_v7().to_string(),
        draft: similar,
    });

    let result = check_question_duplicates_batch(
        pool,
        &QuestionDuplicateBatchRequestApi {
            items,
            mode: Some("import".to_owned()),
            scan_id: None,
        },
    )
    .await
    .unwrap();
    let last = result.items.last().unwrap();
    assert_eq!(last.check.status, "suspected");
    let candidate = last.check.candidate.as_ref().unwrap();
    assert_eq!(candidate.id, first_id);
    assert_eq!(candidate.source_kind.as_deref(), Some("import-item"));
    assert!(candidate.similarity_percent >= SUSPECTED_DUPLICATE_THRESHOLD_PERCENT);

    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[test]
fn compact_single_choice_text_and_grouped_multiple_keys_use_the_option_content() {
    let mut q = draft("选择血型", "AB");
    q.question_type = "single_choice".into();
    q.options = ["A型", "B型", "O型", "AB"]
        .iter()
        .enumerate()
        .map(|(i, text)| QuestionOptionApi {
            id: Uuid::now_v7().to_string(),
            position: i as u32,
            content: rich(text, text),
        })
        .collect();
    assert!(validate_choice_answer(&q, "single_choice").is_ok());
    q.options[0].content = rich("AB", "AB");
    assert!(validate_choice_answer(&q, "single_choice").is_err());
    q.answer = rich("AB CD", "AB CD");
    assert!(validate_choice_answer(&q, "single_choice").is_err());
    assert_eq!(
        super::super::choice_answer::positions("ＡＢ ＣＤ", 4),
        Some(vec![0, 1, 2, 3])
    );
    assert!(validate_choice_answer(&q, "multiple_choice").is_ok());
    for key in ["ABC DE", "ＡＢＣ　ＤＥ"] {
        q.answer = rich(key, key);
        assert!(
            validate_choice_answer(&q, "multiple_choice")
                .unwrap_err()
                .message
                .contains("不存在")
        );
    }
    q.answer = rich("AB BA", "AB BA");
    assert!(validate_choice_answer(&q, "multiple_choice").is_err());
    q.options.pop();
    q.answer = rich("AB CD", "AB CD");
    assert!(
        validate_choice_answer(&q, "multiple_choice")
            .unwrap_err()
            .message
            .contains("不存在")
    );
}

#[tokio::test]
async fn import_validates_single_choice_cardinality_before_committing_the_batch() {
    let root = test_root("import-single-key");
    let db = crate::api::open_database(&root, "test").await.unwrap();
    let pool = db.pool();
    let (subject, chapter) = insert_test_classification(pool, "核对", "选择题").await;
    let mut question = draft("选择正确项", "B");
    question.id = Some(Uuid::now_v7().to_string());
    question.question_type = "single_choice".into();
    question.subject_id = subject;
    question.chapter_id = chapter;
    question.options = ["甲", "乙", "丙"]
        .iter()
        .enumerate()
        .map(|(i, text)| QuestionOptionApi {
            id: Uuid::now_v7().to_string(),
            position: i as u32,
            content: rich(text, text),
        })
        .collect();
    let mut invalid = question.clone();
    invalid.id = Some(Uuid::now_v7().to_string());
    for option in &mut invalid.options {
        option.id = Uuid::now_v7().to_string();
    }
    for (kind, key, message) in [
        ("single_choice", "Ｄ", "不存在的选项"),
        ("multiple_choice", "A、D", "不存在的选项"),
        ("multiple_choice", "A、BD", "不存在的选项"),
        ("multiple_choice", "A、A", "重复的选项"),
    ] {
        invalid.question_type = kind.into();
        invalid.answer = rich(key, key);
        let error = save_imported_questions(pool, &[question.clone(), invalid.clone()], "test")
            .await
            .unwrap_err();
        assert!(error.message.contains(message));
        assert!(save_question(pool, &invalid, "test").await.is_err());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM questions")
                .fetch_one(pool)
                .await
                .unwrap(),
            0
        );
    }
    invalid.question_type = "single_choice".into();
    invalid.answer = rich("Ａ、Ｃ", "Ａ、Ｃ");
    let mut stale_text = invalid.clone();
    stale_text.answer.plain_text = "A".into();
    assert!(validate_draft(&stale_text, "single_choice").is_err());
    let error = save_imported_questions(pool, &[question.clone(), invalid.clone()], "test")
        .await
        .unwrap_err();
    assert!(error.message.contains("只能有一个"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM questions")
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    invalid.question_type = "multiple_choice".into();
    let ids = save_imported_questions(pool, &[question.clone(), invalid], "test")
        .await
        .unwrap();
    assert_eq!(
        get_question(pool, &ids[0])
            .await
            .unwrap()
            .unwrap()
            .answer
            .plain_text,
        "B"
    );
    assert_eq!(
        get_question(pool, &ids[1])
            .await
            .unwrap()
            .unwrap()
            .answer
            .plain_text,
        "Ａ、Ｃ"
    );
    question.answer = rich("a short explanation", "a short explanation");
    assert!(validate_draft(&question, "single_choice").is_ok());
    question.question_type = "true_false".into();
    question.answer = rich("TRUE", "TRUE");
    assert!(validate_draft(&question, "single_choice").is_err());
    question.options.truncate(2);
    question.options[0].content = rich("错误", "错误");
    question.options[1].content = rich("正确", "正确");
    assert!(validate_draft(&question, "single_choice").is_ok());
    db.close().await;
    drop(db);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn math_options_survive_exact_checks_and_v26_upgrade_with_legacy_formula_answer() {
    use super::super::models::QuestionDuplicateBatchEntryApi;
    let root = test_root("v26-math-options");
    let db = crate::api::open_database(&root, "test").await.unwrap();
    let pool = db.pool();
    let (subject, chapter) = insert_test_classification(pool, "数学", "符号").await;
    let make = |symbol: &str| {
        let mut q = draft("选择正确的量", "A");
        q.id = Some(Uuid::now_v7().to_string());
        q.question_type = "single_choice".into();
        q.subject_id = subject.clone();
        q.chapter_id = chapter.clone();
        q.options = [symbol, "y"]
            .iter()
            .enumerate()
            .map(|(i, v)| QuestionOptionApi {
                id: Uuid::now_v7().to_string(),
                position: i as u32,
                content: rich(v, v),
            })
            .collect();
        q
    };
    let sup = make("x²");
    let sub = make("x₂");
    let batch = check_question_duplicates_batch(
        pool,
        &QuestionDuplicateBatchRequestApi {
            items: [sup.clone(), sub.clone(), make("x²")]
                .into_iter()
                .map(|draft| QuestionDuplicateBatchEntryApi {
                    client_id: draft.id.clone().unwrap(),
                    draft,
                })
                .collect(),
            mode: Some("full".into()),
            scan_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(batch.items[0].check.status, "none");
    assert_ne!(batch.items[1].check.status, "exact");
    assert_ne!(
        batch.items[0].exact_fingerprint,
        batch.items[1].exact_fingerprint
    );
    assert_eq!(batch.items[2].check.status, "exact");
    let mut line = make("AB");
    let formula = rich("<p><span data-latex='AB'>AB</span></p>", "AB");
    line.answer = formula.clone();
    line.options[0].content = formula;
    let mut real_numbers = make("ℕ");
    real_numbers.options[1].content = rich("ℤ", "ℤ");
    real_numbers.options.push(QuestionOptionApi {
        id: Uuid::now_v7().to_string(),
        position: 2,
        content: rich("ℝ", "ℝ"),
    });
    real_numbers.answer = rich("ℝ", "ℝ");
    let ids = save_imported_questions(
        pool,
        &[sup.clone(), line.clone(), real_numbers.clone()],
        "test",
    )
    .await
    .unwrap();
    assert_ne!(
        check_question_duplicate(pool, &sub).await.unwrap().status,
        "exact"
    );
    let before = get_question(pool, &ids[1]).await.unwrap().unwrap();
    // 0027 changes derived columns only. Recreate the colliding v2 rows
    // and migration ledger of a schema-26 database before a real reopen.
    save_imported_questions(pool, std::slice::from_ref(&sub), "test")
        .await
        .unwrap();
    sqlx::query("UPDATE questions SET fingerprint_version=2, fingerprint_comparable=1, exact_fingerprint=zeroblob(32)")
        .execute(pool).await.unwrap();
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version=27")
        .execute(pool)
        .await
        .unwrap();
    db.close().await;
    drop(db);
    let reopened = crate::api::open_database(&root, "test").await.unwrap();
    let pool = reopened.pool();
    let counts: (i64, i64) = sqlx::query_as("SELECT COUNT(*), COUNT(DISTINCT exact_fingerprint) FROM questions WHERE fingerprint_version=? AND fingerprint_comparable=1")
        .bind(content_identity::FINGERPRINT_VERSION).fetch_one(pool).await.unwrap();
    assert_eq!(counts, (4, 4));
    for (value, id) in [(&sup, ids[0].as_str()), (&sub, sub.id.as_deref().unwrap())] {
        let check = check_question_duplicate(pool, value).await.unwrap();
        assert_eq!(check.status, "exact");
        assert_eq!(check.candidate.unwrap().id, id);
    }
    let after = get_question(pool, &before.id).await.unwrap().unwrap();
    assert_eq!(
        serde_json::to_value(&before).unwrap(),
        serde_json::to_value(&after).unwrap()
    );
    line.question_id = Some(before.id);
    line.base_content_version = Some(before.content_version);
    line.explanation = rich("<p>由图可得</p>", "由图可得");
    let edited = save_question(pool, &line, "test").await.unwrap();
    assert_eq!(edited.content_version, before.content_version + 1);
    assert_eq!(edited.answer.html, before.answer.html);
    assert_eq!(edited.answer.plain_text, "AB");
    let previous = get_question(pool, &ids[2]).await.unwrap().unwrap();
    real_numbers.question_id = Some(ids[2].clone());
    real_numbers.base_content_version = Some(previous.content_version);
    real_numbers.explanation = rich("<p>实数集</p>", "实数集");
    save_question(pool, &real_numbers, "test").await.unwrap();
    let current = get_question(pool, &ids[2]).await.unwrap().unwrap();
    assert_eq!(current.content_version, previous.content_version + 1);
    assert_eq!(current.answer.plain_text, "ℝ");
    assert_eq!(
        current
            .options
            .iter()
            .map(|o| o.content.plain_text.as_str())
            .collect::<Vec<_>>(),
        ["ℕ", "ℤ", "ℝ"]
    );
    reopened.close().await;
    drop(reopened);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn imported_option_text_survives_sqlite_and_a_second_excel_round_trip() {
    use super::super::{excel_import, question_bank_export};
    let root = test_root("excel-option-lines");
    let db = crate::api::open_database(&root, "test").await.unwrap();
    let pool = db.pool();
    let (subject, chapter) = insert_test_classification(pool, "选项", "原文").await;
    let mut q = draft("原样保存选项", "A");
    q.id = Some(Uuid::now_v7().to_string());
    q.question_type = "single_choice".into();
    q.subject_id = subject;
    q.chapter_id = chapter;
    let text = "  x²\r\n\r\nB cells form antibodies.  ";
    q.options = [
        rich("<p>  x²<br><br>B cells form antibodies.  </p>", text),
        rich("<p>x2</p>", "过期的纯文字"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, content)| QuestionOptionApi {
        id: Uuid::now_v7().to_string(),
        position: i as u32,
        content,
    })
    .collect();
    let ids = save_imported_questions(pool, &[q], "test").await.unwrap();
    let saved = get_question(pool, &ids[0]).await.unwrap().unwrap();
    assert_eq!(saved.options[0].content.plain_text, text);
    assert_eq!(saved.options[1].content.plain_text, "x2");
    let path = root.join("再次导出.xlsx");
    question_bank_export::write_xlsx_archive(
        std::fs::File::create_new(&path).unwrap(),
        &[saved],
        8 * 1024 * 1024,
    )
    .unwrap();
    let parsed = excel_import::prepare_import(super::super::models::ExcelImportRequestApi {
        input_path: path.to_string_lossy().into_owned(),
        sheet_name: None,
    })
    .unwrap();
    assert_eq!(parsed.analysis.rows[0].options, [text, "x2"]);
    db.close().await;
    drop(db);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn imported_question_batch_is_idempotent_by_stable_draft_id() {
    let root = test_root("import-save-idempotent");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (subject_id, chapter_id) =
        insert_test_classification(pool, "幂等导入学科", "幂等导入章节").await;

    let stable_id = Uuid::now_v7().to_string();
    let mut imported = draft("幂等导入题干", "幂等导入答案");
    imported.id = Some(stable_id.clone());
    imported.subject_id = subject_id;
    imported.chapter_id = chapter_id;

    let first = save_imported_questions(pool, &[imported.clone()], "test")
        .await
        .unwrap();
    let second = save_imported_questions(pool, &[imported.clone()], "test")
        .await
        .unwrap();
    assert_eq!(first, vec![stable_id.clone()]);
    assert_eq!(second, first);
    let stored_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM questions WHERE id = ?")
        .bind(&stable_id)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(stored_count, 1);

    imported.explanation = rich("<p>修改后的解析</p>", "修改后的解析");
    let conflict = save_imported_questions(pool, &[imported], "test")
        .await
        .unwrap_err();
    assert_eq!(conflict.code, "IMPORT_ID_CONFLICT");
    let stored_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM questions WHERE id = ?")
        .bind(&stable_id)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(stored_count, 1);

    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn manual_duplicate_scan_respects_scope_and_expires_ignored_pairs_after_edit() {
    let root = test_root("duplicate-scan");
    let database = crate::api::open_database(&root, "test").await.unwrap();
    let pool = database.pool();
    let (scope_subject, scope_chapter) =
        insert_test_classification(pool, "范围学科", "范围章节").await;
    let (other_subject, other_chapter) =
        insert_test_classification(pool, "其他学科", "其他章节").await;

    let mut exact_in_scope = draft("交换机的基本转发原理是什么", "根据MAC地址表转发数据帧");
    exact_in_scope.subject_id = scope_subject.clone();
    exact_in_scope.chapter_id = scope_chapter.clone();
    let exact_first = save_question(pool, &exact_in_scope, "test").await.unwrap();

    let mut exact_outside = exact_in_scope.clone();
    exact_outside.subject_id = other_subject.clone();
    exact_outside.chapter_id = other_chapter.clone();
    let exact_second = save_question(pool, &exact_outside, "test").await.unwrap();

    let mut suspected_in_scope = draft(
        "某学校网络管理员需要为教学楼配置访问控制策略并限制访客访问服务器",
        "在边界设备配置访问控制列表并只允许指定网段",
    );
    suspected_in_scope.subject_id = scope_subject.clone();
    suspected_in_scope.chapter_id = scope_chapter.clone();
    let suspected_first = save_question(pool, &suspected_in_scope, "test")
        .await
        .unwrap();

    let mut suspected_outside = draft(
        "某学校网络管理员需要为教学楼配置访问控制策略并禁止访客访问服务器",
        "在边界设备配置访问控制列表并只允许指定网段",
    );
    suspected_outside.subject_id = other_subject;
    suspected_outside.chapter_id = other_chapter;
    let suspected_second = save_question(pool, &suspected_outside, "test")
        .await
        .unwrap();

    let request = QuestionDuplicateScanRequestApi {
        unassigned_unit: false,
        unit_id: None,
        subject_id: scope_subject,
        chapter_id: Some(scope_chapter),
    };
    let missing_scope_error = scan_question_duplicates(
        pool,
        &QuestionDuplicateScanRequestApi {
            unassigned_unit: false,
            unit_id: None,
            subject_id: Uuid::now_v7().to_string(),
            chapter_id: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(missing_scope_error.code, "DUPLICATE_SCAN_SCOPE_NOT_FOUND");
    let initial = scan_question_duplicates(pool, &request).await.unwrap();
    assert_eq!(initial.scanned_question_count, 2);
    assert_eq!(initial.compared_question_count, 4);
    assert!(initial.exact_groups.iter().any(|group| {
        let ids = group
            .members
            .iter()
            .map(|member| member.id.as_str())
            .collect::<HashSet<_>>();
        ids.contains(exact_first.id.as_str()) && ids.contains(exact_second.id.as_str())
    }));
    let exact_ignore_error = ignore_question_duplicate(
        pool,
        &IgnoreQuestionDuplicateRequestApi {
            first_question_id: exact_first.id.clone(),
            first_content_version: exact_first.content_version,
            second_question_id: exact_second.id.clone(),
            second_content_version: exact_second.content_version,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(exact_ignore_error.code, "DUPLICATE_PAIR_EXACT");
    let suspected_group = initial
        .suspected_groups
        .iter()
        .find(|group| {
            let ids = group
                .members
                .iter()
                .map(|member| member.id.as_str())
                .collect::<HashSet<_>>();
            ids.contains(suspected_first.id.as_str()) && ids.contains(suspected_second.id.as_str())
        })
        .expect("the similar cross-scope pair should be reported");
    assert!(suspected_group.similarity_percent >= SUSPECTED_DUPLICATE_THRESHOLD_PERCENT);

    ignore_question_duplicate(
        pool,
        &IgnoreQuestionDuplicateRequestApi {
            first_question_id: suspected_first.id.clone(),
            first_content_version: suspected_first.content_version,
            second_question_id: suspected_second.id.clone(),
            second_content_version: suspected_second.content_version,
        },
    )
    .await
    .unwrap();
    let ignored = scan_question_duplicates(pool, &request).await.unwrap();
    assert!(!ignored.suspected_groups.iter().any(|group| {
        group
            .members
            .iter()
            .any(|member| member.id == suspected_first.id)
            && group
                .members
                .iter()
                .any(|member| member.id == suspected_second.id)
    }));

    suspected_outside.question_id = Some(suspected_second.id.clone());
    suspected_outside.base_content_version = Some(suspected_second.content_version);
    suspected_outside.stem = rich(
        "某学校网络管理员需要为教学楼配置访问控制策略并阻止访客访问服务器",
        "某学校网络管理员需要为教学楼配置访问控制策略并阻止访客访问服务器",
    );
    save_question(pool, &suspected_outside, "test")
        .await
        .unwrap();
    let stale_ignore_error = ignore_question_duplicate(
        pool,
        &IgnoreQuestionDuplicateRequestApi {
            first_question_id: suspected_first.id.clone(),
            first_content_version: suspected_first.content_version,
            second_question_id: suspected_second.id.clone(),
            second_content_version: suspected_second.content_version,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(stale_ignore_error.code, "DUPLICATE_PAIR_STALE");
    let after_edit = scan_question_duplicates(pool, &request).await.unwrap();
    assert!(after_edit.suspected_groups.iter().any(|group| {
        group
            .members
            .iter()
            .any(|member| member.id == suspected_first.id)
            && group
                .members
                .iter()
                .any(|member| member.id == suspected_second.id)
    }));

    database.close().await;
    drop(database);
    remove_test_root(&root).await;
}
#[test]
fn acceptance_different_formula_questions_are_not_exact_duplicates() {
    let mut first = draft("求导：", "结果为：");
    first.stem.html =
        "<p>求导：<span class=\"math-node\" data-latex=\"x^2\">x^2</span></p>".to_owned();
    first.answer.html =
        "<p>结果为：<span class=\"math-node\" data-latex=\"2x\">2x</span></p>".to_owned();
    let mut second = first.clone();
    second.stem.html =
        "<p>求导：<span class=\"math-node\" data-latex=\"x^3\">x^3</span></p>".to_owned();
    second.answer.html =
        "<p>结果为：<span class=\"math-node\" data-latex=\"3x^2\">3x^2</span></p>".to_owned();
    let request = QuestionDuplicateBatchRequestApi {
        items: vec![
            super::super::models::QuestionDuplicateBatchEntryApi {
                client_id: "first".to_owned(),
                draft: first,
            },
            super::super::models::QuestionDuplicateBatchEntryApi {
                client_id: "second".to_owned(),
                draft: second,
            },
        ],
        mode: Some("import".to_owned()),
        scan_id: None,
    };
    let result = check_import_duplicates(&request, None).unwrap();
    println!(
        "DIFFERENT_FORMULAS: status={}, similarity={}",
        result.items[1].check.status,
        result.items[1]
            .check
            .candidate
            .as_ref()
            .map(|candidate| candidate.similarity_percent)
            .unwrap_or(0)
    );
    assert_ne!(
        result.items[1].check.status, "exact",
        "x^2 and x^3 have different answers and must not be exact duplicates"
    );
}

#[test]
fn acceptance_math_only_content_is_valid() {
    let content = rich(
        "<p><span class=\"math-node\" data-latex=\"x^2\">x^2</span></p>",
        "",
    );
    let result = validate_rich_content("答案", &content, false);
    println!("MATH_ONLY_VALIDATION: {:?}", result);
    assert!(
        result.is_ok(),
        "A visible formula must be accepted as a nonempty answer"
    );
}

#[test]
fn acceptance_different_managed_images_are_not_exact_duplicates() {
    let mut first = draft("观察下图，选择正确选项。", "A");
    first.stem.html = format!(
        "<p>观察下图，选择正确选项。<img data-resource-id=\"{}\"></p>",
        Uuid::now_v7()
    );
    let mut second = first.clone();
    second.stem.html = format!(
        "<p>观察下图，选择正确选项。<img data-resource-id=\"{}\"></p>",
        Uuid::now_v7()
    );
    assert_ne!(
        normalized_fingerprint(&first),
        normalized_fingerprint(&second),
        "Different figures must not share an exact-duplicate fingerprint"
    );
}
#[tokio::test]
async fn history_restores_as_new_version_and_preserves_old_image_references() {
    use super::super::question_history as history;
    let root = test_root("question-history");
    let db = crate::api::open_database(&root, "test").await.unwrap();
    let pool = db.pool();
    let (subject, chapter) = insert_test_classification(pool, "历史", "图片").await;
    let resource = Uuid::now_v7().to_string();
    sqlx::query("INSERT INTO resources(id,sha256,resource_kind,mime_type,storage_rel_path,byte_size,created_at_ms) VALUES(?,zeroblob(32),'image','image/png','images/history.png',1,1)").bind(&resource).execute(pool).await.unwrap();
    let mut original = draft("旧题干", "旧答案");
    original.subject_id = subject;
    original.chapter_id = chapter;
    original.stem = rich(
        &format!("<p>旧图<img data-resource-id=\"{resource}\"></p>"),
        "旧图",
    );
    let first = save_question(pool, &original, "test").await.unwrap();
    let entry = history::list(pool, &first.id).await.unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut edit = original.clone();
    edit.question_id = Some(first.id.clone());
    edit.base_content_version = Some(1);
    edit.stem = rich("<p>新题干</p>", "新题干");
    edit.answer = rich("<p>新答案</p>", "新答案");
    let second = save_question(pool, &edit, "test").await.unwrap();
    assert_eq!(second.content_version, 2);
    let refs:i64=sqlx::query_scalar("SELECT COUNT(*) FROM resource_all_refs WHERE resource_id=? AND owner_kind='question_history'").bind(&resource).fetch_one(pool).await.unwrap();
    assert!(refs > 0);
    assert_eq!(
        history::restore(pool, &entry, 1, "test")
            .await
            .unwrap_err()
            .code,
        "CONTENT_CONFLICT"
    );
    let restored = history::restore(pool, &entry, 2, "test").await.unwrap();
    assert_eq!(restored.content_version, 3);
    assert_eq!(restored.answer.plain_text, "旧答案");
    assert!(restored.stem.html.contains(&resource));
    assert_eq!(history::list(pool, &first.id).await.unwrap().len(), 3);
    db.close().await;
    drop(db);
    remove_test_root(&root).await;
}
#[tokio::test]
async fn history_restores_unit_only_changes_and_unassigned_snapshots() {
    use super::super::{question_history as history, taxonomy};
    let root = test_root("history-unit-restore");
    let db = crate::api::open_database(&root, "test").await.unwrap();
    let pool = db.pool();
    let (subject, chapter) = insert_test_classification(pool, "语文", "阅读").await;
    let mut change = draft("相同题干", "相同答案");
    change.subject_id = subject;
    change.chapter_id = chapter.clone();
    let original = save_question(pool, &change, "test").await.unwrap();
    change.question_id = Some(original.id.clone());
    for (version, name) in [(1, "第一单元"), (2, "第二单元")] {
        change.base_content_version = Some(version);
        change.unit_id = Some(
            taxonomy::create_unit(pool, &chapter, name, "test")
                .await
                .unwrap(),
        );
        save_question(pool, &change, "test").await.unwrap();
    }
    let entries = history::list(pool, &original.id).await.unwrap();
    assert_eq!(entries.len(), 3);
    for (index, expected_name, current_version) in [(1, Some("第一单元"), 3), (2, None, 4)] {
        let id = entries[index]["id"].as_str().unwrap();
        let snapshot = history::detail(pool, id).await.unwrap();
        let restored = history::restore(pool, id, current_version, "test")
            .await
            .unwrap();
        assert_eq!(snapshot.unit_name.as_deref(), expected_name);
        assert_eq!(restored.unit_id, snapshot.unit_id);
        assert_eq!(restored.unit_name, snapshot.unit_name);
        assert_eq!(restored.content_version, current_version + 1);
    }
    db.close().await;
    drop(db);
    remove_test_root(&root).await;
}
#[tokio::test]
async fn batch_undo_restores_every_item_and_refuses_later_usage_atomically() {
    use super::super::question_history as history;
    let root = test_root("batch-undo");
    let db = crate::api::open_database(&root, "test").await.unwrap();
    let pool = db.pool();
    let (subject, chapter) = insert_test_classification(pool, "撤销", "章节").await;
    let tag = insert_test_tag(pool, "原标签").await;
    let mut value = draft("题干", "答案");
    value.subject_id = subject;
    value.chapter_id = chapter;
    value.tag_ids = vec![tag.clone()];
    let first = save_question(pool, &value, "test").await.unwrap();
    let second = save_question(pool, &value, "test").await.unwrap();
    let request:QuestionBatchEditRequestApi=serde_json::from_value(serde_json::json!({"questions":[{"id":first.id,"expectedContentVersion":1},{"id":second.id,"expectedContentVersion":1}],"classification":null,"usageOperation":"reset_never","tagOperation":{"mode":"replace","tagIds":[]}})).unwrap();
    let receipt = batch_edit_questions(pool, &request, "test").await.unwrap();
    let id = receipt.undo_id.unwrap();
    sqlx::query("UPDATE questions SET last_used_at_ms=123 WHERE id=?")
        .bind(&second.id)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        history::undo(pool, &id, "test").await.unwrap_err().code,
        "CONTENT_CONFLICT"
    );
    assert!(
        get_question(pool, &first.id)
            .await
            .unwrap()
            .unwrap()
            .tags
            .is_empty()
    );
    sqlx::query("UPDATE questions SET last_used_at_ms=NULL WHERE id=?")
        .bind(&second.id)
        .execute(pool)
        .await
        .unwrap();
    history::undo(pool, &id, "test").await.unwrap();
    for q in [&first, &second] {
        let result = get_question(pool, &q.id).await.unwrap().unwrap();
        assert_eq!(result.tags[0].id, tag);
        assert_eq!(result.content_version, 3)
    }
    assert!(history::undo(pool, &id, "test").await.is_err());
    db.close().await;
    drop(db);
    remove_test_root(&root).await;
}
#[tokio::test]
async fn saved_filter_persists_conditions_without_copying_candidates() {
    use super::super::question_history as history;
    let root = test_root("saved-filter");
    let db = crate::api::open_database(&root, "test").await.unwrap();
    let pool = db.pool();
    let (subject, chapter) = insert_test_classification(pool, "筛选", "章节").await;
    let filters: QuestionFiltersApi = serde_json::from_value(
        serde_json::json!({"keyword":"动态题","subjectId":subject,"page":9}),
    )
    .unwrap();
    history::save_filter(pool, "常用", filters).await.unwrap();
    let presets = history::filters(pool).await.unwrap();
    assert_eq!(presets[0]["filters"]["page"], 1);
    let filters: QuestionFiltersApi =
        serde_json::from_value(presets[0]["filters"].clone()).unwrap();
    assert_eq!(list_questions(pool, &filters).await.unwrap().total, 0);
    let mut value = draft("动态题", "答案");
    value.subject_id = subject;
    value.chapter_id = chapter;
    save_question(pool, &value, "test").await.unwrap();
    assert_eq!(list_questions(pool, &filters).await.unwrap().total, 1);
    history::delete_filter(pool, presets[0]["id"].as_str().unwrap())
        .await
        .unwrap();
    assert!(history::filters(pool).await.unwrap().is_empty());
    db.close().await;
    drop(db);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn set_deleted_and_permanently_delete_enforce_state_predicates_uuid_and_batching() {
    let root = test_root("delete-state-and-batching");
    let db = crate::api::open_database(&root, "test").await.unwrap();
    let pool = db.pool();
    let (subject, chapter) = insert_test_classification(pool, "回收站", "分批").await;

    let mut first_draft = draft("第一道测试题", "答案一");
    first_draft.subject_id = subject.clone();
    first_draft.chapter_id = chapter.clone();
    let first = save_question(pool, &first_draft, "test").await.unwrap();

    let mut second_draft = draft("第二道测试题", "答案二");
    second_draft.subject_id = subject;
    second_draft.chapter_id = chapter;
    let second = save_question(pool, &second_draft, "test").await.unwrap();

    // 对活跃题执行恢复操作不应改动其 updated_at_ms
    sqlx::query("UPDATE questions SET updated_at_ms = 12345 WHERE id = ?")
        .bind(&first.id)
        .execute(pool)
        .await
        .unwrap();
    set_deleted(pool, std::slice::from_ref(&first.id), false, "test")
        .await
        .unwrap();
    let state_after_noop_restore: (Option<i64>, i64) =
        sqlx::query_as("SELECT deleted_at_ms, updated_at_ms FROM questions WHERE id = ?")
            .bind(&first.id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(state_after_noop_restore, (None, 12_345));

    // 对已进入回收站的题目重复移入回收站不应改写其 deleted_at_ms 或 updated_at_ms
    set_deleted(pool, std::slice::from_ref(&first.id), true, "test")
        .await
        .unwrap();
    sqlx::query("UPDATE questions SET deleted_at_ms = 54321, updated_at_ms = 54321 WHERE id = ?")
        .bind(&first.id)
        .execute(pool)
        .await
        .unwrap();
    set_deleted(pool, std::slice::from_ref(&first.id), true, "test")
        .await
        .unwrap();
    let state_after_noop_recycle: (Option<i64>, i64) =
        sqlx::query_as("SELECT deleted_at_ms, updated_at_ms FROM questions WHERE id = ?")
            .bind(&first.id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(state_after_noop_recycle, (Some(54_321), 54_321));

    // 非法或非规范 UUID 必须被明确拒绝
    assert_eq!(
        set_deleted(pool, &["not-a-uuid".to_owned()], true, "test")
            .await
            .unwrap_err()
            .code,
        "VALIDATION_ERROR"
    );
    assert_eq!(
        permanently_delete(pool, &[first.id.to_uppercase()], "test")
            .await
            .unwrap_err()
            .code,
        "VALIDATION_ERROR"
    );

    // 超过 500 条 ID（含重复）跨批次执行：first 在首批（已删不重复改写），second 在次批（被移入回收站）
    let mut batch_ids = Vec::with_capacity(506);
    batch_ids.push(first.id.clone());
    batch_ids.push(first.id.clone());
    for _ in 0..503 {
        batch_ids.push(Uuid::now_v7().to_string());
    }
    batch_ids.push(second.id.clone());

    set_deleted(pool, &batch_ids, true, "test").await.unwrap();
    let first_after_batch: (Option<i64>, i64) =
        sqlx::query_as("SELECT deleted_at_ms, updated_at_ms FROM questions WHERE id = ?")
            .bind(&first.id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(first_after_batch, (Some(54_321), 54_321));
    let second_deleted_at: Option<i64> =
        sqlx::query_scalar("SELECT deleted_at_ms FROM questions WHERE id = ?")
            .bind(&second.id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(second_deleted_at.is_some());

    let recycle_log: String = sqlx::query_scalar(
        "SELECT details_json FROM operation_logs WHERE action = 'question.recycle' \
         ORDER BY rowid DESC LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let recycle_details: serde_json::Value = serde_json::from_str(&recycle_log).unwrap();
    assert_eq!(recycle_details["requestedCount"], 505);
    assert_eq!(recycle_details["affectedCount"], 1);

    // 跨批次永久删除两道回收站题目
    permanently_delete(pool, &batch_ids, "test").await.unwrap();
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM questions WHERE id IN (?, ?)")
        .bind(&first.id)
        .bind(&second.id)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(remaining, 0);

    let delete_log: String = sqlx::query_scalar(
        "SELECT details_json FROM operation_logs WHERE action = 'question.delete_permanently' \
         ORDER BY rowid DESC LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let delete_details: serde_json::Value = serde_json::from_str(&delete_log).unwrap();
    assert_eq!(delete_details["requestedCount"], 505);
    assert_eq!(delete_details["deletedCount"], 2);

    db.close().await;
    drop(db);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn draft_question_id_rejects_non_canonical_uppercase_uuid_across_save_and_duplicate_checks() {
    let root = test_root("canonical-draft-question-id");
    let db = crate::api::open_database(&root, "test").await.unwrap();
    let pool = db.pool();
    let (subject, chapter) = insert_test_classification(pool, "数学", "规范标识").await;

    let mut base_draft = draft("求函数 f(x)=x^2 的导数", "2x");
    base_draft.subject_id = subject;
    base_draft.chapter_id = chapter;
    let saved = save_question(pool, &base_draft, "test").await.unwrap();

    let mut uppercase_draft = base_draft.clone();
    uppercase_draft.question_id = Some(saved.id.to_uppercase());
    uppercase_draft.base_content_version = Some(saved.content_version);

    // 1. 单题查重拒绝大写 UUID（防止 SQL <> 比较漏排除自身）
    let single_err = check_question_duplicate(pool, &uppercase_draft)
        .await
        .expect_err("uppercase draft.question_id must be rejected in single duplicate check");
    assert_eq!(single_err.code, "VALIDATION_ERROR");

    // 2. 批量查重拒绝大写 UUID
    let batch_err = check_question_duplicates_batch(
        pool,
        &QuestionDuplicateBatchRequestApi {
            items: vec![crate::api::models::QuestionDuplicateBatchEntryApi {
                client_id: Uuid::now_v7().to_string(),
                draft: uppercase_draft.clone(),
            }],
            mode: Some("full".to_owned()),
            scan_id: None,
        },
    )
    .await
    .expect_err("uppercase draft.question_id must be rejected in batch duplicate check");
    assert_eq!(batch_err.code, "VALIDATION_ERROR");

    // 3. 保存更新拒绝大写 UUID
    let save_err = save_question(pool, &uppercase_draft, "test")
        .await
        .expect_err("uppercase draft.question_id must be rejected in save_question");
    assert_eq!(save_err.code, "VALIDATION_ERROR");

    // 4. 规范小写 UUID 在三处均正常通过
    let mut canonical_draft = base_draft;
    canonical_draft.question_id = Some(saved.id.clone());
    canonical_draft.base_content_version = Some(saved.content_version);
    let check = check_question_duplicate(pool, &canonical_draft)
        .await
        .unwrap();
    assert_eq!(check.status, "none");

    let batch_check = check_question_duplicates_batch(
        pool,
        &QuestionDuplicateBatchRequestApi {
            items: vec![crate::api::models::QuestionDuplicateBatchEntryApi {
                client_id: Uuid::now_v7().to_string(),
                draft: canonical_draft.clone(),
            }],
            mode: Some("full".to_owned()),
            scan_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(batch_check.items.len(), 1);
    assert_eq!(batch_check.items[0].check.status, "none");

    canonical_draft.answer = rich("<p>f'(x)=2x</p>", "f'(x)=2x");
    let updated = save_question(pool, &canonical_draft, "test").await.unwrap();
    assert_eq!(updated.id, saved.id);
    assert_eq!(updated.content_version, saved.content_version + 1);

    db.close().await;
    drop(db);
    remove_test_root(&root).await;
}

#[tokio::test]
async fn canonical_unit_id_transactional_ignore_and_cross_question_option_id_conflict() {
    let root = test_root("unit-id-ignore-option-pk");
    let db = crate::api::open_database(&root, "test").await.unwrap();
    let pool = db.pool();
    let (subject, chapter) = insert_test_classification(pool, "物理", "力学").await;
    let unit_id = crate::api::taxonomy::create_unit(pool, &chapter, "牛顿定律", "test")
        .await
        .unwrap();

    let mut first_draft = draft(
        "质量为 2kg 的物体在 6N 合外力作用下的加速度是多少",
        "3 m/s^2",
    );
    first_draft.subject_id = subject.clone();
    first_draft.chapter_id = chapter.clone();
    first_draft.unit_id = Some(unit_id.clone());
    let first = save_question(pool, &first_draft, "test").await.unwrap();

    let mut second_draft = draft(
        "质量为 2kg 的物体在 8N 合外力作用下的加速度是多少",
        "4 m/s^2",
    );
    second_draft.subject_id = subject.clone();
    second_draft.chapter_id = chapter.clone();
    second_draft.unit_id = Some(unit_id.clone());
    let second = save_question(pool, &second_draft, "test").await.unwrap();

    // 1. 查重扫描必须拒绝非规范大写与无连字符 unit_id，接受规范小写 unit_id
    for bad_unit in [unit_id.to_uppercase(), unit_id.replace('-', "")] {
        let err = scan_question_duplicates_with_cancel(
            pool,
            &QuestionDuplicateScanRequestApi {
                subject_id: subject.clone(),
                chapter_id: Some(chapter.clone()),
                unit_id: Some(bad_unit),
                unassigned_unit: false,
            },
            None,
        )
        .await
        .expect_err("non-canonical unit_id must be rejected");
        assert_eq!(err.code, "VALIDATION_ERROR");
    }
    let scan_ok = scan_question_duplicates_with_cancel(
        pool,
        &QuestionDuplicateScanRequestApi {
            subject_id: subject.clone(),
            chapter_id: Some(chapter.clone()),
            unit_id: Some(unit_id),
            unassigned_unit: false,
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(scan_ok.scanned_question_count, 2);

    // 2. ignore_question_duplicate 在同一事务内校验版本并提交忽略记录
    let stale_err = ignore_question_duplicate(
        pool,
        &IgnoreQuestionDuplicateRequestApi {
            first_question_id: first.id.clone(),
            first_content_version: first.content_version + 1,
            second_question_id: second.id.clone(),
            second_content_version: second.content_version,
        },
    )
    .await
    .expect_err("stale content version must be rejected");
    assert_eq!(stale_err.code, "DUPLICATE_PAIR_STALE");

    let ignore_req = IgnoreQuestionDuplicateRequestApi {
        first_question_id: first.id,
        first_content_version: first.content_version,
        second_question_id: second.id,
        second_content_version: second.content_version,
    };
    ignore_question_duplicate(pool, &ignore_req).await.unwrap();
    ignore_question_duplicate(pool, &ignore_req).await.unwrap();
    let ignore_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM question_duplicate_ignores")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(ignore_count, 1);

    // 3. 跨题目复用已有 question_options.id 主键必须映射为 VALIDATION_ERROR 而非 DATABASE_ERROR
    let shared_option_id = Uuid::now_v7().to_string();
    let mut choice_a = draft("下列哪个量是标量？", "A");
    choice_a.question_type = "single_choice".to_owned();
    choice_a.subject_id = subject.clone();
    choice_a.chapter_id = chapter.clone();
    choice_a.options = vec![
        QuestionOptionApi {
            id: shared_option_id.clone(),
            position: 0,
            content: rich("<p>质量</p>", "质量"),
        },
        QuestionOptionApi {
            id: Uuid::now_v7().to_string(),
            position: 1,
            content: rich("<p>速度</p>", "速度"),
        },
    ];
    save_question(pool, &choice_a, "test").await.unwrap();

    let mut choice_b = draft("下列哪个量是矢量？", "B");
    choice_b.question_type = "single_choice".to_owned();
    choice_b.subject_id = subject;
    choice_b.chapter_id = chapter;
    choice_b.options = vec![
        QuestionOptionApi {
            id: shared_option_id,
            position: 0,
            content: rich("<p>时间</p>", "时间"),
        },
        QuestionOptionApi {
            id: Uuid::now_v7().to_string(),
            position: 1,
            content: rich("<p>加速度</p>", "加速度"),
        },
    ];
    let pk_err = save_question(pool, &choice_b, "test")
        .await
        .expect_err("reusing another question's option id must map to VALIDATION_ERROR");
    assert_eq!(pk_err.code, "VALIDATION_ERROR");

    db.close().await;
    drop(db);
    remove_test_root(&root).await;
}
include!("office_acceptance.rs");
