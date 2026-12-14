use std::{path::PathBuf, thread, time::Duration};

use sqlx::FromRow;
use tauri::{AppHandle, Manager, State};

use crate::data_move as data_move_workflow;
use crate::restore as restore_workflow;

use super::{
    AppState, backups, builtin_templates, dialogs, document_entry_templates, docx, drafts,
    excel_import,
    models::{
        AnalyzeDocxRequestApi, AppSettingsApi, AutomaticBackupRunApi, BackupCreateResultApi,
        BackupRecordApi, BeginExcelImportResultApi, BeginWordImportResultApi, BootstrapDataApi,
        ChapterApi, CommandError, CommandResult, ConfigureTemplateRegionsRequestApi,
        DataMovePlanApi, DataMoveResultApi, DataMoveScheduledApi, DocumentEntryTemplateApi,
        DocumentQuestionDraftPayloadApi, DocumentQuestionDraftRecordApi, ExcelImportRequestApi,
        ExcelImportTemplateResultApi, ExcelWorkbookInspectionApi, ExportPaperDocxRequestApi,
        IgnoreQuestionDuplicateRequestApi, ImportedQuestionOverwriteRequestApi,
        ImportedQuestionOverwriteResultApi, ManagedImagePayloadApi, PageResultApi, PaperApi,
        PaperDeleteRequestApi, PaperDocxExportResultApi, PaperFiltersApi, PaperRecoveryApi,
        PaperSummaryApi, QuestionApi, QuestionBankExportResultApi, QuestionBatchEditRequestApi,
        QuestionBatchEditResultApi, QuestionDraftApi, QuestionDraftRecordApi,
        QuestionDuplicateBatchRequestApi, QuestionDuplicateBatchResultApi,
        QuestionDuplicateCheckApi, QuestionDuplicateScanRequestApi, QuestionDuplicateScanResultApi,
        QuestionFiltersApi, QuestionStemSummaryApi, QuestionTypeDefinitionApi,
        RandomDrawAnalysisApi, RandomDrawRequestApi, RandomDrawScopeApi,
        ReadWpsClipboardImagesRequestApi, RecoveryCapabilitiesApi,
        RestoreBuiltinTemplatesResultApi, RestorePlanApi, RestoreResultApi, RestoreScheduledApi,
        SaveDocumentEntryTemplateRequestApi, SaveQuestionTypeRequestApi,
        ScheduleDataMoveRequestApi, ScheduleRestoreRequestApi, StoreManagedImagesRequestApi,
        SubjectApi, TagApi, TaxonomyOrderItemApi, TemplateConfigurationPreviewApi,
        TemplateImportResultApi, TemplateLayoutPreviewApi, UnitApi, WordImportDraftPayloadApi,
        WordImportDraftRecordApi, WordTemplateApi, WpsClipboardImagePayloadApi,
    },
    paper_export, papers, question_bank_export, question_types, questions, random_draw, resources,
    settings, taxonomy, templates,
};

#[derive(Debug, FromRow)]
struct SubjectRow {
    id: String,
    name: String,
    sort_order: i64,
    last_accessed_at_ms: Option<i64>,
    question_count: i64,
}

#[derive(Debug, FromRow)]
struct ChapterRow {
    id: String,
    subject_id: String,
    name: String,
    sort_order: i64,
    last_accessed_at_ms: Option<i64>,
    question_count: i64,
}

#[derive(Debug, FromRow)]
struct TagRow {
    id: String,
    name: String,
    created_at_ms: i64,
    updated_at_ms: i64,
    question_count: i64,
}

#[tauri::command]
pub async fn get_startup_progress(
    startup: State<'_, crate::startup::StartupState>,
) -> CommandResult<crate::startup::StartupSnapshot> {
    Ok(startup.progress.snapshot())
}

/// 计算异常降级态下返回给前端的 `data_root`：
/// 处于 `location_locked` 时返回空字符串，严禁将未确认的默认回退目录暴露给前端误导诊断。
fn degraded_bootstrap_data_root(state: &AppState) -> String {
    if state.is_location_locked() {
        String::new()
    } else {
        state.data_root().to_string_lossy().into_owned()
    }
}

