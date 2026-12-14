use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, Sqlite, SqlitePool, Transaction};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::{
    db::{Database, DatabasePaths},
    docx::{
        CanvasPaperLayout, DocxLimits, PackageKind, PaperColumnOverride, PaperContentMode,
        PaperImageRelationship, PaperPageSetupOverride, PaperRichDocument, PaperRichItem,
        TemplateStyleProfile, analyze_template_package_with_requirements,
        build_standalone_canvas_template_docx, canvas_has_active_header, canvas_needs_footer_part,
        collect_canvas_images, extract_canvas_column_override,
        next_available_drawing_id_in_package, override_document_columns,
        override_document_page_setup, package_has_even_and_odd_headers, parse_canvas_layout,
        parse_rich_content, render_canvas_paper_document_xml_with_package_context,
        render_rich_paper_document_xml_with_styles_and_drawing_id,
    },
    infra::now_millis_i64 as now_millis,
};

const STANDALONE_CANVAS_TEMPLATE_NAME: &str = "当前排版（不使用模板）";

use super::{
    docx,
    models::{
        CommandError, CommandResult, DocxDiagnosticApi, ExportPaperDocxRequestApi,
        PaperDocxExportResultApi, QuestionApi, RichContentApi,
    },
    resources,
    templates_core::{self, is_managed_template_file_name},
};

#[derive(Debug, FromRow)]
struct PaperExportRow {
    id: String,
    title: String,
    paper_status: String,
    export_content_mode: String,
    preferred_template_id: Option<String>,
    layout_json: Option<String>,
    row_version: i64,
}

#[derive(Debug, FromRow)]
struct PaperItemExportRow {
    position: i64,
    snapshot_json: String,
}

#[derive(Debug, FromRow)]
struct TemplateExportRow {
    id: String,
    name: String,
    file_rel_path: String,
    file_sha256: Vec<u8>,
    file_byte_size: i64,
    analysis_json: String,
}

#[derive(Clone, Debug, FromRow)]
struct ExportImageRow {
    id: String,
    sha256: Vec<u8>,
    mime_type: String,
    storage_rel_path: String,
    byte_size: i64,
    intrinsic_width_px: Option<i64>,
    intrinsic_height_px: Option<i64>,
    availability_status: String,
}

#[derive(Clone, Debug)]
struct WorkerImage {
    resource_id: String,
    mime_type: String,
    bytes: Vec<u8>,
    width_px: u32,
    height_px: u32,
}

#[derive(Clone, Debug)]
struct CanvasExportPayload {
    layout: CanvasPaperLayout,
    inline_image_keys_by_data_url: BTreeMap<String, String>,
}

#[derive(Debug)]
struct ExportSnapshot {
    paper: PaperExportRow,
    questions: Vec<QuestionApi>,
    template: Option<TemplateExportRow>,
    template_sha256: Option<[u8; 32]>,
    template_style_profile: Option<TemplateStyleProfile>,
    page_setup_override: Option<PaperPageSetupOverride>,
    column_override: Option<PaperColumnOverride>,
    canvas_export: Option<CanvasExportPayload>,
    output_path: String,
    output_filename: String,
    mode: PaperContentMode,
    images: Vec<WorkerImage>,
    recovered_image_relationships: usize,
}

pub(crate) async fn export_paper_docx(
    database: &Database,
    request: ExportPaperDocxRequestApi,
    app_version: &str,
) -> CommandResult<PaperDocxExportResultApi> {
    validate_uuid(&request.paper_id, "试卷 ID")?;
    if !request.template_id.trim().is_empty() {
        validate_uuid(request.template_id.trim(), "模板 ID")?;
    }
    if request.expected_paper_row_version < 1 {
        return Err(CommandError::validation("试卷版本号无效。"));
    }
    let (requested_output_path, output_filename) = validate_requested_output(&request.output_path)?;
    let snapshot = load_snapshot(
        database.pool(),
        database.paths(),
        &request,
        requested_output_path,
        output_filename,
    )
    .await?;
    let export_run_id = create_export_run(database.pool(), &snapshot, app_version).await?;

    let templates_dir = database.paths().templates_dir().to_path_buf();
    let worker_snapshot = snapshot_for_worker(&snapshot);
    let worker_result =
        tokio::task::spawn_blocking(move || perform_export(&templates_dir, &worker_snapshot))
            .await
            .map_err(|error| {
                CommandError::new(
                    "PAPER_EXPORT_TASK_FAILED",
                    format!("试卷 Word 导出任务未能正常完成：{error}"),
                )
            });

    let outcome = match worker_result {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(error)) => {
            mark_export_failed(database.pool(), &export_run_id, &error.code, &error.message)
                .await?;
            return Err(error);
        }
        Err(error) => {
            mark_export_failed(database.pool(), &export_run_id, &error.code, &error.message)
                .await?;
            return Err(error);
        }
    };

    if !outcome.exported {
        let (code, message) = first_error(&outcome.diagnostics);
        mark_export_failed(database.pool(), &export_run_id, code, message).await?;
        return Ok(result_from_outcome(&snapshot, Some(export_run_id), outcome));
    }

    let output_bytes = match outcome.output_bytes {
        Some(bytes) => bytes,
        None => {
            let error = CommandError::new(
                "PAPER_EXPORT_OUTPUT_METADATA_MISSING",
                "导出器报告成功，但没有返回文件大小。",
            );
            remove_committed_output(Path::new(&outcome.output_path));
            mark_export_failed(database.pool(), &export_run_id, &error.code, &error.message)
                .await?;
            return Err(error);
        }
    };
    let output_path = PathBuf::from(&outcome.output_path);
    let (actual_bytes, output_sha256) = match hash_verified_output(&output_path, output_bytes) {
        Ok(metadata) => metadata,
        Err(error) => {
            remove_committed_output(&output_path);
            mark_export_failed(database.pool(), &export_run_id, &error.code, &error.message)
                .await?;
            return Err(error);
        }
    };
    if let Err(error) = mark_export_succeeded(
        database.pool(),
        &export_run_id,
        &outcome.output_path,
        &snapshot.output_filename,
        actual_bytes,
        &output_sha256,
        app_version,
        &snapshot.paper.id,
    )
    .await
    {
        // A file must not be presented as a successfully recorded export if
        // the authoritative run row could not be committed.
        remove_committed_output(&output_path);
        let _ =
            mark_export_failed(database.pool(), &export_run_id, &error.code, &error.message).await;
        return Err(error);
    }

    Ok(result_from_outcome(&snapshot, Some(export_run_id), outcome))
}

pub(crate) async fn export_question_bank_docx(
    database: &Database,
    mut transaction: Transaction<'_, Sqlite>,
    mut questions: Vec<QuestionApi>,
    output_path: String,
) -> CommandResult<u64> {
    let mode = PaperContentMode::PaperAnswersExplanations;
    let (images, _recovered_image_relationships) =
        load_export_images(&mut transaction, database.paths(), &questions, mode).await?;
    transaction.commit().await.map_err(CommandError::database)?;

    for question in &mut questions {
        let type_name = question
            .question_type_name
            .clone()
            .unwrap_or_else(|| question.question_type.clone());
        let section = format!(
            "{} / {} / {}",
            question.subject_name, question.chapter_name, type_name
        );
        question.question_type = section.clone();
        question.question_type_name = Some(section);

        if !question.tags.is_empty() {
            let tags = question
                .tags
                .iter()
                .map(|tag| tag.name.trim())
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
                .join("、");
            if !tags.is_empty() {
                // 若原题仅保存了 plain_text 而 html 为空，直接追加标签片段会让下游只解析 html
                // 从而丢失原题干，因此需先将 plain_text 按行转为段落写入 html。
                if question.stem.html.trim().is_empty()
                    && !question.stem.plain_text.trim().is_empty()
                {
                    let paragraphs = question
                        .stem
                        .plain_text
                        .replace("\r\n", "\n")
                        .replace('\r', "\n")
                        .split('\n')
                        .map(|line| format!("<p>{}</p>", escape_export_html(line)))
                        .collect::<String>();
                    question.stem.html.push_str(&paragraphs);
                }
                question
                    .stem
                    .html
                    .push_str(&format!("<p>标签：{}</p>", escape_export_html(&tags)));
                if !question.stem.plain_text.is_empty() {
                    question.stem.plain_text.push('\n');
                }
                question.stem.plain_text.push_str("标签：");
                question.stem.plain_text.push_str(&tags);
            }
        }

        clear_source_ooxml(question);
    }

    tokio::task::spawn_blocking(move || {
        let template_bytes = question_bank_template()?;
        let mut rich_paper =
            build_rich_paper("TK试题题库", &questions, mode).map_err(|diagnostics| {
                let (code, message) = first_error(&diagnostics);
                CommandError::new(code.to_owned(), message.to_owned())
            })?;
        rich_paper.omit_empty_field_placeholders = true;
        let package_parts =
            prepare_rich_package_parts(&template_bytes, &images).map_err(|error| {
                CommandError::new(
                    "QUESTION_BANK_DOCX_PACKAGE_PREPARATION_FAILED",
                    format!("Word 题库图片打包失败：{error}"),
                )
            })?;
        let limits = DocxLimits::default();
        let analysis = analyze_template_package_with_requirements(
            Cursor::new(&template_bytes),
            &["ZT_QUESTIONS"],
            &limits,
        )
        .map_err(|error| {
            CommandError::new(
                "QUESTION_BANK_DOCX_TEMPLATE_INVALID",
                format!("内置 Word 题库模板无法读取：{error}"),
            )
        })?;
        let template_document_xml = analysis.document_xml.ok_or_else(|| {
            CommandError::new(
                "QUESTION_BANK_DOCX_TEMPLATE_INVALID",
                "内置 Word 题库模板缺少正文。",
            )
        })?;
        let mut excluded_drawing_parts: BTreeSet<String> =
            package_parts.replacements.keys().cloned().collect();
        excluded_drawing_parts.insert("word/document.xml".to_owned());
        let base_min_drawing_id =
            next_available_drawing_id_in_package(&template_bytes, &excluded_drawing_parts, &limits)
                .map_err(|error| {
                    CommandError::new(
                        "QUESTION_BANK_DOCX_TEMPLATE_INVALID",
                        format!("内置 Word 题库模板无法读取：{error}"),
                    )
                })?;
        let rendered = render_rich_paper_document_xml_with_styles_and_drawing_id(
            &template_document_xml,
            &rich_paper,
            &package_parts.image_relationships,
            None,
            base_min_drawing_id,
            &limits,
        )
        .map_err(|error| {
            CommandError::new(
                "QUESTION_BANK_DOCX_RENDER_FAILED",
                format!("Word 题库内容生成失败：{error}"),
            )
        })?;
        let exported = docx::export_managed_template_bytes_with_parts(
            template_bytes,
            output_path,
            rendered.document_xml,
            package_parts.replacements,
            package_parts.additions,
        )?;
        if !exported.exported {
            let (code, message) = first_error(&exported.diagnostics);
            return Err(CommandError::new(code.to_owned(), message.to_owned()));
        }
        exported.output_bytes.ok_or_else(|| {
            CommandError::new(
                "QUESTION_BANK_DOCX_OUTPUT_METADATA_MISSING",
                "Word 题库已生成，但没有返回文件大小。",
            )
        })
    })
    .await
    .map_err(|error| {
        CommandError::new(
            "QUESTION_BANK_DOCX_TASK_FAILED",
            format!("Word 题库导出任务未能正常完成：{error}"),
        )
    })?
}

fn clear_source_ooxml(question: &mut QuestionApi) {
    question.stem.source_ooxml = None;
    question.answer.source_ooxml = None;
    question.explanation.source_ooxml = None;
    for option in &mut question.options {
        option.content.source_ooxml = None;
    }
}

fn escape_export_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn question_bank_template() -> CommandResult<Vec<u8>> {
    const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>"#;
    const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    const DOCUMENT: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p><w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1134" w:right="1134" w:bottom="1134" w:left="1134" w:header="708" w:footer="708" w:gutter="0"/></w:sectPr></w:body></w:document>"#;
    const DOCUMENT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
    const STYLES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="DengXian" w:eastAsia="等线" w:hAnsi="DengXian"/><w:sz w:val="22"/><w:szCs w:val="22"/></w:rPr></w:rPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#;

    let cursor = Cursor::new(Vec::new());
    let mut writer = ZipWriter::new(cursor);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in [
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("_rels/.rels", ROOT_RELS.as_bytes()),
        ("word/document.xml", DOCUMENT.as_bytes()),
        ("word/_rels/document.xml.rels", DOCUMENT_RELS.as_bytes()),
        ("word/styles.xml", STYLES.as_bytes()),
    ] {
        writer.start_file(name, options).map_err(|error| {
            CommandError::new(
                "QUESTION_BANK_DOCX_TEMPLATE_BUILD_FAILED",
                format!("内置 Word 题库模板生成失败：{error}"),
            )
        })?;
        writer.write_all(bytes).map_err(|error| {
            CommandError::new(
                "QUESTION_BANK_DOCX_TEMPLATE_BUILD_FAILED",
                format!("内置 Word 题库模板写入失败：{error}"),
            )
        })?;
    }
    writer
        .finish()
        .map(|cursor| cursor.into_inner())
        .map_err(|error| {
            CommandError::new(
                "QUESTION_BANK_DOCX_TEMPLATE_BUILD_FAILED",
                format!("内置 Word 题库模板封装失败：{error}"),
            )
        })
}

#[derive(Clone, Debug)]
struct WorkerTemplateInfo {
    managed_template_name: String,
    template_byte_size: u64,
    template_sha256: [u8; 32],
    template_style_profile: Option<TemplateStyleProfile>,
}

#[derive(Debug)]
struct WorkerSnapshot {
    title: String,
    mode: PaperContentMode,
    questions: Vec<QuestionApi>,
    template: Option<WorkerTemplateInfo>,
    page_setup_override: Option<PaperPageSetupOverride>,
    column_override: Option<PaperColumnOverride>,
    canvas_export: Option<CanvasExportPayload>,
    output_path: String,
    images: Vec<WorkerImage>,
    recovered_image_relationships: usize,
}

#[derive(Debug)]
struct WorkerOutcome {
    exported: bool,
    output_path: String,
    output_bytes: Option<u64>,
    rewritten_parts: Vec<String>,
    diagnostics: Vec<DocxDiagnosticApi>,
}

fn snapshot_for_worker(snapshot: &ExportSnapshot) -> WorkerSnapshot {
    let template = match (&snapshot.template, snapshot.template_sha256) {
        (Some(tpl), Some(sha)) => Some(WorkerTemplateInfo {
            managed_template_name: tpl.file_rel_path.clone(),
            template_byte_size: tpl.file_byte_size as u64,
            template_sha256: sha,
            template_style_profile: snapshot.template_style_profile.clone(),
        }),
        _ => None,
    };
    WorkerSnapshot {
        title: snapshot.paper.title.clone(),
        mode: snapshot.mode,
        questions: snapshot.questions.clone(),
        template,
        page_setup_override: snapshot.page_setup_override,
        column_override: snapshot.column_override,
        canvas_export: snapshot.canvas_export.clone(),
        output_path: snapshot.output_path.clone(),
        images: snapshot.images.clone(),
        recovered_image_relationships: snapshot.recovered_image_relationships,
    }
}

