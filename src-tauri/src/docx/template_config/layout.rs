//! 模板预览、布局块提取与正文区域锚点重写编排逻辑。

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
};

use quick_xml::{events::Event, reader::NsReader};

use crate::docx::{
    ByteSpan, Diagnostic, DiagnosticSeverity, DocxError, DocxLimits, DocxResult, PackageKind,
    TemplateAnchor, TemplatePackageAnalysis, analyze_template_package,
    analyze_template_package_with_requirements, parse_document_xml, raw_copy_with_replacements,
    raw_copy_with_replacements_and_removals, read_mathtype_from_docx,
    xml::{
        NamespaceKind, WordDocumentNamespace, classify_namespace, detect_document_word_namespace,
    },
};

use super::{
    ConfiguredTemplatePackage, DOCUMENT_PART, ParagraphStylePrototype, SUPPORTED_ANCHORS,
    TemplateConfigurationParagraph, TemplateConfigurationPreview, TemplateLayoutBlock,
    TemplateLayoutPreview, TemplateRegionConfiguration, TemplateRegionPlacement,
    mathtype_sanitize::{
        collect_all_relationship_ids_in_part, collect_mathtype_object_relationships_in_part,
        package_has_non_body_mathtype_or_embeddings, sanitize_mathtype_package_parts,
    },
    side_seal::{
        extract_side_seal_layout, is_side_seal_paragraph, paragraph_has_floating_object,
        preserve_floating_object_paragraph,
    },
    style_profile::{
        build_style_profile, extract_paragraph_style_properties, read_page_setup,
        read_template_preview_metadata, selected_paragraph_range,
    },
};

#[derive(Clone, Debug)]
struct XmlEdit {
    span: ByteSpan,
    bytes: Vec<u8>,
    label: &'static str,
}

struct PlacementEditContext<'a> {
    namespace: &'a str,
    body_insert_offset: usize,
    document_xml: &'a [u8],
    paragraphs: &'a [crate::docx::Paragraph],
    anchors: &'a [TemplateAnchor],
    removed_anchor_names: &'a BTreeSet<&'static str>,
    limits: &'a DocxLimits,
}

pub fn preview_template_configuration(
    package_bytes: &[u8],
    limits: &DocxLimits,
) -> DocxResult<TemplateConfigurationPreview> {
    let analysis = acceptable_document_analysis(package_bytes, limits)?;
    let document_xml = analysis
        .document_xml
        .as_deref()
        .ok_or_else(missing_document_error)?;
    let parsed = parse_document_xml(document_xml, limits)?;
    let anchor_spans = analysis
        .anchors
        .iter()
        .map(|anchor| anchor.container_span)
        .collect::<Vec<_>>();
    let mut paragraphs = Vec::new();
    for paragraph in parsed.paragraphs {
        if anchor_spans
            .iter()
            .any(|span| span.contains(paragraph.source_span))
        {
            continue;
        }
        let source = &document_xml[paragraph.source_span.as_range()];
        // 仅承载浮动对象（如装订密封线 `<wp:anchor>`/`<w:pict>`）且无正文文字的锚点段不暴露给用户误选。
        if paragraph.logical_text.trim().is_empty()
            && paragraph_has_floating_object(source, limits)?
        {
            continue;
        }
        paragraphs.push(TemplateConfigurationParagraph {
            index: paragraph.index,
            text: paragraph.logical_text,
        });
    }
    Ok(TemplateConfigurationPreview {
        paragraphs,
        has_questions_anchor: analysis.anchors_named("ZT_QUESTIONS").next().is_some(),
        has_title_anchor: analysis.anchors_named("ZT_TITLE").next().is_some(),
    })
}

