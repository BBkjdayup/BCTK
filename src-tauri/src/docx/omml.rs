//! Bounded conversion of Word's editable OMML formula structures to LaTeX.
//!
//! Flattening all `m:t` nodes loses fraction bars, roots and scripts while
//! producing plausible-looking but mathematically different expressions.

use std::collections::HashMap;
#[cfg(test)]
use std::io::{Read, Seek};

use quick_xml::{
    events::{BytesStart, Event},
    name::ResolveResult,
    reader::NsReader,
};

use super::{
    DocxError, DocxResult,
    document::ParsedDocument,
    numbering::{RunStyle, RunVisibility},
    xml::{NamespaceBinding, NamespaceKind, classify_namespace, decode_reference, local_name},
};

#[cfg(test)]
use super::{
    DocxLimits,
    package::{ValidatedPackage, read_package_bytes},
};

const OMML_PART: &str = "word/document.xml OMML";
pub(crate) const MAX_SINGLE_OMML_XML_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_TOTAL_OMML_XML_BYTES: usize = 16 * 1024 * 1024;
const MAX_OMML_NODES: usize = 65_536;
const MAX_OMML_TEXT_BYTES: usize = 1024 * 1024;
const MAX_OMML_DEPTH: usize = 256;
const MAX_SINGLE_OMML_LATEX_BYTES: usize = 64 * 1024;
const MAX_TOTAL_OMML_LATEX_BYTES: usize = 4 * 1024 * 1024;
const MAX_OMML_CONTAINER_ITEMS: usize = 4_096;

/// 全链路 OMML -> LaTeX 输出字节预算器：在递归拼接与 `join` 前精确计费，
/// 同时约束单条公式输出上限（64 KiB）与整篇文档累计上限（4 MiB），杜绝 O(M × N) 内存放大。
struct OmmlRenderBudget<'a> {
    single_used: usize,
    total_used: &'a mut usize,
}

impl<'a> OmmlRenderBudget<'a> {
    fn new(total_used: &'a mut usize) -> Self {
        Self {
            single_used: 0,
            total_used,
        }
    }

    fn charge(&mut self, bytes: usize) -> DocxResult<()> {
        let next_single =
            self.single_used
                .checked_add(bytes)
                .ok_or_else(|| DocxError::LimitExceeded {
                    resource: "OMML LaTeX output".to_owned(),
                    limit: MAX_SINGLE_OMML_LATEX_BYTES as u64,
                    actual: u64::MAX,
                })?;
        if next_single > MAX_SINGLE_OMML_LATEX_BYTES {
            return Err(DocxError::LimitExceeded {
                resource: "OMML LaTeX output".to_owned(),
                limit: MAX_SINGLE_OMML_LATEX_BYTES as u64,
                actual: next_single as u64,
            });
        }
        let next_total =
            self.total_used
                .checked_add(bytes)
                .ok_or_else(|| DocxError::LimitExceeded {
                    resource: "total OMML LaTeX output".to_owned(),
                    limit: MAX_TOTAL_OMML_LATEX_BYTES as u64,
                    actual: u64::MAX,
                })?;
        if next_total > MAX_TOTAL_OMML_LATEX_BYTES {
            return Err(DocxError::LimitExceeded {
                resource: "total OMML LaTeX output".to_owned(),
                limit: MAX_TOTAL_OMML_LATEX_BYTES as u64,
                actual: next_total as u64,
            });
        }
        self.single_used = next_single;
        *self.total_used = next_total;
        Ok(())
    }

    fn charge_repeated(&mut self, count: usize, unit_bytes: usize) -> DocxResult<()> {
        if count == 0 || unit_bytes == 0 {
            return Ok(());
        }
        let total = count
            .checked_mul(unit_bytes)
            .ok_or_else(|| DocxError::LimitExceeded {
                resource: "OMML LaTeX output".to_owned(),
                limit: MAX_SINGLE_OMML_LATEX_BYTES as u64,
                actual: u64::MAX,
            })?;
        self.charge(total)
    }
}

/// 按 ECMA-376 `ST_Char` 规范校验 OMML 单字符属性（`begChr`/`endChr`/`sepChr`/`chr`），
/// 仅允许 0 或 1 个 Unicode 标量值，防止超长属性值经由分隔符或错误回显造成内存放大。
fn validate_omml_char_attr<'a>(value: &'a str, attr_name: &str) -> DocxResult<&'a str> {
    if value.chars().count() > 1 {
        return Err(invalid_omml(format!(
            "OMML {attr_name} exceeds single-character ST_Char limit"
        )));
    }
    Ok(value)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedEditableFormulaOccurrence {
    pub paragraph_index: usize,
    pub text_char_offset: usize,
    pub latex: String,
    pub source_kind: String,
    pub product_version: u8,
    pub product_subversion: u8,
}

#[cfg(test)]
pub fn read_omml_from_docx<R: Read + Seek>(
    source: R,
    limits: &DocxLimits,
) -> DocxResult<Vec<ExtractedEditableFormulaOccurrence>> {
    let bytes = read_package_bytes(source, limits)?;
    let parsed = ValidatedPackage::open(&bytes, limits)?.read_document()?;
    read_omml_from_document(&parsed)
}

pub(crate) fn read_omml_from_document(
    parsed: &ParsedDocument,
) -> DocxResult<Vec<ExtractedEditableFormulaOccurrence>> {
    let mut output = Vec::with_capacity(parsed.math_fragments.len());
    let mut total_latex_bytes = 0usize;
    for fragment in &parsed.math_fragments {
        let Some(latex) = omml_to_latex_with_styles_and_budget(
            &fragment.raw_xml,
            &parsed.styles,
            fragment.paragraph_style.as_deref(),
            fragment.inherited_hidden,
            &fragment.inherited_xmlns,
            &mut total_latex_bytes,
        )?
        else {
            continue;
        };
        let paragraph_index = fragment
            .paragraph_index
            .ok_or_else(|| invalid_omml("an OMML formula occurs outside a Word paragraph"))?;
        let text_char_offset = fragment
            .text_char_offset
            .ok_or_else(|| invalid_omml("an OMML formula does not have a visible text position"))?;
        output.push(ExtractedEditableFormulaOccurrence {
            paragraph_index,
            text_char_offset,
            latex,
            source_kind: "word_omml".to_owned(),
            product_version: 0,
            product_subversion: 0,
        });
    }
    Ok(output)
}

/// 判定一棵 OMML 子树是否包含有效的非空白可见数学文本。
///
/// 真实 Word 中对单个段落内公式设置隐藏时，不会把 `<m:oMath>` 包在 `<w:r>` 内，
/// 而是在其每个 `<m:r>`（或兼容第三方产出的 `<w:r>`）的 `<w:rPr>` 上写入 `<w:vanish/>` 或引用隐藏 `<w:rStyle>`。
/// 当整棵 OMML 没有任何未隐藏且包含非空白文本的 run（包括空 `<m:oMath></m:oMath>`、
/// 纯结构空壳 `<m:f><m:num/><m:den/></m:f>`、全隐藏 run、纯空白 run + 隐藏 run、或隐藏 `<w:r>`）时，
/// 返回 `Ok(false)`，供 `document.rs` / `images.rs` / `mathtype.rs` 统一安静跳过。
pub(crate) fn omml_has_visible_content(
    xml: &[u8],
    styles: &HashMap<String, RunStyle>,
    paragraph_style: Option<&str>,
    inherited_hidden: Option<bool>,
    inherited_xmlns: &[NamespaceBinding],
) -> DocxResult<bool> {
    let root = parse_omml_tree(xml, inherited_xmlns)?;
    Ok(has_visible_omml_text(
        &root,
        styles,
        paragraph_style,
        inherited_hidden,
    ))
}

/// 结合文档样式、外层显式可见性与命名空间绑定将 OMML 转换为 LaTeX；若公式不含任何可见数学内容则返回 `Ok(None)`。
#[cfg(test)]
pub(crate) fn omml_to_latex_with_styles(
    xml: &[u8],
    styles: &HashMap<String, RunStyle>,
    paragraph_style: Option<&str>,
    inherited_hidden: Option<bool>,
    inherited_xmlns: &[NamespaceBinding],
) -> DocxResult<Option<String>> {
    let mut total_latex_bytes = 0usize;
    omml_to_latex_with_styles_and_budget(
        xml,
        styles,
        paragraph_style,
        inherited_hidden,
        inherited_xmlns,
        &mut total_latex_bytes,
    )
}

fn omml_to_latex_with_styles_and_budget(
    xml: &[u8],
    styles: &HashMap<String, RunStyle>,
    paragraph_style: Option<&str>,
    inherited_hidden: Option<bool>,
    inherited_xmlns: &[NamespaceBinding],
    total_latex_bytes: &mut usize,
) -> DocxResult<Option<String>> {
    let root = parse_omml_tree(xml, inherited_xmlns)?;
    if !has_visible_omml_text(&root, styles, paragraph_style, inherited_hidden) {
        return Ok(None);
    }
    let mut budget = OmmlRenderBudget::new(total_latex_bytes);
    let latex = render_omml(
        &root,
        styles,
        paragraph_style,
        inherited_hidden,
        &mut budget,
    )?;
    if latex.trim().is_empty() {
        return Err(invalid_omml(
            "the OMML formula did not contain editable mathematical text",
        ));
    }
    Ok(Some(latex))
}

#[cfg(test)]
fn convert_omml_to_latex(xml: &[u8]) -> DocxResult<String> {
    omml_to_latex_with_styles(xml, &HashMap::new(), None, None, &[])?
        .ok_or_else(|| invalid_omml("the OMML formula did not contain editable mathematical text"))
}

fn wrap_omml_with_namespaces(xml: &[u8], inherited_xmlns: &[NamespaceBinding]) -> Option<Vec<u8>> {
    if inherited_xmlns.is_empty() {
        return None;
    }
    let mut wrapped = Vec::with_capacity(xml.len() + 256);
    wrapped.extend_from_slice(b"<_tk_omml_ctx");
    for binding in inherited_xmlns {
        if let Some(prefix) = &binding.prefix {
            if prefix.is_empty()
                || prefix.iter().any(|b| {
                    b.is_ascii_whitespace() || matches!(b, b'=' | b'"' | b'\'' | b'<' | b'>' | b'/')
                })
            {
                continue;
            }
            wrapped.extend_from_slice(b" xmlns:");
            wrapped.extend_from_slice(prefix);
        } else {
            wrapped.extend_from_slice(b" xmlns");
        }
        wrapped.extend_from_slice(b"=\"");
        for &byte in &binding.uri {
            match byte {
                b'&' => wrapped.extend_from_slice(b"&amp;"),
                b'"' => wrapped.extend_from_slice(b"&quot;"),
                b'<' => wrapped.extend_from_slice(b"&lt;"),
                b'>' => wrapped.extend_from_slice(b"&gt;"),
                other => wrapped.push(other),
            }
        }
        wrapped.push(b'"');
    }
    wrapped.push(b'>');
    wrapped.extend_from_slice(xml);
    wrapped.extend_from_slice(b"</_tk_omml_ctx>");
    Some(wrapped)
}

