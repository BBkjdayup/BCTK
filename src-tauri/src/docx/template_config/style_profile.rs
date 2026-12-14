//! 模板段落样式原型采样、字体主题、页码域与页面设置解析。

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Cursor, Read},
};

use quick_xml::{events::Event, name::ResolveResult, reader::NsReader};
use zip::ZipArchive;

use crate::{
    docx::{
        Diagnostic, DocxError, DocxLimits, DocxResult,
        numbering::on_off,
        package_has_even_and_odd_headers,
        xml::{
            NamespaceKind, OFFICE_RELATIONSHIPS_STRICT, OFFICE_RELATIONSHIPS_TRANSITIONAL,
            attribute_value, classify_namespace, decode_reference,
        },
    },
    zip_guard::open_zip_archive_known_zero,
};

use super::{
    DOCUMENT_PART, DOCUMENT_RELS_PART, ParagraphStylePrototype, TemplateFontTheme,
    TemplatePageSetup, TemplateRegionConfiguration, TemplateRegionPlacement, TemplateSourceRange,
    TemplateStyleProfile, side_seal::is_floating_object_name,
};

pub(super) fn build_style_profile(
    document_xml: &[u8],
    paragraphs: &[crate::docx::Paragraph],
    configuration: &TemplateRegionConfiguration,
    limits: &DocxLimits,
) -> DocxResult<Option<TemplateStyleProfile>> {
    let source_range = match configuration.questions {
        TemplateRegionPlacement::ReplaceRange {
            start_paragraph,
            end_paragraph,
        } => {
            selected_paragraph_range(start_paragraph, end_paragraph, paragraphs)?;
            Some(TemplateSourceRange {
                start_paragraph_index: start_paragraph,
                end_paragraph_index: end_paragraph,
            })
        }
        _ => None,
    };
    let default_question = source_range
        .as_ref()
        .map(|range| range.start_paragraph_index);
    let title_sample = configuration
        .title
        .as_ref()
        .and_then(|placement| match placement {
            TemplateRegionPlacement::ReplaceParagraph(index)
            | TemplateRegionPlacement::AfterParagraph(index) => Some(*index),
            TemplateRegionPlacement::ReplaceRange { .. } | TemplateRegionPlacement::DocumentEnd => {
                None
            }
        });
    let samples = [
        ("title", title_sample, false),
        ("sectionHeading", configuration.styles.section_heading, true),
        (
            "question",
            configuration.styles.question.or(default_question),
            true,
        ),
        ("option", configuration.styles.option, true),
        ("answer", configuration.styles.answer, true),
        ("explanation", configuration.styles.explanation, true),
    ];
    let mut roles = BTreeMap::new();
    for (role, paragraph_index, must_be_in_questions_range) in samples {
        let Some(paragraph_index) = paragraph_index else {
            continue;
        };
        if must_be_in_questions_range
            && source_range.as_ref().is_some_and(|range| {
                paragraph_index < range.start_paragraph_index
                    || paragraph_index > range.end_paragraph_index
            })
        {
            return Err(DocxError::rejected(vec![Diagnostic::error(
                "TEMPLATE_STYLE_SAMPLE_OUTSIDE_QUESTIONS_RANGE",
                Some(DOCUMENT_PART),
                format!(
                    "style sample '{role}' uses paragraph {paragraph_index}, which is outside the selected questions range"
                ),
            )]));
        }
        let paragraph = paragraphs
            .iter()
            .find(|paragraph| paragraph.index == paragraph_index)
            .ok_or_else(|| {
                DocxError::rejected(vec![Diagnostic::error(
                    "TEMPLATE_STYLE_SAMPLE_NOT_FOUND",
                    Some(DOCUMENT_PART),
                    format!("style sample '{role}' refers to missing paragraph {paragraph_index}"),
                )])
            })?;
        let source = &document_xml[paragraph.source_span.as_range()];
        let (paragraph_properties, run_properties) =
            extract_paragraph_style_properties(source, limits)?;
        roles.insert(
            role.to_owned(),
            ParagraphStylePrototype {
                source_paragraph_index: paragraph_index,
                paragraph_properties,
                run_properties,
            },
        );
    }
    if roles.is_empty() {
        Ok(None)
    } else {
        Ok(Some(TemplateStyleProfile {
            schema_version: 1,
            source_range,
            roles,
        }))
    }
}

