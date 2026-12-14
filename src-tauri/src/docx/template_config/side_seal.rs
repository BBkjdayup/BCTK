//! 试卷模板密封装订线与浮动文本框/图形的 VML / DrawingML 几何布局解析。

use quick_xml::{
    events::Event,
    name::{Namespace, ResolveResult},
    reader::NsReader,
};

use crate::docx::{
    ByteSpan, DocxError, DocxLimits, DocxResult,
    xml::{NamespaceKind, attribute_value, classify_namespace, decode_reference},
};

use super::{
    DOCUMENT_PART, TemplatePageSetup, TemplateSideSealLayout, TemplateSideSealLine,
    TemplateSideSealRun,
};

const WORDPROCESSING_DRAWING_NS: &[u8] =
    b"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const WORDPROCESSING_GROUP_NS: &[u8] =
    b"http://schemas.microsoft.com/office/word/2010/wordprocessingGroup";
const WORDPROCESSING_SHAPE_NS: &[u8] =
    b"http://schemas.microsoft.com/office/word/2010/wordprocessingShape";
const EMU_PER_TWIP: i64 = 635;

pub(super) fn is_floating_object_name(local_name: &[u8]) -> bool {
    matches!(
        local_name,
        b"drawing" | b"pict" | b"object" | b"AlternateContent"
    )
}

pub(crate) fn is_side_seal_paragraph(paragraph_xml: &[u8]) -> bool {
    let text = String::from_utf8_lossy(paragraph_xml);
    text.contains("班级")
        && text.contains("姓名")
        && text.contains("考号")
        && text.contains('密')
        && text.contains('封')
        && text.contains('线')
}

#[derive(Default)]
struct SideSealRunBuilder {
    text: String,
    underline: bool,
    size_half_points: Option<u32>,
}

#[derive(Default)]
struct SideSealLineBuilder {
    alignment: Option<String>,
    runs: Vec<TemplateSideSealRun>,
}

#[derive(Default)]
struct SideSealShapeBuilder {
    preset: Option<String>,
    offset_x: Option<i64>,
    extent_x: Option<i64>,
    extent_y: Option<i64>,
    line_width_emu: Option<u64>,
    line_dash: Option<String>,
    contains_text_box: bool,
    text_direction: Option<String>,
}

pub(super) fn namespace_matches(namespace: &ResolveResult<'_>, expected: &[u8]) -> bool {
    matches!(namespace, ResolveResult::Bound(Namespace(uri)) if *uri == expected)
}

fn parse_i64_attribute(
    reader: &NsReader<&[u8]>,
    start: &quick_xml::events::BytesStart<'_>,
    local_name: &[u8],
) -> DocxResult<Option<i64>> {
    Ok(attribute_value(
        reader,
        start,
        local_name,
        Some(NamespaceKind::Unbound),
        DOCUMENT_PART,
    )?
    .and_then(|value| value.parse::<i64>().ok()))
}

fn parse_u64_attribute(
    reader: &NsReader<&[u8]>,
    start: &quick_xml::events::BytesStart<'_>,
    local_name: &[u8],
) -> DocxResult<Option<u64>> {
    Ok(attribute_value(
        reader,
        start,
        local_name,
        Some(NamespaceKind::Unbound),
        DOCUMENT_PART,
    )?
    .and_then(|value| value.parse::<u64>().ok()))
}

pub(super) fn resolved_side_seal_axis(
    relative_from: Option<&str>,
    offset_emu: Option<i64>,
    margin_twips: u32,
    paragraph_index: usize,
    horizontal: bool,
) -> Option<i64> {
    let offset = offset_emu?;
    match relative_from? {
        "page" => Some(offset),
        "margin" | "column" => i64::from(margin_twips)
            .checked_mul(EMU_PER_TWIP)?
            .checked_add(offset),
        "leftMargin" if horizontal => Some(offset),
        "topMargin" if !horizontal => Some(offset),
        "paragraph" if !horizontal && paragraph_index == 0 => i64::from(margin_twips)
            .checked_mul(EMU_PER_TWIP)?
            .checked_add(offset),
        _ => None,
    }
}