fn parse_omml_tree(xml: &[u8], inherited_xmlns: &[NamespaceBinding]) -> DocxResult<OmmlNode> {
    if xml.len() > MAX_SINGLE_OMML_XML_BYTES {
        return Err(DocxError::LimitExceeded {
            resource: "single OMML XML fragment".to_owned(),
            limit: MAX_SINGLE_OMML_XML_BYTES as u64,
            actual: xml.len() as u64,
        });
    }
    let wrapped = wrap_omml_with_namespaces(xml, inherited_xmlns);
    let fallback_unknown_w = wrapped.is_none();
    let wrapper_overhead = usize::from(wrapped.is_some());
    let max_nodes = MAX_OMML_NODES + wrapper_overhead;
    let max_depth = MAX_OMML_DEPTH + wrapper_overhead;
    let source = wrapped.as_deref().unwrap_or(xml);

    let mut reader = NsReader::from_reader(source);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut stack = Vec::<OmmlNode>::new();
    let mut root = None;
    let mut node_count = 0usize;
    let mut total_text_bytes = 0usize;

    let charge_node = |count: &mut usize| -> DocxResult<()> {
        *count = count.saturating_add(1);
        if *count > max_nodes {
            return Err(DocxError::LimitExceeded {
                resource: "OMML AST nodes".to_owned(),
                limit: MAX_OMML_NODES as u64,
                actual: count.saturating_sub(wrapper_overhead) as u64,
            });
        }
        Ok(())
    };
    let charge_text = |used: &mut usize, added: usize| -> DocxResult<()> {
        *used = used.saturating_add(added);
        if *used > MAX_OMML_TEXT_BYTES {
            return Err(DocxError::LimitExceeded {
                resource: "OMML text content".to_owned(),
                limit: MAX_OMML_TEXT_BYTES as u64,
                actual: *used as u64,
            });
        }
        Ok(())
    };

    loop {
        let position = reader.buffer_position();
        match reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(OMML_PART, reader.error_position(), error))?
        {
            Event::Start(ref start) => {
                charge_node(&mut node_count)?;
                if stack.len() >= max_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: "OMML XML depth".to_owned(),
                        limit: MAX_OMML_DEPTH as u64,
                        actual: (stack.len() + 1).saturating_sub(wrapper_overhead) as u64,
                    });
                }
                stack.push(OmmlNode::from_start(&reader, start, fallback_unknown_w)?);
            }
            Event::End(ref end) => {
                let node = stack
                    .pop()
                    .ok_or_else(|| invalid_omml("unexpected closing tag"))?;
                if node.name.as_bytes() != end.local_name().as_ref() {
                    return Err(invalid_omml("mismatched OMML closing tag"));
                }
                append_node(&mut stack, &mut root, node)?;
            }
            Event::Empty(ref start) => {
                charge_node(&mut node_count)?;
                append_node(
                    &mut stack,
                    &mut root,
                    OmmlNode::from_start(&reader, start, fallback_unknown_w)?,
                )?;
            }
            Event::Text(ref text) => {
                let decoded = text
                    .xml10_content()
                    .map_err(|error| DocxError::xml(OMML_PART, position, error))?;
                if let Some(node) = stack.last_mut() {
                    charge_text(&mut total_text_bytes, decoded.len())?;
                    node.text.push_str(&decoded);
                }
            }
            Event::CData(ref text) => {
                let decoded = text
                    .xml10_content()
                    .map_err(|error| DocxError::xml(OMML_PART, position, error))?;
                if let Some(node) = stack.last_mut() {
                    charge_text(&mut total_text_bytes, decoded.len())?;
                    node.text.push_str(&decoded);
                }
            }
            Event::GeneralRef(ref reference) => {
                if let Some(node) = stack.last_mut() {
                    let ch = decode_reference(reference, OMML_PART, position)?;
                    charge_text(&mut total_text_bytes, ch.len_utf8())?;
                    node.text.push(ch);
                }
            }
            Event::DocType(_) => {
                return Err(DocxError::xml(
                    OMML_PART,
                    position,
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }

    if !stack.is_empty() {
        return Err(invalid_omml("unclosed OMML element"));
    }
    let parsed_root = root.ok_or_else(|| invalid_omml("missing OMML root"))?;
    if wrapped.is_some() {
        let mut children = parsed_root.children.into_iter();
        let actual = children
            .next()
            .ok_or_else(|| invalid_omml("missing OMML root"))?;
        if children.next().is_some() {
            return Err(invalid_omml("multiple OMML roots"));
        }
        Ok(actual)
    } else {
        Ok(parsed_root)
    }
}

#[derive(Debug)]
struct OmmlNode {
    is_word: bool,
    name: String,
    value: Option<String>,
    text: String,
    children: Vec<OmmlNode>,
}

impl OmmlNode {
    fn from_start(
        reader: &NsReader<&[u8]>,
        start: &BytesStart<'_>,
        fallback_unknown_w: bool,
    ) -> DocxResult<Self> {
        let (namespace, _) = reader.resolver().resolve_element(start.name());
        // 完整文档解析时已通过外层命名空间上下文精确绑定前缀（兼容任意自定义前缀如 xmlns:wml）；
        // 仅在孤立片段无外层命名空间声明时兼容未内联的 w: 前缀。
        let is_word = classify_namespace(namespace.clone()) == NamespaceKind::Word
            || (fallback_unknown_w
                && matches!(&namespace, ResolveResult::Unknown(prefix) if prefix.as_slice() == b"w"));
        let name = String::from_utf8(local_name(start))
            .map_err(|_| invalid_omml("invalid OMML element name"))?;
        let mut value = None;
        let mut fallback_value = None;
        for attribute in start.attributes() {
            let attribute = attribute.map_err(|error| invalid_omml(error.to_string()))?;
            if attribute.key.local_name().as_ref() == b"val" {
                #[allow(deprecated)]
                let decoded = attribute
                    .decode_and_unescape_value(start.decoder())
                    .map_err(|error| invalid_omml(error.to_string()))?
                    .into_owned();
                let (attr_ns, _) = reader.resolver().resolve_attribute(attribute.key);
                let attr_kind = classify_namespace(attr_ns.clone());
                let matches_expected = if is_word {
                    attr_kind == NamespaceKind::Word
                        || attr_kind == NamespaceKind::Unbound
                        || (fallback_unknown_w
                            && matches!(&attr_ns, ResolveResult::Unknown(prefix) if prefix.as_slice() == b"w"))
                } else {
                    attr_kind == NamespaceKind::Math
                        || attr_kind == NamespaceKind::Unbound
                        || matches!(&attr_ns, ResolveResult::Unknown(prefix) if prefix.as_slice() == b"m")
                };
                if matches_expected {
                    value = Some(decoded);
                } else if fallback_value.is_none() {
                    fallback_value = Some(decoded);
                }
            }
        }
        let resolved_value = value.or(fallback_value);
        // 在解析阶段即对所有 OMML ST_Char 属性元素强制单字符校验，防止恶意超长属性进入 AST 或被隐藏节点吞掉。
        if !is_word
            && matches!(name.as_str(), "begChr" | "endChr" | "sepChr" | "chr")
            && let Some(val) = resolved_value.as_deref()
        {
            validate_omml_char_attr(val, &name)?;
        }
        Ok(Self {
            is_word,
            name,
            value: resolved_value,
            text: String::new(),
            children: Vec::new(),
        })
    }

    fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|child| child.name == name)
    }

    fn required_child(&self, name: &str) -> DocxResult<&Self> {
        self.child(name)
            .ok_or_else(|| invalid_omml(format!("{} is missing {name}", self.name)))
    }
}

fn is_hidden_math_run(
    node: &OmmlNode,
    styles: &HashMap<String, RunStyle>,
    paragraph_style: Option<&str>,
    inherited_hidden: Option<bool>,
) -> bool {
    let mut visibility = RunVisibility {
        inherited: inherited_hidden,
        ..Default::default()
    };
    for r_pr in node
        .children
        .iter()
        .filter(|child| child.is_word && child.name == "rPr")
    {
        for prop in &r_pr.children {
            if !prop.is_word {
                continue;
            }
            if prop.name == "rStyle" {
                visibility.style = prop.value.clone();
            } else if prop.name == "vanish" {
                visibility.direct = Some(omml_on_off(Some(prop), true));
            }
        }
    }
    visibility.hidden(styles, paragraph_style)
}

/// 判断 `<m:nary>` 算符本身（由 `<m:naryPr>/<m:ctrlPr>` 及段落/外层继承可见性决定）是否隐藏。
fn is_nary_operator_hidden(
    node: &OmmlNode,
    styles: &HashMap<String, RunStyle>,
    paragraph_style: Option<&str>,
    inherited_hidden: Option<bool>,
) -> bool {
    node.child("naryPr")
        .and_then(|p| p.child("ctrlPr"))
        .map_or_else(
            || {
                RunVisibility {
                    inherited: inherited_hidden,
                    ..Default::default()
                }
                .hidden(styles, paragraph_style)
            },
            |ctrl_pr| is_hidden_math_run(ctrl_pr, styles, paragraph_style, inherited_hidden),
        )
}

/// 递归检测 OMML 子树中是否存在可见数学内容或需由 `render_omml` 显式报错的未支持 run 子元素，
/// 与 `render_omml` 对 `"rad"`、`"nary"`、`"r"`、`"t"` 的语义保持严格对称。
fn has_visible_omml_text(
    node: &OmmlNode,
    styles: &HashMap<String, RunStyle>,
    paragraph_style: Option<&str>,
    inherited_hidden: Option<bool>,
) -> bool {
    if node.name.ends_with("Pr") {
        return false;
    }
    if node.name == "rad" {
        let hide_degree = omml_on_off(node.child("radPr").and_then(|p| p.child("degHide")), true);
        return node.children.iter().any(|child| {
            if child.name.ends_with("Pr") || (hide_degree && child.name == "deg") {
                return false;
            }
            has_visible_omml_text(child, styles, paragraph_style, inherited_hidden)
        });
    }
    if node.name == "nary" {
        if !is_nary_operator_hidden(node, styles, paragraph_style, inherited_hidden) {
            return true;
        }
        // 当算符本身隐藏时，render_omml 仅渲染可见的 <m:e> 内容（不输出算符与孤立上下标），
        // 此处仅检查 <m:e> 保持 100% 严格等价。
        return node.child("e").is_some_and(|body| {
            has_visible_omml_text(body, styles, paragraph_style, inherited_hidden)
        });
    }
    if node.name == "r" {
        if is_hidden_math_run(node, styles, paragraph_style, inherited_hidden) {
            return false;
        }
        return node.children.iter().any(|child| {
            if child.name.ends_with("Pr") {
                return false;
            }
            if child.name != "t" {
                return true;
            }
            has_visible_omml_text(child, styles, paragraph_style, inherited_hidden)
        });
    }
    if node.name == "t" {
        return !node.text.trim().is_empty();
    }
    node.children
        .iter()
        .any(|child| has_visible_omml_text(child, styles, paragraph_style, inherited_hidden))
}

fn append_node(
    stack: &mut [OmmlNode],
    root: &mut Option<OmmlNode>,
    node: OmmlNode,
) -> DocxResult<()> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(node);
    } else if root.replace(node).is_some() {
        return Err(invalid_omml("multiple OMML roots"));
    }
    Ok(())
}

fn render_children(
    node: &OmmlNode,
    styles: &HashMap<String, RunStyle>,
    paragraph_style: Option<&str>,
    inherited_hidden: Option<bool>,
    budget: &mut OmmlRenderBudget<'_>,
) -> DocxResult<String> {
    let mut output = String::new();
    for child in &node.children {
        let part = render_omml(child, styles, paragraph_style, inherited_hidden, budget)?;
        if ends_in_control_word(&output)
            && part
                .starts_with(|character: char| character.is_ascii_alphabetic() || character == '\\')
        {
            budget.charge(1)?;
            output.push(' ');
        }
        output.push_str(&part);
    }
    Ok(output)
}

fn ends_in_control_word(text: &str) -> bool {
    let letters = text
        .chars()
        .rev()
        .take_while(char::is_ascii_alphabetic)
        .count();
    letters > 0 && text.chars().rev().nth(letters) == Some('\\')
}

