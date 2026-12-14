//! Word 正文流式遍历器。
//!
//! 统一封装 `word/document.xml` 的段落计数、可见逻辑字符偏移、隐藏文本继承栈、
//! `mc:Fallback` / `w:txbxContent` / OMML 子树隔离以及命名空间作用域追踪，
//! 供图片定位与 MathType OLE 提取共用，消除双份重复扫描状态机。

use std::{collections::HashMap, sync::Arc};

use quick_xml::{
    events::{BytesStart, Event},
    reader::NsReader,
};

use super::{
    DocxError, DocxLimits, DocxResult,
    numbering::{RunStyle, RunVisibility, on_off},
    omml::{MAX_TOTAL_OMML_XML_BYTES, omml_has_visible_content},
    xml::{
        NamespaceBinding, NamespaceKind, NamespaceScopeStack, attribute_value, classify_namespace,
        decode_reference, local_name, validate_safe_xml,
    },
};

const DOCUMENT_PART: &str = "word/document.xml";

/// 正文流式遍历回调上下文。
pub(crate) struct WordBodyContext<'a> {
    /// 当前逻辑段落序号（从 0 开始）。
    pub paragraph_index: usize,
    /// 当前段落已累计的可见逻辑字符偏移；处于段落外或隔离子树中时为 `None`。
    pub paragraph_chars: Option<&'a mut usize>,
    /// 当前元素是否处于非可见/被排除区域（包含隔离子树、修订删除/旁注、域指令与隐藏文本）。
    pub skipped: bool,
    /// 当前元素是否处于跳过正文排版的隔离子树（`mc:Fallback`、`w:txbxContent` 或 OMML 数学子树）。
    pub in_isolated_subtree: bool,
}

/// Word 正文流式遍历访客接口。
pub(crate) trait WordBodyVisitor {
    /// 处理正文中的开始标签或自闭合空标签事件。
    fn on_element(
        &mut self,
        reader: &NsReader<&[u8]>,
        start: &BytesStart<'_>,
        namespace: NamespaceKind,
        local: &[u8],
        ctx: WordBodyContext<'_>,
    ) -> DocxResult<()>;
}

struct BodyMathCapture {
    start: usize,
    depth: usize,
    paragraph_style: Option<String>,
    inherited_hidden: Option<bool>,
    inherited_xmlns: Arc<[NamespaceBinding]>,
}