pub(super) fn selected_paragraph_range(
    start_paragraph: usize,
    end_paragraph: usize,
    paragraphs: &[crate::docx::Paragraph],
) -> DocxResult<(&crate::docx::Paragraph, &crate::docx::Paragraph)> {
    if start_paragraph > end_paragraph {
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "TEMPLATE_CONFIGURATION_RANGE_REVERSED",
            Some(DOCUMENT_PART),
            "the questions range start must not come after its end",
        )]));
    }
    let start = paragraphs
        .iter()
        .find(|paragraph| paragraph.index == start_paragraph)
        .ok_or_else(|| {
            DocxError::rejected(vec![Diagnostic::error(
                "TEMPLATE_CONFIGURATION_RANGE_START_NOT_FOUND",
                Some(DOCUMENT_PART),
                format!("questions range start paragraph {start_paragraph} does not exist"),
            )])
        })?;
    let end = paragraphs
        .iter()
        .find(|paragraph| paragraph.index == end_paragraph)
        .ok_or_else(|| {
            DocxError::rejected(vec![Diagnostic::error(
                "TEMPLATE_CONFIGURATION_RANGE_END_NOT_FOUND",
                Some(DOCUMENT_PART),
                format!("questions range end paragraph {end_paragraph} does not exist"),
            )])
        })?;
    Ok((start, end))
}

/// 判断局部段落切片内的元素是否属于 WordprocessingML 命名空间或与根 `<p>` 一致的 Word 前缀，
/// 防止将 OMML `<m:r>`/`<m:rPr>` 或 DrawingML `<a:rPr>` 等异构前缀元素误认为正文样式。
fn is_word_style_element(
    reader: &NsReader<&[u8]>,
    name: quick_xml::name::QName<'_>,
    paragraph_prefix: Option<&[u8]>,
) -> bool {
    let (namespace, _) = reader.resolver().resolve_element(name);
    if matches!(namespace, ResolveResult::Bound(_)) {
        return classify_namespace(namespace) == NamespaceKind::Word;
    }
    let raw_name = name.as_ref();
    let prefix = raw_name
        .iter()
        .position(|&byte| byte == b':')
        .map(|index| &raw_name[..index]);
    if let Some(prefix_bytes) = prefix
        && matches!(
            prefix_bytes,
            b"m" | b"a" | b"wp" | b"wps" | b"wpg" | b"pic" | b"mc" | b"v" | b"o" | b"c"
        )
    {
        return false;
    }
    prefix == paragraph_prefix
}

/// 判断是否为在提取段落样式原型时应整体跳过的非正文子树（数学公式、文本框、图形、修订删除与降级分支）。
fn is_skipped_style_subtree(local_name: &[u8]) -> bool {
    matches!(
        local_name,
        b"oMath"
            | b"oMathPara"
            | b"txbxContent"
            | b"Fallback"
            | b"drawing"
            | b"pict"
            | b"object"
            | b"del"
            | b"moveFrom"
            | b"rPrChange"
            | b"pPrChange"
    )
}