fn script_base(base: String, budget: &mut OmmlRenderBudget<'_>) -> DocxResult<String> {
    if base.chars().count() == 1 {
        Ok(base)
    } else {
        budget.charge(2)?;
        Ok(format!("{{{base}}}"))
    }
}

fn delimiter(value: &str) -> String {
    match value {
        "" => ".".to_owned(),
        "{" => r"\{".to_owned(),
        "}" => r"\}".to_owned(),
        "‖" | "∥" => r"\|".to_owned(),
        "⟨" | "〈" => r"\langle ".to_owned(),
        "⟩" | "〉" => r"\rangle ".to_owned(),
        "⌊" => r"\lfloor ".to_owned(),
        "⌋" => r"\rfloor ".to_owned(),
        "⌈" => r"\lceil ".to_owned(),
        "⌉" => r"\rceil ".to_owned(),
        other => other.to_owned(),
    }
}

fn omml_on_off(node: Option<&OmmlNode>, default_if_present: bool) -> bool {
    match node {
        None => false,
        Some(n) => match n.value.as_deref() {
            None => default_if_present,
            Some("0" | "false" | "off") => false,
            Some(_) => true,
        },
    }
}

fn nary_operator_latex(chr: &str) -> DocxResult<String> {
    let chr = validate_omml_char_attr(chr, "nary chr")?;
    Ok(match chr {
        "∑" => r"\sum".to_owned(),
        "∏" => r"\prod".to_owned(),
        "∐" => r"\coprod".to_owned(),
        "∫" => r"\int".to_owned(),
        "∬" => r"\iint".to_owned(),
        "∭" => r"\iiint".to_owned(),
        "∮" => r"\oint".to_owned(),
        "⋃" => r"\bigcup".to_owned(),
        "⋂" => r"\bigcap".to_owned(),
        "⋁" => r"\bigvee".to_owned(),
        "⋀" => r"\bigwedge".to_owned(),
        "⨁" => r"\bigoplus".to_owned(),
        "⨂" => r"\bigotimes".to_owned(),
        "⨀" => r"\bigodot".to_owned(),
        "⨆" => r"\bigsqcup".to_owned(),
        "⨄" => r"\biguplus".to_owned(),
        "⨅" => r"\bigsqcap".to_owned(),
        other => return Err(invalid_omml(format!("unsupported nary operator: {other}"))),
    })
}

fn accent_command(chr: &str) -> DocxResult<&'static str> {
    let chr = validate_omml_char_attr(chr, "acc chr")?;
    match chr {
        "\u{0302}" | "^" => Ok(r"\hat"),
        "\u{0303}" | "~" => Ok(r"\tilde"),
        "\u{0304}" | "¯" => Ok(r"\bar"),
        "\u{0307}" | "˙" => Ok(r"\dot"),
        "\u{0308}" | "¨" => Ok(r"\ddot"),
        "\u{20db}" => Ok(r"\dddot"),
        "\u{0301}" | "´" => Ok(r"\acute"),
        "\u{0300}" | "`" => Ok(r"\grave"),
        "\u{0306}" | "˘" => Ok(r"\breve"),
        "\u{030c}" | "ˇ" => Ok(r"\check"),
        "\u{030a}" | "˚" => Ok(r"\mathring"),
        "\u{20d7}" | "→" => Ok(r"\vec"),
        "\u{20d6}" | "←" => Ok(r"\overleftarrow"),
        "\u{20e1}" | "↔" => Ok(r"\overleftrightarrow"),
        other => Err(invalid_omml(format!(
            "unsupported accent character: {other}"
        ))),
    }
}