fn side_seal_namespace_wrapper(paragraph_xml: &[u8]) -> Vec<u8> {
    let mut wrapped = Vec::with_capacity(paragraph_xml.len() + 512);
    wrapped.extend_from_slice(
        br#"<root xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">"#,
    );
    wrapped.extend_from_slice(paragraph_xml);
    wrapped.extend_from_slice(b"</root>");
    wrapped
}

pub(super) fn extract_side_seal_layout(
    paragraph_xml: &[u8],
    paragraph_index: usize,
    page: &TemplatePageSetup,
    limits: &DocxLimits,
) -> DocxResult<Option<TemplateSideSealLayout>> {
    // parse_document_xml returns a paragraph slice, not the document root, so
    // namespace declarations inherited from w:document are no longer present.
    // Supply the namespaces used by the DrawingML side-seal fragment before
    // asking NsReader to classify its elements.
    let wrapped_xml = side_seal_namespace_wrapper(paragraph_xml);
    let mut reader = NsReader::from_reader(wrapped_xml.as_slice());
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut fallback_depth = 0usize;
    let mut anchor_depth = None;
    let mut horizontal_position_depth = None;
    let mut vertical_position_depth = None;
    let mut offset_capture: Option<(usize, bool, String)> = None;
    let mut horizontal_relative_from = None;
    let mut vertical_relative_from = None;
    let mut horizontal_offset_emu = None;
    let mut vertical_offset_emu = None;
    let mut width_emu = None;
    let mut height_emu = None;
    let mut text_direction = None;
    let mut text_box_depth = None;
    let mut paragraph_depth = None;
    let mut paragraph_properties_depth = None;
    let mut line_builder: Option<SideSealLineBuilder> = None;
    let mut run_depth = None;
    let mut run_builder: Option<SideSealRunBuilder> = None;
    let mut text_depth = None;
    let mut lines = Vec::new();
    let mut group_properties_depth = None;
    let mut group_child_offset_x = None;
    let mut group_child_extent_x = None;
    let mut shape_depth = None;
    let mut nested_shape_depth = None;
    let mut shape_builder: Option<SideSealShapeBuilder> = None;
    let mut line_local_x = None;
    let mut line_width_emu = None;
    let mut line_dash = None;

    loop {
        let event_start = reader.buffer_position();
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(DOCUMENT_PART, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                let is_empty = matches!(event, Event::Empty(_));
                depth += 1;
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: "XML depth in side-seal drawing".to_owned(),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                if fallback_depth > 0 {
                    if is_empty {
                        depth = depth.saturating_sub(1);
                    } else {
                        fallback_depth += 1;
                    }
                    buffer.clear();
                    continue;
                }
                let local = start.local_name();
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                let namespace_kind = classify_namespace(namespace.clone());
                if namespace_kind == NamespaceKind::MarkupCompatibility
                    && local.as_ref() == b"Fallback"
                {
                    if is_empty {
                        depth = depth.saturating_sub(1);
                    } else {
                        fallback_depth = 1;
                    }
                    buffer.clear();
                    continue;
                }
                let is_word = namespace_kind == NamespaceKind::Word;
                let is_drawing = namespace_kind == NamespaceKind::Drawing;
                let is_wordprocessing_drawing =
                    namespace_matches(&namespace, WORDPROCESSING_DRAWING_NS);
                let is_wordprocessing_group =
                    namespace_matches(&namespace, WORDPROCESSING_GROUP_NS);
                let is_wordprocessing_shape =
                    namespace_matches(&namespace, WORDPROCESSING_SHAPE_NS);

                if is_wordprocessing_drawing
                    && local.as_ref() == b"anchor"
                    && anchor_depth.is_none()
                {
                    anchor_depth = Some(depth);
                } else if anchor_depth.is_some()
                    && is_wordprocessing_drawing
                    && local.as_ref() == b"positionH"
                    && horizontal_position_depth.is_none()
                {
                    horizontal_position_depth = Some(depth);
                    horizontal_relative_from = attribute_value(
                        &reader,
                        start,
                        b"relativeFrom",
                        Some(NamespaceKind::Unbound),
                        DOCUMENT_PART,
                    )?;
                } else if anchor_depth.is_some()
                    && is_wordprocessing_drawing
                    && local.as_ref() == b"positionV"
                    && vertical_position_depth.is_none()
                {
                    vertical_position_depth = Some(depth);
                    vertical_relative_from = attribute_value(
                        &reader,
                        start,
                        b"relativeFrom",
                        Some(NamespaceKind::Unbound),
                        DOCUMENT_PART,
                    )?;
                } else if anchor_depth.is_some()
                    && is_wordprocessing_drawing
                    && local.as_ref() == b"posOffset"
                    && offset_capture.is_none()
                    && !is_empty
                {
                    if horizontal_position_depth.is_some() {
                        offset_capture = Some((depth, true, String::new()));
                    } else if vertical_position_depth.is_some() {
                        offset_capture = Some((depth, false, String::new()));
                    }
                } else if anchor_depth.is_some()
                    && is_wordprocessing_drawing
                    && local.as_ref() == b"extent"
                {
                    width_emu = parse_u64_attribute(&reader, start, b"cx")?;
                    height_emu = parse_u64_attribute(&reader, start, b"cy")?;
                }

                if is_wordprocessing_group
                    && local.as_ref() == b"grpSpPr"
                    && group_properties_depth.is_none()
                {
                    group_properties_depth = Some(depth);
                } else if group_properties_depth.is_some()
                    && shape_depth.is_none()
                    && is_drawing
                    && local.as_ref() == b"chOff"
                {
                    group_child_offset_x = parse_i64_attribute(&reader, start, b"x")?;
                } else if group_properties_depth.is_some()
                    && shape_depth.is_none()
                    && is_drawing
                    && local.as_ref() == b"chExt"
                {
                    group_child_extent_x = parse_i64_attribute(&reader, start, b"cx")?;
                }

                if is_wordprocessing_shape && local.as_ref() == b"wsp" {
                    if shape_depth.is_none() {
                        shape_depth = Some(depth);
                        shape_builder = Some(SideSealShapeBuilder::default());
                    } else if nested_shape_depth.is_none() {
                        nested_shape_depth = Some(depth);
                    }
                } else if nested_shape_depth.is_none()
                    && let Some(shape) = shape_builder.as_mut()
                {
                    if is_drawing && local.as_ref() == b"prstGeom" {
                        shape.preset = attribute_value(
                            &reader,
                            start,
                            b"prst",
                            Some(NamespaceKind::Unbound),
                            DOCUMENT_PART,
                        )?;
                    } else if is_drawing && local.as_ref() == b"off" && shape.offset_x.is_none() {
                        shape.offset_x = parse_i64_attribute(&reader, start, b"x")?;
                    } else if is_drawing && local.as_ref() == b"ext" && shape.extent_x.is_none() {
                        shape.extent_x = parse_i64_attribute(&reader, start, b"cx")?;
                        shape.extent_y = parse_i64_attribute(&reader, start, b"cy")?;
                    } else if is_drawing && local.as_ref() == b"ln" {
                        shape.line_width_emu = parse_u64_attribute(&reader, start, b"w")?;
                    } else if is_drawing && local.as_ref() == b"prstDash" {
                        shape.line_dash = attribute_value(
                            &reader,
                            start,
                            b"val",
                            Some(NamespaceKind::Unbound),
                            DOCUMENT_PART,
                        )?;
                    } else if is_wordprocessing_shape && local.as_ref() == b"txbx" {
                        shape.contains_text_box = true;
                    }
                }

                if nested_shape_depth.is_none()
                    && is_wordprocessing_shape
                    && local.as_ref() == b"bodyPr"
                    && let Some(shape) = shape_builder.as_mut()
                    && let Some(direction) = attribute_value(
                        &reader,
                        start,
                        b"vert",
                        Some(NamespaceKind::Unbound),
                        DOCUMENT_PART,
                    )?
                {
                    shape.text_direction = Some(direction);
                }

                if is_word && local.as_ref() == b"txbxContent" && text_box_depth.is_none() {
                    text_box_depth = Some(depth);
                } else if text_box_depth.is_some()
                    && is_word
                    && local.as_ref() == b"p"
                    && paragraph_depth.is_none()
                {
                    paragraph_depth = Some(depth);
                    line_builder = Some(SideSealLineBuilder::default());
                } else if paragraph_depth.is_some()
                    && is_word
                    && local.as_ref() == b"pPr"
                    && paragraph_properties_depth.is_none()
                {
                    paragraph_properties_depth = Some(depth);
                } else if paragraph_properties_depth.is_some()
                    && run_depth.is_none()
                    && is_word
                    && local.as_ref() == b"jc"
                {
                    if let Some(line) = line_builder.as_mut() {
                        line.alignment = attribute_value(
                            &reader,
                            start,
                            b"val",
                            Some(NamespaceKind::Word),
                            DOCUMENT_PART,
                        )?;
                    }
                } else if paragraph_depth.is_some()
                    && paragraph_properties_depth.is_none()
                    && is_word
                    && local.as_ref() == b"r"
                    && run_depth.is_none()
                {
                    run_depth = Some(depth);
                    run_builder = Some(SideSealRunBuilder::default());
                } else if run_depth.is_some() && is_word && local.as_ref() == b"u" {
                    if let Some(run) = run_builder.as_mut() {
                        let value = attribute_value(
                            &reader,
                            start,
                            b"val",
                            Some(NamespaceKind::Word),
                            DOCUMENT_PART,
                        )?;
                        run.underline =
                            !matches!(value.as_deref(), Some("0" | "false" | "off" | "none"));
                    }
                } else if run_depth.is_some() && is_word && local.as_ref() == b"sz" {
                    if let Some(run) = run_builder.as_mut() {
                        run.size_half_points = attribute_value(
                            &reader,
                            start,
                            b"val",
                            Some(NamespaceKind::Word),
                            DOCUMENT_PART,
                        )?
                        .and_then(|value| value.parse::<u32>().ok());
                    }
                } else if run_depth.is_some()
                    && is_word
                    && local.as_ref() == b"t"
                    && text_depth.is_none()
                {
                    text_depth = Some(depth);
                }

                if is_empty {
                    if text_depth == Some(depth) {
                        text_depth = None;
                    }
                    if run_depth == Some(depth) {
                        run_builder = None;
                        run_depth = None;
                    }
                    if paragraph_properties_depth == Some(depth) {
                        paragraph_properties_depth = None;
                    }
                    if paragraph_depth == Some(depth) {
                        line_builder = None;
                        paragraph_depth = None;
                    }
                    if text_box_depth == Some(depth) {
                        text_box_depth = None;
                    }
                    if nested_shape_depth == Some(depth) {
                        nested_shape_depth = None;
                    }
                    if shape_depth == Some(depth) {
                        shape_builder = None;
                        shape_depth = None;
                    }
                    if group_properties_depth == Some(depth) {
                        group_properties_depth = None;
                    }
                    if horizontal_position_depth == Some(depth) {
                        horizontal_position_depth = None;
                    }
                    if vertical_position_depth == Some(depth) {
                        vertical_position_depth = None;
                    }
                    if offset_capture
                        .as_ref()
                        .is_some_and(|(capture_depth, _, _)| *capture_depth == depth)
                    {
                        offset_capture = None;
                    }
                    if anchor_depth == Some(depth) {
                        anchor_depth = None;
                    }
                    depth = depth.saturating_sub(1);
                }
            }
            Event::Text(ref text) if fallback_depth == 0 => {
                if let Some((_, _, ref mut buf)) = offset_capture {
                    let decoded = text
                        .xml10_content()
                        .map_err(|error| DocxError::xml(DOCUMENT_PART, event_start, error))?;
                    buf.push_str(&decoded);
                } else if text_depth.is_some()
                    && let Some(run) = run_builder.as_mut()
                {
                    run.text.push_str(
                        &text
                            .xml10_content()
                            .map_err(|error| DocxError::xml(DOCUMENT_PART, event_start, error))?,
                    );
                }
            }
            Event::CData(ref text) if fallback_depth == 0 => {
                if let Some((_, _, ref mut buf)) = offset_capture {
                    let decoded = text
                        .decode()
                        .map_err(|error| DocxError::xml(DOCUMENT_PART, event_start, error))?;
                    buf.push_str(&decoded);
                } else if text_depth.is_some()
                    && let Some(run) = run_builder.as_mut()
                {
                    run.text.push_str(
                        &text
                            .decode()
                            .map_err(|error| DocxError::xml(DOCUMENT_PART, event_start, error))?,
                    );
                }
            }
            Event::GeneralRef(ref reference) if fallback_depth == 0 => {
                if let Some((_, _, ref mut buf)) = offset_capture {
                    buf.push(decode_reference(reference, DOCUMENT_PART, event_start)?);
                } else if text_depth.is_some()
                    && let Some(run) = run_builder.as_mut()
                {
                    run.text
                        .push(decode_reference(reference, DOCUMENT_PART, event_start)?);
                }
            }
            Event::End(ref end) => {
                if fallback_depth > 0 {
                    fallback_depth = fallback_depth.saturating_sub(1);
                    depth = depth.saturating_sub(1);
                    buffer.clear();
                    continue;
                }
                let local = end.local_name();
                let (namespace, _) = reader.resolver().resolve_element(end.name());
                let is_word = classify_namespace(namespace.clone()) == NamespaceKind::Word;
                let is_wordprocessing_drawing =
                    namespace_matches(&namespace, WORDPROCESSING_DRAWING_NS);
                let is_wordprocessing_group =
                    namespace_matches(&namespace, WORDPROCESSING_GROUP_NS);
                let is_wordprocessing_shape =
                    namespace_matches(&namespace, WORDPROCESSING_SHAPE_NS);

                if text_depth == Some(depth) && is_word && local.as_ref() == b"t" {
                    text_depth = None;
                }
                if run_depth == Some(depth) && is_word && local.as_ref() == b"r" {
                    if let Some(run) = run_builder.take()
                        && !run.text.is_empty()
                        && let Some(line) = line_builder.as_mut()
                    {
                        line.runs.push(TemplateSideSealRun {
                            text: run.text,
                            underline: run.underline,
                            size_half_points: run.size_half_points,
                        });
                    }
                    run_depth = None;
                }
                if paragraph_properties_depth == Some(depth) && is_word && local.as_ref() == b"pPr"
                {
                    paragraph_properties_depth = None;
                }
                if paragraph_depth == Some(depth) && is_word && local.as_ref() == b"p" {
                    if let Some(line) = line_builder.take()
                        && !line.runs.is_empty()
                    {
                        lines.push(TemplateSideSealLine {
                            alignment: line.alignment,
                            runs: line.runs,
                        });
                    }
                    paragraph_depth = None;
                }
                if text_box_depth == Some(depth) && is_word && local.as_ref() == b"txbxContent" {
                    text_box_depth = None;
                }

                if nested_shape_depth == Some(depth)
                    && is_wordprocessing_shape
                    && local.as_ref() == b"wsp"
                {
                    nested_shape_depth = None;
                }
                if shape_depth == Some(depth) && is_wordprocessing_shape && local.as_ref() == b"wsp"
                {
                    if let Some(shape) = shape_builder.take() {
                        if shape.contains_text_box && shape.text_direction.is_some() {
                            text_direction = shape.text_direction.clone();
                        }
                        if shape.preset.as_deref() == Some("line")
                            && shape.extent_y.unwrap_or_default() > 0
                            && shape.extent_x.unwrap_or_default() == 0
                        {
                            line_local_x = shape.offset_x;
                            line_width_emu = shape.line_width_emu;
                            line_dash = shape.line_dash;
                        }
                    }
                    shape_depth = None;
                }
                if group_properties_depth == Some(depth)
                    && is_wordprocessing_group
                    && local.as_ref() == b"grpSpPr"
                {
                    group_properties_depth = None;
                }
                if horizontal_position_depth == Some(depth)
                    && is_wordprocessing_drawing
                    && local.as_ref() == b"positionH"
                {
                    horizontal_position_depth = None;
                }
                if vertical_position_depth == Some(depth)
                    && is_wordprocessing_drawing
                    && local.as_ref() == b"positionV"
                {
                    vertical_position_depth = None;
                }
                if offset_capture
                    .as_ref()
                    .is_some_and(|(capture_depth, _, _)| *capture_depth == depth)
                    && is_wordprocessing_drawing
                    && local.as_ref() == b"posOffset"
                    && let Some((_, horizontal, raw_offset)) = offset_capture.take()
                    && let Ok(value) = raw_offset.trim().parse::<i64>()
                {
                    if horizontal {
                        horizontal_offset_emu = Some(value);
                    } else {
                        vertical_offset_emu = Some(value);
                    }
                }
                if anchor_depth == Some(depth)
                    && is_wordprocessing_drawing
                    && local.as_ref() == b"anchor"
                {
                    anchor_depth = None;
                }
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

    let (Some(width_emu), Some(height_emu)) = (width_emu, height_emu) else {
        return Ok(None);
    };
    if width_emu == 0 || height_emu == 0 {
        return Ok(None);
    }
    let line_x_emu = match (line_local_x, group_child_offset_x, group_child_extent_x) {
        (Some(line_x), Some(group_x), Some(group_width)) if group_width > 0 => (i128::from(line_x)
            - i128::from(group_x))
        .checked_mul(i128::from(width_emu))
        .and_then(|product| product.checked_div(i128::from(group_width)))
        .and_then(|scaled| i64::try_from(scaled).ok()),
        _ => None,
    };
    let page_x_emu = resolved_side_seal_axis(
        horizontal_relative_from.as_deref(),
        horizontal_offset_emu,
        page.margin_left_twips,
        paragraph_index,
        true,
    );
    let page_y_emu = resolved_side_seal_axis(
        vertical_relative_from.as_deref(),
        vertical_offset_emu,
        page.margin_top_twips,
        paragraph_index,
        false,
    );
    Ok(Some(TemplateSideSealLayout {
        horizontal_relative_from,
        vertical_relative_from,
        horizontal_offset_emu,
        vertical_offset_emu,
        page_x_emu,
        page_y_emu,
        width_emu,
        height_emu,
        text_direction,
        line_x_emu,
        line_width_emu,
        line_dash,
        lines,
    }))
}

/// 扫描单个段落 XML，定位其中承载真实浮动图形/文本框（`<wp:anchor>` 或不含 `OLEObject` 的 `<w:pict>`）
/// 的直接子元素区间；严格排除行内插图（`<wp:inline>`）与 MathType 等 OLE 嵌入对象（`<w:object>` / `<o:OLEObject>`）。
fn extract_floating_object_spans(
    paragraph_xml: &[u8],
    limits: &DocxLimits,
) -> DocxResult<(Option<usize>, Option<ByteSpan>, Vec<ByteSpan>)> {
    #[derive(Clone, Copy)]
    struct ChildCapture {
        start: usize,
        depth: usize,
        object_depth: usize,
        has_anchor: bool,
        has_pict: bool,
        has_ole_object: bool,
    }

    let mut reader = NsReader::from_reader(paragraph_xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut paragraph_open_end = None;
    let mut paragraph_close = None;
    let mut child: Option<ChildCapture> = None;
    let mut kept_children = Vec::<ByteSpan>::new();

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
                        resource: "XML depth in floating template object".to_owned(),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                let local = start.local_name();
                let local_bytes = local.as_ref();
                if depth == 1 && local_bytes == b"p" {
                    paragraph_open_end = Some(event_end);
                } else if depth == 2 {
                    child = Some(ChildCapture {
                        start: event_start,
                        depth,
                        object_depth: usize::from(local_bytes == b"object"),
                        has_anchor: local_bytes == b"anchor",
                        has_pict: local_bytes == b"pict",
                        has_ole_object: local_bytes == b"OLEObject",
                    });
                } else if let Some(capture) = child.as_mut() {
                    if local_bytes == b"OLEObject" {
                        capture.has_ole_object = true;
                    }
                    if capture.object_depth > 0 {
                        capture.object_depth += 1;
                    } else if local_bytes == b"object" {
                        capture.object_depth = 1;
                    } else if local_bytes == b"anchor" {
                        capture.has_anchor = true;
                    } else if local_bytes == b"pict" {
                        capture.has_pict = true;
                    }
                }
            }
            Event::Empty(ref start) => {
                let local = start.local_name();
                let local_bytes = local.as_ref();
                if depth == 1 {
                    if matches!(local_bytes, b"anchor" | b"pict") {
                        kept_children.push(ByteSpan::new(event_start, event_end));
                    }
                } else if let Some(capture) = child.as_mut() {
                    if local_bytes == b"OLEObject" {
                        capture.has_ole_object = true;
                    }
                    if capture.object_depth == 0 {
                        if local_bytes == b"anchor" {
                            capture.has_anchor = true;
                        } else if local_bytes == b"pict" {
                            capture.has_pict = true;
                        }
                    }
                }
            }
            Event::End(ref end) => {
                if end.local_name().as_ref() == b"p" && depth == 1 {
                    paragraph_close = Some(ByteSpan::new(event_start, event_end));
                }
                if child.is_some_and(|capture| capture.depth == depth) {
                    let capture = child.take().expect("direct child capture must exist");
                    if !capture.has_ole_object && (capture.has_anchor || capture.has_pict) {
                        kept_children.push(ByteSpan::new(capture.start, event_end));
                    }
                } else if let Some(capture) = child.as_mut()
                    && capture.object_depth > 0
                {
                    capture.object_depth -= 1;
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

    Ok((paragraph_open_end, paragraph_close, kept_children))
}

/// 判断给定段落 XML 是否包含浮动图形/文本框对象（如 `<wp:anchor>` 或非 OLE 的 `<w:pict>` 密封线）。
pub(super) fn paragraph_has_floating_object(
    paragraph_xml: &[u8],
    limits: &DocxLimits,
) -> DocxResult<bool> {
    let (_, _, kept_children) = extract_floating_object_spans(paragraph_xml, limits)?;
    Ok(!kept_children.is_empty())
}

/// Keeps direct children that contain floating DrawingML/VML objects, while
/// removing ordinary visible text runs and collapsing the anchor paragraph to
/// one twip. Word
/// commonly anchors a side seal or school logo in the same paragraph as the
/// exam title; replacing that whole paragraph would otherwise delete the
/// floating object together with the old title.
pub(crate) fn preserve_floating_object_paragraph(
    paragraph_xml: &[u8],
    namespace: &str,
    limits: &DocxLimits,
) -> DocxResult<Option<Vec<u8>>> {
    let (paragraph_open_end, paragraph_close, kept_children) =
        extract_floating_object_spans(paragraph_xml, limits)?;

    if kept_children.is_empty() {
        return Ok(None);
    }
    let open_end = paragraph_open_end.ok_or_else(|| {
        DocxError::xml(
            DOCUMENT_PART,
            0,
            "template title paragraph has no opening w:p element",
        )
    })?;
    let close = paragraph_close.ok_or_else(|| {
        DocxError::xml(
            DOCUMENT_PART,
            paragraph_xml.len() as u64,
            "template title paragraph has no closing w:p element",
        )
    })?;
    let mut preserved = Vec::new();
    preserved.extend_from_slice(&paragraph_xml[..open_end]);
    preserved.extend_from_slice(
        format!(
            r#"<ztw:pPr xmlns:ztw="{namespace}"><ztw:spacing ztw:before="0" ztw:after="0" ztw:line="1" ztw:lineRule="exact"/></ztw:pPr>"#
        )
        .as_bytes(),
    );
    for span in kept_children {
        preserved.extend_from_slice(&paragraph_xml[span.as_range()]);
    }
    preserved.extend_from_slice(&paragraph_xml[close.as_range()]);
    Ok(Some(preserved))
}
