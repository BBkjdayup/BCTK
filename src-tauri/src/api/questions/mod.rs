//! 题目查询、写入、查重与批量编辑核心服务。

use std::collections::HashSet;

use uuid::Uuid;

use super::{
    content_identity,
    models::{CommandError, CommandResult, QuestionDraftApi, RichContentApi},
    rich_validation::{RichContentPolicy, rich_content_bytes},
};

mod batch;
mod duplicate;
mod query;
#[cfg(test)]
mod tests;
mod write;

pub use batch::batch_edit_questions;
#[cfg(test)]
use batch::validate_batch_edit_request;
#[cfg(test)]
pub use duplicate::scan_question_duplicates;
#[cfg(test)]
use duplicate::{
    MAX_DUPLICATE_BATCH_ITEMS, MAX_DUPLICATE_CANDIDATES, MAX_SIMILARITY_FIELD_CHARS,
    SUSPECTED_DUPLICATE_THRESHOLD_PERCENT, character_bigram_dice_percent, check_import_duplicates,
    ensure_duplicate_scan_active, normalized_fingerprint, similarity_text_from_draft,
};
pub use duplicate::{
    cancel_question_duplicate_scan, check_question_duplicate, check_question_duplicates_batch,
    ignore_question_duplicate, scan_question_duplicates_with_cancel,
};
pub use query::{
    get_question, get_question_stem_summaries, list_question_summaries, list_questions,
};
pub(crate) use query::{list_active_questions_for_export, load_questions_by_ids};
#[cfg(test)]
use write::validate_imported_question_overwrite_request;
pub use write::{
    permanently_delete, save_imported_question_overwrites, save_imported_questions, save_question,
    set_deleted,
};

const MAX_TOTAL_CONTENT_BYTES: usize = 12 * 1024 * 1024;
const MAX_OPTIONS: usize = 26;
pub(super) const MAX_TAGS: usize = 100;
const MAX_BATCH_EDIT_QUESTIONS: usize = 500;
const MAX_IMPORTED_QUESTION_OVERWRITES: usize = 100;
fn parse_rich(json: &str) -> CommandResult<RichContentApi> {
    serde_json::from_str(json).map_err(|error| {
        CommandError::new("CONTENT_CORRUPTED", format!("题目富内容无法读取：{error}"))
    })
}

fn validate_choice_answer(draft: &QuestionDraftApi, behavior: &str) -> CommandResult<()> {
    let judgment = draft.question_type == "true_false";
    let unmatched = || CommandError::validation("判断题答案未能唯一匹配当前选项，请对照原题修正。");
    let Some(text) = content_identity::plain_choice_answer(&draft.answer) else {
        return if judgment { Err(unmatched()) } else { Ok(()) };
    };
    let polarity = |text: &str| match super::choice_answer::fold_width(text)
        .trim()
        .to_lowercase()
        .as_str()
    {
        "正确" | "对" | "是" | "√" | "✓" | "true" => Some(true),
        "错误" | "错" | "否" | "×" | "✕" | "false" => Some(false),
        _ => None,
    };
    if judgment && let Some(expected) = polarity(&text) {
        let matches = draft
            .options
            .iter()
            .filter_map(|o| content_identity::plain_choice_answer(&o.content))
            .filter(|v| polarity(v) == Some(expected))
            .take(2)
            .count();
        return if matches == 1 {
            Ok(())
        } else {
            Err(unmatched())
        };
    }
    let option_count = draft.options.len();
    let Some(labels) = super::choice_answer::positions(&text, option_count) else {
        if judgment
            && draft
                .options
                .iter()
                .filter_map(|o| content_identity::plain_choice_answer(&o.content))
                .filter(|v| v.trim() == text.trim())
                .take(2)
                .count()
                != 1
        {
            return Err(unmatched());
        }
        return Ok(());
    };
    if behavior == "single_choice"
        && labels.len() > 1
        && super::choice_answer::word_literal(&text)
        && draft
            .options
            .iter()
            .filter(|option| {
                content_identity::plain_choice_answer(&option.content)
                    .is_some_and(|value| value.trim() == text.trim())
            })
            .take(2)
            .count()
            == 1
    {
        return Ok(());
    }
    if labels.iter().any(|&i| i >= option_count) {
        return Err(CommandError::validation(
            "答案引用了不存在的选项，请对照原题修正。",
        ));
    }
    if labels.iter().collect::<HashSet<_>>().len() != labels.len() {
        return Err(CommandError::validation(
            "答案含有重复的选项，请对照原题修正。",
        ));
    }
    if behavior == "single_choice" && labels.len() > 1 {
        return Err(CommandError::validation(
            "单选题只能有一个正确选项，请修正答案或改为多选题。",
        ));
    }
    Ok(())
}