#[tauri::command]
pub async fn app_initialize(
    app: AppHandle,
    startup: State<'_, crate::startup::StartupState>,
) -> CommandResult<BootstrapDataApi> {
    startup
        .wait_ready()
        .await
        .map_err(|message| CommandError::new("STARTUP_FAILED", message))?;
    let state = app.try_state::<AppState>().ok_or_else(|| {
        CommandError::new("STARTUP_FAILED", "题库启动状态不可用，请重新打开软件。")
    })?;
    let startup_log_path = startup.progress.snapshot().log_path;
    let database = match state.database().await {
        Ok(database) => database,
        Err(_) => {
            let database_error = state.initialization_error().await;
            let (code, summary) = super::state::classify_database_error(
                state.is_location_locked(),
                database_error.as_deref(),
            );
            return Ok(BootstrapDataApi {
                initialized: false,
                data_root: degraded_bootstrap_data_root(&state),
                subjects: Vec::new(),
                tags: Vec::new(),
                question_types: Vec::new(),
                pending_draft_count: 0,
                database_healthy: false,
                database_error,
                app_version: state.app_version().to_owned(),
                database_error_code: Some(code.to_owned()),
                database_error_summary: Some(summary.to_owned()),
                startup_log_path,
                recovery_capabilities: state.recovery_capabilities(),
            });
        }
    };
    let pool = database.pool();
    let subject_rows = sqlx::query_as::<_, SubjectRow>(
        "SELECT s.id, s.name, s.sort_order, s.last_accessed_at_ms, \
         (SELECT COUNT(*) FROM questions q WHERE q.subject_id = s.id AND q.deleted_at_ms IS NULL) AS question_count \
         FROM subjects s ORDER BY s.sort_order, s.id",
    )
    .fetch_all(pool).await.map_err(CommandError::database)?;
    let chapter_rows = sqlx::query_as::<_, ChapterRow>(
        "SELECT c.id, c.subject_id, c.name, c.sort_order, c.last_accessed_at_ms, \
         (SELECT COUNT(*) FROM questions q WHERE q.chapter_id = c.id AND q.deleted_at_ms IS NULL) AS question_count \
         FROM chapters c ORDER BY c.subject_id, c.sort_order, c.id",
    )
    .fetch_all(pool).await.map_err(CommandError::database)?;
    let unit_rows = sqlx::query_as::<_, UnitApi>(
        "SELECT u.id, u.chapter_id, u.name, u.sort_order, (SELECT COUNT(*) FROM questions q WHERE q.unit_id=u.id AND q.deleted_at_ms IS NULL) AS question_count FROM units u ORDER BY u.chapter_id, u.sort_order, u.id",
    ).fetch_all(pool).await.map_err(CommandError::database)?;
    let tag_rows = sqlx::query_as::<_, TagRow>(
        "SELECT t.id, t.name, t.created_at_ms, t.updated_at_ms, \
         (SELECT COUNT(*) FROM question_tags qt JOIN questions q ON q.id = qt.question_id \
          WHERE qt.tag_id = t.id AND q.deleted_at_ms IS NULL) AS question_count \
         FROM tags t ORDER BY t.name",
    )
    .fetch_all(pool)
    .await
    .map_err(CommandError::database)?;
    let pending_draft_count: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM drafts) + \
                (SELECT COUNT(*) FROM document_question_drafts)",
    )
    .fetch_one(pool)
    .await
    .map_err(CommandError::database)?;

    let subjects = subject_rows
        .into_iter()
        .map(|subject| {
            let chapters = chapter_rows
                .iter()
                .filter(|chapter| chapter.subject_id == subject.id)
                .map(|chapter| ChapterApi {
                    id: chapter.id.clone(),
                    subject_id: chapter.subject_id.clone(),
                    name: chapter.name.clone(),
                    sort_order: chapter.sort_order,
                    question_count: chapter.question_count,
                    last_accessed_at: chapter.last_accessed_at_ms,
                    units: unit_rows
                        .iter()
                        .filter(|unit| unit.chapter_id == chapter.id)
                        .cloned()
                        .collect(),
                })
                .collect();
            SubjectApi {
                id: subject.id,
                name: subject.name,
                sort_order: subject.sort_order,
                question_count: subject.question_count,
                last_accessed_at: subject.last_accessed_at_ms,
                chapters,
            }
        })
        .collect::<Vec<_>>();
    let tags = tag_rows
        .into_iter()
        .map(|tag| TagApi {
            id: tag.id,
            name: tag.name,
            question_count: tag.question_count,
            created_at: tag.created_at_ms,
            updated_at: tag.updated_at_ms,
        })
        .collect::<Vec<_>>();
    let question_types = question_types::list(pool).await?;

    Ok(BootstrapDataApi {
        initialized: !subjects.is_empty(),
        data_root: database.paths().data_root().to_string_lossy().into_owned(),
        subjects,
        tags,
        question_types,
        pending_draft_count,
        database_healthy: true,
        database_error: None,
        app_version: state.app_version().to_owned(),
        database_error_code: None,
        database_error_summary: None,
        startup_log_path,
        recovery_capabilities: RecoveryCapabilitiesApi {
            can_retry: true,
            can_open_data_dir: true,
            can_rescue_restore: true,
        },
    })
}

#[tauri::command]
pub async fn save_question_type(
    state: State<'_, AppState>,
    request: SaveQuestionTypeRequestApi,
) -> CommandResult<QuestionTypeDefinitionApi> {
    let database = state.database().await?;
    question_types::save(database.pool(), &request).await
}

#[tauri::command]
pub async fn delete_question_type(state: State<'_, AppState>, code: String) -> CommandResult<()> {
    let database = state.database().await?;
    question_types::delete(database.pool(), &code).await
}

#[tauri::command]
pub async fn save_question_type_order(
    state: State<'_, AppState>,
    items: Vec<TaxonomyOrderItemApi>,
) -> CommandResult<()> {
    let database = state.database().await?;
    question_types::save_order(database.pool(), &items).await
}

#[tauri::command]
pub async fn retry_database_initialize(
    app: AppHandle,
    startup: State<'_, crate::startup::StartupState>,
) -> CommandResult<()> {
    startup
        .wait_ready()
        .await
        .map_err(|message| CommandError::new("STARTUP_FAILED", message))?;
    let state = app.try_state::<AppState>().ok_or_else(|| {
        CommandError::new("STARTUP_FAILED", "题库启动状态不可用，请重新打开软件。")
    })?;
    state
        .retry_initialize_with_progress(&startup.progress)
        .await?;
    builtin_templates::ensure_builtin_templates_seeded_for_state(&state).await;
    Ok(())
}

#[tauri::command]
pub async fn list_questions(
    state: State<'_, AppState>,
    filters: QuestionFiltersApi,
) -> CommandResult<PageResultApi<QuestionApi>> {
    let database = state.database().await?;
    questions::list_questions(database.pool(), &filters).await
}

#[tauri::command]
pub async fn analyze_random_draw(
    state: State<'_, AppState>,
    scope: RandomDrawScopeApi,
) -> CommandResult<RandomDrawAnalysisApi> {
    let database = state.database().await?;
    random_draw::analyze(database.pool(), &scope).await
}

#[tauri::command]
pub async fn draw_random_questions(
    state: State<'_, AppState>,
    request: RandomDrawRequestApi,
) -> CommandResult<Vec<QuestionApi>> {
    let database = state.database().await?;
    random_draw::draw(database.pool(), &request).await
}

