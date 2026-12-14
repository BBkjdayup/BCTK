//! 单题、批量导入与全库扫描查重、相似度评估与忽略对管理逻辑。

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    ops::Bound::{Excluded, Unbounded},
    sync::{Mutex, OnceLock},
};

use sha2::{Digest, Sha256};
use sqlx::{FromRow, QueryBuilder, Sqlite, SqlitePool};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use crate::{
    api::{
        content_identity,
        models::{
            CommandError, CommandResult, IgnoreQuestionDuplicateRequestApi,
            ImportedQuestionOverwriteRequestApi, QuestionDraftApi,
            QuestionDuplicateBatchItemResultApi, QuestionDuplicateBatchRequestApi,
            QuestionDuplicateBatchResultApi, QuestionDuplicateCandidateApi,
            QuestionDuplicateCheckApi, QuestionDuplicateGroupApi, QuestionDuplicateMemberApi,
            QuestionDuplicateScanRequestApi, QuestionDuplicateScanResultApi,
        },
        question_types,
    },
    infra::{lower_hex, now_millis_i64 as now_millis},
};

use super::{canonical_uuid, validate_draft};

pub(super) const MAX_DUPLICATE_CANDIDATES: usize = 256;
pub(super) const MAX_DUPLICATE_BATCH_ITEMS: usize = 100;
const MAX_IMPORT_DUPLICATE_BATCH_ITEMS: usize = 5_000;
const MAX_DUPLICATE_PROFILE_CACHE: usize = 1_024;
pub(super) const MAX_SIMILARITY_FIELD_CHARS: usize = 8_192;
const DUPLICATE_STEM_PREVIEW_CHARS: usize = 160;
pub(super) const SUSPECTED_DUPLICATE_THRESHOLD_PERCENT: u32 = 82;
const SIMILARITY_METHOD: &str = "nfkc_char_bigram_dice_v1";
const MAX_DUPLICATE_SCAN_SCOPE_QUESTIONS: usize = 5_000;
const MAX_REMEMBERED_CANCELLED_DUPLICATE_SCANS: usize = 256;

static CANCELLED_DUPLICATE_SCANS: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();

pub fn cancel_question_duplicate_scan(scan_id: &str) -> CommandResult<()> {
    let scan_id = canonical_uuid(scan_id, "重复检查任务标识")?;
    let mut cancelled = CANCELLED_DUPLICATE_SCANS
        .get_or_init(|| Mutex::new(VecDeque::new()))
        .lock()
        .map_err(|_| CommandError::database("重复检查取消状态暂时不可用。"))?;
    if !cancelled.contains(&scan_id) {
        cancelled.push_back(scan_id);
        while cancelled.len() > MAX_REMEMBERED_CANCELLED_DUPLICATE_SCANS {
            cancelled.pop_front();
        }
    }
    Ok(())
}

pub(super) fn ensure_duplicate_scan_active(scan_id: Option<&str>) -> CommandResult<()> {
    let Some(scan_id) = scan_id else {
        return Ok(());
    };
    let cancelled = CANCELLED_DUPLICATE_SCANS
        .get_or_init(|| Mutex::new(VecDeque::new()))
        .lock()
        .map_err(|_| CommandError::database("重复检查取消状态暂时不可用。"))?;
    if cancelled.iter().any(|cancelled_id| cancelled_id == scan_id) {
        return Err(CommandError::new(
            "DUPLICATE_SCAN_CANCELLED",
            "重复题检查已取消。",
        ));
    }
    Ok(())
}

#[derive(Debug, FromRow)]
struct DuplicateCandidateRow {
    id: String,
    question_type: String,
    stem_plain: String,
    options_plain: String,
    answer_plain: String,
    subject_name: String,
    chapter_name: String,
    content_version: i64,
}

#[derive(Clone, Debug, FromRow)]
struct DuplicateScanMetaRow {
    id: String,
    question_type: String,
    subject_id: String,
    chapter_id: String,
    stem_preview: String,
    subject_name: String,
    chapter_name: String,
    exact_fingerprint: Vec<u8>,
    content_version: i64,
    created_at_ms: i64,
    updated_at_ms: i64,
    similarity_length: i64,
    unit_id: Option<String>,
    unit_name: Option<String>,
}

#[derive(Debug, FromRow)]
struct DuplicateScanTextRow {
    id: String,
    stem_plain: String,
    options_plain: String,
    answer_plain: String,
}

#[derive(Debug, FromRow)]
struct DuplicateIgnoreRow {
    question_id_low: String,
    question_id_high: String,
    content_version_low: i64,
    content_version_high: i64,
}

#[cfg(test)]
pub(super) fn normalized_fingerprint(draft: &QuestionDraftApi) -> Vec<u8> {
    content_identity::fingerprint(draft, &HashMap::new())
}

fn is_duplicate_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'..='\u{000d}'
            | '\u{0020}'
            | '\u{0085}'
            | '\u{00a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
    )
}

fn normalized_similarity_field<'a>(parts: impl IntoIterator<Item = &'a str>) -> Vec<char> {
    let mut raw = String::with_capacity(MAX_SIMILARITY_FIELD_CHARS.min(1_024));
    let mut raw_character_count = 0usize;
    for part in parts {
        for character in part.chars() {
            if raw_character_count == MAX_SIMILARITY_FIELD_CHARS {
                break;
            }
            raw.push(character);
            raw_character_count += 1;
        }
        if raw_character_count == MAX_SIMILARITY_FIELD_CHARS {
            break;
        }
    }
    raw.nfkc()
        .flat_map(char::to_lowercase)
        .filter(|character| !is_duplicate_whitespace(*character))
        .take(MAX_SIMILARITY_FIELD_CHARS)
        .collect()
}

fn bounded_raw_character_count<'a>(parts: impl IntoIterator<Item = &'a str>) -> usize {
    let mut count = 0usize;
    for part in parts {
        count = count.saturating_add(
            part.chars()
                .take(MAX_SIMILARITY_FIELD_CHARS - count)
                .count(),
        );
        if count == MAX_SIMILARITY_FIELD_CHARS {
            break;
        }
    }
    count
}

fn similarity_prefilter_length_from_draft(draft: &QuestionDraftApi) -> usize {
    let normalized = content_identity::normalize_search_fields(draft);
    let draft = &normalized;
    bounded_raw_character_count([draft.stem.plain_text.as_str()])
        .saturating_add(bounded_raw_character_count(
            draft
                .options
                .iter()
                .map(|option| option.content.plain_text.as_str()),
        ))
        .saturating_add(bounded_raw_character_count([draft
            .answer
            .plain_text
            .as_str()]))
}