pub fn preview_template_layout(
    package_bytes: &[u8],
    limits: &DocxLimits,
) -> DocxResult<TemplateLayoutPreview> {
    let analysis = acceptable_document_analysis(package_bytes, limits)?;
    let document_xml = analysis
        .document_xml
        .as_deref()
        .ok_or_else(missing_document_error)?;
    let parsed = parse_document_xml(document_xml, limits)?;
    let (page, references) = read_page_setup(document_xml, limits)?;
    let mut positioned_blocks = Vec::new();

    for paragraph in parsed.paragraphs {
        if analysis
            .anchors
            .iter()
            .any(|anchor| anchor.container_span.contains(paragraph.source_span))
        {
            continue;
        }
        let source = &document_xml[paragraph.source_span.as_range()];
        let (paragraph_properties, run_properties) =
            extract_paragraph_style_properties(source, limits)?;
        let is_side_seal = is_side_seal_paragraph(source);
        let side_seal = if is_side_seal {
            extract_side_seal_layout(source, paragraph.index, &page, limits)?
        } else {
            None
        };
        positioned_blocks.push((
            paragraph.source_span.start,
            TemplateLayoutBlock {
                kind: if is_side_seal {
                    "sideSeal".to_owned()
                } else {
                    "static".to_owned()
                },
                text: if is_side_seal {
                    "班级 姓名 考号 密封线内不准答题".to_owned()
                } else {
                    paragraph.logical_text
                },
                style: Some(ParagraphStylePrototype {
                    source_paragraph_index: paragraph.index,
                    paragraph_properties,
                    run_properties,
                }),
                side_seal,
            },
        ));
    }

    for anchor in &analysis.anchors {
        let kind = match anchor.name.as_str() {
            "ZT_TITLE" => "title",
            // The current Word exporter writes every selected section into
            // ZT_QUESTIONS and clears the two legacy optional anchors.
            "ZT_QUESTIONS" => "questions",
            "ZT_ANSWERS" | "ZT_EXPLANATIONS" => continue,
            _ => continue,
        };
        positioned_blocks.push((
            anchor.container_span.start,
            TemplateLayoutBlock {
                kind: kind.to_owned(),
                text: String::new(),
                style: None,
                side_seal: None,
            },
        ));
    }

    positioned_blocks.sort_by_key(|(position, _)| *position);
    let (font_theme, page_number_format) =
        read_template_preview_metadata(package_bytes, references, limits)?;
    Ok(TemplateLayoutPreview {
        page,
        blocks: positioned_blocks
            .into_iter()
            .map(|(_, block)| block)
            .collect(),
        font_theme,
        page_number_format,
    })
}