pub(super) fn extract_paragraph_style_properties(
    paragraph_xml: &[u8],
    limits: &DocxLimits,
) -> DocxResult<(Vec<u8>, Vec<u8>)> {
    // The paragraph slice inherits its namespace declarations from the full
    // document root, so a standalone namespace resolver cannot classify its
    // `w:` prefix. The complete document has already passed the namespace-aware
    // parser; we therefore match the root `<p>` prefix (plus any locally bound
    // WordprocessingML namespace) and skip non-body subtrees such as OMML and
    // text boxes.
    #[derive(Clone, Copy)]
    struct Capture {
        start: usize,
        depth: usize,
    }

    let mut reader = NsReader::from_reader(paragraph_xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut skipped_depth = 0usize;
    let mut paragraph_prefix: Option<Vec<u8>> = None;
    let mut paragraph_properties = None;
    let mut run_properties = None;
    let mut paragraph_capture: Option<Capture> = None;
    let mut run_capture: Option<Capture> = None;
    let mut paragraph_properties_depth = None;
    let mut active_run_depth = None;
    let mut active_run_properties = None;
    let mut active_run_has_floating_object = false;
    loop {
        let event_start = reader.buffer_position() as usize;
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(DOCUMENT_PART, reader.error_position(), error))?;
        let event_end = reader.buffer_position() as usize;
        match event {
            Event::Start(ref start) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: "XML depth in template style sample".to_owned(),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                if skipped_depth > 0 {
                    skipped_depth += 1;
                    buffer.clear();
                    continue;
                }
                let local_name = start.local_name();
                let local = local_name.as_ref();
                if depth == 1 && local == b"p" {
                    let raw_name = start.name();
                    let raw_bytes = raw_name.as_ref();
                    paragraph_prefix = raw_bytes
                        .iter()
                        .position(|&byte| byte == b':')
                        .map(|index| raw_bytes[..index].to_vec());
                }
                if is_floating_object_name(local) && active_run_depth.is_some() {
                    active_run_has_floating_object = true;
                }
                if is_skipped_style_subtree(local) {
                    skipped_depth = 1;
                    buffer.clear();
                    continue;
                }
                if is_word_style_element(&reader, start.name(), paragraph_prefix.as_deref()) {
                    match local {
                        b"pPr"
                            if depth == 2
                                && paragraph_properties.is_none()
                                && paragraph_capture.is_none() =>
                        {
                            paragraph_capture = Some(Capture {
                                start: event_start,
                                depth,
                            });
                            paragraph_properties_depth = Some(depth);
                        }
                        b"r" if active_run_depth.is_none()
                            && paragraph_properties_depth.is_none() =>
                        {
                            active_run_depth = Some(depth);
                            active_run_properties = None;
                            active_run_has_floating_object = false;
                        }
                        b"rPr"
                            if run_properties.is_none()
                                && run_capture.is_none()
                                && paragraph_properties_depth.is_none()
                                && active_run_depth
                                    .is_some_and(|run_depth| depth == run_depth + 1) =>
                        {
                            run_capture = Some(Capture {
                                start: event_start,
                                depth,
                            });
                        }
                        _ => {}
                    }
                }
            }
            Event::Empty(ref start) => {
                if skipped_depth > 0 {
                    buffer.clear();
                    continue;
                }
                let local_name = start.local_name();
                let local = local_name.as_ref();
                if is_floating_object_name(local) && active_run_depth.is_some() {
                    active_run_has_floating_object = true;
                }
                if is_word_style_element(&reader, start.name(), paragraph_prefix.as_deref()) {
                    match local {
                        b"pPr" if depth == 1 && paragraph_properties.is_none() => {
                            paragraph_properties =
                                Some(paragraph_xml[event_start..event_end].to_vec());
                        }
                        b"rPr"
                            if run_properties.is_none()
                                && paragraph_properties_depth.is_none()
                                && active_run_depth == Some(depth) =>
                        {
                            active_run_properties =
                                Some(paragraph_xml[event_start..event_end].to_vec());
                        }
                        _ => {}
                    }
                }
            }
            Event::End(ref end) => {
                if skipped_depth > 0 {
                    skipped_depth -= 1;
                    depth = depth.saturating_sub(1);
                    buffer.clear();
                    continue;
                }
                match end.local_name().as_ref() {
                    b"pPr" if paragraph_capture.is_some_and(|capture| capture.depth == depth) => {
                        let capture = paragraph_capture
                            .take()
                            .expect("paragraph style capture must exist");
                        paragraph_properties =
                            Some(paragraph_xml[capture.start..event_end].to_vec());
                        paragraph_properties_depth = None;
                    }
                    b"rPr" if run_capture.is_some_and(|capture| capture.depth == depth) => {
                        let capture = run_capture.take().expect("run style capture must exist");
                        active_run_properties =
                            Some(paragraph_xml[capture.start..event_end].to_vec());
                    }
                    b"r" if active_run_depth == Some(depth) => {
                        if run_properties.is_none() && !active_run_has_floating_object {
                            run_properties = active_run_properties.take();
                        }
                        active_run_depth = None;
                        active_run_properties = None;
                        active_run_has_floating_object = false;
                    }
                    _ => {}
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
    Ok((
        paragraph_properties.unwrap_or_default(),
        run_properties.unwrap_or_default(),
    ))
}

#[derive(Default)]
pub(super) struct HeaderFooterReferences {
    default: BTreeMap<String, &'static str>,
    first: BTreeMap<String, &'static str>,
    first_enabled: bool,
    even: BTreeMap<String, &'static str>,
    // 未开启首页不同的节仍可将首页引用传给下一节。相同类型的新引用覆盖旧引用。
    pending_first: BTreeMap<&'static str, String>,
}

impl HeaderFooterReferences {
    fn record(&mut self, kind: &'static str, variant: &str, id: String) {
        match variant {
            "default" => {
                self.default.insert(id, kind);
            }
            "even" => {
                self.even.insert(id, kind);
            }
            "first" => {
                self.pending_first.insert(kind, id);
            }
            _ => {}
        }
    }

    fn enable_first_page(&mut self) {
        self.first_enabled = true;
        for (kind, id) in std::mem::take(&mut self.pending_first) {
            self.first.insert(id, kind);
        }
    }

    fn linked_parts(&self, xml: &[u8]) -> DocxResult<BTreeMap<String, BTreeSet<&'static str>>> {
        // 文档关系已通过包预检。仅解析当前节引用匹配的内部页眉、页脚关系。
        let mut reader = NsReader::from_reader(xml);
        let mut parts = BTreeMap::<String, BTreeSet<_>>::new();
        loop {
            let event = reader.read_event().map_err(|error| {
                DocxError::xml(DOCUMENT_RELS_PART, reader.error_position(), error)
            })?;
            let start = match event {
                Event::Start(start) | Event::Empty(start) => start,
                Event::Eof => break,
                _ => continue,
            };
            let (namespace, _) = reader.resolver().resolve_element(start.name());
            if classify_namespace(namespace) != NamespaceKind::Relationships
                || start.local_name().as_ref() != b"Relationship"
            {
                continue;
            }
            let attr = |key: &[u8]| {
                attribute_value(
                    &reader,
                    &start,
                    key,
                    Some(NamespaceKind::Unbound),
                    DOCUMENT_RELS_PART,
                )
            };
            let Some(id) = attr(b"Id")? else {
                continue;
            };
            let Some(rel_type) = attr(b"Type")? else {
                continue;
            };
            let Some((uri, role)) = rel_type.rsplit_once('/') else {
                continue;
            };
            if !matches!(
                uri.as_bytes(),
                OFFICE_RELATIONSHIPS_TRANSITIONAL | OFFICE_RELATIONSHIPS_STRICT
            ) || attr(b"TargetMode")?.is_some_and(|mode| !mode.eq_ignore_ascii_case("Internal"))
            {
                continue;
            }
            if let Some(target) = attr(b"Target")?
                && let Some(name) = document_part_target(&target)
            {
                for (variant, ids) in [
                    ("default", &self.default),
                    ("first", &self.first),
                    ("even", &self.even),
                ] {
                    if ids.get(&id).copied() == Some(role) {
                        parts.entry(name.clone()).or_default().insert(variant);
                    }
                }
            }
        }
        Ok(parts)
    }
}

fn document_part_target(target: &str) -> Option<String> {
    let mut path = Vec::new();
    if !target.starts_with('/') {
        path.push("word");
    }
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                path.pop()?;
            }
            name => path.push(name),
        }
    }
    Some(path.join("/"))
}