pub(super) fn similarity_text_from_draft(draft: &QuestionDraftApi) -> Vec<char> {
    let normalized = content_identity::normalize_search_fields(draft);
    let draft = &normalized;
    join_similarity_fields(
        normalized_similarity_field([draft.stem.plain_text.as_str()]),
        normalized_similarity_field(
            draft
                .options
                .iter()
                .map(|option| option.content.plain_text.as_str()),
        ),
        normalized_similarity_field([draft.answer.plain_text.as_str()]),
    )
}

fn similarity_text_from_candidate(candidate: &DuplicateCandidateRow) -> Vec<char> {
    join_similarity_fields(
        normalized_similarity_field([candidate.stem_plain.as_str()]),
        normalized_similarity_field([candidate.options_plain.as_str()]),
        normalized_similarity_field([candidate.answer_plain.as_str()]),
    )
}

fn join_similarity_fields(stem: Vec<char>, options: Vec<char>, answer: Vec<char>) -> Vec<char> {
    let mut combined = Vec::with_capacity(
        stem.len()
            .saturating_add(options.len())
            .saturating_add(answer.len())
            .saturating_add(2),
    );
    combined.extend(stem);
    combined.push('\u{1f}');
    combined.extend(options);
    combined.push('\u{1f}');
    combined.extend(answer);
    combined
}

/// Returns the rounded Sørensen-Dice overlap of Unicode character bigram
/// multisets. NFKC/case/whitespace normalization and per-field limits are
/// applied before this function, making CPU and memory use deterministic.
pub(super) fn character_bigram_dice_percent(left: &[char], right: &[char]) -> u32 {
    if left.is_empty() || right.is_empty() {
        return 0;
    }
    character_bigram_profile_dice_percent(
        &character_bigram_profile(left),
        &character_bigram_profile(right),
    )
}

struct CharacterBigramProfile {
    counts: HashMap<(char, char), u32>,
    total: u64,
}

fn character_bigram_profile(text: &[char]) -> CharacterBigramProfile {
    let mut counts =
        HashMap::<(char, char), u32>::with_capacity(text.len().saturating_sub(1).max(1));
    if text.len() == 1 {
        counts.insert((text[0], '\0'), 1);
    } else {
        for pair in text.windows(2) {
            let count = counts.entry((pair[0], pair[1])).or_insert(0);
            *count = count.saturating_add(1);
        }
    }
    let total = counts.values().map(|count| u64::from(*count)).sum();
    CharacterBigramProfile { counts, total }
}

fn character_bigram_profile_dice_percent(
    left: &CharacterBigramProfile,
    right: &CharacterBigramProfile,
) -> u32 {
    if left.total == 0 || right.total == 0 {
        return 0;
    }
    let shared = left
        .counts
        .iter()
        .map(|(gram, left_count)| {
            u64::from((*left_count).min(right.counts.get(gram).copied().unwrap_or(0)))
        })
        .sum::<u64>();
    let denominator = left.total.saturating_add(right.total);
    u32::try_from(shared.saturating_mul(200).saturating_add(denominator / 2) / denominator)
        .unwrap_or(100)
        .min(100)
}

fn stem_preview(stem: &str) -> String {
    let collapsed = stem.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut characters = collapsed.chars();
    let preview = characters
        .by_ref()
        .take(DUPLICATE_STEM_PREVIEW_CHARS)
        .collect::<String>();
    if characters.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
}

fn duplicate_candidate_api(
    candidate: DuplicateCandidateRow,
    similarity_percent: u32,
) -> QuestionDuplicateCandidateApi {
    QuestionDuplicateCandidateApi {
        id: candidate.id,
        question_type: candidate.question_type,
        stem_preview: stem_preview(&candidate.stem_plain),
        subject_name: candidate.subject_name,
        chapter_name: candidate.chapter_name,
        similarity_percent,
        content_version: candidate.content_version,
        source_kind: None,
        source_ordinal: None,
    }
}

fn duplicate_candidate_from_scan_meta(
    candidate: &DuplicateScanMetaRow,
    similarity_percent: u32,
) -> QuestionDuplicateCandidateApi {
    QuestionDuplicateCandidateApi {
        id: candidate.id.clone(),
        question_type: candidate.question_type.clone(),
        stem_preview: stem_preview(&candidate.stem_preview),
        subject_name: candidate.subject_name.clone(),
        chapter_name: candidate.chapter_name.clone(),
        similarity_percent,
        content_version: candidate.content_version,
        source_kind: Some("question".to_owned()),
        source_ordinal: None,
    }
}

pub(super) fn import_request_hash(draft: &QuestionDraftApi) -> CommandResult<String> {
    let serialized = serde_json::to_vec(draft).map_err(CommandError::database)?;
    Ok(lower_hex(&Sha256::digest(serialized)))
}

pub(super) fn imported_overwrite_request_hash(
    request: &ImportedQuestionOverwriteRequestApi,
) -> CommandResult<String> {
    let mut hasher = Sha256::new();
    hasher.update(b"zhitiku.import-overwrite.v1\0");
    for item in &request.items {
        let client_id = item.client_id.as_bytes();
        hasher.update(
            u64::try_from(client_id.len())
                .unwrap_or(u64::MAX)
                .to_be_bytes(),
        );
        hasher.update(client_id);
        let serialized = serde_json::to_vec(&item.draft).map_err(CommandError::database)?;
        hasher.update(
            u64::try_from(serialized.len())
                .unwrap_or(u64::MAX)
                .to_be_bytes(),
        );
        hasher.update(serialized);
    }
    Ok(lower_hex(&hasher.finalize()))
}

fn no_duplicate_check(evaluated_candidate_count: u32) -> QuestionDuplicateCheckApi {
    QuestionDuplicateCheckApi {
        status: "none".to_owned(),
        candidate: None,
        evaluated_candidate_count,
        suspected_threshold_percent: SUSPECTED_DUPLICATE_THRESHOLD_PERCENT,
        similarity_method: SIMILARITY_METHOD.to_owned(),
    }
}

fn import_item_duplicate_candidate(
    request: &QuestionDuplicateBatchRequestApi,
    index: usize,
    similarity_percent: u32,
) -> QuestionDuplicateCandidateApi {
    let entry = &request.items[index];
    QuestionDuplicateCandidateApi {
        id: entry.client_id.clone(),
        question_type: entry.draft.question_type.clone(),
        stem_preview: stem_preview(&entry.draft.stem.plain_text),
        subject_name: "本批导入".to_owned(),
        chapter_name: format!("第 {} 题", index + 1),
        similarity_percent,
        content_version: 0,
        source_kind: Some("import-item".to_owned()),
        source_ordinal: Some(u32::try_from(index + 1).unwrap_or(u32::MAX)),
    }
}