pub fn configure_template_package(
    package_bytes: &[u8],
    configuration: &TemplateRegionConfiguration,
    limits: &DocxLimits,
) -> DocxResult<ConfiguredTemplatePackage> {
    let analysis = acceptable_document_analysis(package_bytes, limits)?;
    reject_unsupported_anchors(&analysis.anchors)?;
    let document_xml = analysis
        .document_xml
        .as_deref()
        .ok_or_else(missing_document_error)?;
    let source_mathtype_references =
        collect_mathtype_object_relationships_in_part(document_xml, DOCUMENT_PART, limits)?;
    let has_any_mathtype_or_embedding = !source_mathtype_references.ole_ids.is_empty()
        || package_has_non_body_mathtype_or_embeddings(package_bytes, limits)?;
    if has_any_mathtype_or_embedding {
        if !limits.allow_mathtype_ole {
            return Err(DocxError::rejected(vec![Diagnostic::error(
                "TEMPLATE_MATHTYPE_POLICY_REQUIRED",
                Some(DOCUMENT_PART),
                "模板包含 MathType 公式，但当前配置任务没有启用 MathType 安全检查。",
            )]));
        }
        // read_mathtype_from_docx 已核验正文与页眉/页脚/批注等全部部件的 OLE 对象及关系表完整性与安全性。
        let _formulas = read_mathtype_from_docx(Cursor::new(package_bytes), limits)?;
    }
    let parsed = parse_document_xml(document_xml, limits)?;
    let namespace = document_word_namespace(document_xml, limits)?;
    let body_insert_offset = document_body_insert_offset(document_xml, limits)?;
    let style_profile =
        build_style_profile(document_xml, &parsed.paragraphs, configuration, limits)?;
    let mut removed_anchor_names = BTreeSet::from(["ZT_QUESTIONS"]);
    if configuration.title.is_some() {
        removed_anchor_names.insert("ZT_TITLE");
    }
    let placement_context = PlacementEditContext {
        namespace,
        body_insert_offset,
        document_xml,
        paragraphs: &parsed.paragraphs,
        anchors: &analysis.anchors,
        removed_anchor_names: &removed_anchor_names,
        limits,
    };

    validate_region_semantic_overlap(configuration)?;

    let mut placement_edits = Vec::with_capacity(2);
    placement_edits.push(placement_edit(
        &configuration.questions,
        "ZT_QUESTIONS",
        &placement_context,
    )?);
    if let Some(title) = &configuration.title {
        placement_edits.push(placement_edit(title, "ZT_TITLE", &placement_context)?);
    }

    let mut edits = Vec::new();
    for anchor_name in &removed_anchor_names {
        for anchor in analysis.anchors_named(anchor_name) {
            // 若旧锚点物理区间已完整落入本次新建替换区间（如跨越隐藏旧锚点的 ReplaceRange），
            // 则由替换编辑一并覆盖清除，避免重复生成删除编辑触发区间重叠报错。
            let covered_by_placement = placement_edits.iter().any(|edit| {
                !edit.span.is_empty()
                    && edit.span.start <= anchor.container_span.start
                    && anchor.container_span.end <= edit.span.end
            });
            if covered_by_placement {
                continue;
            }
            let partially_intersects = placement_edits.iter().any(|edit| {
                if edit.span.is_empty() {
                    anchor.container_span.start < edit.span.start
                        && edit.span.start < anchor.container_span.end
                } else {
                    edit.span.start < anchor.container_span.end
                        && anchor.container_span.start < edit.span.end
                }
            });
            if partially_intersects {
                return Err(DocxError::rejected(vec![Diagnostic::error(
                    "TEMPLATE_CONFIGURATION_RANGE_CONTAINS_ANCHOR",
                    Some(DOCUMENT_PART),
                    "所选区域范围与现有模板区域边界部分重叠，请调整段落选择后重试。",
                )]));
            }
            edits.push(XmlEdit {
                span: anchor.container_span,
                bytes: Vec::new(),
                label: if *anchor_name == "ZT_QUESTIONS" {
                    "remove existing questions region"
                } else {
                    "remove existing title region"
                },
            });
        }
    }
    edits.extend(placement_edits);
    validate_edits(&mut edits, document_xml.len())?;

    let mut configured_xml = document_xml.to_vec();
    for edit in edits.into_iter().rev() {
        configured_xml.splice(edit.span.as_range(), edit.bytes);
    }
    parse_document_xml(&configured_xml, limits)?;

    let remaining_mathtype_references =
        collect_mathtype_object_relationships_in_part(&configured_xml, DOCUMENT_PART, limits)?;
    if !remaining_mathtype_references.ole_ids.is_empty() {
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "TEMPLATE_CONFIGURATION_MATHTYPE_REMAINS",
            Some(DOCUMENT_PART),
            format!(
                "选择的试题区域不完整：区域外仍有 {} 个 MathType 公式。请扩大试题删除范围后重试。",
                remaining_mathtype_references.ole_ids.len()
            ),
        )]));
    }

    let mut replacements = BTreeMap::from([(DOCUMENT_PART.to_owned(), configured_xml.clone())]);
    let mut removals = BTreeSet::new();
    if has_any_mathtype_or_embedding {
        let retained_body_rids =
            collect_all_relationship_ids_in_part(&configured_xml, DOCUMENT_PART, limits)?;
        let mut drop_body_references = source_mathtype_references.clone();
        for rid in retained_body_rids {
            drop_body_references.resource_ids.remove(&rid);
        }
        let sanitized =
            sanitize_mathtype_package_parts(package_bytes, &drop_body_references, limits)?;
        replacements.extend(sanitized.0);
        removals.extend(sanitized.1);
    }
    let exported = if removals.is_empty() {
        raw_copy_with_replacements(
            Cursor::new(package_bytes),
            Cursor::new(Vec::new()),
            &replacements,
            limits,
        )?
    } else {
        raw_copy_with_replacements_and_removals(
            Cursor::new(package_bytes),
            Cursor::new(Vec::new()),
            &replacements,
            &removals,
            limits,
        )?
    };
    let bytes = exported.output.into_inner();
    let mut strict_limits = limits.clone();
    strict_limits.allow_mathtype_ole = false;
    let configured_analysis = analyze_template_package_with_requirements(
        Cursor::new(&bytes),
        &["ZT_QUESTIONS"],
        &strict_limits,
    )?;
    if !configured_analysis.is_acceptable()
        || configured_analysis.package_kind != PackageKind::Document
    {
        return Err(DocxError::rejected(configured_analysis.diagnostics));
    }
    reject_unsupported_anchors(&configured_analysis.anchors)?;
    Ok(ConfiguredTemplatePackage {
        bytes,
        analysis: configured_analysis,
        style_profile,
    })
}