fn perform_export(templates_dir: &Path, snapshot: &WorkerSnapshot) -> CommandResult<WorkerOutcome> {
    if let Some(canvas) = &snapshot.canvas_export {
        return perform_canvas_export(templates_dir, snapshot, canvas);
    }

    let Some(template_info) = &snapshot.template else {
        return Ok(failed_worker(
            &snapshot.output_path,
            vec![diagnostic(
                "PAPER_EXPORT_TEMPLATE_REQUIRED",
                "未提供 Word 模板且缺少可导出的画布排版数据。",
                Some("请选择一个 Word 模板，或先在排版页面保存后再导出。"),
            )],
        ));
    };

    let rich_paper = match build_rich_paper(&snapshot.title, &snapshot.questions, snapshot.mode) {
        Ok(paper) => paper,
        Err(diagnostics) => return Ok(failed_worker(&snapshot.output_path, diagnostics)),
    };

    let limits = DocxLimits::default();
    let template_bytes = match templates_core::read_verified_managed_template(
        templates_dir,
        &template_info.managed_template_name,
        template_info.template_byte_size,
        &template_info.template_sha256,
        &limits,
    ) {
        Ok(bytes) => bytes,
        Err(error) => {
            return Ok(failed_worker(
                &snapshot.output_path,
                vec![diagnostic(
                    error.code(),
                    format!("受管模板文件校验失败：{error}"),
                    Some("请在模板管理中删除该模板并重新导入。"),
                )],
            ));
        }
    };

    let analysis = match analyze_template_package_with_requirements(
        Cursor::new(&template_bytes),
        &["ZT_QUESTIONS"],
        &limits,
    ) {
        Ok(analysis) => analysis,
        Err(error) => {
            return Ok(failed_worker(
                &snapshot.output_path,
                docx::diagnostics_from_error(error),
            ));
        }
    };
    if !analysis.is_acceptable() || analysis.package_kind != PackageKind::Document {
        let mut diagnostics = analysis
            .diagnostics
            .iter()
            .map(DocxDiagnosticApi::from)
            .collect::<Vec<_>>();
        if analysis.package_kind != PackageKind::Document {
            diagnostics.push(diagnostic(
                "PAPER_EXPORT_TEMPLATE_KIND_UNSUPPORTED",
                "试卷导出只支持 DOCX 文档模板。",
                Some("请重新导入 .docx 格式模板。"),
            ));
        }
        return Ok(failed_worker(&snapshot.output_path, diagnostics));
    }
    let template_document_xml = analysis.document_xml.ok_or_else(|| {
        CommandError::new(
            "PAPER_EXPORT_TEMPLATE_DOCUMENT_MISSING",
            "模板安全分析通过，但没有读取到 word/document.xml。",
        )
    })?;

    let package_parts = match prepare_rich_package_parts(&template_bytes, &snapshot.images) {
        Ok(parts) => parts,
        Err(error) => {
            return Ok(failed_worker(
                &snapshot.output_path,
                vec![diagnostic(
                    "PAPER_EXPORT_PACKAGE_PREPARATION_FAILED",
                    error,
                    Some("请检查题目图片是否完整，然后重新导出。"),
                )],
            ));
        }
    };
    let mut excluded_drawing_parts: BTreeSet<String> =
        package_parts.replacements.keys().cloned().collect();
    excluded_drawing_parts.insert("word/document.xml".to_owned());
    let base_min_drawing_id = match next_available_drawing_id_in_package(
        &template_bytes,
        &excluded_drawing_parts,
        &limits,
    ) {
        Ok(next_id) => next_id,
        Err(error) => {
            return Ok(failed_worker(
                &snapshot.output_path,
                docx::diagnostics_from_error(error),
            ));
        }
    };
    let rendered = match render_rich_paper_document_xml_with_styles_and_drawing_id(
        &template_document_xml,
        &rich_paper,
        &package_parts.image_relationships,
        template_info.template_style_profile.as_ref(),
        base_min_drawing_id,
        &limits,
    ) {
        Ok(rendered) => rendered,
        Err(error) => {
            return Ok(failed_worker(
                &snapshot.output_path,
                docx::diagnostics_from_error(error),
            ));
        }
    };

    let mut rendered_document_xml = if let Some(page_setup) = snapshot.page_setup_override {
        match override_document_page_setup(&rendered.document_xml, page_setup, &limits) {
            Ok(document_xml) => document_xml,
            Err(error) => {
                return Ok(failed_worker(
                    &snapshot.output_path,
                    docx::diagnostics_from_error(error),
                ));
            }
        }
    } else {
        rendered.document_xml
    };
    if let Some(column_override) = snapshot.column_override {
        rendered_document_xml =
            match override_document_columns(&rendered_document_xml, column_override, &limits) {
                Ok(document_xml) => document_xml,
                Err(error) => {
                    return Ok(failed_worker(
                        &snapshot.output_path,
                        docx::diagnostics_from_error(error),
                    ));
                }
            };
    }
    let exported = docx::export_managed_template_bytes_with_parts(
        template_bytes,
        snapshot.output_path.clone(),
        rendered_document_xml,
        package_parts.replacements,
        package_parts.additions,
    )?;
    let mut diagnostics = rendered
        .diagnostics
        .iter()
        .map(DocxDiagnosticApi::from)
        .collect::<Vec<_>>();
    if snapshot.page_setup_override.is_some() {
        diagnostics.push(information_diagnostic(
            "PAPER_EXPORT_PAGE_SETUP_APPLIED",
            "已把排版页面中选择的纸张尺寸同步到 Word 文档。",
        ));
    }
    if snapshot.column_override.is_some() {
        diagnostics.push(information_diagnostic(
            "PAPER_EXPORT_COLUMNS_APPLIED",
            "已把排版页面中设置的分栏同步到 Word 文档。",
        ));
    }
    if snapshot.recovered_image_relationships > 0 {
        diagnostics.push(information_diagnostic(
            "PAPER_EXPORT_IMAGE_RELATIONSHIP_RECOVERED",
            format!(
                "已根据题目正文安全恢复 {} 个历史图片关联。",
                snapshot.recovered_image_relationships
            ),
        ));
    }
    diagnostics.extend(exported.diagnostics);
    Ok(WorkerOutcome {
        exported: exported.exported,
        output_path: exported.output_path,
        output_bytes: exported.output_bytes,
        rewritten_parts: exported.rewritten_parts,
        diagnostics,
    })
}

fn perform_canvas_export(
    templates_dir: &Path,
    snapshot: &WorkerSnapshot,
    canvas: &CanvasExportPayload,
) -> CommandResult<WorkerOutcome> {
    let limits = DocxLimits::default();
    let (template_bytes, base_document_xml, preserve_template_side_seals) =
        if let Some(template_info) = &snapshot.template {
            let bytes = match templates_core::read_verified_managed_template(
                templates_dir,
                &template_info.managed_template_name,
                template_info.template_byte_size,
                &template_info.template_sha256,
                &limits,
            ) {
                Ok(bytes) => bytes,
                Err(error) => {
                    return Ok(failed_worker(
                        &snapshot.output_path,
                        vec![diagnostic(
                            error.code(),
                            format!("受管模板文件校验失败：{error}"),
                            Some("请在模板管理中删除该模板并重新导入。"),
                        )],
                    ));
                }
            };
            let analysis = match analyze_template_package_with_requirements(
                Cursor::new(&bytes),
                &["ZT_QUESTIONS"],
                &limits,
            ) {
                Ok(analysis) => analysis,
                Err(error) => {
                    return Ok(failed_worker(
                        &snapshot.output_path,
                        docx::diagnostics_from_error(error),
                    ));
                }
            };
            if !analysis.is_acceptable() || analysis.package_kind != PackageKind::Document {
                let mut diagnostics = analysis
                    .diagnostics
                    .iter()
                    .map(DocxDiagnosticApi::from)
                    .collect::<Vec<_>>();
                if analysis.package_kind != PackageKind::Document {
                    diagnostics.push(diagnostic(
                        "PAPER_EXPORT_TEMPLATE_KIND_UNSUPPORTED",
                        "试卷导出只支持 DOCX 文档模板。",
                        Some("请重新导入 .docx 格式模板。"),
                    ));
                }
                return Ok(failed_worker(&snapshot.output_path, diagnostics));
            }
            let doc_xml = analysis.document_xml.ok_or_else(|| {
                CommandError::new(
                    "PAPER_EXPORT_TEMPLATE_DOCUMENT_MISSING",
                    "模板安全分析通过，但没有读取到 word/document.xml。",
                )
            })?;
            (bytes, doc_xml, true)
        } else {
            let bytes = match build_standalone_canvas_template_docx(&canvas.layout) {
                Ok(bytes) => bytes,
                Err(error) => {
                    return Ok(failed_worker(
                        &snapshot.output_path,
                        docx::diagnostics_from_error(error),
                    ));
                }
            };
            let mut archive = crate::zip_guard::open_zip_archive_known_zero(Cursor::new(&bytes))
                .map_err(|error| {
                    CommandError::new(
                        "PAPER_EXPORT_STANDALONE_SKELETON_INVALID",
                        format!("无法读取内置无模板 Word 骨架：{error}"),
                    )
                })?;
            let doc_xml = read_optional_zip_part(&mut archive, "word/document.xml")
                .map_err(|error| {
                    CommandError::new("PAPER_EXPORT_STANDALONE_SKELETON_INVALID", error)
                })?
                .ok_or_else(|| {
                    CommandError::new(
                        "PAPER_EXPORT_STANDALONE_SKELETON_INVALID",
                        "内置无模板 Word 骨架缺少正文部件。",
                    )
                })?;
            (bytes, doc_xml, false)
        };

    let mut package_parts = match prepare_rich_package_parts(&template_bytes, &snapshot.images) {
        Ok(parts) => parts,
        Err(error) => {
            return Ok(failed_worker(
                &snapshot.output_path,
                vec![diagnostic(
                    "PAPER_EXPORT_PACKAGE_PREPARATION_FAILED",
                    error,
                    Some("请检查画布中的图片是否完整，然后重新导出。"),
                )],
            ));
        }
    };

    let has_header = canvas_has_active_header(&canvas.layout);
    let has_footer = canvas_needs_footer_part(&canvas.layout, snapshot.template.is_some());
    let hf_slots = match prepare_canvas_header_footer_parts(
        &template_bytes,
        &mut package_parts,
        has_header,
        has_footer,
    ) {
        Ok(slots) => slots,
        Err(error) => {
            return Ok(failed_worker(
                &snapshot.output_path,
                vec![diagnostic(
                    "PAPER_EXPORT_HEADER_FOOTER_PREPARATION_FAILED",
                    error,
                    Some("请检查页眉与页脚内容，然后重试导出。"),
                )],
            ));
        }
    };

    let mut excluded_drawing_parts: BTreeSet<String> =
        package_parts.replacements.keys().cloned().collect();
    excluded_drawing_parts.insert("word/document.xml".to_owned());
    let base_min_drawing_id = match next_available_drawing_id_in_package(
        &template_bytes,
        &excluded_drawing_parts,
        &limits,
    ) {
        Ok(next_id) => next_id,
        Err(error) => {
            return Ok(failed_worker(
                &snapshot.output_path,
                docx::diagnostics_from_error(error),
            ));
        }
    };
    let even_and_odd_headers = if has_header || has_footer {
        match package_has_even_and_odd_headers(&template_bytes, &limits) {
            Ok(enabled) => enabled,
            Err(error) => {
                return Ok(failed_worker(
                    &snapshot.output_path,
                    docx::diagnostics_from_error(error),
                ));
            }
        }
    } else {
        false
    };

    // 先占用默认部件名，避免按需分配的首页或偶数页与默认页重名。
    for slot in [&hf_slots.header, &hf_slots.footer].into_iter().flatten() {
        package_parts
            .additions
            .insert(slot.part_name.clone(), Vec::new());
    }
    // 首页或偶数页保留的域可能不同。仅在需要时为该页型分配独立部件及图片关系。
    let image_relationships = package_parts.image_relationships.clone();
    let rendered = match render_canvas_paper_document_xml_with_package_context(
        &base_document_xml,
        &canvas.layout,
        &image_relationships,
        &canvas.inline_image_keys_by_data_url,
        preserve_template_side_seals,
        hf_slots.header.as_ref().map(|slot| slot.rel_id.as_str()),
        hf_slots.footer.as_ref().map(|slot| slot.rel_id.as_str()),
        base_min_drawing_id,
        even_and_odd_headers,
        snapshot
            .template
            .is_some()
            .then_some(template_bytes.as_slice()),
        |xml, keys| {
            let slots = prepare_canvas_header_footer_parts(
                &template_bytes,
                &mut package_parts,
                has_header,
                has_footer,
            )
            .map_err(|err| crate::docx::DocxError::xml("word/_rels/document.xml.rels", 0, err))?;
            let slot = slots.header.or(slots.footer).ok_or_else(|| {
                crate::docx::DocxError::xml("word/document.xml", 0, "缺少页眉或页脚关系")
            })?;
            insert_canvas_part(
                &mut package_parts,
                &slot,
                xml,
                keys,
                slots.strict_word_namespace,
            );
            Ok(slot.rel_id)
        },
        &limits,
    ) {
        Ok(rendered) => rendered,
        Err(error) => {
            return Ok(failed_worker(
                &snapshot.output_path,
                docx::diagnostics_from_error(error),
            ));
        }
    };

    for (slot, xml, keys) in [
        (
            hf_slots.header,
            rendered.header_xml,
            rendered.header_image_keys,
        ),
        (
            hf_slots.footer,
            rendered.footer_xml,
            rendered.footer_image_keys,
        ),
    ] {
        if let (Some(slot), Some(xml)) = (slot, xml) {
            insert_canvas_part(
                &mut package_parts,
                &slot,
                xml,
                &keys,
                hf_slots.strict_word_namespace,
            );
        }
    }

    let exported = docx::export_managed_template_bytes_with_parts(
        template_bytes,
        snapshot.output_path.clone(),
        rendered.document_xml,
        package_parts.replacements,
        package_parts.additions,
    )?;

    let mut diagnostics = rendered
        .diagnostics
        .iter()
        .map(DocxDiagnosticApi::from)
        .collect::<Vec<_>>();
    diagnostics.extend(exported.diagnostics);
    Ok(WorkerOutcome {
        exported: exported.exported,
        output_path: exported.output_path,
        output_bytes: exported.output_bytes,
        rewritten_parts: exported.rewritten_parts,
        diagnostics,
    })
}

fn apply_export_options(
    paper: &mut PaperExportRow,
    request: &ExportPaperDocxRequestApi,
) -> CommandResult<()> {
    if let Some(title) = &request.title {
        let title = title.trim().nfkc().collect::<String>().trim().to_owned();
        if title.is_empty() || title.chars().count() > 200 {
            return Err(CommandError::validation("导出标题须为 1 至 200 个字符。"));
        }
        paper.title = title;
    }
    if let Some(mode) = &request.content_mode {
        if PaperContentMode::parse(mode).is_none() {
            return Err(CommandError::validation("导出内容模式不受支持。"));
        }
        paper.export_content_mode = mode.clone();
    }
    Ok(())
}