fn nearest_prior_import_indices(
    target_length: i64,
    prior_by_length: &BTreeMap<i64, Vec<usize>>,
) -> Vec<usize> {
    let mut lower = prior_by_length.range(..=target_length).rev().peekable();
    let mut upper = prior_by_length
        .range((Excluded(target_length), Unbounded))
        .peekable();
    let mut candidates = Vec::with_capacity(MAX_DUPLICATE_CANDIDATES);

    while candidates.len() < MAX_DUPLICATE_CANDIDATES {
        let take_lower = match (lower.peek(), upper.peek()) {
            (Some((lower_length, _)), Some((upper_length, _))) => {
                (**lower_length).abs_diff(target_length) <= (**upper_length).abs_diff(target_length)
            }
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let bucket = if take_lower {
            lower.next().expect("lower length bucket must exist").1
        } else {
            upper.next().expect("upper length bucket must exist").1
        };
        for candidate_index in bucket.iter().rev() {
            candidates.push(*candidate_index);
            if candidates.len() >= MAX_DUPLICATE_CANDIDATES {
                break;
            }
        }
    }
    candidates
}

#[cfg(test)]
pub(super) fn check_import_duplicates(
    request: &QuestionDuplicateBatchRequestApi,
    scan_id: Option<&str>,
) -> CommandResult<QuestionDuplicateBatchResultApi> {
    check_import_duplicates_with_resources(request, scan_id, &HashMap::new())
}

fn check_import_duplicates_with_resources(
    request: &QuestionDuplicateBatchRequestApi,
    scan_id: Option<&str>,
    resource_hashes: &content_identity::ResourceHashes,
) -> CommandResult<QuestionDuplicateBatchResultApi> {
    let mut earlier_by_fingerprint = HashMap::<Vec<u8>, usize>::new();
    let mut prior_by_length = BTreeMap::<i64, Vec<usize>>::new();
    let mut profile_cache = HashMap::<usize, CharacterBigramProfile>::new();
    let mut results = Vec::with_capacity(request.items.len());
    for (index, entry) in request.items.iter().enumerate() {
        ensure_duplicate_scan_active(scan_id)?;
        let fingerprint = content_identity::fingerprint(&entry.draft, resource_hashes);
        let length =
            i64::try_from(similarity_prefilter_length_from_draft(&entry.draft)).unwrap_or(i64::MAX);
        ensure_duplicate_scan_active(scan_id)?;
        let exact_previous = earlier_by_fingerprint.get(&fingerprint).copied();
        let check = if let Some(previous_index) = exact_previous {
            QuestionDuplicateCheckApi {
                status: "exact".to_owned(),
                candidate: Some(import_item_duplicate_candidate(
                    request,
                    previous_index,
                    100,
                )),
                evaluated_candidate_count: 1,
                suspected_threshold_percent: SUSPECTED_DUPLICATE_THRESHOLD_PERCENT,
                similarity_method: SIMILARITY_METHOD.to_owned(),
            }
        } else {
            let candidates = nearest_prior_import_indices(length, &prior_by_length);
            let input_text = similarity_text_from_draft(&entry.draft);
            let input_profile = character_bigram_profile(&input_text);
            ensure_duplicate_scan_active(scan_id)?;
            let mut best: Option<(usize, u32)> = None;
            for (candidate_position, candidate_index) in candidates.iter().enumerate() {
                if candidate_position % 32 == 0 {
                    ensure_duplicate_scan_active(scan_id)?;
                }
                if !profile_cache.contains_key(candidate_index) {
                    if profile_cache.len() >= MAX_DUPLICATE_PROFILE_CACHE {
                        profile_cache.clear();
                    }
                    let text = similarity_text_from_draft(&request.items[*candidate_index].draft);
                    profile_cache.insert(*candidate_index, character_bigram_profile(&text));
                }
                let Some(candidate_profile) = profile_cache.get(candidate_index) else {
                    continue;
                };
                let similarity =
                    character_bigram_profile_dice_percent(&input_profile, candidate_profile);
                if best
                    .as_ref()
                    .is_none_or(|(_, best_similarity)| similarity > *best_similarity)
                {
                    best = Some((*candidate_index, similarity));
                }
            }
            if profile_cache.len() >= MAX_DUPLICATE_PROFILE_CACHE {
                profile_cache.clear();
            }
            profile_cache.insert(index, input_profile);
            if let Some((candidate_index, similarity)) =
                best.filter(|(_, similarity)| *similarity >= SUSPECTED_DUPLICATE_THRESHOLD_PERCENT)
            {
                QuestionDuplicateCheckApi {
                    status: "suspected".to_owned(),
                    candidate: Some(import_item_duplicate_candidate(
                        request,
                        candidate_index,
                        similarity.min(99),
                    )),
                    evaluated_candidate_count: u32::try_from(candidates.len()).unwrap_or(u32::MAX),
                    suspected_threshold_percent: SUSPECTED_DUPLICATE_THRESHOLD_PERCENT,
                    similarity_method: SIMILARITY_METHOD.to_owned(),
                }
            } else {
                no_duplicate_check(u32::try_from(candidates.len()).unwrap_or(u32::MAX))
            }
        };
        if content_identity::comparable(&entry.draft, resource_hashes) {
            earlier_by_fingerprint
                .entry(fingerprint.clone())
                .or_insert(index);
        }
        prior_by_length.entry(length).or_default().push(index);
        results.push(QuestionDuplicateBatchItemResultApi {
            client_id: entry.client_id.clone(),
            exact_fingerprint: if content_identity::comparable(&entry.draft, resource_hashes) {
                lower_hex(&fingerprint)
            } else {
                String::new()
            },
            check,
        });
    }
    Ok(QuestionDuplicateBatchResultApi { items: results })
}

pub async fn check_question_duplicate(
    pool: &SqlitePool,
    draft: &QuestionDraftApi,
) -> CommandResult<QuestionDuplicateCheckApi> {
    let behavior = question_types::behavior(pool, &draft.question_type).await?;
    validate_draft(draft, &behavior)?;
    let excluded_id = draft
        .question_id
        .as_deref()
        .map(|id| canonical_uuid(id, "题目标识"))
        .transpose()?;
    let excluded_id = excluded_id.as_deref().unwrap_or("");
    let mut connection = pool.acquire().await.map_err(CommandError::database)?;
    let resource_hashes = content_identity::resource_hashes(&mut connection, &[draft]).await?;
    drop(connection);
    let fingerprint = content_identity::fingerprint(draft, &resource_hashes);
    let field_limit = i64::try_from(MAX_SIMILARITY_FIELD_CHARS).unwrap_or(i64::MAX);
    let exact = sqlx::query_as::<_, DuplicateCandidateRow>(
        "SELECT q.id, q.question_type, substr(q.stem_plain, 1, ?) AS stem_plain, \
                '' AS options_plain, '' AS answer_plain, s.name AS subject_name, \
                c.name AS chapter_name, q.content_version \
         FROM questions q \
         JOIN subjects s ON s.id = q.subject_id \
         JOIN chapters c ON c.id = q.chapter_id \
         WHERE q.deleted_at_ms IS NULL AND q.fingerprint_version = ? AND q.fingerprint_comparable = 1 \
           AND q.exact_fingerprint = ? AND q.id <> ? \
         ORDER BY q.updated_at_ms DESC, q.id LIMIT 1",
    )
    .bind(field_limit)
    .bind(content_identity::FINGERPRINT_VERSION)
    .bind(&fingerprint)
    .bind(excluded_id)
    .fetch_optional(pool)
    .await
    .map_err(CommandError::database)?;
    if let Some(exact) = exact.filter(|_| content_identity::comparable(draft, &resource_hashes)) {
        return Ok(QuestionDuplicateCheckApi {
            status: "exact".to_owned(),
            candidate: Some(duplicate_candidate_api(exact, 100)),
            evaluated_candidate_count: 1,
            suspected_threshold_percent: SUSPECTED_DUPLICATE_THRESHOLD_PERCENT,
            similarity_method: SIMILARITY_METHOD.to_owned(),
        });
    }

    let input_text = similarity_text_from_draft(draft);
    let input_length =
        i64::try_from(similarity_prefilter_length_from_draft(draft)).unwrap_or(i64::MAX);
    let candidate_limit = i64::try_from(MAX_DUPLICATE_CANDIDATES).unwrap_or(i64::MAX);
    let candidates = sqlx::query_as::<_, DuplicateCandidateRow>(
        "SELECT q.id, q.question_type, substr(q.stem_plain, 1, ?) AS stem_plain, \
                substr(q.options_plain, 1, ?) AS options_plain, \
                substr(q.answer_plain, 1, ?) AS answer_plain, s.name AS subject_name, \
                c.name AS chapter_name, q.content_version \
         FROM questions q \
         JOIN subjects s ON s.id = q.subject_id \
         JOIN chapters c ON c.id = q.chapter_id \
         WHERE q.deleted_at_ms IS NULL AND q.id <> ? \
         ORDER BY abs((min(length(q.stem_plain), ?) + min(length(q.options_plain), ?) + \
                       min(length(q.answer_plain), ?)) - ?) ASC, \
                  q.updated_at_ms DESC, q.id \
         LIMIT ?",
    )
    .bind(field_limit)
    .bind(field_limit)
    .bind(field_limit)
    .bind(excluded_id)
    .bind(field_limit)
    .bind(field_limit)
    .bind(field_limit)
    .bind(input_length)
    .bind(candidate_limit)
    .fetch_all(pool)
    .await
    .map_err(CommandError::database)?;

    let evaluated_candidate_count = u32::try_from(candidates.len()).unwrap_or(u32::MAX);
    let mut best: Option<(DuplicateCandidateRow, u32)> = None;
    for candidate in candidates {
        let similarity =
            character_bigram_dice_percent(&input_text, &similarity_text_from_candidate(&candidate));
        if best
            .as_ref()
            .is_none_or(|(_, best_similarity)| similarity > *best_similarity)
        {
            best = Some((candidate, similarity));
        }
    }

    let status = if best
        .as_ref()
        .is_some_and(|(_, similarity)| *similarity >= SUSPECTED_DUPLICATE_THRESHOLD_PERCENT)
    {
        "suspected"
    } else {
        "none"
    };
    Ok(QuestionDuplicateCheckApi {
        status: status.to_owned(),
        candidate: best
            .map(|(candidate, similarity)| duplicate_candidate_api(candidate, similarity.min(99))),
        evaluated_candidate_count,
        suspected_threshold_percent: SUSPECTED_DUPLICATE_THRESHOLD_PERCENT,
        similarity_method: SIMILARITY_METHOD.to_owned(),
    })
}

pub async fn check_question_duplicates_batch(
    pool: &SqlitePool,
    request: &QuestionDuplicateBatchRequestApi,
) -> CommandResult<QuestionDuplicateBatchResultApi> {
    let scan_id = request
        .scan_id
        .as_deref()
        .map(|id| canonical_uuid(id, "重复检查任务标识"))
        .transpose()?;
    ensure_duplicate_scan_active(scan_id.as_deref())?;
    if request.items.is_empty() {
        return Err(CommandError::validation("批量重复检查至少需要一道题目。"));
    }
    let mode = request.mode.as_deref().unwrap_or("full");
    let import_only = mode == "import";
    let max_items = if import_only {
        MAX_IMPORT_DUPLICATE_BATCH_ITEMS
    } else {
        MAX_DUPLICATE_BATCH_ITEMS
    };
    if request.items.len() > max_items {
        return Err(CommandError::validation(format!(
            "当前模式单次最多批量检查 {max_items} 道题。"
        )));
    }
    let exact_only = match mode {
        "full" => false,
        "exact" => true,
        "import" => false,
        _ => return Err(CommandError::validation("批量重复检查模式无效。")),
    };

    let mut seen_client_ids = HashSet::new();
    let mut behaviors = HashMap::<String, String>::new();
    for entry in &request.items {
        ensure_duplicate_scan_active(scan_id.as_deref())?;
        let canonical_id = Uuid::parse_str(&entry.client_id)
            .map_err(|_| CommandError::validation("批量重复检查的题目标识无效。"))?
            .to_string();
        if canonical_id != entry.client_id || !seen_client_ids.insert(entry.client_id.clone()) {
            return Err(CommandError::validation(
                "批量重复检查的题目标识必须是互不重复的规范 UUID。",
            ));
        }
        if !behaviors.contains_key(&entry.draft.question_type) {
            let behavior = question_types::behavior(pool, &entry.draft.question_type).await?;
            behaviors.insert(entry.draft.question_type.clone(), behavior);
        }
        let behavior = behaviors
            .get(&entry.draft.question_type)
            .ok_or_else(|| CommandError::database("题型行为缓存读取失败。"))?;
        validate_draft(&entry.draft, behavior)?;
        if let Some(question_id) = entry.draft.question_id.as_deref() {
            canonical_uuid(question_id, "题目标识")?;
        }
    }

    let mut connection = pool.acquire().await.map_err(CommandError::database)?;
    let drafts: Vec<_> = request.items.iter().map(|entry| &entry.draft).collect();
    let resource_hashes = content_identity::resource_hashes(&mut connection, &drafts).await?;
    drop(connection);
    if import_only {
        return check_import_duplicates_with_resources(
            request,
            scan_id.as_deref(),
            &resource_hashes,
        );
    }

    // One metadata read and one length ordering are shared by every draft in
    // this request. Long content is loaded into a bounded profile cache only
    // for the nearest candidate window currently being evaluated.
    let field_limit = i64::try_from(MAX_SIMILARITY_FIELD_CHARS).unwrap_or(i64::MAX);
    let preview_limit = i64::try_from(DUPLICATE_STEM_PREVIEW_CHARS).unwrap_or(i64::MAX);
    let questions = sqlx::query_as::<_, DuplicateScanMetaRow>(
        "SELECT q.id, q.question_type, q.subject_id, q.chapter_id, q.unit_id, \
                substr(q.stem_plain, 1, ?) AS stem_preview, \
                s.name AS subject_name, c.name AS chapter_name, (SELECT name FROM units WHERE id=q.unit_id) AS unit_name, CASE WHEN q.fingerprint_version = ? AND q.fingerprint_comparable = 1 THEN q.exact_fingerprint ELSE CAST(q.id AS BLOB) END AS exact_fingerprint, \
                q.content_version, q.created_at_ms, q.updated_at_ms, \
                min(length(q.stem_plain), ?) + min(length(q.options_plain), ?) + \
                min(length(q.answer_plain), ?) AS similarity_length \
         FROM questions q \
         JOIN subjects s ON s.id = q.subject_id \
         JOIN chapters c ON c.id = q.chapter_id \
         WHERE q.deleted_at_ms IS NULL \
         ORDER BY similarity_length ASC, q.updated_at_ms DESC, q.id",
    )
    .bind(preview_limit)
    .bind(content_identity::FINGERPRINT_VERSION)
    .bind(field_limit)
    .bind(field_limit)
    .bind(field_limit)
    .fetch_all(pool)
    .await
    .map_err(CommandError::database)?;
    ensure_duplicate_scan_active(scan_id.as_deref())?;
    let mut exact_by_fingerprint = HashMap::<Vec<u8>, Vec<usize>>::new();
    for (index, question) in questions.iter().enumerate() {
        exact_by_fingerprint
            .entry(question.exact_fingerprint.clone())
            .or_default()
            .push(index);
    }

    let mut fingerprints = Vec::with_capacity(request.items.len());
    let mut exact_candidates =
        Vec::<Option<QuestionDuplicateCandidateApi>>::with_capacity(request.items.len());
    let mut earlier_in_batch = HashMap::<Vec<u8>, usize>::new();

    for (entry_index, entry) in request.items.iter().enumerate() {
        ensure_duplicate_scan_active(scan_id.as_deref())?;
        let fingerprint = content_identity::fingerprint(&entry.draft, &resource_hashes);
        let excluded_id = entry.draft.question_id.as_deref().unwrap_or("");
        let database_exact = exact_by_fingerprint.get(&fingerprint).and_then(|indices| {
            indices
                .iter()
                .map(|index| &questions[*index])
                .find(|candidate| candidate.id != excluded_id)
        });
        let exact_candidate = if let Some(candidate) = database_exact {
            Some(duplicate_candidate_from_scan_meta(candidate, 100))
        } else if let Some(previous_index) = earlier_in_batch.get(&fingerprint).copied() {
            let previous = &request.items[previous_index];
            Some(QuestionDuplicateCandidateApi {
                id: previous.client_id.clone(),
                question_type: previous.draft.question_type.clone(),
                stem_preview: stem_preview(&previous.draft.stem.plain_text),
                subject_name: "本批导入".to_owned(),
                chapter_name: format!("第 {} 题", previous_index + 1),
                similarity_percent: 100,
                content_version: 0,
                source_kind: Some("import-item".to_owned()),
                source_ordinal: Some(u32::try_from(previous_index + 1).unwrap_or(u32::MAX)),
            })
        } else {
            None
        };
        if content_identity::comparable(&entry.draft, &resource_hashes) {
            earlier_in_batch
                .entry(fingerprint.clone())
                .or_insert(entry_index);
        }

        fingerprints.push(fingerprint);
        exact_candidates.push(exact_candidate);
    }

    let mut results = Vec::with_capacity(request.items.len());
    let mut candidate_profiles = HashMap::<String, CharacterBigramProfile>::new();
    for (index, entry) in request.items.iter().enumerate() {
        ensure_duplicate_scan_active(scan_id.as_deref())?;
        let check = if let Some(candidate) = exact_candidates[index].clone() {
            QuestionDuplicateCheckApi {
                status: "exact".to_owned(),
                candidate: Some(candidate),
                evaluated_candidate_count: 1,
                suspected_threshold_percent: SUSPECTED_DUPLICATE_THRESHOLD_PERCENT,
                similarity_method: SIMILARITY_METHOD.to_owned(),
            }
        } else if exact_only {
            no_duplicate_check(0)
        } else {
            let input_length = i64::try_from(similarity_prefilter_length_from_draft(&entry.draft))
                .unwrap_or(i64::MAX);
            let excluded_id = entry.draft.question_id.as_deref().unwrap_or("");
            let insertion =
                questions.partition_point(|candidate| candidate.similarity_length < input_length);
            let mut left = insertion.checked_sub(1);
            let mut right = insertion;
            let mut candidate_indices = Vec::with_capacity(MAX_DUPLICATE_CANDIDATES);
            while candidate_indices.len() < MAX_DUPLICATE_CANDIDATES
                && (left.is_some() || right < questions.len())
            {
                let take_left = match (left, questions.get(right)) {
                    (Some(left_index), Some(right_candidate)) => {
                        questions[left_index]
                            .similarity_length
                            .abs_diff(input_length)
                            <= right_candidate.similarity_length.abs_diff(input_length)
                    }
                    (Some(_), None) => true,
                    (None, Some(_)) => false,
                    (None, None) => break,
                };
                let candidate_index = if take_left {
                    let left_index = left.expect("left index must exist");
                    left = left_index.checked_sub(1);
                    left_index
                } else {
                    let right_index = right;
                    right += 1;
                    right_index
                };
                if questions[candidate_index].id != excluded_id {
                    candidate_indices.push(candidate_index);
                }
            }

            let missing_ids = candidate_indices
                .iter()
                .map(|candidate_index| &questions[*candidate_index].id)
                .filter(|id| !candidate_profiles.contains_key(*id))
                .cloned()
                .collect::<Vec<_>>();
            if candidate_profiles.len().saturating_add(missing_ids.len())
                > MAX_DUPLICATE_PROFILE_CACHE
            {
                candidate_profiles.clear();
            }
            let missing_ids = candidate_indices
                .iter()
                .map(|candidate_index| &questions[*candidate_index].id)
                .filter(|id| !candidate_profiles.contains_key(*id))
                .cloned()
                .collect::<Vec<_>>();
            for chunk in missing_ids.chunks(400) {
                ensure_duplicate_scan_active(scan_id.as_deref())?;
                let refs = chunk.iter().map(String::as_str).collect::<Vec<_>>();
                for (id, text) in load_duplicate_scan_texts(pool, &refs).await? {
                    candidate_profiles.insert(
                        id,
                        character_bigram_profile(&similarity_text_from_scan(&text)),
                    );
                }
            }
            let input_text = similarity_text_from_draft(&entry.draft);
            let input_profile = character_bigram_profile(&input_text);
            let mut best: Option<(usize, u32)> = None;
            for (candidate_position, candidate_index) in candidate_indices.iter().enumerate() {
                if candidate_position % 32 == 0 {
                    ensure_duplicate_scan_active(scan_id.as_deref())?;
                }
                let candidate = &questions[*candidate_index];
                let Some(candidate_profile) = candidate_profiles.get(&candidate.id) else {
                    continue;
                };
                let similarity =
                    character_bigram_profile_dice_percent(&input_profile, candidate_profile);
                if best
                    .as_ref()
                    .is_none_or(|(_, best_similarity)| similarity > *best_similarity)
                {
                    best = Some((*candidate_index, similarity));
                }
            }
            let status = if best
                .as_ref()
                .is_some_and(|(_, similarity)| *similarity >= SUSPECTED_DUPLICATE_THRESHOLD_PERCENT)
            {
                "suspected"
            } else {
                "none"
            };
            QuestionDuplicateCheckApi {
                status: status.to_owned(),
                candidate: best.map(|(candidate_index, similarity)| {
                    duplicate_candidate_from_scan_meta(
                        &questions[candidate_index],
                        similarity.min(99),
                    )
                }),
                evaluated_candidate_count: u32::try_from(candidate_indices.len())
                    .unwrap_or(u32::MAX),
                suspected_threshold_percent: SUSPECTED_DUPLICATE_THRESHOLD_PERCENT,
                similarity_method: SIMILARITY_METHOD.to_owned(),
            }
        };
        results.push(QuestionDuplicateBatchItemResultApi {
            client_id: entry.client_id.clone(),
            exact_fingerprint: if content_identity::comparable(&entry.draft, &resource_hashes) {
                lower_hex(&fingerprints[index])
            } else {
                String::new()
            },
            check,
        });
    }

    Ok(QuestionDuplicateBatchResultApi { items: results })
}

fn duplicate_scan_member(question: &DuplicateScanMetaRow) -> QuestionDuplicateMemberApi {
    QuestionDuplicateMemberApi {
        id: question.id.clone(),
        question_type: question.question_type.clone(),
        stem_preview: stem_preview(&question.stem_preview),
        subject_id: question.subject_id.clone(),
        chapter_id: question.chapter_id.clone(),
        subject_name: question.subject_name.clone(),
        chapter_name: question.chapter_name.clone(),
        unit_id: question.unit_id.clone(),
        unit_name: question.unit_name.clone(),
        content_version: question.content_version,
        created_at: question.created_at_ms,
        updated_at: question.updated_at_ms,
    }
}

fn similarity_text_from_scan(question: &DuplicateScanTextRow) -> Vec<char> {
    join_similarity_fields(
        normalized_similarity_field([question.stem_plain.as_str()]),
        normalized_similarity_field([question.options_plain.as_str()]),
        normalized_similarity_field([question.answer_plain.as_str()]),
    )
}

fn canonical_scan_pair(
    first: &DuplicateScanMetaRow,
    second: &DuplicateScanMetaRow,
) -> (String, i64, String, i64) {
    if first.id < second.id {
        (
            first.id.clone(),
            first.content_version,
            second.id.clone(),
            second.content_version,
        )
    } else {
        (
            second.id.clone(),
            second.content_version,
            first.id.clone(),
            first.content_version,
        )
    }
}

async fn load_duplicate_scan_texts(
    pool: &SqlitePool,
    question_ids: &[&str],
) -> CommandResult<HashMap<String, DuplicateScanTextRow>> {
    if question_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let field_limit = i64::try_from(MAX_SIMILARITY_FIELD_CHARS).unwrap_or(i64::MAX);
    let mut builder = QueryBuilder::<Sqlite>::new("SELECT id, substr(stem_plain, 1, ");
    builder
        .push_bind(field_limit)
        .push(") AS stem_plain, substr(options_plain, 1, ")
        .push_bind(field_limit)
        .push(") AS options_plain, substr(answer_plain, 1, ")
        .push_bind(field_limit)
        .push(
            ") AS answer_plain FROM questions \
               WHERE deleted_at_ms IS NULL AND id IN (",
        );
    {
        let mut separated = builder.separated(", ");
        for question_id in question_ids {
            separated.push_bind(*question_id);
        }
    }
    builder.push(")");

    let rows = builder
        .build_query_as::<DuplicateScanTextRow>()
        .fetch_all(pool)
        .await
        .map_err(CommandError::database)?;
    Ok(rows.into_iter().map(|row| (row.id.clone(), row)).collect())
}

#[cfg(test)]
pub async fn scan_question_duplicates(
    pool: &SqlitePool,
    request: &QuestionDuplicateScanRequestApi,
) -> CommandResult<QuestionDuplicateScanResultApi> {
    scan_question_duplicates_with_cancel(pool, request, None).await
}

pub async fn scan_question_duplicates_with_cancel(
    pool: &SqlitePool,
    request: &QuestionDuplicateScanRequestApi,
    scan_id: Option<&str>,
) -> CommandResult<QuestionDuplicateScanResultApi> {
    let scan_id = scan_id
        .map(|id| canonical_uuid(id, "查重任务标识"))
        .transpose()?;
    let scan_id = scan_id.as_deref();
    ensure_duplicate_scan_active(scan_id)?;
    let subject_id = canonical_uuid(&request.subject_id, "学科标识")?;
    let chapter_id = request
        .chapter_id
        .as_deref()
        .map(|id| canonical_uuid(id, "章节标识"))
        .transpose()?;
    let unit_id = request
        .unit_id
        .as_deref()
        .map(|id| canonical_uuid(id, "单元标识"))
        .transpose()?;

    let scope_exists = if let Some(chapter_id) = chapter_id.as_deref() {
        sqlx::query_scalar::<_, i64>(
            "SELECT EXISTS(SELECT 1 FROM chapters WHERE id = ? AND subject_id = ?)",
        )
        .bind(chapter_id)
        .bind(&subject_id)
        .fetch_one(pool)
        .await
        .map_err(CommandError::database)?
    } else {
        sqlx::query_scalar::<_, i64>("SELECT EXISTS(SELECT 1 FROM subjects WHERE id = ?)")
            .bind(&subject_id)
            .fetch_one(pool)
            .await
            .map_err(CommandError::database)?
    };
    if scope_exists == 0 {
        return Err(CommandError::new(
            "DUPLICATE_SCAN_SCOPE_NOT_FOUND",
            "要查重的学科或章节已经不存在，请刷新后重试。",
        ));
    }

    // Keep the whole-bank scan lightweight. The large text fields are loaded
    // only for the bounded candidate window of one scope question at a time.
    let field_limit = i64::try_from(MAX_SIMILARITY_FIELD_CHARS).unwrap_or(i64::MAX);
    let preview_limit = i64::try_from(DUPLICATE_STEM_PREVIEW_CHARS).unwrap_or(i64::MAX);
    let questions = sqlx::query_as::<_, DuplicateScanMetaRow>(
        "SELECT q.id, q.question_type, q.subject_id, q.chapter_id, q.unit_id, \
                substr(q.stem_plain, 1, ?) AS stem_preview, \
                s.name AS subject_name, c.name AS chapter_name, (SELECT name FROM units WHERE id=q.unit_id) AS unit_name, CASE WHEN q.fingerprint_version = ? AND q.fingerprint_comparable = 1 THEN q.exact_fingerprint ELSE CAST(q.id AS BLOB) END AS exact_fingerprint, \
                q.content_version, q.created_at_ms, q.updated_at_ms, \
                min(length(q.stem_plain), ?) + min(length(q.options_plain), ?) + \
                min(length(q.answer_plain), ?) AS similarity_length \
         FROM questions q \
         JOIN subjects s ON s.id = q.subject_id \
         JOIN chapters c ON c.id = q.chapter_id \
         WHERE q.deleted_at_ms IS NULL",
    )
    .bind(preview_limit)
    .bind(content_identity::FINGERPRINT_VERSION)
    .bind(field_limit)
    .bind(field_limit)
    .bind(field_limit)
    .fetch_all(pool)
    .await
    .map_err(CommandError::database)?;

    let scope_ids = questions
        .iter()
        .filter(|question| {
            question.subject_id == subject_id
                && unit_id
                    .as_ref()
                    .is_none_or(|id| question.unit_id.as_ref() == Some(id))
                && (!request.unassigned_unit || question.unit_id.is_none())
                && chapter_id
                    .as_ref()
                    .is_none_or(|chapter_id| question.chapter_id == *chapter_id)
        })
        .map(|question| question.id.clone())
        .collect::<HashSet<_>>();
    if scope_ids.len() > MAX_DUPLICATE_SCAN_SCOPE_QUESTIONS {
        return Err(CommandError::new(
            "DUPLICATE_SCAN_SCOPE_TOO_LARGE",
            format!("一次最多扫描 {MAX_DUPLICATE_SCAN_SCOPE_QUESTIONS} 道题，请按章节分别查重。"),
        ));
    }

    let mut exact_by_fingerprint: HashMap<Vec<u8>, Vec<&DuplicateScanMetaRow>> = HashMap::new();
    for question in &questions {
        ensure_duplicate_scan_active(scan_id)?;
        exact_by_fingerprint
            .entry(question.exact_fingerprint.clone())
            .or_default()
            .push(question);
    }
    let mut exact_groups = exact_by_fingerprint
        .into_values()
        .filter(|members| {
            members.len() > 1 && members.iter().any(|member| scope_ids.contains(&member.id))
        })
        .map(|mut members| {
            members.sort_by_key(|member| (member.created_at_ms, member.id.as_str()));
            QuestionDuplicateGroupApi {
                id: format!("exact:{}", members[0].id),
                duplicate_kind: "exact".to_owned(),
                similarity_percent: 100,
                members: members.into_iter().map(duplicate_scan_member).collect(),
            }
        })
        .collect::<Vec<_>>();
    exact_groups.sort_by(|left, right| left.id.cmp(&right.id));

    let ignored_pairs = sqlx::query_as::<_, DuplicateIgnoreRow>(
        "SELECT question_id_low, question_id_high, content_version_low, content_version_high \
         FROM question_duplicate_ignores",
    )
    .fetch_all(pool)
    .await
    .map_err(CommandError::database)?
    .into_iter()
    .map(|row| {
        (
            row.question_id_low,
            row.content_version_low,
            row.question_id_high,
            row.content_version_high,
        )
    })
    .collect::<HashSet<_>>();

    let mut sorted_indices = (0..questions.len()).collect::<Vec<_>>();
    sorted_indices.sort_by(|left, right| {
        questions[*left]
            .similarity_length
            .cmp(&questions[*right].similarity_length)
            .then_with(|| {
                questions[*right]
                    .updated_at_ms
                    .cmp(&questions[*left].updated_at_ms)
            })
            .then_with(|| questions[*left].id.cmp(&questions[*right].id))
    });
    let positions = sorted_indices
        .iter()
        .enumerate()
        .map(|(position, index)| (questions[*index].id.clone(), position))
        .collect::<HashMap<_, _>>();
    let question_indices = questions
        .iter()
        .enumerate()
        .map(|(index, question)| (question.id.clone(), index))
        .collect::<HashMap<_, _>>();

    let mut seen_pairs = HashSet::<(String, String)>::new();
    let mut suspected_groups = Vec::new();
    for scope_id in &scope_ids {
        ensure_duplicate_scan_active(scan_id)?;
        let Some(&question_index) = question_indices.get(scope_id) else {
            continue;
        };
        let question = &questions[question_index];
        let Some(&position) = positions.get(scope_id) else {
            continue;
        };
        let start = position.saturating_sub(MAX_DUPLICATE_CANDIDATES);
        let end = position
            .saturating_add(MAX_DUPLICATE_CANDIDATES + 1)
            .min(sorted_indices.len());
        let mut candidate_indices = sorted_indices[start..end]
            .iter()
            .copied()
            .filter(|candidate| *candidate != question_index)
            .collect::<Vec<_>>();
        candidate_indices.sort_by(|left, right| {
            let left_question = &questions[*left];
            let right_question = &questions[*right];
            left_question
                .similarity_length
                .abs_diff(question.similarity_length)
                .cmp(
                    &right_question
                        .similarity_length
                        .abs_diff(question.similarity_length),
                )
                .then_with(|| {
                    right_question
                        .updated_at_ms
                        .cmp(&left_question.updated_at_ms)
                })
                .then_with(|| left_question.id.cmp(&right_question.id))
        });

        candidate_indices.truncate(MAX_DUPLICATE_CANDIDATES);
        let mut text_ids = Vec::with_capacity(candidate_indices.len() + 1);
        text_ids.push(question.id.as_str());
        text_ids.extend(
            candidate_indices
                .iter()
                .map(|candidate_index| questions[*candidate_index].id.as_str()),
        );
        let texts = load_duplicate_scan_texts(pool, &text_ids).await?;
        let Some(question_text) = texts.get(&question.id) else {
            continue;
        };
        let input_text = similarity_text_from_scan(question_text);
        for candidate_index in candidate_indices {
            ensure_duplicate_scan_active(scan_id)?;
            let candidate = &questions[candidate_index];
            let pair_ids = if question.id < candidate.id {
                (question.id.clone(), candidate.id.clone())
            } else {
                (candidate.id.clone(), question.id.clone())
            };
            if !seen_pairs.insert(pair_ids.clone())
                || question.exact_fingerprint == candidate.exact_fingerprint
            {
                continue;
            }
            let pair_with_versions = canonical_scan_pair(question, candidate);
            if ignored_pairs.contains(&pair_with_versions) {
                continue;
            }
            let Some(candidate_text) = texts.get(&candidate.id) else {
                continue;
            };
            let similarity = character_bigram_dice_percent(
                &input_text,
                &similarity_text_from_scan(candidate_text),
            );
            if similarity < SUSPECTED_DUPLICATE_THRESHOLD_PERCENT {
                continue;
            }
            let mut members = vec![question, candidate];
            members.sort_by_key(|member| (member.created_at_ms, member.id.as_str()));
            suspected_groups.push(QuestionDuplicateGroupApi {
                id: format!("suspected:{}:{}", pair_ids.0, pair_ids.1),
                duplicate_kind: "suspected".to_owned(),
                similarity_percent: similarity.min(99),
                members: members.into_iter().map(duplicate_scan_member).collect(),
            });
        }
    }
    suspected_groups.sort_by(|left, right| {
        right
            .similarity_percent
            .cmp(&left.similarity_percent)
            .then_with(|| left.id.cmp(&right.id))
    });

    ensure_duplicate_scan_active(scan_id)?;
    Ok(QuestionDuplicateScanResultApi {
        scanned_question_count: u32::try_from(scope_ids.len()).unwrap_or(u32::MAX),
        compared_question_count: u32::try_from(questions.len()).unwrap_or(u32::MAX),
        suspected_threshold_percent: SUSPECTED_DUPLICATE_THRESHOLD_PERCENT,
        exact_groups,
        suspected_groups,
    })
}

pub async fn ignore_question_duplicate(
    pool: &SqlitePool,
    request: &IgnoreQuestionDuplicateRequestApi,
) -> CommandResult<()> {
    let first_id = canonical_uuid(&request.first_question_id, "第一道题标识")?;
    let second_id = canonical_uuid(&request.second_question_id, "第二道题标识")?;
    if first_id == second_id {
        return Err(CommandError::validation("不能把同一道题标记为非重复。"));
    }
    if request.first_content_version < 1 || request.second_content_version < 1 {
        return Err(CommandError::validation("题目内容版本无效，请刷新后重试。"));
    }
    let (low_id, low_version, high_id, high_version) = if first_id < second_id {
        (
            first_id,
            request.first_content_version,
            second_id,
            request.second_content_version,
        )
    } else {
        (
            second_id,
            request.second_content_version,
            first_id,
            request.first_content_version,
        )
    };

    // 将版本/完全重复预检与忽略记录写入纳入同一写事务，消除并发修改题目导致的 TOCTOU。
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;
    let current_questions = sqlx::query_as::<_, (String, i64, Vec<u8>)>(
        "SELECT id, content_version, CASE WHEN fingerprint_version = ? AND fingerprint_comparable = 1 THEN exact_fingerprint ELSE CAST(id AS BLOB) END AS exact_fingerprint FROM questions \
         WHERE deleted_at_ms IS NULL AND id IN (?, ?)",
    )
    .bind(content_identity::FINGERPRINT_VERSION)
    .bind(&low_id)
    .bind(&high_id)
    .fetch_all(&mut *transaction)
    .await
    .map_err(CommandError::database)?
    .into_iter()
    .map(|(id, version, fingerprint)| (id, (version, fingerprint)))
    .collect::<HashMap<_, _>>();
    if current_questions.get(&low_id).map(|row| row.0) != Some(low_version)
        || current_questions.get(&high_id).map(|row| row.0) != Some(high_version)
    {
        return Err(CommandError::new(
            "DUPLICATE_PAIR_STALE",
            "其中一道题已被修改，请重新查重后再判断。",
        ));
    }
    if current_questions
        .get(&low_id)
        .zip(current_questions.get(&high_id))
        .is_some_and(|(low, high)| low.1 == high.1)
    {
        return Err(CommandError::new(
            "DUPLICATE_PAIR_EXACT",
            "内容完全相同的题目不能标记为非重复；请选择保留题目或返回题库修改内容。",
        ));
    }

    sqlx::query(
        "INSERT INTO question_duplicate_ignores \
         (question_id_low, question_id_high, content_version_low, content_version_high, created_at_ms) \
         VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT(question_id_low, question_id_high) DO UPDATE SET \
           content_version_low = excluded.content_version_low, \
           content_version_high = excluded.content_version_high, \
           created_at_ms = excluded.created_at_ms",
    )
    .bind(low_id)
    .bind(high_id)
    .bind(low_version)
    .bind(high_version)
    .bind(now_millis())
    .execute(&mut *transaction)
    .await
    .map_err(CommandError::database)?;
    transaction.commit().await.map_err(CommandError::database)?;
    Ok(())
}