pub(super) fn read_template_preview_metadata(
    package_bytes: &[u8],
    references: HeaderFooterReferences,
    limits: &DocxLimits,
) -> DocxResult<(TemplateFontTheme, Option<String>)> {
    let mut archive = open_zip_archive_known_zero(Cursor::new(package_bytes))?;
    let theme_part = archive
        .file_names()
        .find(|name| name.starts_with("word/theme/") && name.ends_with(".xml"))
        .map(str::to_owned);

    let font_theme = if let Some(part_name) = theme_part {
        let xml = read_bounded_archive_part(&mut archive, &part_name, limits)?;
        parse_font_theme(&xml, &part_name, limits)?
    } else {
        TemplateFontTheme::default()
    };

    let fields = linked_page_fields(package_bytes, &mut archive, references, limits)?;
    let has_page = fields.values().any(|pair| pair.0);
    let has_page_count = fields.values().any(|pair| pair.1);
    let page_number_format = match (has_page, has_page_count) {
        (true, true) => Some("第 {pageNo} 页，共 {pageCount} 页".to_owned()),
        (true, false) => Some("第 {pageNo} 页".to_owned()),
        (false, true) => Some("共 {pageCount} 页".to_owned()),
        (false, false) => None,
    };
    Ok((font_theme, page_number_format))
}