async fn load_snapshot(
    pool: &SqlitePool,
    paths: &DatabasePaths,
    request: &ExportPaperDocxRequestApi,
    output_path: String,
    output_filename: String,
) -> CommandResult<ExportSnapshot> {
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;
    let mut paper = sqlx::query_as::<_, PaperExportRow>(
        "SELECT id, title, paper_status, export_content_mode, preferred_template_id, \
                layout_json, row_version \
         FROM papers WHERE id = ?",
    )
    .bind(&request.paper_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(CommandError::database)?
    .ok_or_else(|| CommandError::new("PAPER_NOT_FOUND", "这份试卷已不存在。"))?;
    if paper.row_version != request.expected_paper_row_version {
        return Err(CommandError::new(
            "PAPER_VERSION_CONFLICT",
            "试卷已在其他窗口中更新，请重新保存后再导出。",
        ));
    }
    if paper.paper_status != "saved" {
        return Err(CommandError::new(
            "PAPER_EXPORT_REQUIRES_SAVED_PAPER",
            "请先把当前试卷保存到历史试卷，再执行 Word 导出。",
        ));
    }
    let original_title = paper.title.clone();
    let original_mode = paper.export_content_mode.clone();
    let original_preferred_template_id = paper
        .preferred_template_id
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    apply_export_options(&mut paper, request)?;
    let mode = PaperContentMode::parse(&paper.export_content_mode).ok_or_else(|| {
        CommandError::new(
            "PAPER_EXPORT_CONTENT_MODE_UNSUPPORTED",
            "试卷保存的导出内容模式不受支持。",
        )
    })?;

    let item_rows = sqlx::query_as::<_, PaperItemExportRow>(
        "SELECT position, snapshot_json FROM paper_items \
         WHERE paper_id = ? ORDER BY position, id",
    )
    .bind(&request.paper_id)
    .fetch_all(&mut *transaction)
    .await
    .map_err(CommandError::database)?;
    if item_rows.is_empty() {
        return Err(CommandError::new(
            "PAPER_EXPORT_EMPTY",
            "试卷没有题目，无法导出 Word 文件。",
        ));
    }
    let question_type_names =
        sqlx::query_as::<_, (String, String)>("SELECT code, name FROM question_types")
            .fetch_all(&mut *transaction)
            .await
            .map_err(CommandError::database)?
            .into_iter()
            .collect::<BTreeMap<_, _>>();
    let mut questions = Vec::with_capacity(item_rows.len());
    for (expected_position, item) in item_rows.into_iter().enumerate() {
        if item.position != expected_position as i64 {
            return Err(CommandError::new(
                "PAPER_ITEM_ORDER_CORRUPTED",
                "试卷题目顺序不连续，已停止导出。",
            ));
        }
        let mut question =
            serde_json::from_str::<QuestionApi>(&item.snapshot_json).map_err(|error| {
                CommandError::new(
                    "PAPER_SNAPSHOT_CORRUPTED",
                    format!("试卷题目快照无法读取：{error}"),
                )
            })?;
        let Some(question_type_name) = question_type_names.get(&question.question_type) else {
            return Err(CommandError::new(
                "PAPER_SNAPSHOT_CORRUPTED",
                "试卷题目快照包含不存在的题型。",
            ));
        };
        question.question_type_name = Some(question_type_name.clone());
        questions.push(question);
    }

    let requested_template_id = request.template_id.trim();
    let (template, template_sha256, template_style_profile) = if requested_template_id.is_empty() {
        (None, None, None)
    } else {
        let template = sqlx::query_as::<_, TemplateExportRow>(
            "SELECT id, name, file_rel_path, file_sha256, file_byte_size, analysis_json \
             FROM word_templates WHERE id = ?",
        )
        .bind(requested_template_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(CommandError::database)?
        .ok_or_else(|| CommandError::new("TEMPLATE_NOT_FOUND", "所选模板已不存在。"))?;
        if !is_managed_template_file_name(&template.file_rel_path) {
            return Err(CommandError::new(
                "TEMPLATE_FILE_REFERENCE_UNSAFE",
                "模板内部文件引用不安全，已停止导出。",
            ));
        }
        let template_sha256: [u8; 32] =
            template.file_sha256.as_slice().try_into().map_err(|_| {
                CommandError::new(
                    "TEMPLATE_HASH_CORRUPTED",
                    "模板目录记录的 SHA-256 长度无效。",
                )
            })?;
        if template.file_byte_size < 0 {
            return Err(CommandError::new(
                "TEMPLATE_SIZE_CORRUPTED",
                "模板目录记录的文件大小无效。",
            ));
        }
        let template_style_profile = stored_template_style_profile(&template.analysis_json)?;
        (
            Some(template),
            Some(template_sha256),
            template_style_profile,
        )
    };

    // 仅当导出弹窗所选模板与试卷保存画布时绑定的首选模板一致时，才提取纸张尺寸与分栏覆盖用于经典导出回退；
    // 切换为其他模板导出时置为 None，严格尊重目标模板自身的纸张尺寸、方向与分栏配置。
    let same_preferred_template = !requested_template_id.is_empty()
        && requested_template_id == original_preferred_template_id;
    let page_setup_override = if same_preferred_template {
        stored_page_setup_override(paper.layout_json.as_deref())?
    } else {
        None
    };
    let column_override = if same_preferred_template {
        paper
            .layout_json
            .as_deref()
            .and_then(extract_canvas_column_override)
    } else {
        None
    };
    let parsed_canvas_layout = match paper.layout_json.as_deref() {
        Some(raw) => Some(parse_canvas_layout(raw).map_err(|error| {
            CommandError::new(
                "PAPER_LAYOUT_CORRUPTED",
                format!("试卷排版数据无法读取：{error}"),
            )
        })?),
        None => None,
    };

    let title_and_mode_match =
        paper.title == original_title && paper.export_content_mode == original_mode;
    let has_canvas_content = parsed_canvas_layout
        .as_ref()
        .is_some_and(|layout| !layout.data.main.is_empty());

    let use_canvas_layout = if requested_template_id.is_empty() {
        if !has_canvas_content {
            return Err(CommandError::validation(
                "当前试卷尚未保存排版页面内容，请先选择 Word 模板或进入「试卷排版与打印」页面保存后再导出。",
            ));
        }
        if !title_and_mode_match {
            return Err(CommandError::validation(
                "不使用模板直接导出时，导出标题与内容模式须与当前排版页面一致；若需修改，请先在排版页面调整并保存，或改选 Word 模板导出。",
            ));
        }
        true
    } else {
        has_canvas_content
            && title_and_mode_match
            && requested_template_id == original_preferred_template_id
    };

    let (canvas_export, images, recovered_image_relationships) = if use_canvas_layout {
        let layout = parsed_canvas_layout.expect("checked non-empty canvas layout");
        let collected = collect_canvas_images(&layout).map_err(|error| {
            CommandError::new(
                "PAPER_EXPORT_CANVAS_IMAGE_INVALID",
                format!("排版画布中的图片无法导出：{error}"),
            )
        })?;
        let mut images =
            load_managed_images_by_ids(&mut transaction, paths, &collected.managed_resource_ids)
                .await?;
        for inline in collected.inline_images {
            images.push(WorkerImage {
                resource_id: inline.key,
                mime_type: inline.mime_type,
                bytes: inline.bytes,
                width_px: inline.width_px,
                height_px: inline.height_px,
            });
        }
        (
            Some(CanvasExportPayload {
                layout,
                inline_image_keys_by_data_url: collected.inline_image_keys_by_data_url,
            }),
            images,
            0,
        )
    } else {
        let (images, recovered) =
            load_export_images(&mut transaction, paths, &questions, mode).await?;
        (None, images, recovered)
    };
    transaction.commit().await.map_err(CommandError::database)?;

    Ok(ExportSnapshot {
        paper,
        questions,
        template,
        template_sha256,
        template_style_profile,
        page_setup_override,
        column_override,
        canvas_export,
        output_path,
        output_filename,
        mode,
        images,
        recovered_image_relationships,
    })
}

async fn load_export_images(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    paths: &DatabasePaths,
    questions: &[QuestionApi],
    mode: PaperContentMode,
) -> CommandResult<(Vec<WorkerImage>, usize)> {
    let (resource_ids, recovered_image_relationships) = export_image_resource_ids(questions, mode)?;
    let images = load_managed_images_by_ids(transaction, paths, &resource_ids).await?;
    Ok((images, recovered_image_relationships))
}

async fn load_managed_images_by_ids(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    paths: &DatabasePaths,
    resource_ids: &BTreeSet<String>,
) -> CommandResult<Vec<WorkerImage>> {
    let mut images = Vec::with_capacity(resource_ids.len());
    for resource_id in resource_ids {
        validate_uuid(resource_id, "图片资源 ID")?;
        let row = sqlx::query_as::<_, ExportImageRow>(
            "SELECT id, sha256, mime_type, storage_rel_path, byte_size, intrinsic_width_px, \
                    intrinsic_height_px, availability_status FROM resources WHERE id = ?",
        )
        .bind(resource_id)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(CommandError::database)?
        .ok_or_else(|| CommandError::new("RESOURCE_NOT_FOUND", "试卷引用的图片资源已经不存在。"))?;
        if row.id != *resource_id
            || !matches!(row.mime_type.as_str(), "image/png" | "image/jpeg")
            || row.availability_status != "ready"
            || row.byte_size < 0
        {
            return Err(CommandError::new(
                "RESOURCE_NOT_READY",
                "试卷引用的图片资源当前不能安全导出。",
            ));
        }
        let width_px = u32::try_from(row.intrinsic_width_px.unwrap_or_default())
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(|| {
                CommandError::new("RESOURCE_DIMENSIONS_INVALID", "图片宽度记录无效。")
            })?;
        let height_px = u32::try_from(row.intrinsic_height_px.unwrap_or_default())
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(|| {
                CommandError::new("RESOURCE_DIMENSIONS_INVALID", "图片高度记录无效。")
            })?;
        let bytes = resources::read_managed_resource_file(
            paths.resources_dir(),
            &row.storage_rel_path,
            &row.sha256,
            u64::try_from(row.byte_size).unwrap_or(u64::MAX),
        )?;
        images.push(WorkerImage {
            resource_id: resource_id.clone(),
            mime_type: row.mime_type,
            bytes,
            width_px,
            height_px,
        });
    }
    Ok(images)
}

fn export_image_resource_ids(
    questions: &[QuestionApi],
    mode: PaperContentMode,
) -> CommandResult<(BTreeSet<String>, usize)> {
    let referenced_resource_ids = questions
        .iter()
        .flat_map(|question| question.resource_refs.iter())
        .filter(|reference| included_slot(mode, &reference.content_slot))
        .map(|reference| reference.resource_id.clone())
        .collect::<BTreeSet<_>>();
    let mut resource_ids = referenced_resource_ids.clone();
    for question in questions {
        if mode.includes_questions() {
            resource_ids.extend(resources::managed_image_resource_ids(&question.stem)?);
            for option in &question.options {
                resource_ids.extend(resources::managed_image_resource_ids(&option.content)?);
            }
        }
        if mode.includes_answers() {
            resource_ids.extend(resources::managed_image_resource_ids(&question.answer)?);
        }
        if mode.includes_explanations() {
            resource_ids.extend(resources::managed_image_resource_ids(
                &question.explanation,
            )?);
        }
    }
    let recovered_image_relationships = resource_ids.difference(&referenced_resource_ids).count();
    Ok((resource_ids, recovered_image_relationships))
}

fn stored_template_style_profile(
    raw_analysis: &str,
) -> CommandResult<Option<TemplateStyleProfile>> {
    let analysis: Value = serde_json::from_str(raw_analysis).map_err(|error| {
        CommandError::new(
            "TEMPLATE_ANALYSIS_CORRUPTED",
            format!("模板分析记录无法读取：{error}"),
        )
    })?;
    let Some(value) = analysis
        .get("styleProfile")
        .or_else(|| analysis.get("style_profile"))
    else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let profile =
        serde_json::from_value::<TemplateStyleProfile>(value.clone()).map_err(|error| {
            CommandError::new(
                "TEMPLATE_STYLE_PROFILE_CORRUPTED",
                format!("模板格式原型无法读取：{error}"),
            )
        })?;
    if profile.schema_version != 1 {
        return Err(CommandError::new(
            "TEMPLATE_STYLE_PROFILE_VERSION_UNSUPPORTED",
            format!(
                "模板格式原型版本 {} 不受当前程序支持。",
                profile.schema_version
            ),
        ));
    }
    let total_style_bytes = profile
        .roles
        .values()
        .map(|prototype| prototype.paragraph_properties.len() + prototype.run_properties.len())
        .sum::<usize>();
    if total_style_bytes > 512 * 1024 {
        return Err(CommandError::new(
            "TEMPLATE_STYLE_PROFILE_TOO_LARGE",
            "模板格式原型数据异常过大，已停止导出。",
        ));
    }
    Ok(Some(profile))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredPaperLayout {
    #[serde(default)]
    page_setup: Option<StoredPaperPageSetup>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredPaperPageSetup {
    width_mm: f64,
    height_mm: f64,
}

fn stored_page_setup_override(
    raw_layout: Option<&str>,
) -> CommandResult<Option<PaperPageSetupOverride>> {
    let Some(raw_layout) = raw_layout else {
        return Ok(None);
    };
    let layout = serde_json::from_str::<StoredPaperLayout>(raw_layout).map_err(|error| {
        CommandError::new(
            "PAPER_LAYOUT_CORRUPTED",
            format!("试卷排版数据无法读取：{error}"),
        )
    })?;
    let Some(page) = layout.page_setup else {
        return Ok(None);
    };
    if !page.width_mm.is_finite()
        || !page.height_mm.is_finite()
        || !(90.0..=600.0).contains(&page.width_mm)
        || !(90.0..=600.0).contains(&page.height_mm)
    {
        return Err(CommandError::new(
            "PAPER_PAGE_SETUP_INVALID",
            "试卷保存的纸张宽度或高度无效，请在排版页面重新选择纸张大小。",
        ));
    }
    Ok(Some(PaperPageSetupOverride {
        width_twips: (page.width_mm / 25.4 * 1_440.0).round() as u32,
        height_twips: (page.height_mm / 25.4 * 1_440.0).round() as u32,
    }))
}

fn build_rich_paper(
    title: &str,
    questions: &[QuestionApi],
    mode: PaperContentMode,
) -> Result<PaperRichDocument, Vec<DocxDiagnosticApi>> {
    let mut issues = Vec::new();
    let mut items = Vec::with_capacity(questions.len());
    for (question_index, question) in questions.iter().enumerate() {
        let number = question_index + 1;
        let stem = if mode.includes_questions() {
            parse_export_content(&question.stem, &format!("第 {number} 题题干"), &mut issues)
        } else {
            Default::default()
        };
        let options = if mode.includes_questions() {
            question
                .options
                .iter()
                .enumerate()
                .map(|(option_index, option)| {
                    parse_export_content(
                        &option.content,
                        &format!("第 {number} 题选项 {}", option_index + 1),
                        &mut issues,
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        let answer = if mode.includes_answers() {
            parse_export_content(
                &question.answer,
                &format!("第 {number} 题答案"),
                &mut issues,
            )
        } else {
            Default::default()
        };
        let explanation = if mode.includes_explanations() {
            parse_export_content(
                &question.explanation,
                &format!("第 {number} 题解析"),
                &mut issues,
            )
        } else {
            Default::default()
        };
        items.push(PaperRichItem {
            question_type: question.question_type.clone(),
            question_type_label: question
                .question_type_name
                .clone()
                .unwrap_or_else(|| question.question_type.clone()),
            stem,
            options,
            answer,
            explanation,
        });
    }
    if !issues.is_empty() {
        let total = issues.len();
        let detail = issues.into_iter().take(20).collect::<Vec<_>>().join("；");
        return Err(vec![diagnostic(
            "PAPER_EXPORT_RICH_CONTENT_UNSUPPORTED",
            format!("本次试卷有 {total} 处内容暂时无法安全转换：{detail}"),
            Some("请按提示位置检查公式或富文本内容，调整后重试。本次检查没有修改原题或导出文件。"),
        )]);
    }
    Ok(PaperRichDocument {
        title: title.to_owned(),
        mode,
        items,
        omit_empty_field_placeholders: false,
    })
}

fn parse_export_content(
    content: &RichContentApi,
    label: &str,
    issues: &mut Vec<String>,
) -> crate::docx::PaperRichContent {
    if content
        .source_ooxml
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
    {
        issues.push(format!("{label}含尚未结构化的原始 Word OOXML"));
    }
    let parsed = parse_rich_content(&content.html, &content.plain_text);
    issues.extend(
        parsed
            .unsupported
            .iter()
            .map(|message| format!("{label}：{message}")),
    );
    parsed.content
}

fn included_slot(mode: PaperContentMode, slot: &str) -> bool {
    match slot {
        "stem" | "option" => mode.includes_questions(),
        "answer" => mode.includes_answers(),
        "explanation" => mode.includes_explanations(),
        _ => false,
    }
}

#[derive(Debug, Default)]
struct RichPackageParts {
    image_relationships: BTreeMap<String, PaperImageRelationship>,
    image_targets: BTreeMap<String, String>,
    replacements: BTreeMap<String, Vec<u8>>,
    additions: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug)]
struct CanvasHeaderFooterSlot {
    part_name: String,
    rel_id: String,
}

#[derive(Debug, Default)]
struct CanvasHeaderFooterSlots {
    header: Option<CanvasHeaderFooterSlot>,
    footer: Option<CanvasHeaderFooterSlot>,
    strict_word_namespace: bool,
}

fn prepare_rich_package_parts(
    template_bytes: &[u8],
    images: &[WorkerImage],
) -> Result<RichPackageParts, String> {
    if images.is_empty() {
        return Ok(RichPackageParts::default());
    }
    let mut archive = crate::zip_guard::open_zip_archive_known_zero(Cursor::new(template_bytes))
        .map_err(|error| format!("无法读取模板包：{error}"))?;
    let source_names = (0..archive.len())
        .filter_map(|index| {
            archive
                .by_index_raw(index)
                .ok()
                .map(|file| file.name().to_owned())
        })
        .collect::<BTreeSet<_>>();
    let rels_name = "word/_rels/document.xml.rels";
    let rels = read_optional_zip_part(&mut archive, rels_name)?;
    let content_types_name = "[Content_Types].xml";
    let content_types = read_optional_zip_part(&mut archive, content_types_name)?
        .ok_or_else(|| "模板缺少 [Content_Types].xml".to_owned())?;
    let document_xml = read_optional_zip_part(&mut archive, "word/document.xml")?;
    drop(archive);

    let image_relationship_type = if document_xml
        .as_deref()
        .is_some_and(document_uses_strict_word_namespace)
    {
        "http://purl.oclc.org/ooxml/officeDocument/relationships/image"
    } else {
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image"
    };

    let mut result = RichPackageParts::default();
    let mut relationships_xml = rels.unwrap_or_else(|| {
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#.to_vec()
    });
    let mut content_types_xml = content_types;
    let mut used_part_names = source_names;
    let mut used_relationships = String::from_utf8_lossy(&relationships_xml).into_owned();
    let mut sorted_images = images.to_vec();
    sorted_images.sort_by(|left, right| left.resource_id.cmp(&right.resource_id));
    sorted_images.dedup_by(|left, right| left.resource_id == right.resource_id);

    for (index, image) in sorted_images.iter().enumerate() {
        let extension = if image.mime_type == "image/png" {
            "png"
        } else {
            "jpg"
        };
        let mut suffix = index + 1;
        let part_name = loop {
            let candidate = format!("word/media/zhitiku-image-{suffix}.{extension}");
            if used_part_names.insert(candidate.clone()) {
                break candidate;
            }
            suffix += sorted_images.len().max(1);
        };
        let relationship_id = loop {
            let candidate = format!("rIdZhitikuImage{suffix}");
            if !used_relationships.contains(&format!("Id=\"{candidate}\""))
                && !used_relationships.contains(&format!("Id='{candidate}'"))
            {
                break candidate;
            }
            suffix += sorted_images.len().max(1);
        };
        let target = part_name
            .strip_prefix("word/")
            .unwrap_or(&part_name)
            .to_owned();
        insert_child_before_root_close(&mut relationships_xml, |prefix| {
            let tag = match prefix {
                Some(prefix) => format!("{prefix}:Relationship"),
                None => "Relationship".to_owned(),
            };
            format!(
                "<{tag} Id=\"{relationship_id}\" Type=\"{image_relationship_type}\" Target=\"{target}\"/>"
            )
        })?;
        used_relationships.push_str("Id=\"");
        used_relationships.push_str(&relationship_id);
        used_relationships.push('"');
        result.additions.insert(part_name, image.bytes.clone());
        result
            .image_targets
            .insert(image.resource_id.clone(), target);
        result.image_relationships.insert(
            image.resource_id.clone(),
            PaperImageRelationship {
                relationship_id,
                intrinsic_width_px: image.width_px,
                intrinsic_height_px: image.height_px,
            },
        );
        ensure_content_type_default(&mut content_types_xml, extension, &image.mime_type)?;
    }
    if rels_name_in_source(&used_part_names, rels_name) {
        result
            .replacements
            .insert(rels_name.to_owned(), relationships_xml);
    } else {
        result
            .additions
            .insert(rels_name.to_owned(), relationships_xml);
    }
    result
        .replacements
        .insert(content_types_name.to_owned(), content_types_xml);
    Ok(result)
}

fn insert_canvas_part(
    parts: &mut RichPackageParts,
    slot: &CanvasHeaderFooterSlot,
    xml: Vec<u8>,
    keys: &BTreeSet<String>,
    strict: bool,
) {
    parts.additions.insert(slot.part_name.clone(), xml);
    if !keys.is_empty() {
        let rels = build_part_image_rels_xml(keys, parts, strict);
        parts
            .additions
            .insert(part_rels_path(&slot.part_name), rels);
    }
}

fn prepare_canvas_header_footer_parts(
    template_bytes: &[u8],
    parts: &mut RichPackageParts,
    has_header: bool,
    has_footer: bool,
) -> Result<CanvasHeaderFooterSlots, String> {
    if !has_header && !has_footer {
        return Ok(CanvasHeaderFooterSlots::default());
    }

    let mut archive = crate::zip_guard::open_zip_archive_known_zero(Cursor::new(template_bytes))
        .map_err(|error| format!("无法读取模板包：{error}"))?;
    let source_names = (0..archive.len())
        .filter_map(|index| {
            archive
                .by_index_raw(index)
                .ok()
                .map(|file| file.name().to_owned())
        })
        .collect::<BTreeSet<_>>();
    let rels_name = "word/_rels/document.xml.rels";
    let content_types_name = "[Content_Types].xml";
    let document_xml = read_optional_zip_part(&mut archive, "word/document.xml")?;
    let mut relationships_xml = if let Some(existing) = parts
        .replacements
        .get(rels_name)
        .or_else(|| parts.additions.get(rels_name))
    {
        existing.clone()
    } else {
        read_optional_zip_part(&mut archive, rels_name)?.unwrap_or_else(|| {
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#.to_vec()
        })
    };
    let mut content_types_xml = if let Some(existing) = parts.replacements.get(content_types_name) {
        existing.clone()
    } else {
        read_optional_zip_part(&mut archive, content_types_name)?
            .ok_or_else(|| "模板缺少 [Content_Types].xml".to_owned())?
    };
    drop(archive);

    let strict_word_namespace = document_xml
        .as_deref()
        .is_some_and(document_uses_strict_word_namespace);
    let (header_rel_type, footer_rel_type) = if strict_word_namespace {
        (
            "http://purl.oclc.org/ooxml/officeDocument/relationships/header",
            "http://purl.oclc.org/ooxml/officeDocument/relationships/footer",
        )
    } else {
        (
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/header",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer",
        )
    };

    let mut used_part_names = source_names.clone();
    used_part_names.extend(parts.additions.keys().cloned());
    let mut used_relationships = String::from_utf8_lossy(&relationships_xml).into_owned();
    let mut slots = CanvasHeaderFooterSlots {
        header: None,
        footer: None,
        strict_word_namespace,
    };

    if has_header {
        let mut suffix = 1usize;
        let part_name = loop {
            let candidate = format!("word/headerZhitiku{suffix}.xml");
            if used_part_names.insert(candidate.clone()) {
                break candidate;
            }
            suffix += 1;
        };
        let rel_id = loop {
            let candidate = format!("rIdZhitikuHeader{suffix}");
            if !used_relationships.contains(&format!("Id=\"{candidate}\""))
                && !used_relationships.contains(&format!("Id='{candidate}'"))
            {
                break candidate;
            }
            suffix += 1;
        };
        let target = part_name.strip_prefix("word/").unwrap_or(&part_name);
        insert_child_before_root_close(&mut relationships_xml, |prefix| {
            let tag = match prefix {
                Some(prefix) => format!("{prefix}:Relationship"),
                None => "Relationship".to_owned(),
            };
            format!("<{tag} Id=\"{rel_id}\" Type=\"{header_rel_type}\" Target=\"{target}\"/>")
        })?;
        used_relationships.push_str("Id=\"");
        used_relationships.push_str(&rel_id);
        used_relationships.push('"');
        ensure_content_type_override(
            &mut content_types_xml,
            &format!("/{part_name}"),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml",
        )?;
        slots.header = Some(CanvasHeaderFooterSlot { part_name, rel_id });
    }

    if has_footer {
        let mut suffix = 1usize;
        let part_name = loop {
            let candidate = format!("word/footerZhitiku{suffix}.xml");
            if used_part_names.insert(candidate.clone()) {
                break candidate;
            }
            suffix += 1;
        };
        let rel_id = loop {
            let candidate = format!("rIdZhitikuFooter{suffix}");
            if !used_relationships.contains(&format!("Id=\"{candidate}\""))
                && !used_relationships.contains(&format!("Id='{candidate}'"))
            {
                break candidate;
            }
            suffix += 1;
        };
        let target = part_name.strip_prefix("word/").unwrap_or(&part_name);
        insert_child_before_root_close(&mut relationships_xml, |prefix| {
            let tag = match prefix {
                Some(prefix) => format!("{prefix}:Relationship"),
                None => "Relationship".to_owned(),
            };
            format!("<{tag} Id=\"{rel_id}\" Type=\"{footer_rel_type}\" Target=\"{target}\"/>")
        })?;
        ensure_content_type_override(
            &mut content_types_xml,
            &format!("/{part_name}"),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml",
        )?;
        slots.footer = Some(CanvasHeaderFooterSlot { part_name, rel_id });
    }

    ensure_content_type_default(
        &mut content_types_xml,
        "rels",
        "application/vnd.openxmlformats-package.relationships+xml",
    )?;
    if source_names.contains(rels_name) {
        parts
            .replacements
            .insert(rels_name.to_owned(), relationships_xml);
    } else {
        parts
            .additions
            .insert(rels_name.to_owned(), relationships_xml);
    }
    parts
        .replacements
        .insert(content_types_name.to_owned(), content_types_xml);

    Ok(slots)
}

fn part_rels_path(part_name: &str) -> String {
    match part_name.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{part_name}.rels"),
    }
}

fn build_part_image_rels_xml(
    image_keys: &BTreeSet<String>,
    parts: &RichPackageParts,
    strict_word_namespace: bool,
) -> Vec<u8> {
    let rel_type = if strict_word_namespace {
        "http://purl.oclc.org/ooxml/officeDocument/relationships/image"
    } else {
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image"
    };
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for key in image_keys {
        if let (Some(rel), Some(target)) = (
            parts.image_relationships.get(key),
            parts.image_targets.get(key),
        ) {
            xml.push_str(&format!(
                r#"<Relationship Id="{}" Type="{rel_type}" Target="{target}"/>"#,
                rel.relationship_id
            ));
        }
    }
    xml.push_str("</Relationships>");
    xml.into_bytes()
}

fn ensure_content_type_override(
    xml: &mut Vec<u8>,
    part_name: &str,
    content_type: &str,
) -> Result<(), String> {
    use quick_xml::{Reader as XmlReader, events::Event};

    let mut reader = XmlReader::from_reader(xml.as_slice());
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut has_override = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref start) | Event::Empty(ref start))
                if start.local_name().as_ref() == b"Override" =>
            {
                for attr in start.attributes() {
                    let attr = attr.map_err(|error| format!("模板内容类型属性无效：{error}"))?;
                    if attr.key.local_name().as_ref() == b"PartName" {
                        let raw = std::str::from_utf8(attr.value.as_ref())
                            .map_err(|_| "模板内容类型属性不是有效 UTF-8".to_owned())?;
                        let value = quick_xml::escape::unescape(raw)
                            .map_err(|error| format!("模板内容类型属性解码失败：{error}"))?;
                        if value.eq_ignore_ascii_case(part_name) {
                            has_override = true;
                            break;
                        }
                    }
                }
                if has_override {
                    break;
                }
            }
            Ok(Event::DocType(_)) => {
                return Err("模板内容类型 XML 不允许包含 DOCTYPE 声明".to_owned());
            }
            Ok(Event::Eof) => break,
            Err(error) => return Err(format!("模板内容类型 XML 解析失败：{error}")),
            _ => {}
        }
        buf.clear();
    }
    if has_override {
        return Ok(());
    }
    insert_child_before_root_close(xml, |prefix| {
        let tag = match prefix {
            Some(prefix) => format!("{prefix}:Override"),
            None => "Override".to_owned(),
        };
        format!("<{tag} PartName=\"{part_name}\" ContentType=\"{content_type}\"/>")
    })
}

fn read_optional_zip_part<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<Option<Vec<u8>>, String> {
    match archive.by_name(name) {
        Ok(mut file) => {
            let mut bytes = Vec::with_capacity(file.size().min(64 * 1024 * 1024) as usize);
            file.read_to_end(&mut bytes)
                .map_err(|error| format!("无法读取模板部件 {name}：{error}"))?;
            Ok(Some(bytes))
        }
        Err(zip::result::ZipError::FileNotFound) => Ok(None),
        Err(error) => Err(format!("无法读取模板部件 {name}：{error}")),
    }
}

fn rels_name_in_source(source_names: &BTreeSet<String>, name: &str) -> bool {
    source_names.contains(name)
}

/// 检测 `word/document.xml` 根元素是否使用 Strict OOXML WordprocessingML 命名空间。
fn document_uses_strict_word_namespace(document_xml: &[u8]) -> bool {
    use quick_xml::{
        events::Event,
        name::{Namespace, ResolveResult},
        reader::NsReader,
    };

    const STRICT_WML_URI: &[u8] = b"http://purl.oclc.org/ooxml/wordprocessingml/main";

    let mut reader = NsReader::from_reader(document_xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref start) | Event::Empty(ref start)) => {
                if start.local_name().as_ref() == b"document" {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    return matches!(
                        namespace,
                        ResolveResult::Bound(Namespace(uri)) if uri == STRICT_WML_URI
                    );
                }
                return false;
            }
            Ok(Event::Eof) | Err(_) => return false,
            _ => {}
        }
        buf.clear();
    }
}