/// 一次性完成全包 MathType OLE 安全校验（仅执行一次 MTEF 解析）并在正文干净时剥离非正文 OLE；
/// 返回 `(处理后的字节, 正文可见 MathType 数量, 是否仍存在正文 MathType OLE)`。
fn acceptable_document_analysis(
    package_bytes: &[u8],
    limits: &DocxLimits,
) -> DocxResult<TemplatePackageAnalysis> {
    let analysis = analyze_template_package(Cursor::new(package_bytes), limits)?;
    if !analysis.is_acceptable() {
        return Err(DocxError::rejected(analysis.diagnostics));
    }
    if analysis.package_kind != PackageKind::Document {
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "TEMPLATE_CONFIGURATION_PACKAGE_UNSUPPORTED",
            None::<String>,
            "only .docx document templates can be configured",
        )]));
    }
    Ok(analysis)
}

fn placement_edit(
    placement: &TemplateRegionPlacement,
    anchor_name: &'static str,
    context: &PlacementEditContext<'_>,
) -> DocxResult<XmlEdit> {
    let marker = marker_paragraph(context.namespace, anchor_name).into_bytes();
    match placement {
        TemplateRegionPlacement::DocumentEnd => Ok(XmlEdit {
            span: ByteSpan::new(context.body_insert_offset, context.body_insert_offset),
            bytes: marker,
            label: anchor_name,
        }),
        TemplateRegionPlacement::ReplaceRange {
            start_paragraph,
            end_paragraph,
        } => {
            if anchor_name != "ZT_QUESTIONS" {
                return Err(DocxError::rejected(vec![Diagnostic::error(
                    "TEMPLATE_CONFIGURATION_RANGE_KIND_UNSUPPORTED",
                    Some(DOCUMENT_PART),
                    "only the questions region can replace a paragraph range",
                )]));
            }
            let (start, end) =
                selected_paragraph_range(*start_paragraph, *end_paragraph, context.paragraphs)?;
            let range_span = ByteSpan::new(start.source_span.start, end.source_span.end);
            for anchor in context.anchors {
                let overlaps = anchor.container_span.start < range_span.end
                    && range_span.start < anchor.container_span.end;
                if !overlaps {
                    continue;
                }
                if !context.removed_anchor_names.contains(anchor.name.as_str()) {
                    let message = if anchor.name == "ZT_TITLE" {
                        "所选试题替换范围包含了现有的试卷标题区域，请调整起止段落或同时重新指定标题位置。"
                    } else {
                        "所选试题替换范围包含了现有的保留模板区域，请调整起止段落后重试。"
                    };
                    return Err(DocxError::rejected(vec![Diagnostic::error(
                        "TEMPLATE_CONFIGURATION_RANGE_CONTAINS_ANCHOR",
                        Some(DOCUMENT_PART),
                        message,
                    )]));
                }
                if !(range_span.start <= anchor.container_span.start
                    && anchor.container_span.end <= range_span.end)
                {
                    return Err(DocxError::rejected(vec![Diagnostic::error(
                        "TEMPLATE_CONFIGURATION_RANGE_CONTAINS_ANCHOR",
                        Some(DOCUMENT_PART),
                        "所选试题替换范围与现有模板区域边界部分重叠，请调整起止段落后重试。",
                    )]));
                }
            }
            let mut bytes = Vec::new();
            for paragraph in context.paragraphs.iter().filter(|paragraph| {
                paragraph.source_span.start >= start.source_span.start
                    && paragraph.source_span.end <= end.source_span.end
            }) {
                let source = &context.document_xml[paragraph.source_span.as_range()];
                if paragraph_has_floating_object(source, context.limits)?
                    && let Some(preserved) = preserve_floating_object_paragraph(
                        source,
                        context.namespace,
                        context.limits,
                    )?
                {
                    bytes.extend_from_slice(&preserved);
                }
            }
            bytes.extend_from_slice(content_control(context.namespace, anchor_name).as_bytes());
            Ok(XmlEdit {
                span: ByteSpan::new(start.source_span.start, end.source_span.end),
                bytes,
                label: anchor_name,
            })
        }
        TemplateRegionPlacement::ReplaceParagraph(index)
        | TemplateRegionPlacement::AfterParagraph(index) => {
            let paragraph = context
                .paragraphs
                .iter()
                .find(|paragraph| paragraph.index == *index)
                .ok_or_else(|| {
                    DocxError::rejected(vec![Diagnostic::error(
                        "TEMPLATE_CONFIGURATION_PARAGRAPH_NOT_FOUND",
                        Some(DOCUMENT_PART),
                        format!("paragraph {index} no longer exists in the managed template"),
                    )])
                })?;
            if context
                .anchors
                .iter()
                .any(|anchor| anchor.container_span.contains(paragraph.source_span))
            {
                return Err(DocxError::rejected(vec![Diagnostic::error(
                    "TEMPLATE_CONFIGURATION_PARAGRAPH_IS_ANCHOR",
                    Some(DOCUMENT_PART),
                    format!("paragraph {index} is already inside a template replacement region"),
                )]));
            }
            let span = match placement {
                TemplateRegionPlacement::ReplaceParagraph(_) => paragraph.source_span,
                TemplateRegionPlacement::AfterParagraph(_) => {
                    ByteSpan::new(paragraph.source_span.end, paragraph.source_span.end)
                }
                TemplateRegionPlacement::ReplaceRange { .. } => unreachable!(),
                TemplateRegionPlacement::DocumentEnd => unreachable!(),
            };
            let bytes = if matches!(placement, TemplateRegionPlacement::ReplaceParagraph(_)) {
                let source = &context.document_xml[paragraph.source_span.as_range()];
                if paragraph_has_floating_object(source, context.limits)?
                    && let Some(mut preserved) = preserve_floating_object_paragraph(
                        source,
                        context.namespace,
                        context.limits,
                    )?
                {
                    preserved.extend_from_slice(&marker);
                    preserved
                } else {
                    marker
                }
            } else {
                marker
            };
            Ok(XmlEdit {
                span,
                bytes,
                label: anchor_name,
            })
        }
    }
}