/// 流式扫描 `word/document.xml`，维护精确的段落索引与逻辑字符偏移并将元素事件派发给 `visitor`。
pub(crate) fn walk_document_body<V: WordBodyVisitor>(
    xml: &[u8],
    limits: &DocxLimits,
    styles: &HashMap<String, RunStyle>,
    visitor: &mut V,
) -> DocxResult<()> {
    validate_safe_xml(xml, DOCUMENT_PART, limits)?;
    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut paragraph_chars: Option<usize> = None;
    let mut paragraph_depth = 0usize;
    let mut next_paragraph_index = 0usize;
    let mut excluded_depth = 0usize;
    let mut instruction_depth = 0usize;
    let mut fallback_depth = 0usize;
    let mut text_depth = 0usize;
    let mut math_capture: Option<BodyMathCapture> = None;
    let mut total_omml_xml_bytes = 0usize;
    let mut skipped_math_depth = 0usize;
    let mut text_box_depth = 0usize;
    let mut xml_depth = 0usize;
    let mut ns_stack = NamespaceScopeStack::default();
    let mut run_hidden_stack: Vec<RunVisibility> = Vec::new();
    let mut paragraph_style = None;
    let is_run_hidden = |stack: &[RunVisibility], paragraph: Option<&str>| {
        stack.last().map_or_else(
            || RunVisibility::default().hidden(styles, paragraph),
            |run| run.hidden(styles, paragraph),
        )
    };

    loop {
        let event_start = reader.buffer_position() as usize;
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(DOCUMENT_PART, reader.error_position(), error))?;
        let event_end = reader.buffer_position() as usize;
        match event {
            Event::Start(ref start) => {
                xml_depth += 1;
                ns_stack.push_from_start(xml_depth, start, DOCUMENT_PART, event_start as u64)?;
                let namespace = {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    classify_namespace(namespace)
                };
                let local = local_name(start);

                if namespace == NamespaceKind::MarkupCompatibility && local == b"Fallback" {
                    fallback_depth += 1;
                } else if fallback_depth > 0 {
                    visitor.on_element(
                        &reader,
                        start,
                        namespace,
                        &local,
                        WordBodyContext {
                            paragraph_index: next_paragraph_index,
                            paragraph_chars: None,
                            skipped: true,
                            in_isolated_subtree: true,
                        },
                    )?;
                } else if namespace == NamespaceKind::Word && local == b"txbxContent" {
                    text_box_depth += 1;
                } else if text_box_depth > 0 {
                    visitor.on_element(
                        &reader,
                        start,
                        namespace,
                        &local,
                        WordBodyContext {
                            paragraph_index: next_paragraph_index,
                            paragraph_chars: None,
                            skipped: true,
                            in_isolated_subtree: true,
                        },
                    )?;
                } else if let Some(capture) = math_capture.as_mut() {
                    capture.depth += 1;
                    // 数学子树内若出现嵌入对象，仍通知访客以支持与 `.rels` 严格对账。
                    visitor.on_element(
                        &reader,
                        start,
                        namespace,
                        &local,
                        WordBodyContext {
                            paragraph_index: next_paragraph_index,
                            paragraph_chars: None,
                            skipped: true,
                            in_isolated_subtree: true,
                        },
                    )?;
                } else if skipped_math_depth > 0 {
                    skipped_math_depth += 1;
                    visitor.on_element(
                        &reader,
                        start,
                        namespace,
                        &local,
                        WordBodyContext {
                            paragraph_index: next_paragraph_index,
                            paragraph_chars: None,
                            skipped: true,
                            in_isolated_subtree: true,
                        },
                    )?;
                } else if namespace == NamespaceKind::Math
                    && (local == b"oMath" || local == b"oMathPara")
                {
                    if excluded_depth == 0
                        && instruction_depth == 0
                        && (run_hidden_stack.is_empty()
                            || !is_run_hidden(&run_hidden_stack, paragraph_style.as_deref()))
                    {
                        let inherited_hidden = (!run_hidden_stack.is_empty())
                            .then(|| is_run_hidden(&run_hidden_stack, paragraph_style.as_deref()));
                        math_capture = Some(BodyMathCapture {
                            start: event_start,
                            depth: 1,
                            paragraph_style: paragraph_style.clone(),
                            inherited_hidden,
                            inherited_xmlns: ns_stack.active_bindings_before_depth(xml_depth),
                        });
                    } else {
                        skipped_math_depth = 1;
                    }
                } else {
                    if namespace == NamespaceKind::Word {
                        match local.as_slice() {
                            b"r" if excluded_depth == 0 && instruction_depth == 0 => {
                                if paragraph_chars.is_some() {
                                    let inherited = run_hidden_stack
                                        .last()
                                        .map(|run| run.hidden(styles, paragraph_style.as_deref()));
                                    run_hidden_stack.push(RunVisibility {
                                        inherited,
                                        ..Default::default()
                                    });
                                }
                            }
                            b"pStyle" | b"rStyle" | b"vanish"
                                if excluded_depth == 0 && instruction_depth == 0 =>
                            {
                                let val = attribute_value(
                                    &reader,
                                    start,
                                    b"val",
                                    Some(NamespaceKind::Word),
                                    DOCUMENT_PART,
                                )?;
                                if local == b"pStyle" {
                                    if paragraph_chars.is_some() {
                                        paragraph_style = val;
                                    }
                                } else if let Some(run) = run_hidden_stack.last_mut() {
                                    if local == b"rStyle" {
                                        run.style = val;
                                    } else {
                                        run.direct = Some(on_off(val.as_deref()));
                                    }
                                }
                            }
                            b"p" if excluded_depth == 0 => {
                                if paragraph_depth != 0 || paragraph_chars.is_some() {
                                    return Err(DocxError::xml(
                                        DOCUMENT_PART,
                                        reader.buffer_position(),
                                        "nested w:p elements outside text boxes are not supported",
                                    ));
                                }
                                paragraph_style = None;
                                run_hidden_stack.clear();
                                paragraph_chars = Some(0);
                                paragraph_depth = 1;
                            }
                            b"del" | b"moveFrom" | b"rPrChange" | b"pPrChange" | b"tcPrChange"
                            | b"trPrChange" | b"tblPrChange" | b"rt" => excluded_depth += 1,
                            b"instrText" => instruction_depth += 1,
                            b"t" => text_depth += 1,
                            _ => {}
                        }
                    }
                    let skipped = excluded_depth > 0
                        || instruction_depth > 0
                        || is_run_hidden(&run_hidden_stack, paragraph_style.as_deref());
                    visitor.on_element(
                        &reader,
                        start,
                        namespace,
                        &local,
                        WordBodyContext {
                            paragraph_index: next_paragraph_index,
                            paragraph_chars: paragraph_chars.as_mut(),
                            skipped,
                            in_isolated_subtree: false,
                        },
                    )?;
                }
            }
            Event::Empty(ref start) => {
                let namespace = {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    classify_namespace(namespace)
                };
                let local = local_name(start);
                if fallback_depth > 0
                    || text_box_depth > 0
                    || math_capture.is_some()
                    || skipped_math_depth > 0
                {
                    visitor.on_element(
                        &reader,
                        start,
                        namespace,
                        &local,
                        WordBodyContext {
                            paragraph_index: next_paragraph_index,
                            paragraph_chars: None,
                            skipped: true,
                            in_isolated_subtree: true,
                        },
                    )?;
                } else if namespace == NamespaceKind::Math
                    && (local == b"oMath" || local == b"oMathPara")
                {
                    // 自闭合空公式无可见数学内容，安静跳过，不递增逻辑字符偏移。
                } else {
                    if namespace == NamespaceKind::Word {
                        match local.as_slice() {
                            b"p" if excluded_depth == 0 => {
                                if paragraph_depth != 0 || paragraph_chars.is_some() {
                                    return Err(DocxError::xml(
                                        DOCUMENT_PART,
                                        reader.buffer_position(),
                                        "nested w:p elements outside text boxes are not supported",
                                    ));
                                }
                                next_paragraph_index += 1;
                            }
                            b"pStyle" | b"rStyle" | b"vanish"
                                if excluded_depth == 0 && instruction_depth == 0 =>
                            {
                                let val = attribute_value(
                                    &reader,
                                    start,
                                    b"val",
                                    Some(NamespaceKind::Word),
                                    DOCUMENT_PART,
                                )?;
                                if local == b"pStyle" {
                                    if paragraph_chars.is_some() {
                                        paragraph_style = val;
                                    }
                                } else if let Some(run) = run_hidden_stack.last_mut() {
                                    if local == b"rStyle" {
                                        run.style = val;
                                    } else {
                                        run.direct = Some(on_off(val.as_deref()));
                                    }
                                }
                            }
                            b"tab" | b"br" | b"cr" | b"noBreakHyphen" | b"softHyphen"
                                if excluded_depth == 0
                                    && instruction_depth == 0
                                    && !is_run_hidden(
                                        &run_hidden_stack,
                                        paragraph_style.as_deref(),
                                    ) =>
                            {
                                if let Some(chars) = paragraph_chars.as_mut() {
                                    *chars = chars.saturating_add(1);
                                }
                            }
                            _ => {}
                        }
                    }
                    let skipped = excluded_depth > 0
                        || instruction_depth > 0
                        || is_run_hidden(&run_hidden_stack, paragraph_style.as_deref());
                    visitor.on_element(
                        &reader,
                        start,
                        namespace,
                        &local,
                        WordBodyContext {
                            paragraph_index: next_paragraph_index,
                            paragraph_chars: paragraph_chars.as_mut(),
                            skipped,
                            in_isolated_subtree: false,
                        },
                    )?;
                }
            }
            Event::End(ref end) => {
                let namespace = {
                    let (namespace, _) = reader.resolver().resolve_element(end.name());
                    classify_namespace(namespace)
                };
                let local = end.local_name().as_ref().to_vec();
                if fallback_depth > 0 {
                    if namespace == NamespaceKind::MarkupCompatibility && local == b"Fallback" {
                        fallback_depth = fallback_depth.saturating_sub(1);
                    }
                } else if text_box_depth > 0 {
                    if namespace == NamespaceKind::Word && local == b"txbxContent" {
                        text_box_depth = text_box_depth.saturating_sub(1);
                    }
                } else if let Some(capture) = math_capture.as_mut() {
                    capture.depth = capture.depth.saturating_sub(1);
                    if capture.depth == 0 {
                        let capture = math_capture.take().expect("math capture must exist");
                        let raw_slice = &xml[capture.start..event_end];
                        total_omml_xml_bytes = total_omml_xml_bytes.saturating_add(raw_slice.len());
                        if total_omml_xml_bytes > MAX_TOTAL_OMML_XML_BYTES {
                            return Err(DocxError::LimitExceeded {
                                resource: "total OMML XML bytes".to_owned(),
                                limit: MAX_TOTAL_OMML_XML_BYTES as u64,
                                actual: total_omml_xml_bytes as u64,
                            });
                        }
                        if omml_has_visible_content(
                            raw_slice,
                            styles,
                            capture.paragraph_style.as_deref(),
                            capture.inherited_hidden,
                            &capture.inherited_xmlns,
                        )? && let Some(chars) = paragraph_chars.as_mut()
                        {
                            *chars = chars.saturating_add(1);
                        }
                    }
                } else if skipped_math_depth > 0 {
                    skipped_math_depth = skipped_math_depth.saturating_sub(1);
                } else if namespace == NamespaceKind::Word {
                    match local.as_slice() {
                        b"r" if excluded_depth == 0 && instruction_depth == 0 => {
                            if paragraph_chars.is_some() {
                                run_hidden_stack.pop();
                            }
                        }
                        b"t" => text_depth = text_depth.saturating_sub(1),
                        b"instrText" => instruction_depth = instruction_depth.saturating_sub(1),
                        b"del" | b"moveFrom" | b"rPrChange" | b"pPrChange" | b"tcPrChange"
                        | b"trPrChange" | b"tblPrChange" | b"rt" => {
                            excluded_depth = excluded_depth.saturating_sub(1)
                        }
                        b"p" if excluded_depth == 0 => {
                            if paragraph_depth == 0 || paragraph_chars.take().is_none() {
                                return Err(DocxError::xml(
                                    DOCUMENT_PART,
                                    reader.buffer_position(),
                                    "w:p closing tag has no matching opening tag",
                                ));
                            }
                            run_hidden_stack.clear();
                            paragraph_style = None;
                            paragraph_depth -= 1;
                            next_paragraph_index += 1;
                        }
                        _ => {}
                    }
                }
                ns_stack.pop_depth(xml_depth);
                xml_depth = xml_depth.saturating_sub(1);
            }
            Event::Text(ref text)
                if math_capture.is_none()
                    && skipped_math_depth == 0
                    && fallback_depth == 0
                    && text_box_depth == 0
                    && text_depth > 0
                    && excluded_depth == 0
                    && instruction_depth == 0
                    && !is_run_hidden(&run_hidden_stack, paragraph_style.as_deref()) =>
            {
                if let Some(chars) = paragraph_chars.as_mut() {
                    let decoded = text.xml10_content().map_err(|error| {
                        DocxError::xml(DOCUMENT_PART, reader.error_position(), error)
                    })?;
                    *chars = chars.saturating_add(decoded.chars().count());
                }
            }
            Event::CData(ref text)
                if math_capture.is_none()
                    && skipped_math_depth == 0
                    && fallback_depth == 0
                    && text_box_depth == 0
                    && text_depth > 0
                    && excluded_depth == 0
                    && instruction_depth == 0
                    && !is_run_hidden(&run_hidden_stack, paragraph_style.as_deref()) =>
            {
                if let Some(chars) = paragraph_chars.as_mut() {
                    let decoded = text.xml10_content().map_err(|error| {
                        DocxError::xml(DOCUMENT_PART, reader.error_position(), error)
                    })?;
                    *chars = chars.saturating_add(decoded.chars().count());
                }
            }
            Event::GeneralRef(ref reference)
                if math_capture.is_none()
                    && skipped_math_depth == 0
                    && fallback_depth == 0
                    && text_box_depth == 0
                    && text_depth > 0
                    && excluded_depth == 0
                    && instruction_depth == 0
                    && !is_run_hidden(&run_hidden_stack, paragraph_style.as_deref()) =>
            {
                let _ = decode_reference(reference, DOCUMENT_PART, reader.buffer_position())?;
                if let Some(chars) = paragraph_chars.as_mut() {
                    *chars = chars.saturating_add(1);
                }
            }
            Event::DocType(_) => {
                return Err(DocxError::xml(
                    DOCUMENT_PART,
                    reader.buffer_position(),
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }

    if paragraph_chars.is_some()
        || paragraph_depth != 0
        || text_box_depth != 0
        || fallback_depth != 0
        || math_capture.is_some()
        || skipped_math_depth != 0
    {
        return Err(DocxError::xml(
            DOCUMENT_PART,
            reader.buffer_position(),
            "unterminated w:p element",
        ));
    }
    Ok(())
}