enum RootCloseKind {
    /// 成对根元素：`Event::End` 的起始字节偏移。
    EndTag(usize),
    /// 自闭合空根元素：整个 `<Root .../>` 的起止字节偏移。
    EmptyTag { start: usize, end: usize },
}

/// 使用 `quick_xml::Reader` 精准定位根元素闭合位置及其命名空间前缀，
/// 免疫根闭合标签后的尾随注释（如 `<!-- </old> -->`）并同步兼容带前缀或自闭合根元素。
fn insert_child_before_root_close(
    xml: &mut Vec<u8>,
    build_fragment: impl FnOnce(Option<&str>) -> String,
) -> Result<(), String> {
    use quick_xml::{Reader as XmlReader, events::Event};

    if std::str::from_utf8(xml).is_err() {
        return Err("模板 XML 不是有效 UTF-8".to_owned());
    }
    let mut reader = XmlReader::from_reader(xml.as_slice());
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut depth = 0usize;
    let mut root_name: Option<String> = None;
    let mut close: Option<RootCloseKind> = None;
    loop {
        let event_start = reader.buffer_position() as usize;
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|error| format!("模板 XML 解析失败：{error}"))?;
        let event_end = reader.buffer_position() as usize;
        match event {
            Event::Start(ref start) => {
                depth += 1;
                if depth == 1 {
                    if root_name.is_some() {
                        return Err("模板 XML 包含多个根元素".to_owned());
                    }
                    let qname = start.name();
                    let name = std::str::from_utf8(qname.as_ref())
                        .map_err(|_| "模板 XML 根元素名不是有效 UTF-8".to_owned())?;
                    root_name = Some(name.to_owned());
                }
            }
            Event::Empty(ref start) => {
                if depth == 0 {
                    if root_name.is_some() {
                        return Err("模板 XML 包含多个根元素".to_owned());
                    }
                    let qname = start.name();
                    let name = std::str::from_utf8(qname.as_ref())
                        .map_err(|_| "模板 XML 根元素名不是有效 UTF-8".to_owned())?;
                    root_name = Some(name.to_owned());
                    close = Some(RootCloseKind::EmptyTag {
                        start: event_start,
                        end: event_end,
                    });
                }
            }
            Event::End(_) => {
                if depth == 1 {
                    close = Some(RootCloseKind::EndTag(event_start));
                }
                depth = depth.saturating_sub(1);
            }
            Event::DocType(_) => {
                return Err("模板 XML 不允许包含 DOCTYPE 声明".to_owned());
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }

    let root_name = root_name.ok_or_else(|| "模板 XML 缺少根元素".to_owned())?;
    let close = close.ok_or_else(|| "模板 XML 缺少根元素结束标签".to_owned())?;
    let prefix = root_name.split_once(':').map(|(prefix, _)| prefix);
    let fragment = build_fragment(prefix);

    match close {
        RootCloseKind::EndTag(position) => {
            xml.splice(position..position, fragment.into_bytes());
            Ok(())
        }
        RootCloseKind::EmptyTag { start, end } => {
            let empty_slice = xml
                .get(start..end)
                .ok_or_else(|| "模板 XML 自闭合根元素边界无效".to_owned())?;
            if !empty_slice.ends_with(b"/>") {
                return Err("模板 XML 自闭合根元素格式无效".to_owned());
            }
            let slash_pos = end - 2;
            let mut replacement = Vec::with_capacity(fragment.len() + root_name.len() + 4);
            replacement.push(b'>');
            replacement.extend_from_slice(fragment.as_bytes());
            replacement.extend_from_slice(b"</");
            replacement.extend_from_slice(root_name.as_bytes());
            replacement.push(b'>');
            xml.splice(slash_pos..end, replacement);
            Ok(())
        }
    }
}

fn ensure_content_type_default(
    xml: &mut Vec<u8>,
    extension: &str,
    mime_type: &str,
) -> Result<(), String> {
    use quick_xml::{Reader as XmlReader, events::Event};

    let mut reader = XmlReader::from_reader(xml.as_slice());
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut has_default = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref start) | Event::Empty(ref start))
                if start.local_name().as_ref() == b"Default" =>
            {
                for attr in start.attributes() {
                    let attr = attr.map_err(|error| format!("模板内容类型属性无效：{error}"))?;
                    if attr.key.local_name().as_ref() == b"Extension" {
                        let raw = std::str::from_utf8(attr.value.as_ref())
                            .map_err(|_| "模板内容类型属性不是有效 UTF-8".to_owned())?;
                        let value = quick_xml::escape::unescape(raw)
                            .map_err(|error| format!("模板内容类型属性解码失败：{error}"))?;
                        if value.eq_ignore_ascii_case(extension) {
                            has_default = true;
                            break;
                        }
                    }
                }
                if has_default {
                    break;
                }
            }
            Ok(Event::DocType(_)) => {
                return Err("模板内容类型 XML 不允许包含 DOCTYPE 声明".to_owned());
            }
            Ok(Event::Eof) => break,
            Err(error) => return Err(format!("模板内容类型 XML 解析失败：{error}")),
            _ => {}
        }
        buf.clear();
    }
    if has_default {
        return Ok(());
    }
    insert_child_before_root_close(xml, |prefix| {
        let tag = match prefix {
            Some(prefix) => format!("{prefix}:Default"),
            None => "Default".to_owned(),
        };
        format!("<{tag} Extension=\"{extension}\" ContentType=\"{mime_type}\"/>")
    })
}

async fn create_export_run(
    pool: &SqlitePool,
    snapshot: &ExportSnapshot,
    app_version: &str,
) -> CommandResult<String> {
    if app_version.trim().is_empty() {
        return Err(CommandError::validation("应用版本号不能为空。"));
    }
    let id = Uuid::now_v7().to_string();
    let template_id = snapshot.template.as_ref().map(|t| t.id.as_str());
    let template_name = snapshot
        .template
        .as_ref()
        .map(|t| t.name.as_str())
        .unwrap_or(STANDALONE_CANVAS_TEMPLATE_NAME);
    let template_sha256 = snapshot.template_sha256.map(|sha| sha.to_vec());
    sqlx::query(
        "INSERT INTO paper_export_runs \
         (id, paper_id, template_id, template_name_snapshot, template_sha256_snapshot, \
          content_mode, output_path, output_filename, status, started_at_ms) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'running', ?)",
    )
    .bind(&id)
    .bind(&snapshot.paper.id)
    .bind(template_id)
    .bind(template_name)
    .bind(template_sha256)
    .bind(&snapshot.paper.export_content_mode)
    .bind(&snapshot.output_path)
    .bind(&snapshot.output_filename)
    .bind(now_millis())
    .execute(pool)
    .await
    .map_err(CommandError::database)?;
    Ok(id)
}