fn validate_draft(draft: &QuestionDraftApi, behavior: &str) -> CommandResult<()> {
    if draft.answer_review_required {
        return Err(CommandError::validation("选项已变化，请先核对并确认答案。"));
    }
    if draft.options.len() > MAX_OPTIONS {
        return Err(CommandError::validation(format!(
            "一道题最多允许 {MAX_OPTIONS} 个选项。"
        )));
    }
    if draft.tag_ids.len() > MAX_TAGS {
        return Err(CommandError::validation(format!(
            "一道题最多允许 {MAX_TAGS} 个标签。"
        )));
    }
    validate_rich_content("题干", &draft.stem, false)?;
    validate_rich_content("答案", &draft.answer, false)?;
    validate_rich_content("解析", &draft.explanation, true)?;
    for (index, option) in draft.options.iter().enumerate() {
        validate_rich_content(&format!("选项 {}", index + 1), &option.content, false)?;
    }
    if matches!(behavior, "single_choice" | "multiple_choice") {
        if draft.options.len() < 2
            || draft
                .options
                .iter()
                .any(|option| !content_identity::has_content(&option.content))
        {
            return Err(CommandError::validation("选择题至少需要两个非空选项。"));
        }
        validate_choice_answer(draft, behavior)?;
    } else if !draft.options.is_empty() {
        return Err(CommandError::validation("非选择题不能保存选择题选项。"));
    }
    let unique_tag_count = draft.tag_ids.iter().collect::<HashSet<_>>().len();
    if unique_tag_count != draft.tag_ids.len() {
        return Err(CommandError::validation("同一道题不能重复选择同一个标签。"));
    }
    let total_bytes = rich_content_bytes(&draft.stem)
        .saturating_add(rich_content_bytes(&draft.answer))
        .saturating_add(rich_content_bytes(&draft.explanation))
        .saturating_add(
            draft
                .options
                .iter()
                .map(|option| rich_content_bytes(&option.content))
                .sum::<usize>(),
        );
    if total_bytes > MAX_TOTAL_CONTENT_BYTES {
        return Err(CommandError::validation(format!(
            "题目内容合计超过 {} MB 的安全上限，请压缩图片或拆分内容。",
            MAX_TOTAL_CONTENT_BYTES / 1024 / 1024
        )));
    }
    Ok(())
}

fn validate_rich_content(
    label: &str,
    content: &RichContentApi,
    allow_empty: bool,
) -> CommandResult<()> {
    super::rich_validation::validate_rich_content(
        label,
        content,
        RichContentPolicy::Question { allow_empty },
    )
}

pub(crate) fn canonical_uuid(value: &str, label: &str) -> CommandResult<String> {
    if let Some(canonical) = crate::infra::parse_strict_canonical_uuid(value) {
        return Ok(canonical);
    }
    if Uuid::parse_str(value).is_ok() {
        return Err(CommandError::validation(format!(
            "{label}格式无效，请刷新后重试。"
        )));
    }
    Err(CommandError::validation(format!(
        "{label}无效，请刷新后重试。"
    )))
}

fn validate_and_dedup_question_ids(ids: &[String]) -> CommandResult<Vec<String>> {
    let mut seen = HashSet::with_capacity(ids.len());
    let mut normalized = Vec::with_capacity(ids.len());
    for id in ids {
        let canonical = canonical_uuid(id, "题目标识")?;
        if seen.insert(canonical.clone()) {
            normalized.push(canonical);
        }
    }
    Ok(normalized)
}