fn marker_paragraph(namespace: &str, anchor_name: &str) -> String {
    format!(r#"<w:p xmlns:w="{namespace}"><w:r><w:t>{{{{{anchor_name}}}}}</w:t></w:r></w:p>"#)
}

fn content_control(namespace: &str, anchor_name: &str) -> String {
    format!(
        r#"<w:sdt xmlns:w="{namespace}"><w:sdtPr><w:tag w:val="{anchor_name}"/></w:sdtPr><w:sdtContent><w:p/></w:sdtContent></w:sdt>"#
    )
}

/// 提取区域放置策略关联的目标段落闭区间 `(start_index, end_index)`。
fn placement_paragraph_range(placement: &TemplateRegionPlacement) -> Option<(usize, usize)> {
    match *placement {
        TemplateRegionPlacement::ReplaceParagraph(index)
        | TemplateRegionPlacement::AfterParagraph(index) => Some((index, index)),
        TemplateRegionPlacement::ReplaceRange {
            start_paragraph,
            end_paragraph,
        } => Some((
            start_paragraph.min(end_paragraph),
            start_paragraph.max(end_paragraph),
        )),
        TemplateRegionPlacement::DocumentEnd => None,
    }
}

/// 校验试卷标题与试题内容区域的目标段落范围是否存在语义重叠（含单段替换与同段后置组合）。
fn validate_region_semantic_overlap(configuration: &TemplateRegionConfiguration) -> DocxResult<()> {
    let Some(title_placement) = &configuration.title else {
        return Ok(());
    };
    if let (Some((q_start, q_end)), Some((t_start, t_end))) = (
        placement_paragraph_range(&configuration.questions),
        placement_paragraph_range(title_placement),
    ) && q_start <= t_end
        && t_start <= q_end
    {
        return Err(DocxError::rejected(vec![Diagnostic::new(
            DiagnosticSeverity::Error,
            "TEMPLATE_CONFIGURATION_REGIONS_OVERLAP",
            Some(DOCUMENT_PART),
            "试卷标题与试题内容区域位置冲突，不能绑定在同一段落或已删除的样题范围内。",
            Some("请为试卷标题和题目内容选择不同位置。"),
        )]));
    }
    Ok(())
}

fn validate_edits(edits: &mut [XmlEdit], document_len: usize) -> DocxResult<()> {
    for edit in edits.iter() {
        if edit.span.start > edit.span.end || edit.span.end > document_len {
            return Err(DocxError::rejected(vec![Diagnostic::error(
                "TEMPLATE_CONFIGURATION_SPAN_INVALID",
                Some(DOCUMENT_PART),
                format!("{} produced an invalid XML range", edit.label),
            )]));
        }
    }
    edits.sort_by_key(|edit| (edit.span.start, edit.span.end));
    for pair in edits.windows(2) {
        let left = &pair[0];
        let right = &pair[1];
        let same_insertion =
            left.span.is_empty() && right.span.is_empty() && left.span.start == right.span.start;
        if left.span.end > right.span.start || same_insertion {
            return Err(DocxError::rejected(vec![Diagnostic::new(
                DiagnosticSeverity::Error,
                "TEMPLATE_CONFIGURATION_REGIONS_OVERLAP",
                Some(DOCUMENT_PART),
                format!(
                    "configured regions '{}' and '{}' overlap",
                    left.label, right.label
                ),
                Some("请为试卷标题和题目内容选择不同位置。"),
            )]));
        }
    }
    Ok(())
}

fn reject_unsupported_anchors(anchors: &[TemplateAnchor]) -> DocxResult<()> {
    let unknown = anchors
        .iter()
        .map(|anchor| anchor.name.as_str())
        .filter(|name| name.starts_with("ZT_") && !SUPPORTED_ANCHORS.contains(name))
        .collect::<BTreeSet<_>>();
    if unknown.is_empty() {
        return Ok(());
    }
    Err(DocxError::rejected(vec![Diagnostic::new(
        DiagnosticSeverity::Error,
        "TEMPLATE_CONFIGURATION_UNKNOWN_ANCHOR",
        Some(DOCUMENT_PART),
        format!(
            "template contains unsupported anchor(s): {}",
            unknown.into_iter().collect::<Vec<_>>().join(", ")
        ),
        Some("请删除不受支持的 ZT_* 标记后重新导入模板。"),
    )]))
}

fn document_word_namespace(document_xml: &[u8], limits: &DocxLimits) -> DocxResult<&'static str> {
    match detect_document_word_namespace(document_xml, DOCUMENT_PART, limits)? {
        WordDocumentNamespace::Supported(uri) => Ok(uri),
        WordDocumentNamespace::Unsupported => Err(DocxError::rejected(vec![Diagnostic::error(
            "TEMPLATE_CONFIGURATION_WORD_NAMESPACE_UNSUPPORTED",
            Some(DOCUMENT_PART),
            "document root does not use a supported WordprocessingML namespace",
        )])),
        WordDocumentNamespace::MissingRoot => Err(missing_document_error()),
    }
}