async fn mark_export_failed(
    pool: &SqlitePool,
    id: &str,
    code: &str,
    message: &str,
) -> CommandResult<()> {
    let result = sqlx::query(
        "UPDATE paper_export_runs SET status = 'failed', error_code = ?, error_message = ?, \
         finished_at_ms = ? WHERE id = ? AND status = 'running'",
    )
    .bind(code)
    .bind(truncate_chars(message, 2_000))
    .bind(now_millis())
    .bind(id)
    .execute(pool)
    .await
    .map_err(CommandError::database)?;
    if result.rows_affected() != 1 {
        return Err(CommandError::new(
            "PAPER_EXPORT_RUN_STATE_CONFLICT",
            "导出失败，但导出记录状态无法安全更新。",
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn mark_export_succeeded(
    pool: &SqlitePool,
    id: &str,
    output_path: &str,
    output_filename: &str,
    output_byte_size: u64,
    output_sha256: &[u8; 32],
    app_version: &str,
    paper_id: &str,
) -> CommandResult<()> {
    let byte_size = i64::try_from(output_byte_size).map_err(|_| {
        CommandError::new(
            "PAPER_EXPORT_OUTPUT_TOO_LARGE",
            "导出文件大小超出数据库可记录范围。",
        )
    })?;
    let now = now_millis();
    let mut transaction = pool.begin().await.map_err(CommandError::database)?;
    let result = sqlx::query(
        "UPDATE paper_export_runs SET status = 'succeeded', output_path = ?, output_filename = ?, \
         output_sha256 = ?, output_byte_size = ?, error_code = NULL, error_message = NULL, \
         finished_at_ms = ? WHERE id = ? AND status = 'running'",
    )
    .bind(output_path)
    .bind(output_filename)
    .bind(output_sha256.to_vec())
    .bind(byte_size)
    .bind(now)
    .bind(id)
    .execute(&mut *transaction)
    .await
    .map_err(CommandError::database)?;
    if result.rows_affected() != 1 {
        return Err(CommandError::new(
            "PAPER_EXPORT_RUN_STATE_CONFLICT",
            "导出文件已生成，但导出记录不是可提交的运行状态。",
        ));
    }
    sqlx::query(
        "INSERT INTO operation_logs \
         (id, occurred_at_ms, level, action, entity_type, entity_id, outcome, summary, \
          details_json, app_version) \
         VALUES (?, ?, 'info', 'paper.export.docx', 'paper', ?, 'success', ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(now)
    .bind(paper_id)
    .bind("试卷 Word 文件导出完成")
    .bind(
        json!({
            "exportRunId": id,
            "outputFilename": output_filename,
            "outputByteSize": output_byte_size,
        })
        .to_string(),
    )
    .bind(app_version)
    .execute(&mut *transaction)
    .await
    .map_err(CommandError::database)?;
    transaction.commit().await.map_err(CommandError::database)
}

fn hash_verified_output(path: &Path, expected_bytes: u64) -> CommandResult<(u64, [u8; 32])> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        CommandError::new(
            "PAPER_EXPORT_OUTPUT_VERIFY_FAILED",
            format!("无法读取导出文件信息：{error}"),
        )
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(CommandError::new(
            "PAPER_EXPORT_OUTPUT_UNSAFE",
            "导出目标不是普通的非符号链接文件。",
        ));
    }
    if metadata.len() != expected_bytes {
        return Err(CommandError::new(
            "PAPER_EXPORT_OUTPUT_SIZE_MISMATCH",
            "导出文件大小与写入结果不一致。",
        ));
    }
    let mut file = File::open(path).map_err(|error| {
        CommandError::new(
            "PAPER_EXPORT_OUTPUT_VERIFY_FAILED",
            format!("无法重新打开导出文件：{error}"),
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|error| {
            CommandError::new(
                "PAPER_EXPORT_OUTPUT_VERIFY_FAILED",
                format!("无法计算导出文件哈希：{error}"),
            )
        })?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok((metadata.len(), hasher.finalize().into()))
}

fn validate_requested_output(raw: &str) -> CommandResult<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CommandError::validation("导出文件路径不能为空。"));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(CommandError::validation("导出文件必须使用完整绝对路径。"));
    }
    if !path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("docx"))
    {
        return Err(CommandError::validation(
            "试卷导出文件名必须以 .docx 结尾。",
        ));
    }
    let filename = path
        .file_name()
        .and_then(|filename| filename.to_str())
        .filter(|filename| !filename.trim().is_empty())
        .ok_or_else(|| CommandError::validation("导出文件名必须是有效的 Unicode 文本。"))?
        .to_owned();
    Ok((trimmed.to_owned(), filename))
}

fn result_from_outcome(
    snapshot: &ExportSnapshot,
    export_run_id: Option<String>,
    outcome: WorkerOutcome,
) -> PaperDocxExportResultApi {
    PaperDocxExportResultApi {
        exported: outcome.exported,
        export_run_id,
        paper_id: snapshot.paper.id.clone(),
        paper_row_version: snapshot.paper.row_version,
        template_id: snapshot
            .template
            .as_ref()
            .map(|t| t.id.clone())
            .unwrap_or_default(),
        template_name: snapshot
            .template
            .as_ref()
            .map(|t| t.name.clone())
            .unwrap_or_else(|| STANDALONE_CANVAS_TEMPLATE_NAME.to_owned()),
        content_mode: snapshot.paper.export_content_mode.clone(),
        output_path: outcome.output_path,
        output_filename: snapshot.output_filename.clone(),
        output_bytes: outcome.output_bytes,
        rewritten_parts: outcome.rewritten_parts,
        diagnostics: outcome.diagnostics,
    }
}

fn failed_worker(output_path: &str, diagnostics: Vec<DocxDiagnosticApi>) -> WorkerOutcome {
    WorkerOutcome {
        exported: false,
        output_path: output_path.to_owned(),
        output_bytes: None,
        rewritten_parts: Vec::new(),
        diagnostics,
    }
}

fn diagnostic(
    code: &'static str,
    message: impl Into<String>,
    suggested_action: Option<&str>,
) -> DocxDiagnosticApi {
    DocxDiagnosticApi {
        severity: "error".to_owned(),
        code: code.to_owned(),
        part_name: None,
        message: message.into(),
        suggested_action: suggested_action.map(str::to_owned),
    }
}

fn information_diagnostic(code: &'static str, message: impl Into<String>) -> DocxDiagnosticApi {
    DocxDiagnosticApi {
        severity: "info".to_owned(),
        code: code.to_owned(),
        part_name: Some("word/document.xml".to_owned()),
        message: message.into(),
        suggested_action: None,
    }
}

fn first_error(diagnostics: &[DocxDiagnosticApi]) -> (&str, &str) {
    diagnostics
        .iter()
        .find(|diagnostic| diagnostic.severity == "error")
        .or_else(|| diagnostics.first())
        .map(|diagnostic| (diagnostic.code.as_str(), diagnostic.message.as_str()))
        .unwrap_or(("PAPER_EXPORT_FAILED", "试卷 Word 导出未完成。"))
}

/// 校验 36 字符规范小写 UUID，拒绝无连字符、花括号或含大写字母的非规范表示。
fn validate_uuid(value: &str, label: &str) -> CommandResult<()> {
    crate::infra::parse_strict_canonical_uuid(value)
        .map(|_| ())
        .ok_or_else(|| CommandError::validation(format!("{label} 无效。")))
}

fn remove_committed_output(path: &Path) {
    if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        let _ = fs::remove_file(path);
    }
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::models::{QuestionOptionApi, TagApi};
    use crate::docx::{
        ParagraphStylePrototype, inspect_docx, minimal_docx,
        raw_copy_with_replacements_and_additions,
    };
    use std::collections::BTreeMap;
    use std::io::Cursor;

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

    fn question() -> QuestionApi {
        QuestionApi {
            unit_id: None,
            unit_name: None,
            id: Uuid::now_v7().to_string(),
            question_type: "single_choice".to_owned(),
            question_type_name: Some("单选题".to_owned()),
            stem: rich("<p>题目</p>", "题目"),
            options: vec![QuestionOptionApi {
                id: Uuid::now_v7().to_string(),
                position: 0,
                content: rich("<p>A</p>", "A"),
            }],
            answer: rich("<p>A</p>", "A"),
            explanation: rich("<p>解析</p>", "解析"),
            subject_id: Uuid::now_v7().to_string(),
            chapter_id: Uuid::now_v7().to_string(),
            subject_name: "数学".to_owned(),
            chapter_name: "第一章".to_owned(),
            tags: Vec::<TagApi>::new(),
            resource_refs: Vec::new(),
            last_used_at: None,
            deleted_at: None,
            created_at: 0,
            updated_at: 0,
            content_version: 1,
        }
    }

    #[test]
    fn rich_content_validation_is_limited_to_slots_in_the_selected_mode() {
        let mut item = question();
        item.answer.source_ooxml = Some("<m:oMath/>".to_owned());
        assert!(build_rich_paper("试卷", &[item.clone()], PaperContentMode::PaperOnly).is_ok());
        assert!(build_rich_paper("试卷", &[item], PaperContentMode::PaperAndAnswers).is_err());
    }

    #[tokio::test]
    async fn archive_save_and_export_preserve_original_sqlite_snapshot() {
        use crate::api::{models::PaperApi, papers};
        let root =
            std::env::temp_dir().join(format!("zhitiku-paper-archive-test-{}", Uuid::now_v7()));
        let database = crate::api::open_database(&root, "test").await.unwrap();
        let item_id = Uuid::now_v7().to_string();
        let paper: PaperApi = serde_json::from_value(json!({
            "id": Uuid::now_v7().to_string(), "title": "原历史试卷", "compositionMode": "manual",
            "status": "saved", "items": [{ "id": item_id, "position": 0, "snapshot": question() }],
            "exportContentMode": "paper_only", "subjectSummaryText": "数学",
            "rowVersion": 0, "createdAt": 0, "updatedAt": 0
        }))
        .unwrap();
        let original = papers::save_paper(database.pool(), &paper, "test")
            .await
            .unwrap();
        let original_json = serde_json::to_value(&original).unwrap();
        let mut edit = original.clone();
        edit.title = "不能覆盖".into();
        edit.items[0].snapshot.stem = rich("<p>修改后的题目</p>", "修改后的题目");
        let error = papers::save_paper(database.pool(), &edit, "test")
            .await
            .unwrap_err();
        assert_eq!(error.code, "PAPER_ARCHIVE_IMMUTABLE");
        edit.status = "draft".into();
        assert_eq!(
            papers::save_paper(database.pool(), &edit, "test")
                .await
                .unwrap_err()
                .code,
            "PAPER_ARCHIVE_IMMUTABLE"
        );
        edit.id = Uuid::now_v7().to_string();
        edit.row_version = 0;
        // Reusing the original item ID must roll back the entire new-paper transaction.
        assert!(
            papers::save_paper(database.pool(), &edit, "test")
                .await
                .is_err()
        );
        assert!(
            papers::get_paper(database.pool(), &edit.id)
                .await
                .unwrap()
                .is_none()
        );
        edit.items[0].id = Uuid::now_v7().to_string();
        let draft = papers::save_paper(database.pool(), &edit, "test")
            .await
            .unwrap();
        edit = draft;
        edit.title = "草稿继续修改".into();
        let draft = papers::save_paper(database.pool(), &edit, "test")
            .await
            .unwrap();
        edit = draft;
        edit.status = "saved".into();
        let next = papers::save_paper(database.pool(), &edit, "test")
            .await
            .unwrap();
        assert_ne!(next.id, original.id);

        let template_id = Uuid::now_v7().to_string();
        sqlx::query(
            "INSERT INTO word_templates (
            id, name, name_key, file_rel_path, file_sha256, file_byte_size,
            analysis_status, analysis_schema_version, analysis_json, parser_version,
            row_version, created_at_ms, updated_at_ms
        ) VALUES (?, '测试模板', '测试模板', '00000000-0000-7000-8000-000000000000.docx',
                  zeroblob(32), 0, 'ready', 1, '{}', 'test', 1, 0, 0)",
        )
        .bind(&template_id)
        .execute(database.pool())
        .await
        .unwrap();
        let mut request = ExportPaperDocxRequestApi {
            paper_id: original.id.clone(),
            expected_paper_row_version: original.row_version,
            template_id,
            output_path: root.join("export-test.docx").to_string_lossy().into_owned(),
            title: Some("仅本次导出标题".into()),
            content_mode: Some("answers_only".into()),
        };
        let snapshot = load_snapshot(
            database.pool(),
            database.paths(),
            &request,
            request.output_path.clone(),
            "export-test.docx".into(),
        )
        .await
        .unwrap();
        assert_eq!(snapshot.paper.title, "仅本次导出标题");
        assert_eq!(snapshot.paper.export_content_mode, "answers_only");
        let rich_paper =
            build_rich_paper(&snapshot.paper.title, &snapshot.questions, snapshot.mode).unwrap();
        assert!(!rich_paper.items.is_empty());
        request.title = Some(" ".into());
        assert!(
            load_snapshot(
                database.pool(),
                database.paths(),
                &request,
                request.output_path.clone(),
                "test.docx".into()
            )
            .await
            .is_err()
        );
        request.title = Some("标题".repeat(201));
        assert!(
            load_snapshot(
                database.pool(),
                database.paths(),
                &request,
                request.output_path.clone(),
                "test.docx".into()
            )
            .await
            .is_err()
        );
        request.title = None;
        request.content_mode = Some("invalid".into());
        assert!(
            load_snapshot(
                database.pool(),
                database.paths(),
                &request,
                request.output_path.clone(),
                "test.docx".into()
            )
            .await
            .is_err()
        );
        request.content_mode = None;
        request.expected_paper_row_version += 1;
        assert_eq!(
            load_snapshot(
                database.pool(),
                database.paths(),
                &request,
                request.output_path.clone(),
                "test.docx".into()
            )
            .await
            .err()
            .unwrap()
            .code,
            "PAPER_VERSION_CONFLICT"
        );
        let reread = papers::get_paper(database.pool(), &original.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(serde_json::to_value(reread).unwrap(), original_json);
        database.close().await;
        drop(database);
        crate::db::remove_test_root(&root).await;
        assert!(!root.try_exists().unwrap());
    }

    #[test]
    fn built_in_question_bank_template_is_a_safe_docx_with_question_anchor() {
        let bytes = question_bank_template().unwrap();
        let inspection = inspect_docx(Cursor::new(&bytes), &DocxLimits::default()).unwrap();
        assert!(inspection.is_acceptable());
        assert_eq!(inspection.package_kind, PackageKind::Document);

        let analysis = analyze_template_package_with_requirements(
            Cursor::new(bytes),
            &["ZT_QUESTIONS"],
            &DocxLimits::default(),
        )
        .unwrap();
        assert!(analysis.is_acceptable());
    }

    #[test]
    fn rich_content_validation_accepts_native_tables() {
        let mut item = question();
        item.stem.html = "<table><tr><td>1</td></tr></table>".to_owned();
        let paper = build_rich_paper("试卷", &[item], PaperContentMode::PaperOnly)
            .expect("native table should be supported");
        assert!(matches!(
            paper.items[0].stem.blocks[0],
            crate::docx::PaperBlock::Table(_)
        ));
    }

    #[test]
    fn acceptance_formula_only_answer_exports_as_editable_omml() {
        let mut item = question();
        item.answer = rich("<p><span data-latex='x^{2}'></span></p>", "");
        let paper = build_rich_paper("验收", &[item], PaperContentMode::PaperAndAnswers).unwrap();
        let template = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p></w:body></w:document>"#;
        let rendered = crate::docx::render_rich_paper_document_xml_with_styles(
            template,
            &paper,
            &BTreeMap::new(),
            None,
            &DocxLimits::default(),
        )
        .unwrap();
        let xml = String::from_utf8(rendered.document_xml).unwrap();
        assert!(xml.contains("<m:oMath"));
        assert!(xml.contains("<m:sSup>"));
        assert!(!xml.contains("x^{2}"));
    }

    #[test]
    fn formula_preflight_reports_each_included_question_field() {
        let mut item = question();
        item.stem = rich(r#"<p><span data-latex="\unknown{x}"></span></p>"#, "");
        item.options[0].content = rich(r#"<p><span data-latex="\frac{1}"></span></p>"#, "");
        item.answer = rich(
            r#"<p><span data-latex="\mathbf{\frac{a}{b}}"></span></p>"#,
            "",
        );
        item.explanation = rich(
            r#"<p><span data-latex="\begin{matrix}1&amp;2"></span></p>"#,
            "",
        );
        let issues = build_rich_paper(
            "检查",
            &[item.clone()],
            PaperContentMode::PaperAnswersExplanations,
        )
        .unwrap_err();
        assert_eq!(issues[0].code, "PAPER_EXPORT_RICH_CONTENT_UNSUPPORTED");
        for label in [
            "4 处",
            "第 1 题题干",
            "第 1 题选项 1",
            "第 1 题答案",
            "第 1 题解析",
            r"\unknown",
        ] {
            assert!(issues[0].message.contains(label), "{}", issues[0].message);
        }
        let issues =
            build_rich_paper("检查", &[item.clone()], PaperContentMode::AnswersOnly).unwrap_err();
        assert!(issues[0].message.contains("1 处"));
        assert!(issues[0].message.contains("第 1 题答案"));
        assert!(!issues[0].message.contains("题干"));
        item.stem = rich("<p>合法题干</p>", "合法题干");
        item.options.clear();
        assert!(build_rich_paper("检查", &[item], PaperContentMode::PaperOnly).is_ok());
    }

    #[test]
    fn docx_export_preserves_no_bar_fraction_and_failed_preflight_leaves_file_intact() {
        let root = std::env::temp_dir().join(format!("tk-formula-export-{}", Uuid::now_v7()));
        fs::create_dir_all(&root).unwrap();
        let template = question_bank_template().unwrap();
        let template_name = format!("{}.docx", Uuid::now_v7());
        fs::write(root.join(&template_name), &template).unwrap();
        let mut item = question();
        let latex = r"\genfrac{}{}{0pt}{}{5}{2}";
        item.stem = rich(&format!(r#"<p><span data-latex="{latex}"></span></p>"#), "");
        let mut snapshot = WorkerSnapshot {
            title: "无横线分式导出".into(),
            mode: PaperContentMode::PaperOnly,
            questions: vec![item],
            template: Some(WorkerTemplateInfo {
                managed_template_name: template_name,
                template_byte_size: template.len() as u64,
                template_sha256: Sha256::digest(&template).into(),
                template_style_profile: None,
            }),
            page_setup_override: None,
            column_override: None,
            canvas_export: None,
            output_path: root.join("formula.docx").to_string_lossy().into_owned(),
            images: Vec::new(),
            recovered_image_relationships: 0,
        };
        let outcome = perform_export(&root, &snapshot).unwrap();
        assert!(outcome.exported, "{:?}", outcome.diagnostics);
        let bytes = fs::read(&outcome.output_path).unwrap();
        let formulas =
            crate::docx::read_omml_from_docx(Cursor::new(&bytes), &DocxLimits::default()).unwrap();
        assert_eq!(formulas.len(), 1);
        assert_eq!(
            formulas[0].latex, latex,
            "fraction structure must survive import/export/import"
        );
        assert!(
            inspect_docx(Cursor::new(&bytes), &DocxLimits::default())
                .unwrap()
                .is_acceptable()
        );

        snapshot.questions[0].stem =
            rich(r#"<p><span data-latex="\unsupported{x}"></span></p>"#, "");
        snapshot.output_path = outcome.output_path.clone();
        let failed = perform_export(&root, &snapshot).unwrap();
        assert!(!failed.exported);
        assert!(failed.diagnostics[0].message.contains("第 1 题题干"));
        assert_eq!(fs::read(&outcome.output_path).unwrap(), bytes);
        assert_eq!(
            fs::read_dir(&root).unwrap().count(),
            2,
            "failed preflight must not create output or temporary files"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn managed_images_add_relationship_media_and_content_type_parts() {
        let source = minimal_docx(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p></w:body></w:document>"#,
        );
        let image = WorkerImage {
            resource_id: Uuid::now_v7().to_string(),
            mime_type: "image/png".to_owned(),
            bytes: vec![0x89, b'P', b'N', b'G'],
            width_px: 320,
            height_px: 200,
        };
        let parts = prepare_rich_package_parts(&source, std::slice::from_ref(&image)).unwrap();
        let relationship = parts.image_relationships.get(&image.resource_id).unwrap();
        assert!(relationship.relationship_id.starts_with("rIdZhitikuImage"));
        assert!(parts.additions.keys().any(|name| name.ends_with(".png")));

        let exported = raw_copy_with_replacements_and_additions(
            Cursor::new(source),
            Cursor::new(Vec::new()),
            &parts.replacements,
            &parts.additions,
            &DocxLimits::default(),
        )
        .unwrap();
        let inspection = inspect_docx(
            Cursor::new(exported.output.into_inner()),
            &DocxLimits::default(),
        )
        .unwrap();
        assert!(inspection.is_acceptable());
    }

    #[test]
    fn export_recovers_a_managed_image_id_from_legacy_snapshot_html() {
        let resource_id = Uuid::now_v7().to_string();
        let mut item = question();
        item.stem.html =
            format!(r#"<p>题目<img data-resource-id="{resource_id}" width="458"></p>"#);
        item.resource_refs.clear();

        let (resource_ids, recovered) =
            export_image_resource_ids(&[item], PaperContentMode::PaperOnly).unwrap();
        assert_eq!(resource_ids, BTreeSet::from([resource_id]));
        assert_eq!(recovered, 1);
    }

    #[test]
    fn unmanaged_images_are_reported_with_question_location() {
        let mut item = question();
        item.stem.html = r#"<p><img src="https://example.invalid/a.png"></p>"#.to_owned();
        let diagnostics = build_rich_paper("试卷", &[item], PaperContentMode::PaperOnly)
            .expect_err("external image must be rejected");
        assert!(diagnostics[0].message.contains("第 1 题题干"));
    }

    #[test]
    fn requested_output_requires_an_absolute_docx_path() {
        assert!(validate_requested_output("paper.docx").is_err());
        assert!(validate_requested_output("C:\\exports\\paper.pdf").is_err());
        if cfg!(windows) {
            let (_, filename) = validate_requested_output("C:\\exports\\试卷.docx").unwrap();
            assert_eq!(filename, "试卷.docx");
        }
    }

    #[test]
    fn stored_template_style_profile_round_trips_into_the_export_worker() {
        let profile = TemplateStyleProfile {
            schema_version: 1,
            source_range: None,
            roles: BTreeMap::from([(
                "question".to_owned(),
                ParagraphStylePrototype {
                    source_paragraph_index: 8,
                    paragraph_properties: br#"<w:pPr><w:ind w:firstLine="420"/></w:pPr>"#.to_vec(),
                    run_properties: br#"<w:rPr><w:sz w:val="28"/></w:rPr>"#.to_vec(),
                },
            )]),
        };
        let analysis = json!({ "styleProfile": profile.clone() });
        let decoded = stored_template_style_profile(&analysis.to_string())
            .unwrap()
            .expect("profile should exist");
        assert_eq!(decoded, profile);
    }

    #[test]
    fn stored_template_style_profile_rejects_unknown_versions() {
        let analysis = json!({
            "styleProfile": {
                "schemaVersion": 99,
                "sourceRange": null,
                "roles": {}
            }
        });
        let error = stored_template_style_profile(&analysis.to_string()).unwrap_err();
        assert_eq!(error.code, "TEMPLATE_STYLE_PROFILE_VERSION_UNSUPPORTED");
    }

    #[test]
    fn stored_layout_page_size_converts_millimetres_to_twips() {
        let layout = json!({
            "schemaVersion": 1,
            "pageSetup": {
                "widthMm": 420.0,
                "heightMm": 297.0
            }
        });
        let page = stored_page_setup_override(Some(&layout.to_string()))
            .unwrap()
            .expect("page setup should exist");

        assert_eq!(page.width_twips, 23_811);
        assert_eq!(page.height_twips, 16_838);
    }

    #[test]
    fn stored_layout_without_explicit_page_size_keeps_the_template_size() {
        let layout = json!({ "schemaVersion": 1, "pageSetup": null });
        assert!(
            stored_page_setup_override(Some(&layout.to_string()))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn insert_child_before_root_close_handles_prefixed_roots_self_closing_and_trailing_comments() {
        // 1. 带前缀成对根元素 + 尾随注释含伪造闭合标签 `<!-- </old> -->`
        let mut prefixed_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<r:Relationships xmlns:r="http://schemas.openxmlformats.org/package/2006/relationships"></r:Relationships><!-- </old> -->"#
            .to_vec();
        insert_child_before_root_close(&mut prefixed_rels, |prefix| {
            let tag = match prefix {
                Some(p) => format!("{p}:Relationship"),
                None => "Relationship".to_owned(),
            };
            format!(
                "<{tag} Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"media/a.png\"/>"
            )
        })
        .unwrap();
        let rels_text = String::from_utf8(prefixed_rels).unwrap();
        assert!(
            rels_text.contains(
                r#"<r:Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/a.png"/></r:Relationships><!-- </old> -->"#
            ),
            "带前缀根元素必须在正确闭合标签前注入带前缀子元素并完整保留尾随注释：{rels_text}"
        );

        // 2. 带前缀自闭合根元素 + 尾随注释
        let mut self_closing_rels = br#"<?xml version="1.0" encoding="UTF-8"?><r:Relationships xmlns:r="http://schemas.openxmlformats.org/package/2006/relationships"/><!-- </old> -->"#.to_vec();
        insert_child_before_root_close(&mut self_closing_rels, |prefix| {
            format!("<{}:Relationship Id=\"rId2\"/>", prefix.unwrap())
        })
        .unwrap();
        let sc_text = String::from_utf8(self_closing_rels).unwrap();
        assert_eq!(
            sc_text,
            r#"<?xml version="1.0" encoding="UTF-8"?><r:Relationships xmlns:r="http://schemas.openxmlformats.org/package/2006/relationships"><r:Relationship Id="rId2"/></r:Relationships><!-- </old> -->"#
        );

        // 3. 带前缀 <ct:Types> + 注释中伪造 Extension="png" + 尾随注释
        let mut prefixed_ct = br#"<?xml version="1.0" encoding="UTF-8"?>
<ct:Types xmlns:ct="http://schemas.openxmlformats.org/package/2006/content-types"><!-- <ct:Default Extension="png" ContentType="image/png"/> --><ct:Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/></ct:Types><!-- </old> -->"#
            .to_vec();
        ensure_content_type_default(&mut prefixed_ct, "png", "image/png").unwrap();
        let ct_text = String::from_utf8(prefixed_ct).unwrap();
        assert!(
            ct_text.contains(
                r#"<ct:Default Extension="png" ContentType="image/png"/></ct:Types><!-- </old> -->"#
            ),
            "注释内的伪 Extension 不得跳过真实注入，且必须带 ct: 前缀并置于 </ct:Types> 之前：{ct_text}"
        );

        // 4. 端到端验证 Strict OOXML 模板 + 带前缀 rels/content_types + 尾随注释图片打包可通过 inspect_docx
        let strict_doc = br#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main"><w:body><w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p></w:body></w:document>"#;
        let strict_root_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
        let strict_doc_rels = br#"<?xml version="1.0" encoding="UTF-8"?><r:Relationships xmlns:r="http://schemas.openxmlformats.org/package/2006/relationships"/><!-- </old> -->"#;
        let strict_ct = br#"<?xml version="1.0" encoding="UTF-8"?><ct:Types xmlns:ct="http://schemas.openxmlformats.org/package/2006/content-types"><ct:Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><ct:Default Extension="xml" ContentType="application/xml"/><ct:Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></ct:Types><!-- </old> -->"#;
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut cursor);
            let options = SimpleFileOptions::default();
            for (name, bytes) in [
                ("[Content_Types].xml", strict_ct.as_slice()),
                ("_rels/.rels", strict_root_rels.as_slice()),
                ("word/document.xml", strict_doc.as_slice()),
                ("word/_rels/document.xml.rels", strict_doc_rels.as_slice()),
            ] {
                writer.start_file(name, options).unwrap();
                writer.write_all(bytes).unwrap();
            }
            writer.finish().unwrap();
        }
        let template_bytes = cursor.into_inner();
        let image = WorkerImage {
            resource_id: Uuid::now_v7().to_string(),
            mime_type: "image/png".to_owned(),
            bytes: vec![0x89, b'P', b'N', b'G'],
            width_px: 100,
            height_px: 100,
        };
        let parts =
            prepare_rich_package_parts(&template_bytes, std::slice::from_ref(&image)).unwrap();
        let rels_out =
            String::from_utf8(parts.replacements["word/_rels/document.xml.rels"].clone()).unwrap();
        assert!(
            rels_out.contains("http://purl.oclc.org/ooxml/officeDocument/relationships/image"),
            "Strict OOXML 模板必须写入 Strict 图片关系 URI：{rels_out}"
        );
        assert!(rels_out.contains("<r:Relationship "), "{rels_out}");
        let exported = raw_copy_with_replacements_and_additions(
            Cursor::new(template_bytes),
            Cursor::new(Vec::new()),
            &parts.replacements,
            &parts.additions,
            &DocxLimits::default(),
        )
        .unwrap();
        let inspection = inspect_docx(
            Cursor::new(exported.output.into_inner()),
            &DocxLimits::default(),
        )
        .unwrap();
        assert!(inspection.is_acceptable(), "{:?}", inspection.diagnostics);
    }

    #[tokio::test]
    async fn canvas_page_fields_survive_custom_footers_and_direct_export() {
        use crate::api::{builtin_templates, models::PaperApi, papers, templates};

        let root = std::env::temp_dir().join(format!("zhitiku-canvas-pages-{}", Uuid::now_v7()));
        let database = crate::api::open_database(&root, "test").await.unwrap();
        builtin_templates::restore_builtin_templates(&database, "test")
            .await
            .unwrap();
        let all = templates::list_verified_templates(&database).await.unwrap();
        let quiz = all.iter().find(|t| t.name == "课堂小测卷").unwrap();
        let format = "第 {pageNo} 页，共 {pageCount} 页";
        let label = "模拟考试专用，交卷前请核对各页答案";
        for (name, custom, with_template, edit_header) in [
            ("template-original", false, true, false),
            ("template-custom", true, true, false),
            ("template-header", false, true, true),
            ("direct-original", false, false, false),
            ("direct-custom", true, false, false),
        ] {
            let header = if edit_header {
                json!([{"value":"自定义页眉"}])
            } else {
                json!([])
            };
            let footer = if custom {
                json!([{"value":label,"size":16,"rowFlex":"center"}])
            } else {
                json!([])
            };
            let paper: PaperApi = serde_json::from_value(json!({
                "id":Uuid::now_v7().to_string(), "title":format!("分页检查-{name}"),
                "compositionMode":"manual","status":"saved",
                "items":[{"id":Uuid::now_v7().to_string(),"position":0,"snapshot":question()}],
                "exportContentMode":"paper_only","subjectSummaryText":"数学",
                "preferredTemplateId":quiz.id,"rowVersion":0,"createdAt":0,"updatedAt":0,
                "layout": {
                    "schemaVersion":1, "editor":"canvas-editor", "editorVersion":"0.9.137-zhitiku.10",
                    "sourceSignature":"three-pages", "pageSetup":{"widthMm":210.0,"heightMm":297.0},
                    "options":{"width":794,"height":1123,"margins":[68,76,68,76],
                        "footer":{"bottom":58,"disabled":false},
                        "pageNumber":{"disabled":false,"format":format,"bottom":42,"font":"宋体","size":12,"rowFlex":"center"}},
                    "data":{"header":header,"footer":footer,"main":[{"value":"一页题面"},{"type":"pageBreak","value":"\n"},
                        {"value":"二页题面"},{"type":"pageBreak","value":"\n"},{"value":"三页题面"}]}
                }
            })).unwrap();
            let saved = papers::save_paper(database.pool(), &paper, "test")
                .await
                .unwrap();
            let path = root.join(format!("{name}.docx"));
            let result = export_paper_docx(
                &database,
                ExportPaperDocxRequestApi {
                    paper_id: saved.id,
                    expected_paper_row_version: saved.row_version,
                    template_id: if with_template {
                        quiz.id.clone()
                    } else {
                        String::new()
                    },
                    output_path: path.to_string_lossy().into_owned(),
                    title: None,
                    content_mode: None,
                },
                "test",
            )
            .await
            .unwrap();
            assert!(result.exported, "{name}: {:?}", result.diagnostics);
            let bytes = fs::read(&path).unwrap();
            let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
            let mut xml = |part| {
                String::from_utf8(read_optional_zip_part(&mut archive, part).unwrap().unwrap())
                    .unwrap()
            };
            let body = xml("word/document.xml");
            assert_eq!(body.matches(r#":type="page""#).count(), 2, "{name}");
            assert_eq!(body.matches(":footerReference").count(), 1, "{name}");
            if custom || !with_template {
                assert!(body.contains(r#"ztr:id="rIdZhitikuFooter1""#));
                let rels = xml("word/_rels/document.xml.rels");
                assert!(rels.contains("footerZhitiku1.xml"));
                let active = xml("word/footerZhitiku1.xml");
                assert_eq!(active.contains(label), custom);
                assert_eq!(active.matches(" PAGE ").count(), 1);
                assert_eq!(active.matches(" NUMPAGES ").count(), 1);
                assert_eq!(active.matches(":pPr>").count(), if custom { 4 } else { 2 });
            } else {
                assert!(!body.contains("rIdZhitikuFooter"));
                if edit_header {
                    assert!(body.contains("rIdZhitikuHeader"));
                    let heading = xml("word/headerZhitiku1.xml");
                    assert!(heading.contains("自定义页眉"));
                    assert!(!heading.contains(" PAGE ") && !heading.contains(" NUMPAGES "));
                }
            }
            let preview =
                crate::docx::preview_template_layout(&bytes, &DocxLimits::default()).unwrap();
            assert_eq!(
                preview.page_number_format.as_deref(),
                Some(format),
                "{name}"
            );
            // 可选的 Office 实机验收保留实际导出，禁止覆盖已有文件。
            if let Some(dir) = std::env::var_os("TK_CANVAS_DOCX_OUTPUT") {
                let mut file = fs::File::create_new(
                    std::path::PathBuf::from(dir).join(format!("{name}.docx")),
                )
                .unwrap();
                std::io::Write::write_all(&mut file, &bytes).unwrap();
            }
        }
        database.close().await;
        drop(database);
        crate::db::remove_test_root(&root).await;
    }

    #[tokio::test]
    async fn end_to_end_canvas_export_standalone_and_template_strictly_follow_canvas_layout() {
        use crate::api::{models::PaperApi, papers};
        use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};

        const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aZisAAAAASUVORK5CYII=";
        let png_bytes = BASE64_STANDARD.decode(PNG_B64).unwrap();
        let png_sha256: [u8; 32] = Sha256::digest(&png_bytes).into();
        let png_data_url = format!("data:image/png;base64,{PNG_B64}");

        let root = std::env::temp_dir().join(format!("zhitiku-canvas-e2e-{}", Uuid::now_v7()));
        let database = crate::api::open_database(&root, "test").await.unwrap();

        // 写入一张符合受管资源目录布局的 PNG 图片资源
        let managed_resource_id = Uuid::now_v7().to_string();
        let png_sha256_hex = crate::infra::lower_hex(&png_sha256);
        let resource_rel_path = format!("images/{}/{}.png", &png_sha256_hex[..2], png_sha256_hex);
        let resource_disk_path = database.paths().resources_dir().join(&resource_rel_path);
        fs::create_dir_all(resource_disk_path.parent().unwrap()).unwrap();
        fs::write(&resource_disk_path, &png_bytes).unwrap();
        sqlx::query(
            "INSERT INTO resources (
                id, sha256, resource_kind, mime_type, storage_rel_path, byte_size,
                intrinsic_width_px, intrinsic_height_px, availability_status,
                created_at_ms, last_verified_at_ms
             ) VALUES (?, ?, 'image', 'image/png', ?, ?, 1, 1, 'ready', 0, 0)",
        )
        .bind(&managed_resource_id)
        .bind(png_sha256.to_vec())
        .bind(&resource_rel_path)
        .bind(png_bytes.len() as i64)
        .execute(database.pool())
        .await
        .unwrap();

        // 构造带画布完整编辑（B4 横向、两栏、自定义页眉含图、自定义页脚、自定义文字、公式、受管图 + 内联图）的已保存试卷
        let canvas_layout = json!({
            "schemaVersion": 1,
            "editor": "canvas-editor",
            "editorVersion": "0.9.137-zhitiku.10",
            "sourceSignature": "sig-e2e",
            "pageSetup": { "widthMm": 364.0, "heightMm": 257.0 },
            "options": {
                "paperDirection": "horizontal",
                "margins": [90, 60, 72, 48],
                "defaultFont": "宋体",
                "defaultSize": 14,
                "column": { "count": 2, "gap": 24, "separator": true }
            },
            "data": {
                "header": [
                    { "value": "高三模拟考试页眉", "rowFlex": "center" },
                    { "type": "image", "value": png_data_url, "width": 32, "height": 16 }
                ],
                "footer": [
                    { "value": "绝密★启用前", "rowFlex": "right" }
                ],
                "main": [
                    { "value": "画布手工精排标题", "bold": true, "size": 24, "color": "#DC2626", "rowFlex": "center" },
                    { "value": "\n" },
                    { "value": "画布手工新增说明段落：" },
                    { "type": "latex", "value": "\\sqrt{x+1}" },
                    {
                        "type": "image",
                        "value": png_data_url,
                        "width": 120,
                        "height": 60,
                        "extension": { "kind": "managed-image", "resourceId": managed_resource_id }
                    }
                ]
            }
        });

        let paper_id = Uuid::now_v7().to_string();
        let paper_api: PaperApi = serde_json::from_value(json!({
            "id": paper_id,
            "title": "画布高保真测试卷",
            "compositionMode": "manual",
            "status": "saved",
            "items": [{ "id": Uuid::now_v7().to_string(), "position": 0, "snapshot": question() }],
            "exportContentMode": "paper_only",
            "subjectSummaryText": "数学",
            "preferredTemplateId": null,
            "layout": canvas_layout,
            "rowVersion": 0,
            "createdAt": 0,
            "updatedAt": 0
        }))
        .unwrap();
        let saved = papers::save_paper(database.pool(), &paper_api, "test")
            .await
            .unwrap();

        // A. 无模板直出（template_id = ""）：必须严格遵守画布排版、生成页眉/页脚及其图片关系并通过 inspect_docx
        let standalone_out = root.join("standalone-canvas.docx");
        let standalone_res = export_paper_docx(
            &database,
            ExportPaperDocxRequestApi {
                paper_id: saved.id.clone(),
                expected_paper_row_version: saved.row_version,
                template_id: String::new(),
                output_path: standalone_out.to_string_lossy().into_owned(),
                title: Some(saved.title.clone()),
                content_mode: Some(saved.export_content_mode.clone()),
            },
            "0.1.110-test",
        )
        .await
        .unwrap();
        assert!(standalone_res.exported, "{:?}", standalone_res.diagnostics);
        assert_eq!(standalone_res.template_id, "");
        assert_eq!(
            standalone_res.template_name,
            STANDALONE_CANVAS_TEMPLATE_NAME
        );

        let standalone_bytes = fs::read(&standalone_out).unwrap();
        let inspection =
            inspect_docx(Cursor::new(&standalone_bytes), &DocxLimits::default()).unwrap();
        assert!(inspection.is_acceptable(), "{:?}", inspection.diagnostics);

        let mut archive = zip::ZipArchive::new(Cursor::new(&standalone_bytes)).unwrap();
        let doc_xml = String::from_utf8(
            read_optional_zip_part(&mut archive, "word/document.xml")
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(doc_xml.contains("画布手工精排标题"), "{doc_xml}");
        assert!(doc_xml.contains("画布手工新增说明段落："), "{doc_xml}");
        assert!(doc_xml.contains(r#"w:orient="landscape""#), "{doc_xml}");
        assert!(doc_xml.contains(r#"w:num="2""#), "{doc_xml}");
        assert!(doc_xml.contains(r#"w:sep="1""#), "{doc_xml}");
        assert!(
            doc_xml.contains(r#"ztw:color ztw:val="DC2626""#),
            "{doc_xml}"
        );
        assert!(doc_xml.contains("<m:oMath"), "{doc_xml}");
        let hdr_xml = String::from_utf8(
            read_optional_zip_part(&mut archive, "word/headerZhitiku1.xml")
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(hdr_xml.contains("高三模拟考试页眉"));
        let hdr_rels = String::from_utf8(
            read_optional_zip_part(&mut archive, "word/_rels/headerZhitiku1.xml.rels")
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(hdr_rels.contains("media/zhitiku-image-"));
        let ftr_xml = String::from_utf8(
            read_optional_zip_part(&mut archive, "word/footerZhitiku1.xml")
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(ftr_xml.contains("绝密★启用前"));
        drop(archive);

        // 验证导出运行记录允许 template_id = NULL 且状态为 succeeded
        let (recorded_tpl_id, recorded_tpl_name): (Option<String>, String) = sqlx::query_as(
            "SELECT template_id, template_name_snapshot FROM paper_export_runs WHERE id = ?",
        )
        .bind(standalone_res.export_run_id.as_deref().unwrap())
        .fetch_one(database.pool())
        .await
        .unwrap();
        assert!(recorded_tpl_id.is_none());
        assert_eq!(recorded_tpl_name, STANDALONE_CANVAS_TEMPLATE_NAME);

        // B. 无模板导出但标题与画布不一致：应直接返回校验错误
        let mismatch_err = export_paper_docx(
            &database,
            ExportPaperDocxRequestApi {
                paper_id: saved.id.clone(),
                expected_paper_row_version: saved.row_version,
                template_id: String::new(),
                output_path: root.join("mismatch.docx").to_string_lossy().into_owned(),
                title: Some("与画布不同的标题".to_owned()),
                content_mode: Some(saved.export_content_mode.clone()),
            },
            "0.1.110-test",
        )
        .await
        .unwrap_err();
        assert_eq!(mismatch_err.code, "VALIDATION_ERROR");

        // C. 绑定受管模板（含标题与题目双锚点）+ 匹配该模板导出走画布高保真；更换导出标题时安全回退经典路径并仍同步分栏与纸张
        let base_template_bytes = question_bank_template().unwrap();
        let template_with_title = raw_copy_with_replacements_and_additions(
            Cursor::new(&base_template_bytes),
            Cursor::new(Vec::new()),
            &BTreeMap::from([(
                "word/document.xml".to_owned(),
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{{ZT_TITLE}}</w:t></w:r></w:p><w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p><w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1134" w:right="1134" w:bottom="1134" w:left="1134" w:header="708" w:footer="708" w:gutter="0"/></w:sectPr></w:body></w:document>"#.to_vec(),
            )]),
            &BTreeMap::new(),
            &DocxLimits::default(),
        )
        .unwrap()
        .output
        .into_inner();
        let template_bytes = template_with_title;
        let template_id = Uuid::now_v7().to_string();
        let template_file = format!("{template_id}.docx");
        fs::create_dir_all(database.paths().templates_dir()).unwrap();
        fs::write(
            database.paths().templates_dir().join(&template_file),
            &template_bytes,
        )
        .unwrap();
        let template_sha256: [u8; 32] = Sha256::digest(&template_bytes).into();
        sqlx::query(
            "INSERT INTO word_templates (
                id, name, name_key, file_rel_path, file_sha256, file_byte_size,
                analysis_status, analysis_schema_version, analysis_json, parser_version,
                row_version, created_at_ms, updated_at_ms
             ) VALUES (?, '联考模板', '联考模板', ?, ?, ?, 'ready', 1, '{}', 'test', 1, 0, 0)",
        )
        .bind(&template_id)
        .bind(&template_file)
        .bind(template_sha256.to_vec())
        .bind(template_bytes.len() as i64)
        .execute(database.pool())
        .await
        .unwrap();

        let templated_paper: PaperApi = serde_json::from_value(json!({
            "id": Uuid::now_v7().to_string(),
            "title": "模板混合排版卷",
            "compositionMode": "manual",
            "status": "saved",
            "items": [{ "id": Uuid::now_v7().to_string(), "position": 0, "snapshot": question() }],
            "exportContentMode": "paper_only",
            "subjectSummaryText": "数学",
            "preferredTemplateId": template_id,
            "layout": canvas_layout,
            "rowVersion": 0,
            "createdAt": 0,
            "updatedAt": 0
        }))
        .unwrap();
        let saved_templated = papers::save_paper(database.pool(), &templated_paper, "test")
            .await
            .unwrap();

        // C1. 匹配模板：走画布高保真路径
        let matched_out = root.join("templated-canvas.docx");
        let matched_res = export_paper_docx(
            &database,
            ExportPaperDocxRequestApi {
                paper_id: saved_templated.id.clone(),
                expected_paper_row_version: saved_templated.row_version,
                template_id: template_id.clone(),
                output_path: matched_out.to_string_lossy().into_owned(),
                title: Some(saved_templated.title.clone()),
                content_mode: Some(saved_templated.export_content_mode.clone()),
            },
            "0.1.110-test",
        )
        .await
        .unwrap();
        assert!(matched_res.exported, "{:?}", matched_res.diagnostics);
        let matched_bytes = fs::read(&matched_out).unwrap();
        assert!(
            inspect_docx(Cursor::new(&matched_bytes), &DocxLimits::default())
                .unwrap()
                .is_acceptable()
        );
        let mut matched_zip = zip::ZipArchive::new(Cursor::new(&matched_bytes)).unwrap();
        let matched_doc = String::from_utf8(
            read_optional_zip_part(&mut matched_zip, "word/document.xml")
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(matched_doc.contains("画布手工精排标题"));
        assert!(matched_doc.contains(r#"w:num="2""#));
        drop(matched_zip);

        // C2. 修改本次导出标题：回退经典模板路径（使用新标题与原题目快照），但依然同步画布纸张尺寸与分栏
        let fallback_out = root.join("templated-fallback.docx");
        let fallback_res = export_paper_docx(
            &database,
            ExportPaperDocxRequestApi {
                paper_id: saved_templated.id.clone(),
                expected_paper_row_version: saved_templated.row_version,
                template_id: template_id.clone(),
                output_path: fallback_out.to_string_lossy().into_owned(),
                title: Some("仅本次临时改名卷".to_owned()),
                content_mode: Some(saved_templated.export_content_mode.clone()),
            },
            "0.1.110-test",
        )
        .await
        .unwrap();
        assert!(fallback_res.exported, "{:?}", fallback_res.diagnostics);
        let fallback_bytes = fs::read(&fallback_out).unwrap();
        assert!(
            inspect_docx(Cursor::new(&fallback_bytes), &DocxLimits::default())
                .unwrap()
                .is_acceptable()
        );
        let mut fallback_zip = zip::ZipArchive::new(Cursor::new(&fallback_bytes)).unwrap();
        let fallback_doc = String::from_utf8(
            read_optional_zip_part(&mut fallback_zip, "word/document.xml")
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(fallback_doc.contains("仅本次临时改名卷"));
        assert!(!fallback_doc.contains("画布手工精排标题"));
        assert!(fallback_doc.contains(r#"w:orient="landscape""#));
        assert!(fallback_doc.contains(r#"w:num="2""#));
        drop(fallback_zip);

        database.close().await;
        drop(database);
        crate::db::remove_test_root(&root).await;
    }

    /// 收集 DOCX 包内全部 `word/*.xml` 部件中每个 `docPr` 元素的 `(部件名, id)` 列表，用于核验全局无冲突。
    fn collect_all_docpr_ids_in_docx(docx_bytes: &[u8]) -> Vec<(String, u32)> {
        use quick_xml::{events::Event, reader::NsReader};

        let mut archive = zip::ZipArchive::new(Cursor::new(docx_bytes)).unwrap();
        let mut results = Vec::new();
        for idx in 0..archive.len() {
            let mut entry = archive.by_index(idx).unwrap();
            let name = entry.name().to_owned();
            if !(name.starts_with("word/") && name.to_ascii_lowercase().ends_with(".xml")) {
                continue;
            }
            let mut xml = Vec::new();
            entry.read_to_end(&mut xml).unwrap();
            let mut reader = NsReader::from_reader(xml.as_slice());
            let mut buf = Vec::new();
            loop {
                match reader.read_event_into(&mut buf) {
                    Ok(Event::Start(ref start)) | Ok(Event::Empty(ref start)) => {
                        if start.local_name().as_ref() == b"docPr" {
                            for attr in start.attributes().flatten() {
                                if attr.key.local_name().as_ref() == b"id"
                                    && let Ok(raw) = std::str::from_utf8(attr.value.as_ref())
                                    && let Ok(id) = raw.trim().parse::<u32>()
                                {
                                    results.push((name.clone(), id));
                                }
                            }
                        }
                    }
                    Ok(Event::Eof) => break,
                    Err(err) => panic!("invalid XML in {name}: {err}"),
                    _ => {}
                }
                buf.clear();
            }
        }
        results
    }

    #[tokio::test]
    async fn switching_export_template_does_not_leak_previous_canvas_page_setup_or_columns() {
        use crate::api::{builtin_templates, models::PaperApi, papers, templates};

        let root =
            std::env::temp_dir().join(format!("zhitiku-switch-tpl-export-{}", Uuid::now_v7()));
        let database = crate::api::open_database(&root, "test").await.unwrap();
        builtin_templates::restore_builtin_templates(&database, "test")
            .await
            .unwrap();
        let all_templates = templates::list_verified_templates(&database).await.unwrap();
        let standard_exam = all_templates
            .iter()
            .find(|t| t.name == "标准考试试卷")
            .expect("内置标准考试试卷模板应存在");
        let classroom_quiz = all_templates
            .iter()
            .find(|t| t.name == "课堂小测卷")
            .expect("内置课堂小测卷模板应存在");

        // 1. 画布绑定双栏 B4「标准考试试卷」保存后，导出弹窗改选单栏 A4「课堂小测卷」：必须输出单栏 A4 竖向
        let b4_two_col_layout = json!({
            "schemaVersion": 1,
            "editor": "canvas-editor",
            "editorVersion": "0.9.137-zhitiku.10",
            "sourceSignature": "sig-switch-a",
            "pageSetup": { "widthMm": 364.0, "heightMm": 257.0 },
            "options": {
                "paperDirection": "horizontal",
                "column": { "count": 2, "gap": 24, "separator": true }
            },
            "data": {
                "main": [{ "value": "旧双栏B4画布内容" }]
            }
        });
        let paper_from_b4: PaperApi = serde_json::from_value(json!({
            "id": Uuid::now_v7().to_string(),
            "title": "跨模板切换测试卷A",
            "compositionMode": "manual",
            "status": "saved",
            "items": [{ "id": Uuid::now_v7().to_string(), "position": 0, "snapshot": question() }],
            "exportContentMode": "paper_only",
            "subjectSummaryText": "数学",
            "preferredTemplateId": standard_exam.id,
            "layout": b4_two_col_layout,
            "rowVersion": 0,
            "createdAt": 0,
            "updatedAt": 0
        }))
        .unwrap();
        let saved_from_b4 = papers::save_paper(database.pool(), &paper_from_b4, "test")
            .await
            .unwrap();

        let quiz_out = root.join("switched-to-quiz.docx");
        let quiz_res = export_paper_docx(
            &database,
            ExportPaperDocxRequestApi {
                paper_id: saved_from_b4.id.clone(),
                expected_paper_row_version: saved_from_b4.row_version,
                template_id: classroom_quiz.id.clone(),
                output_path: quiz_out.to_string_lossy().into_owned(),
                title: None,
                content_mode: None,
            },
            "0.1.110-test",
        )
        .await
        .unwrap();
        assert!(quiz_res.exported, "{:?}", quiz_res.diagnostics);
        assert!(
            quiz_res
                .diagnostics
                .iter()
                .all(|d| d.code != "PAPER_EXPORT_PAGE_SETUP_APPLIED"
                    && d.code != "PAPER_EXPORT_COLUMNS_APPLIED"),
            "切换模板导出时不得应用旧画布纸张或分栏覆盖：{:?}",
            quiz_res.diagnostics
        );
        let quiz_bytes = fs::read(&quiz_out).unwrap();
        let mut quiz_zip = zip::ZipArchive::new(Cursor::new(&quiz_bytes)).unwrap();
        let quiz_doc = String::from_utf8(
            read_optional_zip_part(&mut quiz_zip, "word/document.xml")
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(
            quiz_doc.contains(r#"w:w="11906""#) && quiz_doc.contains(r#"w:h="16838""#),
            "课堂小测卷必须保持 A4 竖向尺寸：{quiz_doc}"
        );
        assert!(
            !quiz_doc.contains("landscape"),
            "不得被旧画布 B4 横向污染：{quiz_doc}"
        );
        assert!(
            !quiz_doc.contains(r#"num="2""#),
            "不得被旧画布双栏污染：{quiz_doc}"
        );
        drop(quiz_zip);

        // 2. 反之画布保存单栏 `"column": null`（绑定课堂小测卷）后，改选双栏「标准考试试卷」导出：必须保持双栏 B4 横向
        let single_col_null_layout = json!({
            "schemaVersion": 1,
            "editor": "canvas-editor",
            "editorVersion": "0.9.137-zhitiku.10",
            "sourceSignature": "sig-switch-b",
            "pageSetup": { "widthMm": 210.0, "heightMm": 297.0 },
            "options": {
                "paperDirection": "vertical",
                "column": null
            },
            "data": {
                "main": [{ "value": "旧单栏A4画布内容" }]
            }
        });
        let paper_from_a4: PaperApi = serde_json::from_value(json!({
            "id": Uuid::now_v7().to_string(),
            "title": "跨模板切换测试卷B",
            "compositionMode": "manual",
            "status": "saved",
            "items": [{ "id": Uuid::now_v7().to_string(), "position": 0, "snapshot": question() }],
            "exportContentMode": "paper_only",
            "subjectSummaryText": "数学",
            "preferredTemplateId": classroom_quiz.id,
            "layout": single_col_null_layout,
            "rowVersion": 0,
            "createdAt": 0,
            "updatedAt": 0
        }))
        .unwrap();
        let saved_from_a4 = papers::save_paper(database.pool(), &paper_from_a4, "test")
            .await
            .unwrap();

        let exam_out = root.join("switched-to-standard-exam.docx");
        let exam_res = export_paper_docx(
            &database,
            ExportPaperDocxRequestApi {
                paper_id: saved_from_a4.id.clone(),
                expected_paper_row_version: saved_from_a4.row_version,
                template_id: standard_exam.id.clone(),
                output_path: exam_out.to_string_lossy().into_owned(),
                title: None,
                content_mode: None,
            },
            "0.1.110-test",
        )
        .await
        .unwrap();
        assert!(exam_res.exported, "{:?}", exam_res.diagnostics);
        let exam_bytes = fs::read(&exam_out).unwrap();
        let mut exam_zip = zip::ZipArchive::new(Cursor::new(&exam_bytes)).unwrap();
        let exam_doc = String::from_utf8(
            read_optional_zip_part(&mut exam_zip, "word/document.xml")
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(
            exam_doc.contains(r#"w:num="2""#) && exam_doc.contains(r#"w:sep="1""#),
            "标准考试试卷必须保持原生双栏与中缝线：{exam_doc}"
        );
        assert!(
            exam_doc.contains(r#"w:orient="landscape""#),
            "标准考试试卷必须保持 B4 横向：{exam_doc}"
        );
        drop(exam_zip);

        database.close().await;
        drop(database);
        crate::db::remove_test_root(&root).await;
    }

    #[tokio::test]
    async fn header_logo_drawing_ids_do_not_collide_across_classic_or_canvas_exports_and_even_headers_sync()
     {
        use crate::api::{models::PaperApi, papers};
        use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};

        const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aZisAAAAASUVORK5CYII=";
        let png_bytes = BASE64_STANDARD.decode(PNG_B64).unwrap();
        let png_sha256: [u8; 32] = Sha256::digest(&png_bytes).into();
        let png_data_url = format!("data:image/png;base64,{PNG_B64}");

        let root = std::env::temp_dir().join(format!("zhitiku-hf-drawing-even-{}", Uuid::now_v7()));
        let database = crate::api::open_database(&root, "test").await.unwrap();

        // 注册一张受管图片资源供经典导出题目与画布使用
        let resource_id = Uuid::now_v7().to_string();
        let sha_hex = crate::infra::lower_hex(&png_sha256);
        let rel_path = format!("images/{}/{}.png", &sha_hex[..2], sha_hex);
        let disk_path = database.paths().resources_dir().join(&rel_path);
        fs::create_dir_all(disk_path.parent().unwrap()).unwrap();
        fs::write(&disk_path, &png_bytes).unwrap();
        sqlx::query(
            "INSERT INTO resources (
                id, sha256, resource_kind, mime_type, storage_rel_path, byte_size,
                intrinsic_width_px, intrinsic_height_px, availability_status,
                created_at_ms, last_verified_at_ms
             ) VALUES (?, ?, 'image', 'image/png', ?, ?, 1, 1, 'ready', 0, 0)",
        )
        .bind(&resource_id)
        .bind(png_sha256.to_vec())
        .bind(&rel_path)
        .bind(png_bytes.len() as i64)
        .execute(database.pool())
        .await
        .unwrap();

        // 构造受管模板：
        // - 正文无任何图形，但 <w:sectPr> 含有 default + even 页眉与页脚引用
        // - word/settings.xml 开启 <w:evenAndOddHeaders/>
        // - word/header1.xml 含 <wp:docPr id="1" name="HeaderLogo"/>
        let ct_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/>
  <Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
  <Override PartName="/word/header2.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
  <Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
  <Override PartName="/word/footer2.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
</Types>"#;
        let root_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
        let doc_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p>
    <w:sectPr>
      <w:headerReference w:type="default" r:id="rIdHdrOdd"/>
      <w:headerReference w:type="even" r:id="rIdHdrEven"/>
      <w:footerReference w:type="default" r:id="rIdFtrOdd"/>
      <w:footerReference w:type="even" r:id="rIdFtrEven"/>
      <w:pgSz w:w="11906" w:h="16838"/>
      <w:pgMar w:top="1134" w:right="1134" w:bottom="1134" w:left="1134" w:header="708" w:footer="708" w:gutter="0"/>
    </w:sectPr>
  </w:body>
</w:document>"#;
        let doc_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdSettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>
  <Relationship Id="rIdHdrOdd" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
  <Relationship Id="rIdHdrEven" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header2.xml"/>
  <Relationship Id="rIdFtrOdd" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
  <Relationship Id="rIdFtrEven" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer2.xml"/>
</Relationships>"#;
        let settings_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:evenAndOddHeaders/>
</w:settings>"#;
        let header1_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:p><w:r><w:drawing><wp:inline><wp:extent cx="95250" cy="95250"/><wp:docPr id="1" name="HeaderLogo"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="1" name="HeaderLogo"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rIdLogo"/></pic:blipFill><pic:spPr/></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>
</w:hdr>"#;
        let header1_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdLogo" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/logo.png"/>
</Relationships>"#;
        let header2_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>偶数页原页眉</w:t></w:r></w:p></w:hdr>"#.as_bytes();
        let footer1_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>奇数页原页脚</w:t></w:r></w:p></w:ftr>"#.as_bytes();
        let footer2_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>偶数页原页脚</w:t></w:r><w:fldSimple w:instr="PAGE"/></w:p></w:ftr>"#.as_bytes();

        let mut tpl_cursor = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut tpl_cursor);
            let opts = SimpleFileOptions::default();
            for (name, bytes) in [
                ("[Content_Types].xml", ct_xml.as_slice()),
                ("_rels/.rels", root_rels.as_slice()),
                ("word/document.xml", doc_xml.as_slice()),
                ("word/_rels/document.xml.rels", doc_rels.as_slice()),
                ("word/settings.xml", settings_xml.as_slice()),
                ("word/header1.xml", header1_xml.as_slice()),
                ("word/_rels/header1.xml.rels", header1_rels.as_slice()),
                ("word/header2.xml", header2_xml),
                ("word/footer1.xml", footer1_xml),
                ("word/footer2.xml", footer2_xml),
                ("word/media/logo.png", png_bytes.as_slice()),
            ] {
                writer.start_file(name, opts).unwrap();
                writer.write_all(bytes).unwrap();
            }
            writer.finish().unwrap();
        }
        let tpl_bytes = tpl_cursor.into_inner();
        let tpl_id = Uuid::now_v7().to_string();
        let tpl_file = format!("{tpl_id}.docx");
        fs::create_dir_all(database.paths().templates_dir()).unwrap();
        fs::write(database.paths().templates_dir().join(&tpl_file), &tpl_bytes).unwrap();
        let tpl_sha: [u8; 32] = Sha256::digest(&tpl_bytes).into();
        sqlx::query(
            "INSERT INTO word_templates (
                id, name, name_key, file_rel_path, file_sha256, file_byte_size,
                analysis_status, analysis_schema_version, analysis_json, parser_version,
                row_version, created_at_ms, updated_at_ms
             ) VALUES (?, '页眉Logo双面模板', '页眉logo双面模板', ?, ?, ?, 'ready', 1, '{}', 'test', 1, 0, 0)",
        )
        .bind(&tpl_id)
        .bind(&tpl_file)
        .bind(tpl_sha.to_vec())
        .bind(tpl_bytes.len() as i64)
        .execute(database.pool())
        .await
        .unwrap();

        let mut img_question = question();
        img_question.stem = rich(
            &format!(r#"<p>题干插图：<img data-resource-id="{resource_id}" width="60"></p>"#),
            "题干插图：",
        );

        // 1. 经典导出（无画布）：正文图片不得与 word/header1.xml 的 id="1" 冲突
        let classic_paper: PaperApi = serde_json::from_value(json!({
            "id": Uuid::now_v7().to_string(),
            "title": "经典导出跨部件ID测试卷",
            "compositionMode": "manual",
            "status": "saved",
            "items": [{ "id": Uuid::now_v7().to_string(), "position": 0, "snapshot": img_question }],
            "exportContentMode": "paper_only",
            "subjectSummaryText": "数学",
            "preferredTemplateId": tpl_id,
            "layout": null,
            "rowVersion": 0,
            "createdAt": 0,
            "updatedAt": 0
        }))
        .unwrap();
        let saved_classic = papers::save_paper(database.pool(), &classic_paper, "test")
            .await
            .unwrap();
        let classic_out = root.join("classic-header-logo.docx");
        let classic_res = export_paper_docx(
            &database,
            ExportPaperDocxRequestApi {
                paper_id: saved_classic.id.clone(),
                expected_paper_row_version: saved_classic.row_version,
                template_id: tpl_id.clone(),
                output_path: classic_out.to_string_lossy().into_owned(),
                title: None,
                content_mode: None,
            },
            "0.1.110-test",
        )
        .await
        .unwrap();
        assert!(classic_res.exported, "{:?}", classic_res.diagnostics);
        let classic_bytes = fs::read(&classic_out).unwrap();
        let classic_ids = collect_all_docpr_ids_in_docx(&classic_bytes);
        assert!(classic_ids.contains(&("word/header1.xml".to_owned(), 1)));
        assert!(classic_ids.contains(&("word/document.xml".to_owned(), 2)));
        let unique_classic_ids: BTreeSet<u32> = classic_ids.iter().map(|(_, id)| *id).collect();
        assert_eq!(
            unique_classic_ids.len(),
            classic_ids.len(),
            "经典导出跨部件 wp:docPr/@id 必须全局唯一：{classic_ids:?}"
        );

        // 2. 未覆盖页眉的画布导出：保留模板页眉 id="1"，画布正文图片从 id="2" 起分配，互不冲突
        let canvas_no_hf_layout = json!({
            "schemaVersion": 1,
            "editor": "canvas-editor",
            "editorVersion": "0.9.137-zhitiku.10",
            "sourceSignature": "sig-no-hf",
            "options": {},
            "data": {
                "header": [],
                "footer": [],
                "main": [
                    { "value": "未覆盖页眉的画布正文" },
                    { "type": "image", "value": png_data_url, "width": 48, "height": 24 }
                ]
            }
        });
        let canvas_no_hf_paper: PaperApi = serde_json::from_value(json!({
            "id": Uuid::now_v7().to_string(),
            "title": "画布保留页眉测试卷",
            "compositionMode": "manual",
            "status": "saved",
            "items": [{ "id": Uuid::now_v7().to_string(), "position": 0, "snapshot": question() }],
            "exportContentMode": "paper_only",
            "subjectSummaryText": "数学",
            "preferredTemplateId": tpl_id,
            "layout": canvas_no_hf_layout,
            "rowVersion": 0,
            "createdAt": 0,
            "updatedAt": 0
        }))
        .unwrap();
        let saved_canvas_no_hf = papers::save_paper(database.pool(), &canvas_no_hf_paper, "test")
            .await
            .unwrap();
        let canvas_no_hf_out = root.join("canvas-retained-header.docx");
        let canvas_no_hf_res = export_paper_docx(
            &database,
            ExportPaperDocxRequestApi {
                paper_id: saved_canvas_no_hf.id.clone(),
                expected_paper_row_version: saved_canvas_no_hf.row_version,
                template_id: tpl_id.clone(),
                output_path: canvas_no_hf_out.to_string_lossy().into_owned(),
                title: None,
                content_mode: None,
            },
            "0.1.110-test",
        )
        .await
        .unwrap();
        assert!(
            canvas_no_hf_res.exported,
            "{:?}",
            canvas_no_hf_res.diagnostics
        );
        let canvas_no_hf_bytes = fs::read(&canvas_no_hf_out).unwrap();
        let canvas_no_hf_ids = collect_all_docpr_ids_in_docx(&canvas_no_hf_bytes);
        assert!(canvas_no_hf_ids.contains(&("word/header1.xml".to_owned(), 1)));
        assert!(canvas_no_hf_ids.contains(&("word/document.xml".to_owned(), 2)));
        let unique_canvas_ids: BTreeSet<u32> = canvas_no_hf_ids.iter().map(|(_, id)| *id).collect();
        assert_eq!(
            unique_canvas_ids.len(),
            canvas_no_hf_ids.len(),
            "画布导出跨部件 wp:docPr/@id 必须全局唯一：{canvas_no_hf_ids:?}"
        );

        // 3. 带画布自定义页眉与页脚导出到开启 <w:evenAndOddHeaders/> 的模板：<w:sectPr> 必须同时包含 default 与 even 新引用
        let canvas_with_hf_layout = json!({
            "schemaVersion": 1,
            "editor": "canvas-editor",
            "editorVersion": "0.9.137-zhitiku.10",
            "sourceSignature": "sig-with-hf",
            "options": {
                "header": { "disabled": false },
                "footer": { "disabled": false }
            },
            "data": {
                "header": [{ "value": "双面打印统一新页眉" }],
                "footer": [{ "value": "双面打印统一新页脚" }],
                "main": [{ "value": "奇偶页同步测试正文" }]
            }
        });
        let canvas_with_hf_paper: PaperApi = serde_json::from_value(json!({
            "id": Uuid::now_v7().to_string(),
            "title": "奇偶页同步测试卷",
            "compositionMode": "manual",
            "status": "saved",
            "items": [{ "id": Uuid::now_v7().to_string(), "position": 0, "snapshot": question() }],
            "exportContentMode": "paper_only",
            "subjectSummaryText": "数学",
            "preferredTemplateId": tpl_id,
            "layout": canvas_with_hf_layout,
            "rowVersion": 0,
            "createdAt": 0,
            "updatedAt": 0
        }))
        .unwrap();
        let saved_canvas_hf = papers::save_paper(database.pool(), &canvas_with_hf_paper, "test")
            .await
            .unwrap();
        let canvas_hf_out = root.join("canvas-even-odd-hf.docx");
        let canvas_hf_res = export_paper_docx(
            &database,
            ExportPaperDocxRequestApi {
                paper_id: saved_canvas_hf.id.clone(),
                expected_paper_row_version: saved_canvas_hf.row_version,
                template_id: tpl_id.clone(),
                output_path: canvas_hf_out.to_string_lossy().into_owned(),
                title: None,
                content_mode: None,
            },
            "0.1.110-test",
        )
        .await
        .unwrap();
        assert!(canvas_hf_res.exported, "{:?}", canvas_hf_res.diagnostics);
        let canvas_hf_bytes = fs::read(&canvas_hf_out).unwrap();
        assert!(
            inspect_docx(Cursor::new(&canvas_hf_bytes), &DocxLimits::default())
                .unwrap()
                .is_acceptable()
        );
        let mut hf_zip = zip::ZipArchive::new(Cursor::new(&canvas_hf_bytes)).unwrap();
        let hf_doc_xml = String::from_utf8(
            read_optional_zip_part(&mut hf_zip, "word/document.xml")
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        drop(hf_zip);
        assert!(
            !hf_doc_xml.contains("rIdHdrOdd")
                && !hf_doc_xml.contains("rIdHdrEven")
                && !hf_doc_xml.contains("rIdFtrOdd")
                && !hf_doc_xml.contains("rIdFtrEven"),
            "旧奇偶页引用应已移除：{hf_doc_xml}"
        );
        assert!(
            hf_doc_xml.contains(r#"ztw:type="default" ztr:id="rIdZhitikuHeader1""#)
                && hf_doc_xml.contains(r#"ztw:type="even" ztr:id="rIdZhitikuHeader1""#),
            "<w:sectPr> 必须同时包含指向新页眉的 default 与 even 引用：{hf_doc_xml}"
        );
        assert!(
            hf_doc_xml.contains(r#"ztw:type="default" ztr:id="rIdZhitikuFooter1""#)
                && hf_doc_xml.contains(r#"ztw:type="even" ztr:id="rIdZhitikuFooter1""#),
            "<w:sectPr> 必须同时包含指向新页脚的 default 与 even 引用：{hf_doc_xml}"
        );

        // 仅编辑页眉。保留的偶数页页脚已含 PAGE，奇数页需要同时补 PAGE 和 NUMPAGES。
        let mut split_layout = canvas_with_hf_layout.clone();
        split_layout["options"]["pageNumber"] =
            json!({"format":"第 {pageNo} 页，共 {pageCount} 页"});
        split_layout["data"]["footer"] = json!([]);
        split_layout["data"]["header"] = json!([{"value":"新页眉"},{"type":"image","value":png_data_url,"width":16,"height":16}]);
        let mut split = serde_json::to_value(&canvas_with_hf_paper).unwrap();
        split["id"] = json!(Uuid::now_v7().to_string());
        split["items"][0]["id"] = json!(Uuid::now_v7().to_string());
        split["layout"] = split_layout;
        let split_paper: PaperApi = serde_json::from_value(split).unwrap();
        let saved = papers::save_paper(database.pool(), &split_paper, "test")
            .await
            .unwrap();
        let path = root.join("split-page-fields.docx");
        let result = export_paper_docx(
            &database,
            ExportPaperDocxRequestApi {
                paper_id: saved.id,
                expected_paper_row_version: saved.row_version,
                template_id: tpl_id,
                output_path: path.to_string_lossy().into_owned(),
                title: None,
                content_mode: None,
            },
            "test",
        )
        .await
        .unwrap();
        assert!(result.exported, "{:?}", result.diagnostics);
        let bytes = fs::read(path).unwrap();
        assert!(
            inspect_docx(Cursor::new(&bytes), &DocxLimits::default())
                .unwrap()
                .is_acceptable()
        );
        let ids = collect_all_docpr_ids_in_docx(&bytes);
        assert_eq!(
            ids.iter().map(|(_, id)| *id).collect::<BTreeSet<_>>().len(),
            ids.len()
        );
        let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        let mut xml = |name: &str| {
            String::from_utf8(read_optional_zip_part(&mut archive, name).unwrap().unwrap()).unwrap()
        };
        let doc = xml("word/document.xml");
        assert!(doc.contains(r#"ztw:type="default" ztr:id="rIdZhitikuHeader1""#));
        assert!(doc.contains(r#"ztw:type="even" ztr:id="rIdZhitikuHeader2""#));
        assert!(doc.contains("rIdFtrEven") && doc.contains("rIdFtrOdd"));
        let relationships = xml("word/_rels/document.xml.rels");
        for i in 1..=2 {
            assert!(relationships.contains(&format!("headerZhitiku{i}.xml")));
            let head = xml(&format!("word/headerZhitiku{i}.xml"));
            assert!(head.contains("新页眉"));
            assert_eq!(head.matches(" PAGE ").count(), usize::from(i == 1));
            assert_eq!(head.matches(" NUMPAGES ").count(), 1);
            assert!(xml(&format!("word/_rels/headerZhitiku{i}.xml.rels")).contains("/image"));
        }

        database.close().await;
        drop(database);
        crate::db::remove_test_root(&root).await;
    }
}