fn render_omml(
    node: &OmmlNode,
    styles: &HashMap<String, RunStyle>,
    paragraph_style: Option<&str>,
    inherited_hidden: Option<bool>,
    budget: &mut OmmlRenderBudget<'_>,
) -> DocxResult<String> {
    if matches!(
        node.name.as_str(),
        "f" | "rad"
            | "sSup"
            | "sSub"
            | "sSubSup"
            | "nary"
            | "acc"
            | "bar"
            | "groupChr"
            | "limLow"
            | "limUpp"
            | "m"
            | "d"
    ) && !has_visible_omml_text(node, styles, paragraph_style, inherited_hidden)
    {
        return Ok(String::new());
    }
    match node.name.as_str() {
        "oMath" | "oMathPara" | "e" | "num" | "den" | "sup" | "sub" | "deg" | "lim" | "fName"
        | "mr" => render_children(node, styles, paragraph_style, inherited_hidden, budget),
        "r" => {
            if is_hidden_math_run(node, styles, paragraph_style, inherited_hidden) {
                Ok(String::new())
            } else {
                render_children(node, styles, paragraph_style, inherited_hidden, budget)
            }
        }
        "t" => unicode_math_text_to_latex_budgeted(&node.text, budget),
        "f" => {
            let numerator = render_omml(
                node.required_child("num")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            let denominator = render_omml(
                node.required_child("den")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            let kind = node
                .child("fPr")
                .and_then(|p| p.child("type"))
                .and_then(|p| p.value.as_deref())
                .unwrap_or("bar");
            match kind {
                "bar" => {
                    budget.charge(r"\frac{}{}".len())?;
                    Ok(format!(r"\frac{{{numerator}}}{{{denominator}}}"))
                }
                "noBar" => {
                    budget.charge(r"\genfrac{}{}{0pt}{}{}{}".len())?;
                    Ok(format!(
                        r"\genfrac{{}}{{}}{{0pt}}{{}}{{{numerator}}}{{{denominator}}}"
                    ))
                }
                "lin" | "skw" => {
                    budget.charge("{}/{}".len())?;
                    Ok(format!(r"{{{numerator}}}/{{{denominator}}}"))
                }
                other => Err(invalid_omml(format!("unsupported fraction type: {other}"))),
            }
        }
        "rad" => {
            let radicand = render_omml(
                node.required_child("e")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            let hide_degree =
                omml_on_off(node.child("radPr").and_then(|p| p.child("degHide")), true);
            if hide_degree {
                budget.charge(r"\sqrt{}".len())?;
                return Ok(format!(r"\sqrt{{{radicand}}}"));
            }
            let degree = node
                .child("deg")
                .map(|child| render_omml(child, styles, paragraph_style, inherited_hidden, budget))
                .transpose()?
                .unwrap_or_default();
            if degree.trim().is_empty() {
                budget.charge(r"\sqrt{}".len())?;
                Ok(format!(r"\sqrt{{{radicand}}}"))
            } else {
                budget.charge(r"\sqrt[]{}".len())?;
                Ok(format!(r"\sqrt[{degree}]{{{radicand}}}"))
            }
        }
        "sSup" => {
            let base = script_base(
                render_omml(
                    node.required_child("e")?,
                    styles,
                    paragraph_style,
                    inherited_hidden,
                    budget,
                )?,
                budget,
            )?;
            let sup = render_omml(
                node.required_child("sup")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            budget.charge("^{}".len())?;
            Ok(format!("{base}^{{{sup}}}"))
        }
        "sSub" => {
            let base = script_base(
                render_omml(
                    node.required_child("e")?,
                    styles,
                    paragraph_style,
                    inherited_hidden,
                    budget,
                )?,
                budget,
            )?;
            let sub = render_omml(
                node.required_child("sub")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            budget.charge("_{}".len())?;
            Ok(format!("{base}_{{{sub}}}"))
        }
        "sSubSup" => {
            let base = script_base(
                render_omml(
                    node.required_child("e")?,
                    styles,
                    paragraph_style,
                    inherited_hidden,
                    budget,
                )?,
                budget,
            )?;
            let sub = render_omml(
                node.required_child("sub")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            let sup = render_omml(
                node.required_child("sup")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            budget.charge("_{}^{}".len())?;
            Ok(format!("{base}_{{{sub}}}^{{{sup}}}"))
        }
        "nary" => {
            if is_nary_operator_hidden(node, styles, paragraph_style, inherited_hidden) {
                return render_omml(
                    node.required_child("e")?,
                    styles,
                    paragraph_style,
                    inherited_hidden,
                    budget,
                );
            }
            let props = node.child("naryPr");
            let chr = props
                .and_then(|p| p.child("chr"))
                .and_then(|v| v.value.as_deref())
                .unwrap_or("∫");
            let sub_hide = omml_on_off(props.and_then(|p| p.child("subHide")), true);
            let sup_hide = omml_on_off(props.and_then(|p| p.child("supHide")), true);
            let mut out = nary_operator_latex(chr)?;
            budget.charge(out.len())?;
            if !sub_hide && let Some(sub) = node.child("sub") {
                let sub_latex =
                    render_omml(sub, styles, paragraph_style, inherited_hidden, budget)?;
                if !sub_latex.trim().is_empty() {
                    budget.charge("_{}".len())?;
                    out.push_str(&format!("_{{{sub_latex}}}"));
                }
            }
            if !sup_hide && let Some(sup) = node.child("sup") {
                let sup_latex =
                    render_omml(sup, styles, paragraph_style, inherited_hidden, budget)?;
                if !sup_latex.trim().is_empty() {
                    budget.charge("^{}".len())?;
                    out.push_str(&format!("^{{{sup_latex}}}"));
                }
            }
            let body = render_omml(
                node.required_child("e")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            if !body.is_empty() {
                if ends_in_control_word(&out)
                    && body.starts_with(|c: char| c.is_ascii_alphabetic() || c == '\\')
                {
                    budget.charge(1)?;
                    out.push(' ');
                }
                out.push_str(&body);
            }
            Ok(out)
        }
        "acc" => {
            let chr = node
                .child("accPr")
                .and_then(|p| p.child("chr"))
                .and_then(|v| v.value.as_deref())
                .unwrap_or("\u{0302}");
            let cmd = accent_command(chr)?;
            let base = render_omml(
                node.required_child("e")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            budget.charge(cmd.len() + 2)?;
            Ok(format!("{cmd}{{{base}}}"))
        }
        "bar" => {
            let pos = node
                .child("barPr")
                .and_then(|p| p.child("pos"))
                .and_then(|v| v.value.as_deref())
                .unwrap_or("top");
            let base = render_omml(
                node.required_child("e")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            match pos {
                "top" => {
                    budget.charge(r"\overline{}".len())?;
                    Ok(format!(r"\overline{{{base}}}"))
                }
                "bot" => {
                    budget.charge(r"\underline{}".len())?;
                    Ok(format!(r"\underline{{{base}}}"))
                }
                other => Err(invalid_omml(format!("unsupported bar position: {other}"))),
            }
        }
        "box" => render_omml(
            node.required_child("e")?,
            styles,
            paragraph_style,
            inherited_hidden,
            budget,
        ),
        "groupChr" => {
            let props = node.child("groupChrPr");
            let chr = props
                .and_then(|p| p.child("chr"))
                .and_then(|v| v.value.as_deref())
                .unwrap_or("⏟");
            let chr = validate_omml_char_attr(chr, "groupChr chr")?;
            let base = render_omml(
                node.required_child("e")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            match chr {
                "⏞" | "\u{fe37}" => {
                    budget.charge(r"\overbrace{}".len())?;
                    Ok(format!(r"\overbrace{{{base}}}"))
                }
                "⏟" | "\u{fe38}" => {
                    budget.charge(r"\underbrace{}".len())?;
                    Ok(format!(r"\underbrace{{{base}}}"))
                }
                other => Err(invalid_omml(format!("unsupported groupChr: {other}"))),
            }
        }
        "limLow" => {
            let base = render_omml(
                node.required_child("e")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            let lim = render_omml(
                node.required_child("lim")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            let trimmed = base.trim();
            if matches!(
                trimmed,
                "lim" | "max" | "min" | "inf" | "sup" | "det" | "gcd"
            ) {
                budget.charge(r"\_{}".len())?;
                Ok(format!(r"\{trimmed}_{{{lim}}}"))
            } else {
                budget.charge(r"\underset{}{}".len())?;
                Ok(format!(r"\underset{{{lim}}}{{{base}}}"))
            }
        }
        "limUpp" => {
            let base = render_omml(
                node.required_child("e")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            let lim = render_omml(
                node.required_child("lim")?,
                styles,
                paragraph_style,
                inherited_hidden,
                budget,
            )?;
            budget.charge(r"\overset{}{}".len())?;
            Ok(format!(r"\overset{{{lim}}}{{{base}}}"))
        }
        "func" => {
            node.required_child("fName")?;
            node.required_child("e")?;
            render_children(node, styles, paragraph_style, inherited_hidden, budget)
        }
        "m" => {
            let row_nodes: Vec<&OmmlNode> = node
                .children
                .iter()
                .filter(|child| child.name == "mr")
                .collect();
            if row_nodes.len() > MAX_OMML_CONTAINER_ITEMS {
                return Err(DocxError::LimitExceeded {
                    resource: "OMML matrix rows".to_owned(),
                    limit: MAX_OMML_CONTAINER_ITEMS as u64,
                    actual: row_nodes.len() as u64,
                });
            }
            let mut total_cells = 0usize;
            let mut total_col_seps = 0usize;
            let mut row_cells_list = Vec::with_capacity(row_nodes.len());
            for row in &row_nodes {
                let cell_nodes: Vec<&OmmlNode> = row
                    .children
                    .iter()
                    .filter(|child| child.name == "e")
                    .collect();
                if cell_nodes.len() > MAX_OMML_CONTAINER_ITEMS {
                    return Err(DocxError::LimitExceeded {
                        resource: "OMML matrix row cells".to_owned(),
                        limit: MAX_OMML_CONTAINER_ITEMS as u64,
                        actual: cell_nodes.len() as u64,
                    });
                }
                total_cells = total_cells.saturating_add(cell_nodes.len());
                if total_cells > MAX_OMML_CONTAINER_ITEMS {
                    return Err(DocxError::LimitExceeded {
                        resource: "OMML matrix cells".to_owned(),
                        limit: MAX_OMML_CONTAINER_ITEMS as u64,
                        actual: total_cells as u64,
                    });
                }
                total_col_seps = total_col_seps.saturating_add(cell_nodes.len().saturating_sub(1));
                row_cells_list.push(cell_nodes);
            }
            // 在渲染单元格与 join 拼接前先按总行列分隔符及矩阵包裹精确计费。
            budget.charge(r"\begin{matrix}\end{matrix}".len())?;
            budget.charge_repeated(row_nodes.len().saturating_sub(1), r" \\ ".len())?;
            budget.charge_repeated(total_col_seps, " & ".len())?;

            let mut rows = Vec::with_capacity(row_cells_list.len());
            for cell_nodes in row_cells_list {
                let mut cells = Vec::with_capacity(cell_nodes.len());
                for cell in cell_nodes {
                    cells.push(render_omml(
                        cell,
                        styles,
                        paragraph_style,
                        inherited_hidden,
                        budget,
                    )?);
                }
                rows.push(cells.join(" & "));
            }
            Ok(format!(
                r"\begin{{matrix}}{}\end{{matrix}}",
                rows.join(r" \\ ")
            ))
        }
        "d" => {
            let properties = node.child("dPr");
            let left = validate_omml_char_attr(
                properties
                    .and_then(|p| p.child("begChr"))
                    .and_then(|v| v.value.as_deref())
                    .unwrap_or("("),
                "begChr",
            )?;
            let right = validate_omml_char_attr(
                properties
                    .and_then(|p| p.child("endChr"))
                    .and_then(|v| v.value.as_deref())
                    .unwrap_or(")"),
                "endChr",
            )?;
            let separator = validate_omml_char_attr(
                properties
                    .and_then(|p| p.child("sepChr"))
                    .and_then(|v| v.value.as_deref())
                    .unwrap_or("|"),
                "sepChr",
            )?;
            let entry_nodes: Vec<&OmmlNode> = node
                .children
                .iter()
                .filter(|child| child.name == "e")
                .collect();
            if entry_nodes.len() > MAX_OMML_CONTAINER_ITEMS {
                return Err(DocxError::LimitExceeded {
                    resource: "OMML delimiter items".to_owned(),
                    limit: MAX_OMML_CONTAINER_ITEMS as u64,
                    actual: entry_nodes.len() as u64,
                });
            }
            let left_latex = delimiter(left);
            let right_latex = delimiter(right);
            let sep_latex = if separator.is_empty() {
                String::new()
            } else {
                delimiter(separator)
            };
            // 在渲染子项与 join 拼接前先按精确分隔符重复字节和定界符包裹字节计费。
            budget
                .charge(r"\left".len() + left_latex.len() + r"\right".len() + right_latex.len())?;
            budget.charge_repeated(entry_nodes.len().saturating_sub(1), sep_latex.len())?;

            let mut entries = Vec::with_capacity(entry_nodes.len());
            for entry in entry_nodes {
                entries.push(render_omml(
                    entry,
                    styles,
                    paragraph_style,
                    inherited_hidden,
                    budget,
                )?);
            }
            let joined = if sep_latex.is_empty() {
                entries.join("")
            } else {
                entries.join(&sep_latex)
            };
            Ok(format!(r"\left{left_latex}{joined}\right{right_latex}"))
        }
        name if name.ends_with("Pr")
            || matches!(
                name,
                "degHide"
                    | "begChr"
                    | "endChr"
                    | "sepChr"
                    | "chr"
                    | "limLoc"
                    | "subHide"
                    | "supHide"
                    | "pos"
            ) =>
        {
            Ok(String::new())
        }
        name => Err(invalid_omml(format!("unsupported OMML element: {name}"))),
    }
}

pub(crate) fn unicode_math_text_to_latex(text: &str) -> String {
    let mut unlimited = 0usize;
    let mut output = String::with_capacity(text.len());
    let _ = write_unicode_math_text_to_latex(text, &mut output, None, &mut unlimited);
    output.trim().to_owned()
}

fn unicode_math_text_to_latex_budgeted(
    text: &str,
    budget: &mut OmmlRenderBudget<'_>,
) -> DocxResult<String> {
    let mut dummy = 0usize;
    let cap = text.len().min(MAX_SINGLE_OMML_LATEX_BYTES);
    let mut output = String::with_capacity(cap);
    write_unicode_math_text_to_latex(text, &mut output, Some(budget), &mut dummy)?;
    Ok(output.trim().to_owned())
}

fn write_unicode_math_text_to_latex(
    text: &str,
    output: &mut String,
    mut budget: Option<&mut OmmlRenderBudget<'_>>,
    _unused: &mut usize,
) -> DocxResult<()> {
    let mut push_str = |buf: &mut String, s: &str| -> DocxResult<()> {
        if let Some(b) = budget.as_deref_mut() {
            b.charge(s.len())?;
        }
        buf.push_str(s);
        Ok(())
    };
    let mut byte_index = 0usize;
    let mut prev_is_ascii_alpha = false;

    while byte_index < text.len() {
        let remaining = &text[byte_index..];
        if !prev_is_ascii_alpha
            && let Some((name, latex)) = [
                ("arcsin", r"\arcsin "),
                ("arccos", r"\arccos "),
                ("arctan", r"\arctan "),
                ("sin", r"\sin "),
                ("cos", r"\cos "),
                ("tan", r"\tan "),
                ("log", r"\log "),
                ("ln", r"\ln "),
            ]
            .into_iter()
            .find(|(name, _)| {
                remaining.strip_prefix(name).is_some_and(|after| {
                    after
                        .chars()
                        .next()
                        .is_none_or(|next| !next.is_ascii_alphabetic())
                })
            })
        {
            push_str(output, latex)?;
            byte_index += name.len();
            prev_is_ascii_alpha = true;
            continue;
        }

        let Some(character) = remaining.chars().next() else {
            break;
        };
        match character {
            ' ' | '\t' | '\r' | '\n' => {
                let mut ws_chars = 0usize;
                let mut ws_bytes = 0usize;
                for ch in remaining.chars() {
                    if ch.is_whitespace() {
                        ws_chars += 1;
                        ws_bytes += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                if ws_chars >= 2 {
                    push_str(output, r"\quad ")?;
                } else if !output.ends_with(' ') {
                    push_str(output, " ")?;
                }
                byte_index += ws_bytes;
                prev_is_ascii_alpha = false;
                continue;
            }
            '⊿' | '△' => push_str(output, r"\triangle ")?,
            'α' => push_str(output, r"\alpha ")?,
            'β' => push_str(output, r"\beta ")?,
            'γ' => push_str(output, r"\gamma ")?,
            'δ' => push_str(output, r"\delta ")?,
            'θ' => push_str(output, r"\theta ")?,
            'λ' => push_str(output, r"\lambda ")?,
            'μ' => push_str(output, r"\mu ")?,
            'π' => push_str(output, r"\pi ")?,
            'ρ' => push_str(output, r"\rho ")?,
            'σ' => push_str(output, r"\sigma ")?,
            'φ' => push_str(output, r"\varphi ")?,
            'ω' => push_str(output, r"\omega ")?,
            'Γ' => push_str(output, r"\Gamma ")?,
            'Δ' => push_str(output, r"\Delta ")?,
            'Θ' => push_str(output, r"\Theta ")?,
            'Λ' => push_str(output, r"\Lambda ")?,
            'Π' => push_str(output, r"\Pi ")?,
            'Σ' => push_str(output, r"\Sigma ")?,
            'Φ' => push_str(output, r"\Phi ")?,
            'Ω' => push_str(output, r"\Omega ")?,
            '−' | '–' | '﹣' => push_str(output, "-")?,
            '（' => push_str(output, "(")?,
            '）' => push_str(output, ")")?,
            '＞' => push_str(output, ">")?,
            '＜' => push_str(output, "<")?,
            '×' => push_str(output, r"\times ")?,
            '÷' => push_str(output, r"\div ")?,
            '±' => push_str(output, r"\pm ")?,
            '·' | '⋅' => push_str(output, r"\cdot ")?,
            '∞' => push_str(output, r"\infty ")?,
            '∠' => push_str(output, r"\angle ")?,
            '∈' => push_str(output, r"\in ")?,
            '∉' => push_str(output, r"\notin ")?,
            '≤' => push_str(output, r"\le ")?,
            '≥' => push_str(output, r"\ge ")?,
            '≠' => push_str(output, r"\ne ")?,
            '#' => push_str(output, r"\#")?,
            '$' => push_str(output, r"\$")?,
            '%' => push_str(output, r"\%")?,
            '&' => push_str(output, r"\&")?,
            '_' => push_str(output, r"\_")?,
            '{' => push_str(output, r"\{")?,
            '}' => push_str(output, r"\}")?,
            '\\' => push_str(output, r"\backslash ")?,
            '^' => push_str(output, "^")?,
            '~' => push_str(output, r"\sim ")?,
            other => {
                let mut utf8 = [0u8; 4];
                push_str(output, other.encode_utf8(&mut utf8))?;
            }
        }
        byte_index += character.len_utf8();
        prev_is_ascii_alpha = character.is_ascii_alphabetic();
    }

    Ok(())
}

fn invalid_omml(message: impl Into<String>) -> DocxError {
    DocxError::Xml {
        part_name: OMML_PART.to_owned(),
        position: 0,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_no_bar_fractions_and_rejects_unknown_fraction_types() {
        for (kind, expected) in [
            ("noBar", Some(r"\genfrac{}{}{0pt}{}{5}{2}")),
            ("bar", Some(r"\frac{5}{2}")),
            ("unknown", None),
        ] {
            let xml = format!(
                r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:f><m:fPr><m:type m:val="{kind}"/></m:fPr><m:num><m:r><m:t>5</m:t></m:r></m:num><m:den><m:r><m:t>2</m:t></m:r></m:den></m:f></m:oMath>"#
            );
            let result = convert_omml_to_latex(xml.as_bytes());
            match expected {
                Some(expected) => assert_eq!(result.unwrap(), expected),
                None => assert!(result.is_err()),
            }
        }
    }

    #[test]
    fn checked_formula_export_rejects_lossy_or_malformed_input() {
        // Exercise the production dependency in the desktop test suite, so a
        // vendor update cannot bypass these checks by skipping dependency tests.
        for latex in [
            r"\unknown{x}",
            r"\frac{1}",
            r"\frac{1}{2",
            "x}",
            "x^",
            "x^2^3",
            r"\left(x+1",
            r"\right)",
            r"\begin{matrix}1&2",
            r"\begin{unknown}x\end{unknown}",
            r"\mathbf{\frac{1}{2}}",
            r"\genfrac{}{}{2pt}{}{1}{2}",
            r"\cfrac[l]{1}{2}",
            r"\sqrt[3{x}",
            "x\u{0001}y",
            "",
            "{}",
            r"\begin{matrix}\unknown{x}\end{matrix}",
        ] {
            assert!(
                tex2word_math::try_to_omath(latex).is_err(),
                "must reject {latex:?}"
            );
        }
        assert!(tex2word_math::try_to_omath(&"{".repeat(200)).is_err());
        assert!(tex2word_math::try_to_omath(&"x".repeat(65 * 1024)).is_err());
    }

    #[test]
    fn checked_formula_export_keeps_supported_math_structures() {
        for (latex, marker) in [
            (r"\frac {1}{2}", "<m:f>"),
            (r"\sqrt[3]{x}", "<m:rad>"),
            (r"x_i^2", "<m:sSubSup>"),
            (r"\sum_{i=1}^{n}{i^2}", "<m:nary>"),
            (r"\left(\frac{1}{2}\right)", "<m:d>"),
            (r"\begin{matrix}1&2\\3&4\end{matrix}", "<m:m>"),
            (r"\begin{aligned}x&=1\\y&=2\end{aligned}", "<m:m>"),
            (r"\begin{align*}x&=1\end{align*}", "<m:m>"),
            (r"\binom{5}{2}", "<m:d>"),
            (r"\text{if x > 0}", "if x &gt; 0"),
        ] {
            let xml = tex2word_math::try_to_omath(latex)
                .unwrap_or_else(|error| panic!("{latex}: {error}"));
            assert!(xml.contains(marker), "{latex}: {xml}");
        }
        let source = r"\genfrac{}{}{0pt}{}{\frac{1}{2}}{\sqrt{3}}";
        let xml = tex2word_math::try_to_omath(source).unwrap();
        assert!(xml.contains(r#"<m:type m:val="noBar"/>"#));
        assert!(
            !xml.contains("<m:d>"),
            "no-bar fraction must not acquire binomial parentheses"
        );
        assert!(!xml.contains("<m:t>0pt"));
        assert_eq!(convert_omml_to_latex(xml.as_bytes()).unwrap(), source);
        let nested = tex2word_math::try_to_omath(
            r"\begin{matrix}\begin{matrix}1&2\\3&4\end{matrix}&5\end{matrix}",
        )
        .unwrap();
        assert_eq!(nested.matches("<m:m>").count(), 2);
        assert_eq!(nested.matches("<m:mr>").count(), 3);
    }

    #[test]
    fn groups_nested_command_scripts() {
        let xml = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:sSup><m:e><m:sSup><m:e><m:r><m:t>α</m:t></m:r></m:e><m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSup></m:e><m:sup><m:r><m:t>3</m:t></m:r></m:sup></m:sSup></m:oMath>"#;
        assert_eq!(
            convert_omml_to_latex(xml.as_bytes()).unwrap(),
            r"{{\alpha}^{2}}^{3}"
        );
    }

    #[test]
    fn converts_the_three_native_word_formula_shapes_from_the_math_exam() {
        let triangle = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>⊿</m:t></m:r><m:r><m:t>ABC</m:t></m:r></m:oMath>"#;
        let functions = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:func><m:fName><m:r><m:t>sin</m:t></m:r></m:fName><m:e><m:r><m:t>α</m:t></m:r></m:e></m:func><m:func><m:fName><m:r><m:t>cos</m:t></m:r></m:fName><m:e><m:r><m:t>α</m:t></m:r></m:e></m:func><m:r><m:t>,      </m:t></m:r><m:func><m:fName><m:r><m:t>sin</m:t></m:r></m:fName><m:e><m:r><m:t>α</m:t></m:r></m:e></m:func><m:r><m:t>−</m:t></m:r><m:func><m:fName><m:r><m:t>cos</m:t></m:r></m:fName><m:e><m:r><m:t>α</m:t></m:r></m:e></m:func></m:oMath>"#;
        let point = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>A(8,−6)</m:t></m:r></m:oMath>"#;

        assert_eq!(
            convert_omml_to_latex(triangle.as_bytes()).unwrap(),
            r"\triangle ABC"
        );
        assert_eq!(
            convert_omml_to_latex(functions.as_bytes()).unwrap(),
            r"\sin \alpha \cos \alpha,\quad \sin \alpha-\cos \alpha"
        );
        assert_eq!(convert_omml_to_latex(point.as_bytes()).unwrap(), "A(8,-6)");
    }

    #[test]
    fn retains_fraction_root_and_scripts_instead_of_flattening_them() {
        let formula = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>y=</m:t></m:r><m:f><m:num><m:sSup><m:e><m:r><m:t>x</m:t></m:r></m:e><m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSup></m:num><m:den><m:rad><m:radPr><m:degHide m:val="1"/></m:radPr><m:deg/><m:e><m:r><m:t>3</m:t></m:r></m:e></m:rad></m:den></m:f></m:oMath>"#;
        assert_eq!(
            convert_omml_to_latex(formula.as_bytes()).unwrap(),
            r"y=\frac{x^{2}}{\sqrt{3}}"
        );
    }

    #[test]
    fn preserves_indexed_roots_and_subscripts() {
        let formula = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:sSub><m:e><m:r><m:t>a</m:t></m:r></m:e><m:sub><m:r><m:t>1</m:t></m:r></m:sub></m:sSub><m:r><m:t>=</m:t></m:r><m:rad><m:deg><m:r><m:t>3</m:t></m:r></m:deg><m:e><m:r><m:t>x</m:t></m:r></m:e></m:rad></m:oMath>"#;
        assert_eq!(
            convert_omml_to_latex(formula.as_bytes()).unwrap(),
            r"a_{1}=\sqrt[3]{x}"
        );
    }

    #[test]
    fn keeps_linear_exponent_syntax_in_math_text() {
        let formula = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>x^2+1</m:t></m:r></m:oMath>"#;
        assert_eq!(convert_omml_to_latex(formula.as_bytes()).unwrap(), "x^2+1");
    }

    #[test]
    fn rejects_unknown_structures_instead_of_silently_changing_the_formula() {
        let formula = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:unsupported><m:e><m:r><m:t>x</m:t></m:r></m:e></m:unsupported></m:oMath>"#;
        assert!(convert_omml_to_latex(formula.as_bytes()).is_err());
    }

    #[test]
    fn roundtrips_extended_accents_and_empty_delimiter_separator() {
        let accents = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:acc><m:accPr><m:chr m:val="&#x20db;"/></m:accPr><m:e><m:r><m:t>x</m:t></m:r></m:e></m:acc><m:acc><m:accPr><m:chr m:val="&#x030a;"/></m:accPr><m:e><m:r><m:t>A</m:t></m:r></m:e></m:acc><m:acc><m:accPr><m:chr m:val="&#x20e1;"/></m:accPr><m:e><m:r><m:t>v</m:t></m:r></m:e></m:acc></m:oMath>"#;
        assert_eq!(
            convert_omml_to_latex(accents.as_bytes()).unwrap(),
            r"\dddot{x}\mathring{A}\overleftrightarrow{v}"
        );
        let empty_sep = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:d><m:dPr><m:begChr m:val="("/><m:sepChr m:val=""/><m:endChr m:val=")"/></m:dPr><m:e><m:r><m:t>a</m:t></m:r></m:e><m:e><m:r><m:t>b</m:t></m:r></m:e></m:d></m:oMath>"#;
        assert_eq!(
            convert_omml_to_latex(empty_sep.as_bytes()).unwrap(),
            r"\left(ab\right)"
        );
    }

    #[test]
    fn skips_vanished_math_runs_and_keeps_explicitly_visible_runs() {
        let with_ns = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:r><m:t>x</m:t></m:r><m:r><m:rPr><m:nor/></m:rPr><w:rPr><w:vanish/></w:rPr><m:t>+secret</m:t></m:r><m:r><w:rPr><w:vanish w:val="0"/></w:rPr><m:t>+1</m:t></m:r></m:oMath>"#;
        assert_eq!(convert_omml_to_latex(with_ns.as_bytes()).unwrap(), "x+1");

        // 模拟从 word/document.xml 直接截取、未内联 xmlns:w 的片段
        let sliced = r#"<m:oMath><m:r><m:t>a</m:t></m:r><m:r><w:rPr><w:vanish w:val="1"/></w:rPr><m:t>hidden</m:t></m:r><m:r><m:t>+b</m:t></m:r></m:oMath>"#;
        assert_eq!(convert_omml_to_latex(sliced.as_bytes()).unwrap(), "a+b");
    }

    #[test]
    fn unicode_math_text_to_latex_handles_functions_boundaries_and_whitespace() {
        assert_eq!(
            unicode_math_text_to_latex("sinα + asin(x) + arcsin(x)   cosθ"),
            r"\sin \alpha + asin(x) + \arcsin (x)\quad \cos \theta"
        );
        assert_eq!(
            unicode_math_text_to_latex("lnx + ln(x) + log2"),
            r"lnx + \ln (x) + \log 2"
        );
    }

    #[test]
    fn hides_vanished_paragraph_inline_omml_fractions_rstyle_custom_prefix_and_aligns_all_offsets()
    {
        use super::super::{
            numbering::ToggleEffect,
            package::test_support::{CONTENT_TYPES, ROOT_RELS, package_with_entries},
        };

        // 1. 纯 run 隐藏公式 & 2. 隐藏分数公式：均返回 Ok(None) 且绝不产出 \frac{}{} 空壳
        let hidden_run = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:r><w:rPr><w:vanish/></w:rPr><m:t>x+1</m:t></m:r></m:oMath>"#;
        assert_eq!(
            omml_to_latex_with_styles(hidden_run, &HashMap::new(), None, None, &[]).unwrap(),
            None
        );
        let hidden_frac = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:f><m:num><m:r><w:rPr><w:vanish/></w:rPr><m:t>1</m:t></m:r></m:num><m:den><m:r><w:rPr><w:vanish/></w:rPr><m:t>2</m:t></m:r></m:den></m:f></m:oMath>"#;
        assert_eq!(
            omml_to_latex_with_styles(hidden_frac, &HashMap::new(), None, None, &[]).unwrap(),
            None
        );

        // 3. <wml:rStyle> 隐藏字符样式与自定义非 w: 前缀（xmlns:wml），以及 4. document/images/mathtype 三处偏移对齐
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<wml:document xmlns:wml="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:math="http://schemas.openxmlformats.org/officeDocument/2006/math"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <wml:body>
    <wml:p>
      <wml:r><wml:t>A</wml:t></wml:r>
      <math:oMath><math:r><wml:rPr><wml:vanish/></wml:rPr><math:t>x+1</math:t></math:r></math:oMath>
      <math:oMath><math:f><math:num><math:r><wml:rPr><wml:vanish/></wml:rPr><math:t>1</math:t></math:r></math:num><math:den><math:r><wml:rPr><wml:rStyle wml:val="HiddenChar"/></wml:rPr><math:t>2</math:t></math:r></math:den></math:f></math:oMath>
      <wml:r><wml:drawing><a:blip r:embed="rImg1"/></wml:drawing></wml:r>
      <math:oMath><math:r><math:t>y</math:t></math:r><math:r><wml:rPr><wml:rStyle wml:val="HiddenChar"/></wml:rPr><math:t>+secret</math:t></math:r><math:r><wml:rPr><wml:rStyle wml:val="HiddenChar"/><wml:vanish wml:val="0"/></wml:rPr><math:t>+2</math:t></math:r></math:oMath>
      <wml:r><wml:t>B</wml:t></wml:r>
      <wml:r><wml:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rMt1"/></wml:object></wml:r>
    </wml:p>
  </wml:body>
</wml:document>"#;

        let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="character" w:styleId="HiddenChar">
    <w:rPr><w:vanish/></w:rPr>
  </w:style>
</w:styles>"#;

        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rImg1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pixel.png"/>
  <Relationship Id="rMt1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
</Relationships>"#;

        let content_types = CONTENT_TYPES.replace(
            "</Types>",
            r#"  <Default Extension="png" ContentType="image/png"/>
  <Default Extension="bin" ContentType="application/vnd.openxmlformats-officedocument.oleObject"/>
</Types>"#,
        );

        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 1, 1);
            encoder.set_color(png::ColorType::Rgb);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[255, 255, 255])
                .unwrap();
        }
        let mut ole_cursor = std::io::Cursor::new(Vec::new());
        {
            use std::io::Write;
            let mut comp = cfb::CompoundFile::create(&mut ole_cursor).unwrap();
            let mut stream = comp.create_stream("/Equation Native").unwrap();
            let mut payload = vec![0u8; 28];
            payload[0] = 28;
            payload
                .extend_from_slice(&[5, 1, 0, 7, 0, b'T', 0, 1, 1, 0, 2, 0, 0x81, b'z', 0, 0, 0]);
            stream.write_all(&payload).unwrap();
        }
        let ole_bytes = ole_cursor.into_inner();

        let bytes = package_with_entries(&[
            ("[Content_Types].xml", content_types.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
            ("word/styles.xml", styles_xml.as_bytes()),
            ("word/_rels/document.xml.rels", rels_xml.as_bytes()),
            ("word/media/pixel.png", &png_bytes),
            ("word/embeddings/oleObject1.bin", &ole_bytes),
        ]);
        let limits = DocxLimits {
            allow_mathtype_ole: true,
            ..DocxLimits::default()
        };
        let mut package = ValidatedPackage::open(&bytes, &limits).unwrap();
        let document = package.read_document().unwrap();
        let formulas = read_omml_from_document(&document).unwrap();
        let images = crate::docx::read_images_from_package(&mut package).unwrap();
        let mathtypes = crate::docx::read_mathtype_from_package(&mut package).unwrap();

        // 两个全隐藏公式必须被安静跳过，逻辑文本仅含 A + 可见公式占位符 + B
        assert_eq!(document.paragraphs[0].logical_text, "A\u{fffc}B");
        assert_eq!(document.math_fragments.len(), 1);
        assert_eq!(formulas.len(), 1);
        assert_eq!(formulas[0].text_char_offset, 1);
        assert_eq!(formulas[0].latex, "y+2");
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].text_char_offset, 1);
        assert_eq!(mathtypes.len(), 1);
        assert_eq!(mathtypes[0].text_char_offset, 3);

        // 也验证 ToggleEffect 样式单独传入 omml_has_visible_content 时正确生效
        let mut custom_styles = HashMap::new();
        custom_styles.insert(
            "HiddenChar".to_owned(),
            RunStyle {
                hidden_effect: ToggleEffect::Toggle,
                ..Default::default()
            },
        );
        let custom_ns = vec![NamespaceBinding {
            prefix: Some(b"wml".to_vec()),
            uri: super::super::xml::WML_TRANSITIONAL.to_vec(),
        }];
        let styled_hidden = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><wml:rPr><wml:rStyle wml:val="HiddenChar"/></wml:rPr><m:t>hidden</m:t></m:r></m:oMath>"#;
        assert!(
            !omml_has_visible_content(styled_hidden, &custom_styles, None, None, &custom_ns)
                .unwrap()
        );
    }

    #[test]
    fn skips_empty_shell_self_closing_whitespace_only_and_hidden_word_run_omml_without_aborting_import()
     {
        use super::super::package::test_support::{CONTENT_TYPES, ROOT_RELS, package_with_entries};

        // 5 种无有效可见文本的 OMML 边界输入均应返回 Ok(false) / Ok(None)，绝不产出 \frac{}{} 也不中止导入
        let empty_cases: &[(&str, &[u8])] = &[
            (
                "纯结构空壳分数",
                br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:f><m:num/><m:den/></m:f></m:oMath>"#,
            ),
            (
                "空 oMath",
                br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"></m:oMath>"#,
            ),
            (
                "自闭合 oMath",
                br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"/>"#,
            ),
            (
                "纯空白可见 run + 隐藏 run",
                br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:f><m:num><m:r><m:t>   </m:t></m:r></m:num><m:den><m:r><w:rPr><w:vanish/></w:rPr><m:t>2</m:t></m:r></m:den></m:f></m:oMath>"#,
            ),
            (
                "隐藏 <w:r> 内嵌公式文本",
                br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:r><w:rPr><w:vanish/></w:rPr><w:t>secret</w:t></w:r></m:oMath>"#,
            ),
        ];
        for (label, xml) in empty_cases {
            assert!(
                !omml_has_visible_content(xml, &HashMap::new(), None, None, &[]).unwrap(),
                "{label} 不应视为可见 OMML"
            );
            assert_eq!(
                omml_to_latex_with_styles(xml, &HashMap::new(), None, None, &[]).unwrap(),
                None,
                "{label} 必须安静跳过并返回 None"
            );
        }

        // 合法纯符号公式仍必须保留
        let pure_symbol = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>+</m:t></m:r></m:oMath>"#;
        assert!(omml_has_visible_content(pure_symbol, &HashMap::new(), None, None, &[]).unwrap());
        assert_eq!(
            omml_to_latex_with_styles(pure_symbol, &HashMap::new(), None, None, &[])
                .unwrap()
                .as_deref(),
            Some("+")
        );

        // 整包联测：同时包含全部 5 种边界输入与合法公式、图片、MathType，验证三处解析器偏移完全一致
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p>
      <w:r><w:t>P</w:t></w:r>
      <m:oMath/>
      <m:oMathPara/>
      <m:oMath></m:oMath>
      <m:oMath><m:f><m:num/><m:den/></m:f></m:oMath>
      <m:oMath><m:r><m:t>   </m:t></m:r><m:r><w:rPr><w:vanish/></w:rPr><m:t>x</m:t></m:r></m:oMath>
      <m:oMath><w:r><w:rPr><w:vanish/></w:rPr><w:t>hidden</w:t></w:r></m:oMath>
      <w:r><w:drawing><a:blip r:embed="rImg"/></w:drawing></w:r>
      <m:oMath><m:r><m:t>+</m:t></m:r></m:oMath>
      <w:r><w:t>Q</w:t></w:r>
      <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rMt"/></w:object></w:r>
    </w:p>
  </w:body>
</w:document>"#;

        let rels_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/p.png"/>
  <Relationship Id="rMt" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/ole1.bin"/>
</Relationships>"#;
        let content_types = CONTENT_TYPES.replace(
            "</Types>",
            r#"  <Default Extension="png" ContentType="image/png"/>
  <Default Extension="bin" ContentType="application/vnd.openxmlformats-officedocument.oleObject"/>
</Types>"#,
        );
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 1, 1);
            encoder.set_color(png::ColorType::Rgb);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[255, 255, 255])
                .unwrap();
        }
        let mut ole_cursor = std::io::Cursor::new(Vec::new());
        {
            use std::io::Write;
            let mut comp = cfb::CompoundFile::create(&mut ole_cursor).unwrap();
            let mut stream = comp.create_stream("/Equation Native").unwrap();
            let mut payload = vec![0u8; 28];
            payload[0] = 28;
            payload
                .extend_from_slice(&[5, 1, 0, 7, 0, b'T', 0, 1, 1, 0, 2, 0, 0x81, b'z', 0, 0, 0]);
            stream.write_all(&payload).unwrap();
        }
        let bytes = package_with_entries(&[
            ("[Content_Types].xml", content_types.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
            ("word/_rels/document.xml.rels", rels_xml),
            ("word/media/p.png", &png_bytes),
            ("word/embeddings/ole1.bin", &ole_cursor.into_inner()),
        ]);
        let limits = DocxLimits {
            allow_mathtype_ole: true,
            ..DocxLimits::default()
        };
        let mut pkg = ValidatedPackage::open(&bytes, &limits).unwrap();
        let doc = pkg.read_document().unwrap();
        let formulas = read_omml_from_document(&doc).unwrap();
        let images = crate::docx::read_images_from_package(&mut pkg).unwrap();
        let mathtypes = crate::docx::read_mathtype_from_package(&mut pkg).unwrap();

        assert_eq!(doc.paragraphs[0].logical_text, "P\u{fffc}Q");
        assert_eq!(formulas.len(), 1);
        assert_eq!(formulas[0].latex, "+");
        assert_eq!(formulas[0].text_char_offset, 1);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].text_char_offset, 1);
        assert_eq!(mathtypes.len(), 1);
        assert_eq!(mathtypes[0].text_char_offset, 3);
    }

    #[test]
    fn hidden_paragraph_style_explicitly_visible_run_wrapped_omml_preserves_formula_and_offsets() {
        use super::super::package::test_support::{CONTENT_TYPES, ROOT_RELS, package_with_entries};

        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="HiddenPara"/></w:pPr>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:t>A</w:t></w:r>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><m:oMath><m:r><m:t>x+1</m:t></m:r></m:oMath></w:r>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:drawing><a:blip r:embed="rImg1"/></w:drawing></w:r>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><m:oMath><m:r><w:rPr><w:vanish/></w:rPr><m:t>inner_hidden</m:t></m:r></m:oMath></w:r>
      <m:oMath><m:r><m:t>para_hidden</m:t></m:r></m:oMath>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:t>B</w:t></w:r>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rMt1"/></w:object></w:r>
    </w:p>
  </w:body>
</w:document>"#;

        let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="HiddenPara">
    <w:rPr><w:vanish/></w:rPr>
  </w:style>
</w:styles>"#;

        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rImg1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pixel.png"/>
  <Relationship Id="rMt1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
</Relationships>"#;

        let content_types = CONTENT_TYPES.replace(
            "</Types>",
            r#"  <Default Extension="png" ContentType="image/png"/>
  <Default Extension="bin" ContentType="application/vnd.openxmlformats-officedocument.oleObject"/>
</Types>"#,
        );

        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 1, 1);
            encoder.set_color(png::ColorType::Rgb);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[255, 255, 255])
                .unwrap();
        }
        let mut ole_cursor = std::io::Cursor::new(Vec::new());
        {
            use std::io::Write;
            let mut comp = cfb::CompoundFile::create(&mut ole_cursor).unwrap();
            let mut stream = comp.create_stream("/Equation Native").unwrap();
            let mut payload = vec![0u8; 28];
            payload[0] = 28;
            payload
                .extend_from_slice(&[5, 1, 0, 7, 0, b'T', 0, 1, 1, 0, 2, 0, 0x81, b'z', 0, 0, 0]);
            stream.write_all(&payload).unwrap();
        }

        let bytes = package_with_entries(&[
            ("[Content_Types].xml", content_types.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
            ("word/styles.xml", styles_xml.as_bytes()),
            ("word/_rels/document.xml.rels", rels_xml.as_bytes()),
            ("word/media/pixel.png", &png_bytes),
            ("word/embeddings/oleObject1.bin", &ole_cursor.into_inner()),
        ]);
        let limits = DocxLimits {
            allow_mathtype_ole: true,
            ..DocxLimits::default()
        };
        let mut pkg = ValidatedPackage::open(&bytes, &limits).unwrap();
        let doc = pkg.read_document().unwrap();
        let formulas = read_omml_from_document(&doc).unwrap();
        let images = crate::docx::read_images_from_package(&mut pkg).unwrap();
        let mathtypes = crate::docx::read_mathtype_from_package(&mut pkg).unwrap();

        assert_eq!(doc.paragraphs[0].logical_text, "A\u{fffc}B");
        assert_eq!(formulas.len(), 1);
        assert_eq!(formulas[0].latex, "x+1");
        assert_eq!(formulas[0].text_char_offset, 1);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].text_char_offset, 2);
        assert_eq!(mathtypes.len(), 1);
        assert_eq!(mathtypes[0].text_char_offset, 3);
    }

    #[test]
    fn has_visible_omml_text_matches_render_omml_for_rad_nary_and_unsupported_run_children() {
        // 场景 A：rad degHide="1" + 隐藏 e，必须安静跳过，绝不产出空壳 \sqrt{}
        let rad_hidden_e = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:rad><m:radPr><m:degHide m:val="1"/></m:radPr><m:deg><m:r><m:t>3</m:t></m:r></m:deg><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>x</m:t></m:r></m:e></m:rad></m:oMath>"#;
        assert!(!omml_has_visible_content(rad_hidden_e, &HashMap::new(), None, None, &[]).unwrap());
        assert_eq!(
            omml_to_latex_with_styles(rad_hidden_e, &HashMap::new(), None, None, &[]).unwrap(),
            None
        );

        let rad_visible_deg = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:rad><m:radPr><m:degHide m:val="0"/></m:radPr><m:deg><m:r><m:t>3</m:t></m:r></m:deg><m:e><m:r><m:t>x</m:t></m:r></m:e></m:rad></m:oMath>"#;
        assert_eq!(
            omml_to_latex_with_styles(rad_visible_deg, &HashMap::new(), None, None, &[])
                .unwrap()
                .as_deref(),
            Some(r"\sqrt[3]{x}")
        );

        // 场景 B：纯 <m:nary> 即使没有 <m:t> 也必须保留输出 \sum / \int；运算符被 ctrlPr/vanish 隐藏且子项隐藏时跳过
        let pure_sum = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:nary><m:naryPr><m:chr m:val="∑"/></m:naryPr><m:e/></m:nary></m:oMath>"#.as_bytes();
        assert!(omml_has_visible_content(pure_sum, &HashMap::new(), None, None, &[]).unwrap());
        assert_eq!(
            omml_to_latex_with_styles(pure_sum, &HashMap::new(), None, None, &[])
                .unwrap()
                .as_deref(),
            Some(r"\sum")
        );

        let pure_int = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:nary><m:e/></m:nary></m:oMath>"#;
        assert!(omml_has_visible_content(pure_int, &HashMap::new(), None, None, &[]).unwrap());
        assert_eq!(
            omml_to_latex_with_styles(pure_int, &HashMap::new(), None, None, &[])
                .unwrap()
                .as_deref(),
            Some(r"\int")
        );

        let hidden_nary = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:nary><m:naryPr><m:chr m:val="∑"/><m:subHide m:val="1"/><m:supHide m:val="1"/><m:ctrlPr><w:rPr><w:vanish/></w:rPr></m:ctrlPr></m:naryPr><m:sub><m:r><m:t>i=0</m:t></m:r></m:sub><m:sup><m:r><m:t>n</m:t></m:r></m:sup><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>x</m:t></m:r></m:e></m:nary></m:oMath>"#.as_bytes();
        assert!(!omml_has_visible_content(hidden_nary, &HashMap::new(), None, None, &[]).unwrap());
        assert_eq!(
            omml_to_latex_with_styles(hidden_nary, &HashMap::new(), None, None, &[]).unwrap(),
            None
        );

        // 场景 C：未隐藏 run 含 <w:sym> 等非 Pr/t 元素必须交由 render_omml 显式报错，绝不静默吞掉
        let unsupported_sym = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:r><w:sym w:font="Symbol" w:char="F061"/></m:r></m:oMath>"#;
        assert!(
            omml_has_visible_content(unsupported_sym, &HashMap::new(), None, None, &[]).unwrap()
        );
        let err = omml_to_latex_with_styles(unsupported_sym, &HashMap::new(), None, None, &[])
            .expect_err("未隐藏 run 中的 <w:sym> 必须显式报错拦截，不能被静默吞掉");
        assert!(
            err.to_string().contains("unsupported OMML element: sym"),
            "{err}"
        );

        // 隐藏 run 内的 <w:sym> 仍应安静跳过
        let hidden_sym = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:r><w:rPr><w:vanish/></w:rPr><w:sym w:font="Symbol" w:char="F061"/></m:r></m:oMath>"#;
        assert!(!omml_has_visible_content(hidden_sym, &HashMap::new(), None, None, &[]).unwrap());
        assert_eq!(
            omml_to_latex_with_styles(hidden_sym, &HashMap::new(), None, None, &[]).unwrap(),
            None
        );
    }

    #[test]
    fn nary_respects_ctrlpr_and_paragraph_hidden_state_and_skips_fully_hidden_containers_in_mixed_omath()
     {
        use super::super::numbering::ToggleEffect;

        // 反例 A-1：ctrlPr 隐藏运算符（∑）+ 可见 <m:sub>/<m:sup>/<m:e> -> 仅输出 "x"，绝不漏 \sum 或孤立上下标
        let nary_hidden_op_visible_e = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:nary><m:naryPr><m:chr m:val="∑"/><m:ctrlPr><w:rPr><w:vanish/></w:rPr></m:ctrlPr></m:naryPr><m:sub><m:r><m:t>i=0</m:t></m:r></m:sub><m:sup><m:r><m:t>n</m:t></m:r></m:sup><m:e><m:r><m:t>x</m:t></m:r></m:e></m:nary></m:oMath>"#.as_bytes();
        assert!(
            omml_has_visible_content(nary_hidden_op_visible_e, &HashMap::new(), None, None, &[])
                .unwrap()
        );
        assert_eq!(
            omml_to_latex_with_styles(nary_hidden_op_visible_e, &HashMap::new(), None, None, &[])
                .unwrap()
                .as_deref(),
            Some("x")
        );

        // 反例 A-2：ctrlPr 隐藏运算符（默认 ∫）+ 隐藏 <m:e> + 可见 <m:sub> -> 安静跳过，绝不漏 \int_{0} 或报错
        let nary_hidden_op_and_e_visible_sub = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:nary><m:naryPr><m:ctrlPr><w:rPr><w:vanish/></w:rPr></m:ctrlPr></m:naryPr><m:sub><m:r><m:t>0</m:t></m:r></m:sub><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>x</m:t></m:r></m:e></m:nary></m:oMath>"#;
        assert!(
            !omml_has_visible_content(
                nary_hidden_op_and_e_visible_sub,
                &HashMap::new(),
                None,
                None,
                &[]
            )
            .unwrap()
        );
        assert_eq!(
            omml_to_latex_with_styles(
                nary_hidden_op_and_e_visible_sub,
                &HashMap::new(),
                None,
                None,
                &[]
            )
            .unwrap(),
            None
        );

        // 反例 A-3：段落样式隐藏（HiddenPara）+ 无 ctrlPr -> 算符继承段落隐藏态；仅当 <m:e> 显式可见时输出 <m:e>
        let mut hidden_para_styles = HashMap::new();
        hidden_para_styles.insert(
            "HiddenPara".to_owned(),
            RunStyle {
                hidden: Some(true),
                ..Default::default()
            },
        );
        hidden_para_styles.insert(
            "HiddenChar".to_owned(),
            RunStyle {
                hidden_effect: ToggleEffect::Toggle,
                ..Default::default()
            },
        );
        let para_hidden_nary_visible_e = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:nary><m:naryPr><m:chr m:val="∑"/></m:naryPr><m:sub><m:r><w:rPr><w:vanish w:val="0"/></w:rPr><m:t>0</m:t></m:r></m:sub><m:e><m:r><w:rPr><w:vanish w:val="0"/></w:rPr><m:t>x</m:t></m:r></m:e></m:nary></m:oMath>"#.as_bytes();
        assert_eq!(
            omml_to_latex_with_styles(
                para_hidden_nary_visible_e,
                &hidden_para_styles,
                Some("HiddenPara"),
                None,
                &[]
            )
            .unwrap()
            .as_deref(),
            Some("x")
        );
        let para_hidden_nary_only_sub = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:nary><m:sub><m:r><w:rPr><w:vanish w:val="0"/></w:rPr><m:t>0</m:t></m:r></m:sub><m:e><m:r><m:t>x</m:t></m:r></m:e></m:nary></m:oMath>"#;
        assert!(
            !omml_has_visible_content(
                para_hidden_nary_only_sub,
                &hidden_para_styles,
                Some("HiddenPara"),
                None,
                &[]
            )
            .unwrap()
        );
        assert_eq!(
            omml_to_latex_with_styles(
                para_hidden_nary_only_sub,
                &hidden_para_styles,
                Some("HiddenPara"),
                None,
                &[]
            )
            .unwrap(),
            None
        );
        // ctrlPr 引用隐藏字符样式 HiddenChar 时同样隐藏算符并仅保留可见 <m:e>
        let rstyle_hidden_nary = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:nary><m:naryPr><m:chr m:val="∑"/><m:ctrlPr><w:rPr><w:rStyle w:val="HiddenChar"/></w:rPr></m:ctrlPr></m:naryPr><m:sub><m:r><m:t>i=0</m:t></m:r></m:sub><m:e><m:r><m:t>x</m:t></m:r></m:e></m:nary></m:oMath>"#.as_bytes();
        assert_eq!(
            omml_to_latex_with_styles(rstyle_hidden_nary, &hidden_para_styles, None, None, &[])
                .unwrap()
                .as_deref(),
            Some("x")
        );

        // 反例 B：混合公式（可见文本 y= + 全隐藏 <m:nary>）-> 仅输出 "y="，绝不漏 \sum 或 \int_{0}
        let mixed_hidden_nary = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:r><m:t>y=</m:t></m:r><m:nary><m:naryPr><m:chr m:val="∑"/><m:ctrlPr><w:rPr><w:vanish/></w:rPr></m:ctrlPr></m:naryPr><m:sub><m:r><m:t>0</m:t></m:r></m:sub><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>k</m:t></m:r></m:e></m:nary></m:oMath>"#.as_bytes();
        assert_eq!(
            omml_to_latex_with_styles(mixed_hidden_nary, &HashMap::new(), None, None, &[])
                .unwrap()
                .as_deref(),
            Some("y=")
        );

        // 反例 C：混合公式（可见文本 x + 全隐藏结构容器 f/rad/sSup/sSub/sSubSup/acc/bar/groupChr/limLow/limUpp/m/d）
        // -> 仅输出 "x"，无任何 \frac{}{}/\sqrt{}/{}^{} 等空壳泄漏
        let mixed_hidden_containers = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
            <m:r><m:t>x</m:t></m:r>
            <m:f><m:num><m:r><w:rPr><w:vanish/></w:rPr><m:t>1</m:t></m:r></m:num><m:den><m:r><w:rPr><w:vanish/></w:rPr><m:t>2</m:t></m:r></m:den></m:f>
            <m:rad><m:radPr><m:degHide m:val="1"/></m:radPr><m:deg><m:r><m:t>3</m:t></m:r></m:deg><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>y</m:t></m:r></m:e></m:rad>
            <m:sSup><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>a</m:t></m:r></m:e><m:sup><m:r><w:rPr><w:vanish/></w:rPr><m:t>2</m:t></m:r></m:sup></m:sSup>
            <m:sSub><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>a</m:t></m:r></m:e><m:sub><m:r><w:rPr><w:vanish/></w:rPr><m:t>1</m:t></m:r></m:sub></m:sSub>
            <m:sSubSup><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>a</m:t></m:r></m:e><m:sub><m:r><w:rPr><w:vanish/></w:rPr><m:t>1</m:t></m:r></m:sub><m:sup><m:r><w:rPr><w:vanish/></w:rPr><m:t>2</m:t></m:r></m:sup></m:sSubSup>
            <m:acc><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>v</m:t></m:r></m:e></m:acc>
            <m:bar><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>z</m:t></m:r></m:e></m:bar>
            <m:groupChr><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>g</m:t></m:r></m:e></m:groupChr>
            <m:limLow><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>lim</m:t></m:r></m:e><m:lim><m:r><w:rPr><w:vanish/></w:rPr><m:t>n</m:t></m:r></m:lim></m:limLow>
            <m:limUpp><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>A</m:t></m:r></m:e><m:lim><m:r><w:rPr><w:vanish/></w:rPr><m:t>B</m:t></m:r></m:lim></m:limUpp>
            <m:m><m:mr><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>1</m:t></m:r></m:e></m:mr></m:m>
            <m:d><m:e><m:r><w:rPr><w:vanish/></w:rPr><m:t>p</m:t></m:r></m:e></m:d>
        </m:oMath>"#;
        assert_eq!(
            omml_to_latex_with_styles(mixed_hidden_containers, &HashMap::new(), None, None, &[])
                .unwrap()
                .as_deref(),
            Some("x")
        );

        // 可见矩阵中的个别空单元格必须完整保留
        let sparse_matrix = br#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:m><m:mr><m:e><m:r><m:t>a</m:t></m:r></m:e><m:e/></m:mr><m:mr><m:e/><m:e><m:r><m:t>b</m:t></m:r></m:e></m:mr></m:m></m:oMath>"#;
        assert_eq!(
            omml_to_latex_with_styles(sparse_matrix, &HashMap::new(), None, None, &[])
                .unwrap()
                .as_deref(),
            Some(r"\begin{matrix}a &  \\  & b\end{matrix}")
        );
    }

    #[test]
    fn blocks_omml_delimiter_sepchr_amplification_and_enforces_latex_budgets() {
        // 1a. 在 1 MiB 单公式体积上限以内的超长 <m:sepChr> 放大载荷 -> 被 ST_Char 校验立即拒收
        let mut sep_bomb = String::with_capacity(200 * 1024);
        sep_bomb.push_str(r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:d><m:dPr><m:sepChr m:val=""#);
        sep_bomb.extend(std::iter::repeat_n('A', 100 * 1024));
        sep_bomb.push_str(r#""/></m:dPr><m:e><m:r><m:t>1</m:t></m:r></m:e>"#);
        for _ in 0..1_000 {
            sep_bomb.push_str("<m:e/>");
        }
        sep_bomb.push_str("</m:d></m:oMath>");
        let err = convert_omml_to_latex(sep_bomb.as_bytes())
            .expect_err("100 KiB sepChr 放大载荷必须被 ST_Char 校验立即拒收");
        assert!(
            err.to_string().contains("ST_Char"),
            "期望 ST_Char 校验错误，实际：{err}"
        );

        // 1b. 超过 1 MiB 单公式原始 XML 体积上限 -> 在建树前即触发 LimitExceeded
        let mut huge_sep_bomb = String::with_capacity(2 * 1024 * 1024);
        huge_sep_bomb.push_str(r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:d><m:dPr><m:sepChr m:val=""#);
        huge_sep_bomb.extend(std::iter::repeat_n('A', 1024 * 1024));
        huge_sep_bomb.push_str(r#""/></m:dPr><m:e><m:r><m:t>1</m:t></m:r></m:e>"#);
        for _ in 0..160_000 {
            huge_sep_bomb.push_str("<m:e/>");
        }
        huge_sep_bomb.push_str("</m:d></m:oMath>");
        let err = convert_omml_to_latex(huge_sep_bomb.as_bytes())
            .expect_err("超过 1 MiB 的单条 OMML 公式必须在 parse_omml_tree 入口即拒收");
        assert!(
            matches!(
                err,
                DocxError::LimitExceeded { ref resource, .. }
                    if resource == "single OMML XML fragment"
            ),
            "期望 single OMML XML fragment LimitExceeded，实际：{err:?}"
        );

        // 2. 合法单字符 <m:sepChr> 配超量 5,000 个 <m:e/> -> 被容器子项上限与预算拦截
        let mut many_entries = String::from(
            r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:d><m:dPr><m:sepChr m:val=","/></m:dPr><m:e><m:r><m:t>x</m:t></m:r></m:e>"#,
        );
        for _ in 0..5_000 {
            many_entries.push_str("<m:e/>");
        }
        many_entries.push_str("</m:d></m:oMath>");
        let err = convert_omml_to_latex(many_entries.as_bytes())
            .expect_err("超过 4,096 子项的 <m:d> 必须被 LimitExceeded 拦截");
        assert!(
            matches!(err, DocxError::LimitExceeded { .. }),
            "期望 LimitExceeded，实际：{err:?}"
        );

        // 3. 多字符 begChr / endChr / chr 均必须被 ST_Char 规范拦截
        for bad_xml in [
            r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:d><m:dPr><m:begChr m:val="((("/></m:dPr><m:e><m:r><m:t>x</m:t></m:r></m:e></m:d></m:oMath>"#,
            r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:d><m:dPr><m:endChr m:val=")))"/></m:dPr><m:e><m:r><m:t>x</m:t></m:r></m:e></m:d></m:oMath>"#,
            r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:acc><m:accPr><m:chr m:val="^^"/></m:accPr><m:e><m:r><m:t>x</m:t></m:r></m:e></m:acc></m:oMath>"#,
        ] {
            let err = convert_omml_to_latex(bad_xml.as_bytes())
                .expect_err("超过 1 字符的 ST_Char 属性必须被拒收");
            assert!(err.to_string().contains("ST_Char"), "{err}");
        }

        // 4. 单公式超 64 KiB LaTeX 输出预算拦截
        let mut huge_text = String::from(
            r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>"#,
        );
        huge_text.extend(std::iter::repeat_n('α', 12_000)); // 每个 α -> "\alpha " (7B)，共 84 KB > 64 KB
        huge_text.push_str("</m:t></m:r></m:oMath>");
        let err = convert_omml_to_latex(huge_text.as_bytes())
            .expect_err("单条超过 64 KiB 输出的 OMML 公式必须触发 LimitExceeded");
        assert!(
            matches!(err, DocxError::LimitExceeded { .. }),
            "期望 LimitExceeded，实际：{err:?}"
        );

        // 5. 整文档累计超过 4 MiB OMML LaTeX 输出预算拦截
        let mut medium_formula = String::from(
            r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>"#,
        );
        medium_formula.extend(std::iter::repeat_n('x', 60 * 1024));
        medium_formula.push_str("</m:t></m:r></m:oMath>");
        let mut total_used = 0usize;
        let mut hit_total_limit = false;
        for _ in 0..80 {
            match omml_to_latex_with_styles_and_budget(
                medium_formula.as_bytes(),
                &HashMap::new(),
                None,
                None,
                &[],
                &mut total_used,
            ) {
                Ok(Some(_)) => {}
                Ok(None) => panic!("合法 60 KiB 公式不应返回 None"),
                Err(DocxError::LimitExceeded { resource, .. })
                    if resource == "total OMML LaTeX output" =>
                {
                    hit_total_limit = true;
                    break;
                }
                Err(other) => panic!("期望 total OMML LaTeX output 超限，实际：{other:?}"),
            }
        }
        assert!(hit_total_limit, "整文档累计超出 4 MiB 必须被总预算拦截");

        // 6. 合法空 begChr / 单字符 sepChr 仍正常渲染
        let piecewise = r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:d><m:dPr><m:begChr m:val="{"/><m:sepChr m:val=","/><m:endChr m:val=""/></m:dPr><m:e><m:r><m:t>a</m:t></m:r></m:e><m:e><m:r><m:t>b</m:t></m:r></m:e></m:d></m:oMath>"#;
        assert_eq!(
            convert_omml_to_latex(piecewise.as_bytes()).unwrap(),
            r"\left\{a,b\right."
        );
    }

    #[test]
    fn parse_omml_tree_enforces_xml_bytes_node_count_and_depth_limits() {
        // 1. 节点数超 65,536（但 XML 体积仅约 400 KiB < 1 MiB）-> 触发 OMML AST nodes LimitExceeded
        let mut node_bomb = String::with_capacity(500 * 1024);
        node_bomb.push_str(
            r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">"#,
        );
        for _ in 0..66_000 {
            node_bomb.push_str("<m:e/>");
        }
        node_bomb.push_str("</m:oMath>");
        assert!(node_bomb.len() < MAX_SINGLE_OMML_XML_BYTES);
        let err = omml_has_visible_content(node_bomb.as_bytes(), &HashMap::new(), None, None, &[])
            .expect_err("超过 65,536 个 AST 节点的 OMML 必须被 LimitExceeded 拦截");
        assert!(
            matches!(
                err,
                DocxError::LimitExceeded { ref resource, .. } if resource == "OMML AST nodes"
            ),
            "期望 OMML AST nodes LimitExceeded，实际：{err:?}"
        );

        // 2. 单公式体积超 1 MiB -> 在 omml_has_visible_content 阶段即被拦截
        let mut oversized_xml = String::with_capacity(MAX_SINGLE_OMML_XML_BYTES + 256);
        oversized_xml.push_str(
            r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>"#,
        );
        oversized_xml.extend(std::iter::repeat_n('x', MAX_SINGLE_OMML_XML_BYTES));
        oversized_xml.push_str("</m:t></m:r></m:oMath>");
        let err =
            omml_has_visible_content(oversized_xml.as_bytes(), &HashMap::new(), None, None, &[])
                .expect_err("超过 1 MiB 的单条 OMML 必须被拦截");
        assert!(
            matches!(
                err,
                DocxError::LimitExceeded { ref resource, .. }
                    if resource == "single OMML XML fragment"
            ),
            "{err:?}"
        );

        // 3. 孤立调用中超 256 层深度嵌套 -> 触发 OMML XML depth LimitExceeded
        let mut deep_xml = String::from(
            r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">"#,
        );
        for _ in 0..270 {
            deep_xml.push_str("<m:e>");
        }
        deep_xml.push_str("<m:r><m:t>x</m:t></m:r>");
        for _ in 0..270 {
            deep_xml.push_str("</m:e>");
        }
        deep_xml.push_str("</m:oMath>");
        let err = convert_omml_to_latex(deep_xml.as_bytes())
            .expect_err("超深嵌套 OMML 必须触发 LimitExceeded");
        assert!(
            matches!(
                err,
                DocxError::LimitExceeded { ref resource, .. } if resource == "OMML XML depth"
            ),
            "{err:?}"
        );
    }
}