#[tauri::command]
pub async fn get_question(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<Option<QuestionApi>> {
    let database = state.database().await?;
    questions::get_question(database.pool(), &id).await
}

#[tauri::command]
pub async fn list_question_summaries(
    state: State<'_, AppState>,
    filters: QuestionFiltersApi,
) -> CommandResult<PageResultApi<super::models::QuestionSummaryApi>> {
    let database = state.database().await?;
    questions::list_question_summaries(database.pool(), &filters).await
}

/// 校验批量读取题目的 ID 列表：上限 100 个、无重复，且全部为 36 字符规范小写 UUID。
fn validate_get_questions_ids(ids: &[String]) -> CommandResult<()> {
    if ids.len() > 100 || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len() {
        return Err(CommandError::validation("单次最多读取 100 道不重复的题目"));
    }
    for id in ids {
        crate::infra::parse_strict_canonical_uuid(id)
            .ok_or_else(|| CommandError::validation("题目标识无效"))?;
    }
    Ok(())
}

#[tauri::command]
pub async fn get_questions(
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> CommandResult<Vec<QuestionApi>> {
    validate_get_questions_ids(&ids)?;
    let database = state.database().await?;
    questions::load_questions_by_ids(database.pool(), &ids).await
}

#[tauri::command]
pub async fn get_question_stem_summaries(
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> CommandResult<Vec<QuestionStemSummaryApi>> {
    let database = state.database().await?;
    questions::get_question_stem_summaries(database.pool(), &ids).await
}

#[tauri::command]
pub async fn check_formula_compatibility(
    formulas: Vec<String>,
) -> CommandResult<Vec<Option<String>>> {
    if formulas.len() > 64 || formulas.iter().map(String::len).sum::<usize>() > 1024 * 1024 {
        return Err(CommandError::validation(
            "单次公式检查内容过多，请分批检查。",
        ));
    }
    tokio::task::spawn_blocking(move || {
        formulas
            .iter()
            .map(|latex| tex2word_math::try_to_omath(latex).err())
            .collect()
    })
    .await
    .map_err(|error| CommandError::new("FORMULA_CHECK_FAILED", error.to_string()))
}

#[tauri::command]
pub async fn check_question_duplicate(
    state: State<'_, AppState>,
    draft: QuestionDraftApi,
) -> CommandResult<QuestionDuplicateCheckApi> {
    let database = state.database().await?;
    questions::check_question_duplicate(database.pool(), &draft).await
}

#[tauri::command]
pub async fn check_question_duplicates_batch(
    state: State<'_, AppState>,
    request: QuestionDuplicateBatchRequestApi,
) -> CommandResult<QuestionDuplicateBatchResultApi> {
    let database = state.database().await?;
    questions::check_question_duplicates_batch(database.pool(), &request).await
}

#[tauri::command]
pub fn cancel_question_duplicate_scan(scan_id: String) -> CommandResult<()> {
    questions::cancel_question_duplicate_scan(&scan_id)
}

#[tauri::command]
pub async fn scan_question_duplicates(
    state: State<'_, AppState>,
    request: QuestionDuplicateScanRequestApi,
    scan_id: Option<String>,
) -> CommandResult<QuestionDuplicateScanResultApi> {
    let database = state.database().await?;
    questions::scan_question_duplicates_with_cancel(database.pool(), &request, scan_id.as_deref())
        .await
}

#[tauri::command]
pub async fn ignore_question_duplicate(
    state: State<'_, AppState>,
    request: IgnoreQuestionDuplicateRequestApi,
) -> CommandResult<()> {
    let database = state.database().await?;
    questions::ignore_question_duplicate(database.pool(), &request).await
}

#[tauri::command]
pub async fn save_question(
    state: State<'_, AppState>,
    draft: QuestionDraftApi,
) -> CommandResult<QuestionApi> {
    let database = state.database().await?;
    questions::save_question(database.pool(), &draft, state.app_version()).await
}

#[tauri::command]
pub async fn save_imported_questions(
    state: State<'_, AppState>,
    drafts: Vec<QuestionDraftApi>,
) -> CommandResult<Vec<String>> {
    let database = state.database().await?;
    questions::save_imported_questions(database.pool(), &drafts, state.app_version()).await
}

#[tauri::command]
pub async fn save_imported_question_overwrites(
    state: State<'_, AppState>,
    request: ImportedQuestionOverwriteRequestApi,
) -> CommandResult<ImportedQuestionOverwriteResultApi> {
    let database = state.database().await?;
    questions::save_imported_question_overwrites(database.pool(), &request, state.app_version())
        .await
}

#[tauri::command]
pub async fn batch_edit_questions(
    state: State<'_, AppState>,
    request: QuestionBatchEditRequestApi,
) -> CommandResult<QuestionBatchEditResultApi> {
    let database = state.database().await?;
    questions::batch_edit_questions(database.pool(), &request, state.app_version()).await
}

#[tauri::command]
pub async fn get_question_draft(
    state: State<'_, AppState>,
    question_id: Option<String>,
) -> CommandResult<Option<QuestionDraftRecordApi>> {
    let database = state.database().await?;
    drafts::get_question_draft(database.pool(), question_id.as_deref()).await
}

#[tauri::command]
pub async fn save_question_draft(
    state: State<'_, AppState>,
    draft: QuestionDraftApi,
) -> CommandResult<QuestionDraftRecordApi> {
    let database = state.database().await?;
    drafts::save_question_draft(database.pool(), &draft).await
}

#[tauri::command]
pub async fn delete_question_draft(
    state: State<'_, AppState>,
    question_id: Option<String>,
) -> CommandResult<()> {
    let database = state.database().await?;
    drafts::delete_question_draft(database.pool(), question_id.as_deref()).await
}

#[tauri::command]
pub async fn get_document_question_draft(
    state: State<'_, AppState>,
) -> CommandResult<Option<DocumentQuestionDraftRecordApi>> {
    let database = state.database().await?;
    drafts::get_document_question_draft(database.pool()).await
}

#[tauri::command]
pub async fn save_document_question_draft(
    state: State<'_, AppState>,
    payload: DocumentQuestionDraftPayloadApi,
) -> CommandResult<DocumentQuestionDraftRecordApi> {
    let database = state.database().await?;
    drafts::save_document_question_draft(database.pool(), &payload).await
}

#[tauri::command]
pub async fn delete_document_question_draft(state: State<'_, AppState>) -> CommandResult<()> {
    let database = state.database().await?;
    drafts::delete_document_question_draft(database.pool()).await
}

#[tauri::command]
pub async fn list_document_entry_templates(
    state: State<'_, AppState>,
) -> CommandResult<Vec<DocumentEntryTemplateApi>> {
    let database = state.database().await?;
    document_entry_templates::list(database.pool()).await
}

#[tauri::command]
pub async fn save_document_entry_template(
    state: State<'_, AppState>,
    request: SaveDocumentEntryTemplateRequestApi,
) -> CommandResult<DocumentEntryTemplateApi> {
    let database = state.database().await?;
    document_entry_templates::save(database.pool(), &request).await
}

#[tauri::command]
pub async fn set_default_document_entry_template(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<DocumentEntryTemplateApi> {
    let database = state.database().await?;
    document_entry_templates::set_default(database.pool(), &id).await
}

#[tauri::command]
pub async fn delete_document_entry_template(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<()> {
    let database = state.database().await?;
    document_entry_templates::delete(database.pool(), &id).await
}

#[tauri::command]
pub async fn get_word_import_draft(
    state: State<'_, AppState>,
) -> CommandResult<Option<WordImportDraftRecordApi>> {
    let database = state.database().await?;
    drafts::get_word_import_draft(database.pool()).await
}

#[tauri::command]
pub async fn save_word_import_draft(
    state: State<'_, AppState>,
    payload: WordImportDraftPayloadApi,
) -> CommandResult<WordImportDraftRecordApi> {
    let database = state.database().await?;
    drafts::save_word_import_draft(database.pool(), &payload).await
}

#[tauri::command]
pub async fn delete_word_import_draft(state: State<'_, AppState>) -> CommandResult<()> {
    let database = state.database().await?;
    drafts::delete_word_import_draft(database.pool()).await
}

#[tauri::command]
pub async fn merge_question_duplicates(
    state: State<'_, AppState>,
    request: super::duplicate_merge::MergeRequest,
) -> CommandResult<super::duplicate_merge::MergeReceipt> {
    let database = state.database().await?;
    super::duplicate_merge::merge(database.pool(), &request, state.app_version()).await
}

#[tauri::command]
pub async fn latest_question_duplicate_merge(
    state: State<'_, AppState>,
) -> CommandResult<Option<super::duplicate_merge::MergeReceipt>> {
    let database = state.database().await?;
    super::duplicate_merge::latest(database.pool()).await
}

#[tauri::command]
pub async fn undo_question_duplicate_merge(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<()> {
    let database = state.database().await?;
    super::duplicate_merge::undo(database.pool(), &id, state.app_version()).await
}

#[tauri::command]
pub async fn move_questions_to_recycle(
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> CommandResult<()> {
    let database = state.database().await?;
    questions::set_deleted(database.pool(), &ids, true, state.app_version()).await
}

#[tauri::command]
pub async fn restore_questions(state: State<'_, AppState>, ids: Vec<String>) -> CommandResult<()> {
    let database = state.database().await?;
    questions::set_deleted(database.pool(), &ids, false, state.app_version()).await
}

#[tauri::command]
pub async fn permanently_delete_questions(
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> CommandResult<()> {
    let database = state.database().await?;
    questions::permanently_delete(database.pool(), &ids, state.app_version()).await
}

#[tauri::command]
pub async fn list_papers(
    state: State<'_, AppState>,
    filters: PaperFiltersApi,
) -> CommandResult<PageResultApi<PaperSummaryApi>> {
    let database = state.database().await?;
    papers::list_papers(database.pool(), &filters).await
}

#[tauri::command]
pub async fn get_paper(state: State<'_, AppState>, id: String) -> CommandResult<Option<PaperApi>> {
    let database = state.database().await?;
    papers::get_paper(database.pool(), &id).await
}

#[tauri::command]
pub async fn save_paper(state: State<'_, AppState>, paper: PaperApi) -> CommandResult<PaperApi> {
    // 遵循全仓 `template_lock -> maintenance.read()` 统一锁序，防止与并发模板删除产生竞态冲突。
    let database = state.template_read_database().await?;
    papers::save_paper(database.pool(), &paper, state.app_version()).await
}

#[tauri::command]
pub async fn copy_paper(
    state: State<'_, AppState>,
    id: String,
    base_row_version: i64,
) -> CommandResult<PaperApi> {
    // 遵循全仓 `template_lock -> maintenance.read()` 统一锁序，防止与并发模板删除产生竞态冲突。
    let database = state.template_read_database().await?;
    papers::copy_paper(database.pool(), &id, base_row_version, state.app_version()).await
}

#[tauri::command]
pub async fn get_paper_recovery(
    state: State<'_, AppState>,
) -> CommandResult<Option<PaperRecoveryApi>> {
    let database = state.database().await?;
    papers::get_paper_recovery(database.pool()).await
}

#[tauri::command]
pub async fn save_paper_recovery(
    state: State<'_, AppState>,
    paper: PaperApi,
) -> CommandResult<PaperRecoveryApi> {
    let database = state.database().await?;
    papers::save_paper_recovery(database.pool(), &paper).await
}

#[tauri::command]
pub async fn clear_paper_recovery(
    state: State<'_, AppState>,
    revision: String,
) -> CommandResult<()> {
    let database = state.database().await?;
    papers::clear_paper_recovery(database.pool(), &revision).await
}

#[tauri::command]
pub async fn delete_paper(
    state: State<'_, AppState>,
    id: String,
    base_row_version: i64,
) -> CommandResult<()> {
    let database = state.database().await?;
    papers::delete_paper(database.pool(), &id, base_row_version, state.app_version()).await
}

#[tauri::command]
pub async fn delete_papers(
    state: State<'_, AppState>,
    requests: Vec<PaperDeleteRequestApi>,
) -> CommandResult<()> {
    let database = state.database().await?;
    papers::delete_papers(database.pool(), &requests, state.app_version()).await
}

#[tauri::command]
pub async fn export_paper_docx(
    state: State<'_, AppState>,
    request: ExportPaperDocxRequestApi,
) -> CommandResult<PaperDocxExportResultApi> {
    // Export holds the maintenance write lease so another app command cannot
    // change the persisted paper snapshot or managed template mid-export.
    let database = state.exclusive_database().await?;
    paper_export::export_paper_docx(&database, request, state.app_version()).await
}

#[tauri::command]
pub async fn export_question_bank(
    state: State<'_, AppState>,
    format: String,
    output_path: String,
) -> CommandResult<QuestionBankExportResultApi> {
    // A maintenance read lease blocks restore/data-move switching while still
    // allowing ordinary question editing during a long export. The exporter
    // takes its own SQLite read transaction for a consistent content snapshot.
    let database = state.database().await?;
    question_bank_export::export_question_bank(&database, &format, output_path).await
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> CommandResult<AppSettingsApi> {
    let database = state.database().await?;
    settings::get_settings(database.pool()).await
}

#[tauri::command]
pub async fn save_settings(
    state: State<'_, AppState>,
    settings: AppSettingsApi,
) -> CommandResult<AppSettingsApi> {
    // 持有模板读租约以与并发模板删除/配置互斥，防止默认模板校验期间状态漂移。
    let database = state.template_read_database().await?;
    settings::save_settings(database.pool(), &settings).await
}

#[tauri::command]
pub async fn create_initial_subject(state: State<'_, AppState>, name: String) -> CommandResult<()> {
    let database = state.database().await?;
    taxonomy::create_initial_subject(database.pool(), &name, state.app_version()).await
}

#[tauri::command]
pub async fn create_subject(state: State<'_, AppState>, name: String) -> CommandResult<String> {
    let database = state.database().await?;
    taxonomy::create_subject(database.pool(), &name, state.app_version()).await
}

#[tauri::command]
pub async fn update_subject(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> CommandResult<()> {
    let database = state.database().await?;
    taxonomy::update_subject(database.pool(), &id, &name, state.app_version()).await
}

#[tauri::command]
pub async fn delete_subject(state: State<'_, AppState>, id: String) -> CommandResult<()> {
    let database = state.database().await?;
    taxonomy::delete_subject(database.pool(), &id, state.app_version()).await
}

#[tauri::command]
pub async fn create_chapter(
    state: State<'_, AppState>,
    subject_id: String,
    name: String,
) -> CommandResult<String> {
    let database = state.database().await?;
    taxonomy::create_chapter(database.pool(), &subject_id, &name, state.app_version()).await
}

#[tauri::command]
pub async fn update_chapter(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> CommandResult<()> {
    let database = state.database().await?;
    taxonomy::update_chapter(database.pool(), &id, &name, state.app_version()).await
}

#[tauri::command]
pub async fn delete_chapter(state: State<'_, AppState>, id: String) -> CommandResult<()> {
    let database = state.database().await?;
    taxonomy::delete_chapter(database.pool(), &id, state.app_version()).await
}

#[tauri::command]
pub async fn create_unit(
    state: State<'_, AppState>,
    chapter_id: String,
    name: String,
) -> CommandResult<String> {
    let database = state.database().await?;
    taxonomy::create_unit(database.pool(), &chapter_id, &name, state.app_version()).await
}

#[tauri::command]
pub async fn update_unit(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> CommandResult<()> {
    let database = state.database().await?;
    taxonomy::update_unit(database.pool(), &id, &name, state.app_version()).await
}

#[tauri::command]
pub async fn delete_unit(state: State<'_, AppState>, id: String) -> CommandResult<()> {
    let database = state.database().await?;
    taxonomy::delete_unit(database.pool(), &id, state.app_version()).await
}

#[tauri::command]
pub async fn create_tag(state: State<'_, AppState>, name: String) -> CommandResult<String> {
    let database = state.database().await?;
    taxonomy::create_tag(database.pool(), &name, state.app_version()).await
}

#[tauri::command]
pub async fn update_tag(state: State<'_, AppState>, id: String, name: String) -> CommandResult<()> {
    let database = state.database().await?;
    taxonomy::update_tag(database.pool(), &id, &name, state.app_version()).await
}

#[tauri::command]
pub async fn delete_tag(state: State<'_, AppState>, id: String) -> CommandResult<()> {
    let database = state.database().await?;
    taxonomy::delete_tag(database.pool(), &id, state.app_version()).await
}

#[tauri::command]
pub async fn save_subject_order(
    state: State<'_, AppState>,
    items: Vec<TaxonomyOrderItemApi>,
) -> CommandResult<()> {
    let database = state.database().await?;
    taxonomy::save_subject_order(database.pool(), &items, state.app_version()).await
}

#[tauri::command]
pub async fn save_chapter_order(
    state: State<'_, AppState>,
    subject_id: String,
    items: Vec<TaxonomyOrderItemApi>,
) -> CommandResult<()> {
    let database = state.database().await?;
    taxonomy::save_chapter_order(database.pool(), &subject_id, &items, state.app_version()).await
}

#[tauri::command]
pub async fn save_unit_order(
    state: State<'_, AppState>,
    chapter_id: String,
    items: Vec<TaxonomyOrderItemApi>,
) -> CommandResult<()> {
    let database = state.database().await?;
    taxonomy::save_unit_order(database.pool(), &chapter_id, &items, state.app_version()).await
}

#[tauri::command]
pub async fn list_templates(state: State<'_, AppState>) -> CommandResult<Vec<WordTemplateApi>> {
    let database = state.template_read_database().await?;
    templates::list_verified_templates(&database).await
}

#[tauri::command]
pub async fn import_template(
    state: State<'_, AppState>,
    source_path: String,
    name: Option<String>,
) -> CommandResult<TemplateImportResultApi> {
    let source = templates::validated_import_source_path(&source_path)?;
    let database = state.template_write_database().await?;
    templates::import_template(&database, source, name, state.app_version()).await
}

#[tauri::command]
pub async fn get_template_configuration_preview(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<TemplateConfigurationPreviewApi> {
    let database = state.template_read_database().await?;
    templates::get_template_configuration_preview(&database, &id).await
}

#[tauri::command]
pub async fn get_template_layout_preview(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<TemplateLayoutPreviewApi> {
    let database = state.template_read_database().await?;
    templates::get_template_layout_preview(&database, &id).await
}

#[tauri::command]
pub async fn configure_template_regions(
    state: State<'_, AppState>,
    request: ConfigureTemplateRegionsRequestApi,
) -> CommandResult<WordTemplateApi> {
    let configuration = templates::parse_region_configuration(&request)?;
    let database = state.template_write_database().await?;
    templates::configure_template_regions(&database, &request, configuration, state.app_version())
        .await
}

#[tauri::command]
pub async fn rename_template(
    state: State<'_, AppState>,
    id: String,
    name: String,
    base_row_version: i64,
) -> CommandResult<WordTemplateApi> {
    let database = state.template_write_database().await?;
    templates::rename_and_verify_template(
        &database,
        &id,
        &name,
        base_row_version,
        state.app_version(),
    )
    .await
}

#[tauri::command]
pub async fn delete_template(
    state: State<'_, AppState>,
    id: String,
    base_row_version: i64,
) -> CommandResult<()> {
    let database = state.template_write_database().await?;
    templates::delete_template_with_cleanup(&database, &id, base_row_version, state.app_version())
        .await
}

#[tauri::command]
pub async fn set_default_template(
    state: State<'_, AppState>,
    id: String,
    base_row_version: i64,
) -> CommandResult<()> {
    let database = state.template_write_database().await?;
    templates::set_default_template(database.pool(), &id, base_row_version, state.app_version())
        .await?;
    Ok(())
}

#[tauri::command]
pub async fn restore_builtin_templates(
    state: State<'_, AppState>,
) -> CommandResult<RestoreBuiltinTemplatesResultApi> {
    let database = state.template_write_database().await?;
    builtin_templates::restore_builtin_templates(&database, state.app_version()).await
}

#[tauri::command]
pub async fn list_backups(state: State<'_, AppState>) -> CommandResult<Vec<BackupRecordApi>> {
    let database = state.database().await?;
    backups::list_backups(&database).await
}

#[tauri::command]
pub async fn create_backup(
    state: State<'_, AppState>,
    output_path: String,
) -> CommandResult<BackupCreateResultApi> {
    let output = PathBuf::from(output_path.trim());
    let database = state.exclusive_database().await?;
    backups::create_manual_backup(&database, output, state.app_version()).await
}

#[tauri::command]
pub async fn run_automatic_backup(
    state: State<'_, AppState>,
) -> CommandResult<AutomaticBackupRunApi> {
    let database = state.exclusive_database().await?;
    backups::run_automatic_backup_if_due(&database, state.app_version()).await
}

#[tauri::command]
pub async fn prepare_restore(
    state: State<'_, AppState>,
    backup_path: String,
) -> CommandResult<RestorePlanApi> {
    state.ensure_location_confirmed()?;
    restore_workflow::prepare_restore(&state, PathBuf::from(backup_path.trim())).await
}

#[tauri::command]
pub async fn cancel_restore(
    state: State<'_, AppState>,
    restore_token: String,
) -> CommandResult<()> {
    state.ensure_location_confirmed()?;
    restore_workflow::cancel_restore(&state, restore_token.trim()).await
}

#[tauri::command]
pub async fn schedule_restore(
    app: AppHandle,
    state: State<'_, AppState>,
    request: ScheduleRestoreRequestApi,
) -> CommandResult<RestoreScheduledApi> {
    state.ensure_location_confirmed()?;
    let scheduled = restore_workflow::schedule_restore(&state, &request).await?;
    let restart_app = app.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(800));
        restart_app.restart();
    });
    Ok(scheduled)
}

#[tauri::command]
pub async fn get_last_restore_result(
    state: State<'_, AppState>,
) -> CommandResult<Option<RestoreResultApi>> {
    state.ensure_location_confirmed()?;
    let _maintenance = state.maintenance_read_lease().await;
    state.ensure_location_confirmed()?;
    restore_workflow::get_last_restore_result(state.data_root())
}

#[tauri::command]
pub async fn acknowledge_restore_result(
    state: State<'_, AppState>,
    operation_id: String,
) -> CommandResult<()> {
    state.ensure_location_confirmed()?;
    let _maintenance = state.maintenance_read_lease().await;
    state.ensure_location_confirmed()?;
    restore_workflow::acknowledge_restore_result(state.data_root(), operation_id.trim())
}

#[tauri::command]
pub async fn pick_data_directory(app: AppHandle) -> CommandResult<Option<String>> {
    dialogs::pick_data_directory(app).await
}

#[tauri::command]
pub async fn pick_export_directory(app: AppHandle) -> CommandResult<Option<String>> {
    dialogs::pick_export_directory(app).await
}

#[tauri::command]
pub async fn open_data_directory(
    app: AppHandle,
    state: State<'_, AppState>,
    component: String,
) -> CommandResult<()> {
    if component.trim() == "logs" {
        return dialogs::open_logs_directory(&app);
    }
    state.ensure_location_confirmed()?;
    dialogs::open_data_directory(&state, &component).await
}

#[tauri::command]
pub async fn open_exported_file(path: String) -> CommandResult<()> {
    dialogs::open_exported_file(&path)
}

#[tauri::command]
pub async fn reveal_exported_file(path: String) -> CommandResult<()> {
    dialogs::reveal_exported_file(&path)
}

#[tauri::command]
pub async fn prepare_data_move(
    state: State<'_, AppState>,
    target_data_root: String,
) -> CommandResult<DataMovePlanApi> {
    data_move_workflow::prepare_data_move(&state, PathBuf::from(target_data_root.trim())).await
}

#[tauri::command]
pub async fn cancel_data_move(
    app: AppHandle,
    state: State<'_, AppState>,
    move_token: String,
) -> CommandResult<()> {
    state.ensure_location_confirmed()?;
    let bootstrap_dir = app
        .path()
        .app_local_data_dir()
        .map_err(|error| {
            CommandError::new(
                "DATA_MOVE_BOOTSTRAP_PATH_FAILED",
                format!("无法确定数据目录引导位置：{error}"),
            )
        })?
        .join("bootstrap");
    data_move_workflow::cancel_data_move(&state, &bootstrap_dir, move_token.trim()).await
}

#[tauri::command]
pub async fn schedule_data_move(
    app: AppHandle,
    state: State<'_, AppState>,
    request: ScheduleDataMoveRequestApi,
) -> CommandResult<DataMoveScheduledApi> {
    let bootstrap_dir = app
        .path()
        .app_local_data_dir()
        .map_err(|error| {
            CommandError::new(
                "DATA_MOVE_BOOTSTRAP_PATH_FAILED",
                format!("无法确定数据目录引导位置：{error}"),
            )
        })?
        .join("bootstrap");
    let scheduled =
        data_move_workflow::schedule_data_move(&state, &bootstrap_dir, &request).await?;
    let restart_app = app.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(800));
        restart_app.restart();
    });
    Ok(scheduled)
}

#[tauri::command]
pub async fn get_last_data_move_result(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<Option<DataMoveResultApi>> {
    state.ensure_location_confirmed()?;
    let bootstrap_dir = app
        .path()
        .app_local_data_dir()
        .map_err(|error| {
            CommandError::new(
                "DATA_MOVE_BOOTSTRAP_PATH_FAILED",
                format!("无法确定数据目录引导位置：{error}"),
            )
        })?
        .join("bootstrap");
    data_move_workflow::get_last_data_move_result(&bootstrap_dir)
}

#[tauri::command]
pub async fn acknowledge_data_move_result(
    app: AppHandle,
    state: State<'_, AppState>,
    operation_id: String,
) -> CommandResult<()> {
    state.ensure_location_confirmed()?;
    let bootstrap_dir = app
        .path()
        .app_local_data_dir()
        .map_err(|error| {
            CommandError::new(
                "DATA_MOVE_BOOTSTRAP_PATH_FAILED",
                format!("无法确定数据目录引导位置：{error}"),
            )
        })?
        .join("bootstrap");
    data_move_workflow::acknowledge_data_move_result(&bootstrap_dir, operation_id.trim())
}

#[tauri::command]
pub async fn pick_backup_save_path(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<Option<String>> {
    state.ensure_location_confirmed()?;
    dialogs::pick_backup_save_path(app, &state).await
}

#[tauri::command]
pub async fn pick_backup_file(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CommandResult<Option<String>> {
    state.ensure_location_confirmed()?;
    dialogs::pick_backup_file(app, &state).await
}

#[tauri::command]
pub async fn begin_word_import(
    state: State<'_, AppState>,
    request: AnalyzeDocxRequestApi,
    task_id: Option<String>,
) -> CommandResult<BeginWordImportResultApi> {
    let task = super::tasks::Task::start(task_id)?;
    let control = task.context();
    let prepared =
        tokio::task::spawn_blocking(move || docx::prepare_word_import_with_task(request, &control))
            .await
            .map_err(|error| {
                CommandError::new(
                    "WORD_IMPORT_TASK_FAILED",
                    format!("Word 导入准备任务未能正常完成：{error}"),
                )
            })??;
    // 外部文件解析完成后再获取全局写锁，避免大文件 CPU/IO 解析阻塞全应用或在失败/取消时无谓占锁。
    let database = state.exclusive_database().await?;
    task.context().begin_commit()?;
    resources::begin_word_import(database.pool(), database.paths(), prepared).await
}

#[tauri::command]
pub async fn inspect_excel_workbook(
    state: State<'_, AppState>,
    input_path: String,
) -> CommandResult<ExcelWorkbookInspectionApi> {
    let _maintenance_lease = state.maintenance_read_lease().await;
    tokio::task::spawn_blocking(move || excel_import::inspect_workbook(input_path))
        .await
        .map_err(|error| {
            CommandError::new(
                "XLSX_INSPECTION_TASK_FAILED",
                format!("Excel 检查任务未能正常完成：{error}"),
            )
        })?
}

#[tauri::command]
pub async fn begin_excel_import(
    state: State<'_, AppState>,
    request: ExcelImportRequestApi,
    task_id: Option<String>,
) -> CommandResult<BeginExcelImportResultApi> {
    let task = super::tasks::Task::start(task_id)?;
    let control = task.context();
    let prepared = tokio::task::spawn_blocking(move || {
        excel_import::prepare_import_with_task(request, &control)
    })
    .await
    .map_err(|error| {
        CommandError::new(
            "XLSX_IMPORT_TASK_FAILED",
            format!("Excel 导入准备任务未能正常完成：{error}"),
        )
    })??;
    // 外部文件解析完成后再获取全局写锁，避免大文件 CPU/IO 解析阻塞全应用或在失败/取消时无谓占锁。
    let database = state.exclusive_database().await?;
    task.context().begin_commit()?;
    resources::begin_excel_import(database.pool(), prepared).await
}

#[tauri::command]
pub fn background_task_progress(task_id: String) -> CommandResult<super::tasks::Progress> {
    super::tasks::progress(&task_id)
}
#[tauri::command]
pub fn cancel_background_task(task_id: String) -> CommandResult<()> {
    super::tasks::cancel(&task_id)
}

#[tauri::command]
pub async fn create_excel_import_template(
    output_path: String,
) -> CommandResult<ExcelImportTemplateResultApi> {
    tokio::task::spawn_blocking(move || excel_import::create_template(output_path))
        .await
        .map_err(|error| {
            CommandError::new(
                "XLSX_TEMPLATE_TASK_FAILED",
                format!("Excel 模板生成任务未能正常完成：{error}"),
            )
        })?
}

#[tauri::command]
pub async fn get_managed_image(
    state: State<'_, AppState>,
    resource_id: String,
) -> CommandResult<ManagedImagePayloadApi> {
    let database = state.database().await?;
    resources::get_managed_image(database.pool(), database.paths(), resource_id.trim()).await
}

#[tauri::command]
pub async fn store_managed_images(
    state: State<'_, AppState>,
    request: StoreManagedImagesRequestApi,
) -> CommandResult<Vec<ManagedImagePayloadApi>> {
    let database = state.database().await?;
    resources::store_managed_images(database.pool(), database.paths(), request).await
}

#[tauri::command]
pub async fn read_wps_clipboard_images(
    request: ReadWpsClipboardImagesRequestApi,
) -> CommandResult<Vec<WpsClipboardImagePayloadApi>> {
    tokio::task::spawn_blocking(move || resources::read_wps_clipboard_images(request))
        .await
        .map_err(|error| {
            CommandError::new(
                "WPS_CLIPBOARD_IMAGE_TASK_FAILED",
                format!("WPS 剪贴板图片读取任务未能正常完成：{error}"),
            )
        })?
}

#[tauri::command]
pub async fn pick_docx_file(app: AppHandle) -> CommandResult<Option<String>> {
    dialogs::pick_docx_file(app).await
}

#[tauri::command]
pub async fn pick_xlsx_file(app: AppHandle) -> CommandResult<Option<String>> {
    dialogs::pick_xlsx_file(app).await
}

#[tauri::command]
pub async fn pick_docx_save_path(
    app: AppHandle,
    state: State<'_, AppState>,
    suggested_name: String,
) -> CommandResult<Option<String>> {
    dialogs::pick_docx_save_path(app, &state, &suggested_name).await
}

#[tauri::command]
pub async fn pick_xlsx_save_path(
    app: AppHandle,
    state: State<'_, AppState>,
    suggested_name: String,
) -> CommandResult<Option<String>> {
    dialogs::pick_xlsx_save_path(app, &state, &suggested_name).await
}

#[tauri::command]
pub async fn list_question_history(
    state: State<'_, AppState>,
    question_id: String,
) -> CommandResult<Vec<serde_json::Value>> {
    let db = state.database().await?;
    super::question_history::list(db.pool(), &question_id).await
}
#[tauri::command]
pub async fn get_question_history(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<QuestionApi> {
    let db = state.database().await?;
    super::question_history::detail(db.pool(), &id).await
}
#[tauri::command]
pub async fn restore_question_history(
    state: State<'_, AppState>,
    id: String,
    expected_version: i64,
) -> CommandResult<QuestionApi> {
    let db = state.database().await?;
    super::question_history::restore(db.pool(), &id, expected_version, state.app_version()).await
}
#[tauri::command]
pub async fn list_question_batches(
    state: State<'_, AppState>,
) -> CommandResult<Vec<serde_json::Value>> {
    let db = state.database().await?;
    super::question_history::batches(db.pool()).await
}
#[tauri::command]
pub async fn undo_question_batch(state: State<'_, AppState>, id: String) -> CommandResult<()> {
    let db = state.database().await?;
    super::question_history::undo(db.pool(), &id, state.app_version()).await
}
#[tauri::command]
pub async fn list_saved_question_filters(
    state: State<'_, AppState>,
) -> CommandResult<Vec<serde_json::Value>> {
    let db = state.database().await?;
    super::question_history::filters(db.pool()).await
}
#[tauri::command]
pub async fn save_question_filter(
    state: State<'_, AppState>,
    name: String,
    filters: QuestionFiltersApi,
) -> CommandResult<()> {
    let db = state.database().await?;
    super::question_history::save_filter(db.pool(), &name, filters).await
}
#[tauri::command]
pub async fn delete_question_filter(state: State<'_, AppState>, id: String) -> CommandResult<()> {
    let db = state.database().await?;
    super::question_history::delete_filter(db.pool(), &id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_get_questions_ids_enforces_canonical_lowercase_uuid_uniqueness_and_limit() {
        let valid_id = "018f4c1a-1234-7abc-8def-0123456789ab".to_owned();
        assert!(validate_get_questions_ids(std::slice::from_ref(&valid_id)).is_ok());

        for invalid in [
            "018F4C1A-1234-7ABC-8DEF-0123456789AB",
            "018f4c1a12347abc8def0123456789ab",
            "{018f4c1a-1234-7abc-8def-0123456789ab}",
            "invalid-id",
        ] {
            let err = validate_get_questions_ids(&[invalid.to_owned()])
                .expect_err("non-canonical UUID must be rejected");
            assert_eq!(err.code, "VALIDATION_ERROR", "invalid={invalid}");
        }

        let dup_err = validate_get_questions_ids(&[valid_id.clone(), valid_id])
            .expect_err("duplicate ids must be rejected");
        assert_eq!(dup_err.code, "VALIDATION_ERROR");

        let too_many = (0..101)
            .map(|_| uuid::Uuid::now_v7().to_string())
            .collect::<Vec<_>>();
        let limit_err =
            validate_get_questions_ids(&too_many).expect_err("more than 100 ids must be rejected");
        assert_eq!(limit_err.code, "VALIDATION_ERROR");
    }

    #[test]
    fn degraded_bootstrap_hides_unconfirmed_data_root_and_enforces_location_guard() {
        let locked = AppState::location_locked(
            PathBuf::from(r"C:\unconfirmed\fallback"),
            "0.1.110".to_owned(),
            "无法确认数据目录配置".to_owned(),
        );
        assert_eq!(degraded_bootstrap_data_root(&locked), "");
        let guard_err = locked
            .ensure_location_confirmed()
            .expect_err("location_locked state must reject directory/recovery commands");
        assert_eq!(guard_err.code, "LOCATION_UNCONFIRMED");

        let unavailable = AppState::unavailable(
            PathBuf::from(r"D:\confirmed\question-bank"),
            "0.1.110".to_owned(),
            "database is locked".to_owned(),
        );
        assert_eq!(
            degraded_bootstrap_data_root(&unavailable),
            r"D:\confirmed\question-bank"
        );
        assert!(unavailable.ensure_location_confirmed().is_ok());
    }
}