type PageFields = BTreeMap<&'static str, (bool, bool)>;

/// 分别统计各页型中保留的域。启用但未引用部件的页型按空白处理。
pub(crate) fn retained_page_fields(
    package_bytes: &[u8],
    document_xml: &[u8],
    retained_kind: &str,
    limits: &DocxLimits,
) -> DocxResult<PageFields> {
    // 画布覆盖正文时会删除段内分节符，仅保留 body 直属的 sectPr。
    let (_, mut references) = read_page_setup_and_references(document_xml, limits, false)?;
    for ids in [
        &mut references.default,
        &mut references.first,
        &mut references.even,
    ] {
        ids.retain(|_, kind| *kind == retained_kind);
    }
    let mut archive = open_zip_archive_known_zero(Cursor::new(package_bytes))?;
    linked_page_fields(package_bytes, &mut archive, references, limits)
}

fn linked_page_fields(
    package_bytes: &[u8],
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    mut references: HeaderFooterReferences,
    limits: &DocxLimits,
) -> DocxResult<PageFields> {
    let mut fields = PageFields::from([("default", (false, false))]);
    if references.first_enabled {
        fields.insert("first", (false, false));
    }
    if package_has_even_and_odd_headers(package_bytes, limits)? {
        fields.insert("even", (false, false));
    } else {
        references.even.clear();
    }
    if (references.default.is_empty() && references.first.is_empty() && references.even.is_empty())
        || !archive.file_names().any(|name| name == DOCUMENT_RELS_PART)
    {
        return Ok(fields);
    }
    let relationships = read_bounded_archive_part(archive, DOCUMENT_RELS_PART, limits)?;
    let linked_parts = references.linked_parts(&relationships)?;
    let header_footer_parts = archive
        .file_names()
        .filter(|name| linked_parts.contains_key(*name))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    for part_name in header_footer_parts {
        let xml = read_bounded_archive_part(archive, &part_name, limits)?;
        let (part_has_page, part_has_page_count) =
            detect_page_number_fields(&xml, &part_name, limits)?;
        for variant in &linked_parts[&part_name] {
            let pair = fields.entry(*variant).or_default();
            pair.0 |= part_has_page;
            pair.1 |= part_has_page_count;
        }
    }
    Ok(fields)
}