fn document_body_insert_offset(document_xml: &[u8], limits: &DocxLimits) -> DocxResult<usize> {
    let mut reader = NsReader::from_reader(document_xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut body_depth = None;
    loop {
        let event_start = reader.buffer_position() as usize;
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(DOCUMENT_PART, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML depth in {DOCUMENT_PART}"),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                if classify_namespace(namespace) == NamespaceKind::Word {
                    if start.local_name().as_ref() == b"body" {
                        body_depth = Some(depth);
                    } else if start.local_name().as_ref() == b"sectPr"
                        && body_depth.is_some_and(|body| depth == body + 1)
                    {
                        return Ok(event_start);
                    }
                }
            }
            Event::Empty(ref start) => {
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                if classify_namespace(namespace) == NamespaceKind::Word
                    && start.local_name().as_ref() == b"sectPr"
                    && body_depth.is_some_and(|body| depth == body)
                {
                    return Ok(event_start);
                }
            }
            Event::End(ref end) => {
                if body_depth == Some(depth) && end.local_name().as_ref() == b"body" {
                    return Ok(event_start);
                }
                depth = depth.saturating_sub(1);
            }
            Event::DocType(_) => {
                return Err(DocxError::xml(
                    DOCUMENT_PART,
                    event_start as u64,
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Err(DocxError::rejected(vec![Diagnostic::error(
        "TEMPLATE_CONFIGURATION_BODY_MISSING",
        Some(DOCUMENT_PART),
        "word/document.xml has no configurable document body",
    )]))
}

fn missing_document_error() -> DocxError {
    DocxError::rejected(vec![Diagnostic::error(
        "TEMPLATE_CONFIGURATION_DOCUMENT_MISSING",
        Some(DOCUMENT_PART),
        "template package has no readable word/document.xml",
    )])
}