fn read_bounded_archive_part<R: std::io::Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    part_name: &str,
    limits: &DocxLimits,
) -> DocxResult<Vec<u8>> {
    let mut file = archive.by_name(part_name)?;
    if file.size() > limits.max_xml_part_bytes {
        return Err(DocxError::LimitExceeded {
            resource: part_name.to_owned(),
            limit: limits.max_xml_part_bytes,
            actual: file.size(),
        });
    }
    let mut bytes = Vec::with_capacity(
        usize::try_from(file.size().min(limits.max_xml_part_bytes)).unwrap_or_default(),
    );
    file.by_ref()
        .take(limits.max_xml_part_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    let actual = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if actual > limits.max_xml_part_bytes {
        return Err(DocxError::LimitExceeded {
            resource: part_name.to_owned(),
            limit: limits.max_xml_part_bytes,
            actual,
        });
    }
    Ok(bytes)
}

fn parse_font_theme(
    xml: &[u8],
    part_name: &str,
    limits: &DocxLimits,
) -> DocxResult<TemplateFontTheme> {
    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut font_group: Option<bool> = None;
    let mut result = TemplateFontTheme::default();

    loop {
        let event_start = reader.buffer_position();
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML depth in {part_name}"),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                let namespace = {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    classify_namespace(namespace)
                };
                if namespace == NamespaceKind::Drawing {
                    match start.local_name().as_ref() {
                        b"majorFont" => font_group = Some(true),
                        b"minorFont" => font_group = Some(false),
                        _ => {}
                    }
                    update_theme_font(&reader, start, font_group, &mut result, part_name)?;
                }
            }
            Event::Empty(ref start) => {
                let namespace = {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    classify_namespace(namespace)
                };
                if namespace == NamespaceKind::Drawing {
                    update_theme_font(&reader, start, font_group, &mut result, part_name)?;
                }
            }
            Event::End(ref end) => {
                if matches!(end.local_name().as_ref(), b"majorFont" | b"minorFont") {
                    font_group = None;
                }
                depth = depth.saturating_sub(1);
            }
            Event::DocType(_) => {
                return Err(DocxError::xml(
                    part_name,
                    event_start,
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Ok(result)
}

fn update_theme_font(
    reader: &NsReader<&[u8]>,
    start: &quick_xml::events::BytesStart<'_>,
    font_group: Option<bool>,
    result: &mut TemplateFontTheme,
    part_name: &str,
) -> DocxResult<()> {
    let Some(is_major) = font_group else {
        return Ok(());
    };
    let local = start.local_name();
    let typeface = attribute_value(
        reader,
        start,
        b"typeface",
        Some(NamespaceKind::Unbound),
        part_name,
    )?
    .filter(|value| !value.trim().is_empty());
    match local.as_ref() {
        b"latin" => {
            if is_major {
                result.major_latin = typeface;
            } else {
                result.minor_latin = typeface;
            }
        }
        b"ea" => {
            if is_major {
                result.major_east_asia = typeface;
            } else {
                result.minor_east_asia = typeface;
            }
        }
        b"font"
            if attribute_value(
                reader,
                start,
                b"script",
                Some(NamespaceKind::Unbound),
                part_name,
            )?
            .as_deref()
                == Some("Hans") =>
        {
            if is_major && result.major_east_asia.is_none() {
                result.major_east_asia = typeface;
            } else if !is_major && result.minor_east_asia.is_none() {
                result.minor_east_asia = typeface;
            }
        }
        _ => {}
    }
    Ok(())
}

fn detect_page_number_fields(
    xml: &[u8],
    part_name: &str,
    limits: &DocxLimits,
) -> DocxResult<(bool, bool)> {
    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut instruction_depth = 0usize;
    let mut run = String::new();
    // 复杂域可以嵌套。每个域独立拼接指令，分隔符之后是结果区。
    let mut fields = Vec::<Option<String>>::new();
    let mut has_page = false;
    let mut has_page_count = false;
    let mut record = |instruction: &str| {
        if let Some(command) = instruction.split_whitespace().next() {
            has_page |= command.eq_ignore_ascii_case("PAGE");
            has_page_count |= command.eq_ignore_ascii_case("NUMPAGES")
                || command.eq_ignore_ascii_case("SECTIONPAGES");
        }
    };

    loop {
        let event_start = reader.buffer_position();
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                let opens_element = matches!(event, Event::Start(_));
                depth += usize::from(opens_element);
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML depth in {part_name}"),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                if classify_namespace(namespace) == NamespaceKind::Word {
                    match start.local_name().as_ref() {
                        b"instrText" if opens_element => instruction_depth += 1,
                        b"fldSimple" | b"fldChar" => {
                            let simple = start.local_name().as_ref() == b"fldSimple";
                            let value = attribute_value(
                                &reader,
                                start,
                                if simple { b"instr" } else { b"fldCharType" },
                                Some(NamespaceKind::Word),
                                part_name,
                            )?;
                            let instruction = match value.as_deref() {
                                _ if simple => value,
                                Some("begin") => {
                                    if let Some(Some(parent)) = fields.last_mut() {
                                        parent.push(' ');
                                    }
                                    fields.push(Some(String::new()));
                                    None
                                }
                                Some("separate") => fields.last_mut().and_then(Option::take),
                                Some("end") => fields.pop().flatten(),
                                _ => None,
                            };
                            if let Some(code) = instruction {
                                record(&code);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Event::End(ref end) => {
                let (namespace, _) = reader.resolver().resolve_element(end.name());
                if classify_namespace(namespace) == NamespaceKind::Word
                    && end.local_name().as_ref() == b"instrText"
                {
                    instruction_depth = instruction_depth.saturating_sub(1);
                    match fields.last_mut() {
                        Some(Some(code)) => code.push_str(&run),
                        Some(None) => {}
                        // 兼容未写 fldChar 的旧模板，每个独立指令仍只看首个命令词。
                        None => record(&run),
                    }
                    run.clear();
                }
                depth = depth.saturating_sub(1);
            }
            Event::Text(ref text) if instruction_depth > 0 => {
                run.push_str(
                    &text
                        .xml10_content()
                        .map_err(|error| DocxError::xml(part_name, event_start, error))?,
                );
            }
            Event::CData(ref text) if instruction_depth > 0 => {
                run.push_str(
                    &text
                        .xml10_content()
                        .map_err(|error| DocxError::xml(part_name, event_start, error))?,
                );
            }
            Event::GeneralRef(ref reference) if instruction_depth > 0 => {
                run.push(decode_reference(reference, part_name, event_start)?);
            }
            Event::DocType(_) => {
                return Err(DocxError::xml(
                    part_name,
                    event_start,
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }

    Ok((has_page, has_page_count))
}

pub(super) fn read_page_setup(
    document_xml: &[u8],
    limits: &DocxLimits,
) -> DocxResult<(TemplatePageSetup, HeaderFooterReferences)> {
    read_page_setup_and_references(document_xml, limits, true)
}

fn read_page_setup_and_references(
    document_xml: &[u8],
    limits: &DocxLimits,
    include_paragraph_sections: bool,
) -> DocxResult<(TemplatePageSetup, HeaderFooterReferences)> {
    let mut reader = NsReader::from_reader(document_xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut setup = TemplatePageSetup::default();
    let mut column_gap_parent = None;
    let mut references = HeaderFooterReferences::default();
    let mut section_parents = Vec::new();
    let mut section_depth = None;
    let mut title_page = false;
    loop {
        let event_start = reader.buffer_position();
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(DOCUMENT_PART, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML depth in {DOCUMENT_PART}"),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                let is_word = classify_namespace(namespace) == NamespaceKind::Word;
                let local = start.local_name();
                if is_word {
                    // 旧修订中的 sectPr 和文档其他位置的同名元素不控制当前页眉页脚。
                    if local.as_ref() == b"sectPr"
                        && section_parents.last() == Some(&true)
                        && section_depth.is_none()
                        && matches!(event, Event::Start(_))
                    {
                        section_depth = Some(depth);
                        title_page = false;
                    }
                    match start.local_name().as_ref() {
                        b"headerReference" | b"footerReference"
                            if section_depth == Some(depth - 1) =>
                        {
                            let variant = attribute_value(
                                &reader,
                                start,
                                b"type",
                                Some(NamespaceKind::Word),
                                DOCUMENT_PART,
                            )?;
                            let id = attribute_value(
                                &reader,
                                start,
                                b"id",
                                Some(NamespaceKind::OfficeRelationships),
                                DOCUMENT_PART,
                            )?;
                            if let (Some(variant), Some(id)) = (variant, id) {
                                let kind = if local.as_ref() == b"headerReference" {
                                    "header"
                                } else {
                                    "footer"
                                };
                                references.record(kind, &variant, id);
                            }
                        }
                        b"titlePg" if section_depth == Some(depth - 1) => {
                            let value = attribute_value(
                                &reader,
                                start,
                                b"val",
                                Some(NamespaceKind::Word),
                                DOCUMENT_PART,
                            )?;
                            title_page = on_off(value.as_deref());
                        }
                        b"pgSz" if section_depth == Some(depth - 1) => {
                            if let Some(value) = twips_attribute(&reader, start, b"w")? {
                                setup.width_twips = value;
                            }
                            if let Some(value) = twips_attribute(&reader, start, b"h")? {
                                setup.height_twips = value;
                            }
                        }
                        b"pgMar" if section_depth == Some(depth - 1) => {
                            if let Some(value) = twips_attribute(&reader, start, b"top")? {
                                setup.margin_top_twips = value;
                            }
                            if let Some(value) = twips_attribute(&reader, start, b"right")? {
                                setup.margin_right_twips = value;
                            }
                            if let Some(value) = twips_attribute(&reader, start, b"bottom")? {
                                setup.margin_bottom_twips = value;
                            }
                            if let Some(value) = twips_attribute(&reader, start, b"left")? {
                                setup.margin_left_twips = value;
                            }
                            if let Some(value) = twips_attribute(&reader, start, b"header")? {
                                setup.header_twips = value;
                            }
                            if let Some(value) = twips_attribute(&reader, start, b"footer")? {
                                setup.footer_twips = value;
                            }
                        }
                        b"cols" if section_depth == Some(depth - 1) => {
                            column_gap_parent = matches!(event, Event::Start(_)).then_some(depth);
                            if let Some(value) = twips_attribute(&reader, start, b"num")? {
                                setup.column_count = value.clamp(1, 8);
                            }
                            if let Some(value) = twips_attribute(&reader, start, b"space")? {
                                setup.column_gap_twips = value;
                            }
                            if let Some(value) = attribute_value(
                                &reader,
                                start,
                                b"sep",
                                Some(NamespaceKind::Word),
                                DOCUMENT_PART,
                            )? {
                                setup.column_separator =
                                    !matches!(value.as_str(), "0" | "false" | "off" | "none");
                            }
                        }
                        b"col" if column_gap_parent == Some(depth - 1) => {
                            if let Some(value) = twips_attribute(&reader, start, b"space")? {
                                setup.column_gap_twips = value;
                                column_gap_parent = None;
                            }
                        }
                        b"docGrid" if section_depth == Some(depth - 1) => {
                            setup.document_grid_type = attribute_value(
                                &reader,
                                start,
                                b"type",
                                Some(NamespaceKind::Word),
                                DOCUMENT_PART,
                            )?;
                            setup.document_grid_line_pitch_twips =
                                twips_attribute(&reader, start, b"linePitch")?;
                        }
                        _ => {}
                    }
                }
                if matches!(event, Event::Empty(_)) {
                    depth = depth.saturating_sub(1);
                } else {
                    section_parents.push(
                        is_word
                            && (local.as_ref() == b"body"
                                || (include_paragraph_sections && local.as_ref() == b"pPr")),
                    );
                }
            }
            Event::End(_) => {
                if column_gap_parent == Some(depth) {
                    column_gap_parent = None;
                }
                if section_depth == Some(depth) {
                    if title_page {
                        references.enable_first_page();
                    }
                    section_depth = None;
                }
                section_parents.pop();
                depth = depth.saturating_sub(1);
            }
            Event::DocType(_) => {
                return Err(DocxError::xml(
                    DOCUMENT_PART,
                    event_start,
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Ok((setup, references))
}

fn twips_attribute(
    reader: &NsReader<&[u8]>,
    start: &quick_xml::events::BytesStart<'_>,
    local_name: &[u8],
) -> DocxResult<Option<u32>> {
    let Some(raw) = attribute_value(
        reader,
        start,
        local_name,
        Some(NamespaceKind::Word),
        DOCUMENT_PART,
    )?
    else {
        return Ok(None);
    };
    let value = raw.parse::<u32>().map_err(|_| {
        DocxError::rejected(vec![Diagnostic::error(
            "TEMPLATE_PAGE_SETUP_VALUE_INVALID",
            Some(DOCUMENT_PART),
            format!(
                "page setup attribute '{}' is not a valid non-negative integer",
                raw
            ),
        )])
    })?;
    // Reject pathological page dimensions and margins before they become
    // browser-canvas allocation sizes.
    if value > 100_000 {
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "TEMPLATE_PAGE_SETUP_VALUE_TOO_LARGE",
            Some(DOCUMENT_PART),
            "page setup value exceeds the supported preview range",
        )]));
    }
    Ok(Some(value))
}
