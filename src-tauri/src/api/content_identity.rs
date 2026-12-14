//! Derived search text and exact identities. Presentation IDs and image URLs
//! are not content identities; managed images use their stored SHA-256.
use std::collections::{BTreeSet, HashMap};

use ego_tree::NodeRef;
use scraper::{Html, Node};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{Connection, SqliteConnection};
use unicode_normalization::UnicodeNormalization;

use super::models::{
    CommandError, CommandResult, QuestionDraftApi, QuestionOptionApi, RichContentApi,
};

use crate::{
    infra::lower_hex,
    rich_style::{list_marker, text_decoration},
};

pub const FINGERPRINT_VERSION: i64 = 23;
pub type ResourceHashes = HashMap<String, String>;

#[derive(Default)]
struct Content {
    tokens: Vec<(String, String)>,
    text: String,
    meaningful: bool,
    literal: LiteralSpacing,
    code_depth: usize,
    excel_script_offsets: Option<Vec<usize>>,
    has_script: bool,
    image_ids: BTreeSet<String>,
    unverified: bool,
}

fn visible(value: &str) -> bool {
    value
        .chars()
        .any(|c| !c.is_whitespace() && !matches!(c, '\u{200b}' | '\u{feff}'))
}

fn folded_text(value: &str) -> impl Iterator<Item = char> {
    value.nfc().map(|c| match c {
        '！'..='～' => char::from((c as u32 - 0xfee0) as u8),
        _ => c,
    })
}

#[derive(Default)]
struct LiteralSpacing {
    closing: Option<char>,
    escaped: bool,
    previous_word: bool,
    word_prefix: String,
    word_boundary: bool,
    line_has_text: bool,
    gap: String,
}

impl LiteralSpacing {
    fn normalized(&mut self, value: &str) -> String {
        let mut result = String::new();
        for ch in folded_text(value) {
            if !self.line_has_text && matches!(ch, ' ' | '\t' | '\u{00a0}') {
                result.push(ch);
                continue;
            }
            self.line_has_text = !matches!(ch, '\n' | '\r');
            let inside = self.closing.is_some();
            if let Some(closing) = self.closing {
                if self.escaped {
                    self.escaped = false;
                } else if ch == '\\' {
                    self.escaped = true;
                } else if ch == closing {
                    self.closing = None;
                }
            } else {
                self.closing = match ch {
                    '"' => Some('"'),
                    '\'' if !self.previous_word
                        || matches!(
                            self.word_prefix.as_str(),
                            "r" | "f" | "b" | "u" | "br" | "rb" | "fr" | "rf"
                        ) =>
                    {
                        Some('\'')
                    }
                    '“' => Some('”'),
                    '‘' => Some('’'),
                    _ => None,
                };
            }
            let word = ch.is_alphanumeric() || ch == '_';
            let spaced_word = word
                && !(('\u{3000}'..='\u{9fff}').contains(&ch)
                    || ('\u{ac00}'..='\u{d7ff}').contains(&ch));
            if !inside && (ch.is_whitespace() || matches!(ch, '\u{200b}' | '\u{feff}')) {
                if self.word_boundary && ch.is_whitespace() {
                    self.gap.push(ch);
                }
            } else {
                if spaced_word {
                    result.push_str(&self.gap);
                }
                self.gap.clear();
                self.word_boundary = spaced_word;
                result.push(ch);
            }
            self.previous_word = word;
            if !word {
                self.word_prefix.clear();
            } else if self.word_prefix.len() < 3 {
                self.word_prefix.push(ch.to_ascii_lowercase());
            }
        }
        result
    }
}

impl Content {
    fn text(&mut self, value: &str) {
        self.text.push_str(value);
        self.meaningful |= visible(value);
        let normalized = if self.code_depth > 0 {
            value.to_owned()
        } else {
            self.literal.normalized(value)
        };
        if normalized.is_empty() {
            return;
        }
        if let Some((kind, previous)) = self.tokens.last_mut()
            && kind == "text"
        {
            previous.push_str(&normalized);
        } else {
            self.tokens.push(("text".into(), normalized));
        }
    }

    fn formula(&mut self, latex: &str) {
        if !visible(latex) {
            return;
        }
        self.meaningful = true;
        self.text.push_str(latex.trim());
        // LaTeX is case-sensitive, and whitespace inside \text{} is meaningful.
        self.tokens
            .push(("formula".into(), latex.trim().nfc().collect()));
    }

    fn image(&mut self, id: &str, source: &str, alt: &str, hashes: &ResourceHashes) {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            let canonical = uuid::Uuid::parse_str(trimmed)
                .map(|parsed| parsed.to_string())
                .unwrap_or_else(|_| trimmed.to_ascii_lowercase());
            self.meaningful = true;
            self.image_ids.insert(canonical.clone());
            self.unverified |= !hashes.contains_key(&canonical);
            let identity = hashes
                .get(&canonical)
                .map(|hash| format!("sha256:{hash}"))
                .unwrap_or_else(|| format!("unresolved-resource:{canonical}"));
            self.tokens.push(("image".into(), identity));
        } else if !source.is_empty() {
            self.unverified = true;
            // Legacy unmanaged images remain distinguishable. Existing resource
            // and export validation still decides whether they can be used.
            self.tokens.push((
                "unmanaged-image".into(),
                lower_hex(&Sha256::digest(source.as_bytes())),
            ));
        }
        self.text.push_str(alt);
    }

    fn open(&mut self, tag: &str, detail: String) {
        if matches!(tag, "pre" | "code") {
            self.code_depth += 1;
        }
        if !matches!(tag, "u" | "strong" | "em" | "s" | "sup" | "sub") {
            self.literal = LiteralSpacing::default();
        }
        if matches!(tag, "sup" | "sub") {
            self.has_script = true;
            if let Some(offsets) = &mut self.excel_script_offsets {
                offsets.push(self.text.len());
            }
        }
        self.tokens.push((format!("open:{tag}"), detail));
    }

    fn close(&mut self, tag: &str) {
        if matches!(tag, "pre" | "code") {
            self.code_depth -= 1;
        }
        if !matches!(tag, "u" | "strong" | "em" | "s" | "sup" | "sub") {
            self.literal = LiteralSpacing::default();
        }
        if matches!(tag, "sup" | "sub")
            && let Some(start) = self.excel_script_offsets.as_mut().and_then(Vec::pop)
        {
            let body = self.text.split_off(start);
            let alphabet = "0123456789+-=()";
            let mapped = if tag == "sup" {
                "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾"
            } else {
                "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎"
            };
            if let Some(text) = body
                .chars()
                .map(|ch| alphabet.find(ch).and_then(|i| mapped.chars().nth(i)))
                .collect::<Option<String>>()
            {
                self.text.push_str(&text);
            } else {
                self.text.push_str(if tag == "sup" { "^{" } else { "_{" });
                self.text.push_str(&body);
                self.text.push('}');
            }
        }
        self.tokens.push((format!("close:{tag}"), String::new()));
        if !matches!(tag, "u" | "strong" | "em" | "s" | "sup" | "sub" | "code") {
            self.text.push('\n');
        }
    }
}

fn structural(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "blockquote"
            | "pre"
            | "code"
            | "ul"
            | "ol"
            | "li"
            | "table"
            | "tr"
            | "td"
            | "th"
            | "sup"
            | "sub"
            | "u"
            | "strong"
            | "em"
            | "s"
    )
}

fn semantic_tag<'a>(name: &'a str, style: Option<&str>) -> &'a str {
    let marks = text_decoration(name, style);
    match name {
        "strong" | "b" => {
            if marks.bold == Some(false) {
                "span"
            } else {
                "strong"
            }
        }
        "em" | "i" => {
            if marks.italic == Some(false) {
                "span"
            } else {
                "em"
            }
        }
        "s" | "strike" | "del" => {
            if marks.strike {
                "s"
            } else {
                "span"
            }
        }
        "u" if marks.underline.is_none() => "span",
        "span" if marks.underline.is_some() => "u",
        _ => name,
    }
}

fn is_mergeable_inline_mark(tag: &str) -> bool {
    matches!(tag, "strong" | "em" | "s" | "u" | "sup" | "sub" | "code")
}

fn inline_mark_rank(tag: &str) -> Option<u8> {
    match tag {
        "strong" => Some(0),
        "em" => Some(1),
        "s" => Some(2),
        "u" => Some(3),
        "sup" => Some(4),
        "sub" => Some(5),
        "code" => Some(6),
        _ => None,
    }
}

/// 将所有行内格式标记（strong/em/s/u/sup/sub 及非 `<pre>` 内的行内 code）下推至叶子内容，
/// 按固定规范顺序去重包裹（同标记保留最内层属性），消除多子嵌套与标记先后顺序导致的指纹分裂。
fn push_down_inline_marks(tokens: &[(String, String)]) -> Vec<(String, String)> {
    let mut output = Vec::with_capacity(tokens.len());
    let mut in_pre = 0usize;
    let mut active_marks: Vec<(String, String)> = Vec::new();
    let mut open_is_inline: Vec<bool> = Vec::new();

    for (kind, detail) in tokens {
        if let Some(tag) = kind.strip_prefix("open:") {
            if tag == "pre" {
                in_pre += 1;
                open_is_inline.push(false);
                output.push((kind.clone(), detail.clone()));
            } else if inline_mark_rank(tag).is_some() && !(tag == "code" && in_pre > 0) {
                active_marks.push((tag.to_owned(), detail.clone()));
                open_is_inline.push(true);
            } else {
                open_is_inline.push(false);
                output.push((kind.clone(), detail.clone()));
            }
        } else if let Some(tag) = kind.strip_prefix("close:") {
            if tag == "pre" {
                in_pre = in_pre.saturating_sub(1);
            }
            if open_is_inline.pop() == Some(true) {
                active_marks.pop();
            } else {
                output.push((kind.clone(), detail.clone()));
            }
        } else if kind == "break" || active_marks.is_empty() {
            output.push((kind.clone(), detail.clone()));
        } else {
            // 同类行内标记若重复嵌套，按 CSS/HTML 语义保留最内层 detail，再按固定优先级排序。
            let mut canonical_marks: Vec<(u8, &str, &str)> = Vec::with_capacity(active_marks.len());
            for (tag, mark_detail) in &active_marks {
                let rank = inline_mark_rank(tag).unwrap_or(u8::MAX);
                if let Some(existing) = canonical_marks
                    .iter_mut()
                    .find(|(_, existing_tag, _)| *existing_tag == tag.as_str())
                {
                    existing.2 = mark_detail.as_str();
                } else {
                    canonical_marks.push((rank, tag.as_str(), mark_detail.as_str()));
                }
            }
            canonical_marks.sort_by_key(|(rank, _, _)| *rank);
            for (_, tag, mark_detail) in &canonical_marks {
                output.push((format!("open:{tag}"), (*mark_detail).to_owned()));
            }
            output.push((kind.clone(), detail.clone()));
            for (_, tag, _) in canonical_marks.iter().rev() {
                output.push((format!("close:{tag}"), String::new()));
            }
        }
    }
    output
}

/// 规范化 token 序列：先将行内标记下推至叶子并按固定优先级排序，
/// 再消除空段落占位 `<br>`、空行内标记以及紧邻同类行内标记拆分。
fn canonicalize_tokens(tokens: &[(String, String)]) -> Vec<(String, String)> {
    let mut current = push_down_inline_marks(tokens);
    for _ in 0..16 {
        let mut next: Vec<(String, String)> = Vec::with_capacity(current.len());
        let mut open_stack: Vec<(String, String)> = Vec::new();
        let mut last_closed: Option<(String, String)> = None;
        let mut in_pre = 0usize;
        let mut idx = 0usize;
        let mut changed = false;

        while idx < current.len() {
            // 空段落 `<p><br></p>` 与 `<p></p>` 视为等价
            if idx + 2 < current.len()
                && current[idx].0 == "open:p"
                && current[idx].1.is_empty()
                && current[idx + 1].0 == "break"
                && current[idx + 2].0 == "close:p"
            {
                next.push(current[idx].clone());
                next.push(current[idx + 2].clone());
                last_closed = None;
                idx += 3;
                changed = true;
                continue;
            }

            let (kind, detail) = &current[idx];
            if let Some(tag) = kind.strip_prefix("open:") {
                let mergeable = is_mergeable_inline_mark(tag) && !(tag == "code" && in_pre > 0);
                if mergeable
                    && idx + 1 < current.len()
                    && current[idx + 1].0 == format!("close:{tag}")
                {
                    idx += 2;
                    changed = true;
                    continue;
                }
                if mergeable
                    && let Some((closed_tag, closed_detail)) = last_closed.as_ref()
                    && closed_tag == tag
                    && closed_detail == detail
                    && next
                        .last()
                        .is_some_and(|(k, _)| k == &format!("close:{tag}"))
                {
                    next.pop();
                    open_stack.push((tag.to_owned(), detail.clone()));
                    last_closed = None;
                    idx += 1;
                    changed = true;
                    continue;
                }
                if tag == "pre" {
                    in_pre += 1;
                }
                open_stack.push((tag.to_owned(), detail.clone()));
                last_closed = None;
                next.push((kind.clone(), detail.clone()));
            } else if let Some(tag) = kind.strip_prefix("close:") {
                if tag == "pre" {
                    in_pre = in_pre.saturating_sub(1);
                }
                let popped = open_stack.pop();
                last_closed = popped.filter(|(open_tag, _)| open_tag == tag);
                next.push((kind.clone(), detail.clone()));
            } else if kind == "text" {
                last_closed = None;
                if let Some((prev_kind, prev_text)) = next.last_mut()
                    && prev_kind == "text"
                {
                    prev_text.push_str(detail);
                    changed = true;
                } else {
                    next.push((kind.clone(), detail.clone()));
                }
            } else {
                last_closed = None;
                next.push((kind.clone(), detail.clone()));
            }
            idx += 1;
        }

        current = next;
        if !changed {
            break;
        }
    }
    current
}

fn html_node(node: NodeRef<'_, Node>, output: &mut Content, hashes: &ResourceHashes) {
    // HTML parsers accept deeply nested input; walk on the heap rather than
    // recursively consuming the thread stack during import or migration.
    let mut pending = vec![(node, false)];
    while let Some((node, closing)) = pending.pop() {
        if closing {
            if let Node::Element(element) = node.value() {
                let tag = semantic_tag(element.name(), element.attr("style"));
                let marks = text_decoration(element.name(), element.attr("style"));
                if tag != "u" && marks.underline.is_some() {
                    output.close("u");
                }
                if marks.strike && tag != "s" {
                    output.close("s");
                }
                if marks.italic == Some(true) && tag != "em" {
                    output.close("em");
                }
                if marks.bold == Some(true) && tag != "strong" {
                    output.close("strong");
                }
                if structural(tag) {
                    output.close(tag);
                }
            }
            continue;
        }
        match node.value() {
            Node::Text(text) => output.text(text),
            Node::Element(element) => {
                let tag = semantic_tag(element.name(), element.attr("style"));
                if matches!(tag, "script" | "style" | "template") {
                    continue;
                }
                if let Some(latex) = element.attr("data-latex") {
                    output.formula(latex);
                    continue;
                }
                if tag == "img" {
                    output.image(
                        element.attr("data-resource-id").unwrap_or(""),
                        element.attr("src").unwrap_or(""),
                        element.attr("alt").unwrap_or(""),
                        hashes,
                    );
                    continue;
                }
                if tag == "br" {
                    output.literal = LiteralSpacing::default();
                    output.tokens.push(("break".into(), String::new()));
                    output.text.push('\n');
                    continue;
                }
                if matches!(tag, "svg" | "math" | "object") {
                    output.unverified = true;
                    if let Some(element) = scraper::ElementRef::wrap(node) {
                        output.tokens.push((
                            "opaque".into(),
                            lower_hex(&Sha256::digest(element.html().as_bytes())),
                        ));
                    }
                    continue;
                }
                let marks = text_decoration(element.name(), element.attr("style"));
                let is_structural = structural(tag);
                if is_structural {
                    let mut detail = if tag == "u" {
                        marks
                            .underline
                            .filter(|s| *s != "solid")
                            .unwrap_or_default()
                            .to_owned()
                    } else if matches!(tag, "td" | "th") {
                        format!(
                            "{},{}",
                            element.attr("colspan").unwrap_or("1"),
                            element.attr("rowspan").unwrap_or("1")
                        )
                    } else if tag == "ol" {
                        let start = element
                            .attr("start")
                            .and_then(|s| s.trim().parse::<i32>().ok())
                            .unwrap_or_else(|| if element.attr("reversed").is_some() {
                                node.children().filter(|child| matches!(child.value(), Node::Element(e) if e.name() == "li")).count() as i32
                            } else { 1 });
                        format!(
                            "{start}{}",
                            if element.attr("reversed").is_some() {
                                ":reversed"
                            } else {
                                ""
                            }
                        )
                    } else if tag == "li" {
                        element
                            .attr("value")
                            .and_then(|s| s.trim().parse::<i32>().ok())
                            .map(|n| n.to_string())
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    if matches!(tag, "ol" | "ul" | "li")
                        && let Some(kind) = list_marker(element.attr("style"), element.attr("type"))
                            .filter(|kind| {
                                matches!(
                                    *kind,
                                    "A" | "a"
                                        | "I"
                                        | "i"
                                        | "01"
                                        | "none"
                                        | "disc"
                                        | "circle"
                                        | "square"
                                        | "unsupported"
                                ) || (*kind == "1" && tag != "ol")
                            })
                    {
                        output.unverified |= kind == "unsupported";
                        detail.push(':');
                        detail.push_str(kind);
                    }
                    output.open(tag, detail);
                }
                let decoration = marks.underline.filter(|_| tag != "u");
                let bold = marks.bold == Some(true) && tag != "strong";
                let italic = marks.italic == Some(true) && tag != "em";
                let strike = marks.strike && tag != "s";
                if bold {
                    output.open("strong", String::new());
                }
                if italic {
                    output.open("em", String::new());
                }
                if strike {
                    output.open("s", String::new());
                }
                if let Some(style) = decoration {
                    output.open(
                        "u",
                        if style == "solid" {
                            String::new()
                        } else {
                            style.into()
                        },
                    );
                }
                if is_structural || decoration.is_some() || bold || italic || strike {
                    pending.push((node, true));
                }
                pending.extend(node.children().rev().map(|child| (child, false)));
            }
            _ => {
                pending.extend(node.children().rev().map(|child| (child, false)));
            }
        }
    }
}

fn collect_json_inline_marks(node: &Value) -> Vec<(&'static str, String)> {
    let marks = node["marks"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut tags: Vec<&'static str> = marks
        .iter()
        .filter_map(|mark| match mark["type"].as_str() {
            Some("bold") => Some("strong"),
            Some("italic") => Some("em"),
            Some("strike") => Some("s"),
            Some("code") => Some("code"),
            Some("underline") => Some("u"),
            Some("superscript") => Some("sup"),
            Some("subscript") => Some("sub"),
            _ => None,
        })
        .collect();
    // 按固定优先级规范化同一行内叶子节点上的多标记顺序，确保 text / mathNode / image 与 HTML 下推分支完全一致。
    tags.sort_by_key(|tag| inline_mark_rank(tag).unwrap_or(u8::MAX));
    tags.dedup();
    tags.into_iter()
        .map(|tag| {
            let detail = if tag == "u" {
                marks
                    .iter()
                    .rev()
                    .find(|m| m["type"] == "underline")
                    .and_then(|m| m["attrs"]["lineStyle"].as_str())
                    .filter(|s| *s != "solid")
                    .unwrap_or("")
                    .to_owned()
            } else {
                String::new()
            };
            (tag, detail)
        })
        .collect()
}

fn json_node(node: &Value, output: &mut Content, hashes: &ResourceHashes) {
    let kind = node["type"].as_str().unwrap_or("");
    let attrs = &node["attrs"];
    match kind {
        "text" | "mathNode" | "image" => {
            let inline_marks = collect_json_inline_marks(node);
            for (tag, detail) in &inline_marks {
                output.open(tag, detail.clone());
            }
            match kind {
                "text" => {
                    output.text(node["text"].as_str().unwrap_or(""));
                }
                "mathNode" => {
                    let latex = attrs["latex"]
                        .as_str()
                        .or_else(|| attrs["data-latex"].as_str())
                        .unwrap_or("");
                    output.formula(latex);
                }
                "image" => {
                    let resource_id = attrs["resourceId"]
                        .as_str()
                        .or_else(|| attrs["data-resource-id"].as_str())
                        .unwrap_or("");
                    output.image(
                        resource_id,
                        attrs["src"].as_str().unwrap_or(""),
                        attrs["alt"].as_str().unwrap_or(""),
                        hashes,
                    );
                }
                _ => {}
            }
            for (tag, _) in inline_marks.iter().rev() {
                output.close(tag);
            }
            return;
        }
        "hardBreak" => {
            output.literal = LiteralSpacing::default();
            output.tokens.push(("break".into(), String::new()));
            output.text.push('\n');
            return;
        }
        _ => {}
    }
    let heading = format!("h{}", attrs["level"].as_u64().unwrap_or(1).clamp(1, 6));
    let tag = match kind {
        "paragraph" => "p",
        "heading" => &heading,
        "codeBlock" => "pre",
        "blockquote" => "blockquote",
        "bulletList" => "ul",
        "orderedList" => "ol",
        "listItem" => "li",
        "table" => "table",
        "tableRow" => "tr",
        "tableCell" => "td",
        "tableHeader" => "th",
        _ => "",
    };
    if !tag.is_empty() {
        let mut detail = if matches!(tag, "td" | "th") {
            format!(
                "{},{}",
                attrs["colspan"].as_u64().unwrap_or(1),
                attrs["rowspan"].as_u64().unwrap_or(1)
            )
        } else if tag == "ol" {
            let reversed =
                attrs["reversed"].as_bool() == Some(true) || attrs["reversed"].as_str().is_some();
            let start = attrs["start"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .or_else(|| {
                    attrs["start"]
                        .as_str()
                        .and_then(|s| s.trim().parse::<i32>().ok())
                })
                .unwrap_or_else(|| {
                    if reversed {
                        node["content"]
                            .as_array()
                            .map(|items| {
                                items
                                    .iter()
                                    .filter(|c| c["type"].as_str() == Some("listItem"))
                                    .count() as i32
                            })
                            .unwrap_or(0)
                    } else {
                        1
                    }
                });
            format!("{start}{}", if reversed { ":reversed" } else { "" })
        } else if tag == "li" {
            attrs["value"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .or_else(|| {
                    attrs["value"]
                        .as_str()
                        .and_then(|s| s.trim().parse::<i32>().ok())
                })
                .map(|n| n.to_string())
                .unwrap_or_default()
        } else {
            String::new()
        };
        if matches!(tag, "ol" | "ul" | "li")
            && let Some(marker) = list_marker(attrs["style"].as_str(), attrs["type"].as_str())
                .filter(|kind| {
                    matches!(
                        *kind,
                        "A" | "a"
                            | "I"
                            | "i"
                            | "01"
                            | "none"
                            | "disc"
                            | "circle"
                            | "square"
                            | "unsupported"
                    ) || (*kind == "1" && tag != "ol")
                })
        {
            output.unverified |= marker == "unsupported";
            detail.push(':');
            detail.push_str(marker);
        }
        output.open(tag, detail);
    }
    if kind == "codeBlock" {
        output.open("code", String::new());
    }
    if let Some(children) = node["content"].as_array() {
        for child in children {
            json_node(child, output, hashes);
        }
    }
    if kind == "codeBlock" {
        output.close("code");
    }
    if !tag.is_empty() {
        output.close(tag);
    }
}

fn content(value: &RichContentApi, hashes: &ResourceHashes) -> Content {
    let mut result = Content::default();
    if value.html.trim().is_empty() {
        if let Some(document) = &value.document {
            json_node(document, &mut result, hashes);
        } else {
            result.open("p", String::new());
            result.text(&value.plain_text);
            result.close("p");
        }
        result.tokens = canonicalize_tokens(&result.tokens);
    } else {
        let fragment = Html::parse_fragment(&value.html);
        html_node(fragment.tree.root(), &mut result, hashes);
        result.tokens = canonicalize_tokens(&result.tokens);
        if let Some(document) = &value.document {
            let mut structured = Content::default();
            json_node(document, &mut structured, hashes);
            structured.tokens = canonicalize_tokens(&structured.tokens);
            if structured.tokens != result.tokens {
                result.unverified = true;
                result
                    .tokens
                    .push(("document-differs-from-html".into(), String::new()));
                result.tokens.extend(structured.tokens);
            } else if structured.meaningful {
                // Token comparison folds spaces. The editor retains the printed option spelling.
                result.text = structured.text;
            }
            result.image_ids.extend(structured.image_ids);
            result.unverified |= structured.unverified;
        }
    }
    if let Some(xml) = value
        .source_ooxml
        .as_ref()
        .filter(|xml| !xml.trim().is_empty())
    {
        result.tokens.push((
            "source-ooxml".into(),
            lower_hex(&Sha256::digest(xml.as_bytes())),
        ));
    }
    result
}

/// Use the editor's printed text for exports, including superscript and subscript marks.
pub(super) fn excel_text(value: &RichContentApi) -> String {
    let mut parsed = Content {
        excel_script_offsets: Some(Vec::new()),
        ..Content::default()
    };
    if let Some(document) = &value.document {
        json_node(document, &mut parsed, &HashMap::new());
        if parsed.meaningful {
            return parsed
                .text
                .strip_suffix('\n')
                .unwrap_or(&parsed.text)
                .to_owned();
        }
        // Some historical editor documents are empty and keep their only content in HTML.
        parsed = Content {
            excel_script_offsets: Some(Vec::new()),
            ..Content::default()
        };
    }
    html_node(
        Html::parse_fragment(&value.html).tree.root(),
        &mut parsed,
        &HashMap::new(),
    );
    if parsed.has_script
        || (parsed.meaningful
            && (value.plain_text.trim().is_empty()
                || parsed.text.trim() == value.plain_text.trim()))
    {
        parsed
            .text
            .strip_suffix('\n')
            .unwrap_or(&parsed.text)
            .to_owned()
    } else {
        value.plain_text.clone()
    }
}

fn searchable_text(value: &RichContentApi) -> String {
    content(value, &HashMap::new()).text.trim().to_owned()
}

/// A formula or figure can render as "AB" while representing a single answer.
pub fn plain_choice_answer(value: &RichContentApi) -> Option<String> {
    let parsed = content(value, &HashMap::new());
    if parsed.tokens.iter().any(|(kind, _)| {
        matches!(
            kind.as_str(),
            "formula"
                | "image"
                | "unmanaged-image"
                | "opaque"
                | "open:table"
                | "open:sup"
                | "open:sub"
        )
    }) {
        return None;
    }
    Some(parsed.text)
}

pub fn has_content(value: &RichContentApi) -> bool {
    content(value, &HashMap::new()).meaningful
}

pub fn normalize_search_fields(draft: &QuestionDraftApi) -> QuestionDraftApi {
    let mut draft = draft.clone();
    draft.stem.plain_text = searchable_text(&draft.stem);
    draft.answer.plain_text = searchable_text(&draft.answer);
    draft.explanation.plain_text = searchable_text(&draft.explanation);
    for option in &mut draft.options {
        option.content.plain_text = searchable_text(&option.content);
    }
    draft
}

fn fields(draft: &QuestionDraftApi) -> impl Iterator<Item = &RichContentApi> {
    [&draft.stem, &draft.answer, &draft.explanation]
        .into_iter()
        .chain(draft.options.iter().map(|option| &option.content))
}

pub async fn resource_hashes(
    connection: &mut SqliteConnection,
    drafts: &[&QuestionDraftApi],
) -> CommandResult<ResourceHashes> {
    let mut ids = BTreeSet::new();
    for draft in drafts {
        for field in fields(draft) {
            ids.extend(content(field, &HashMap::new()).image_ids);
        }
    }
    let mut hashes = HashMap::new();
    for id in ids {
        if let Some(hash) =
            sqlx::query_scalar::<_, Vec<u8>>("SELECT sha256 FROM resources WHERE id = ?")
                .bind(&id)
                .fetch_optional(&mut *connection)
                .await
                .map_err(CommandError::database)?
        {
            hashes.insert(id, lower_hex(&hash));
        }
    }
    Ok(hashes)
}

pub fn fingerprint(draft: &QuestionDraftApi, hashes: &ResourceHashes) -> Vec<u8> {
    // JSON frames each field unambiguously, including table/superscript
    // structure and opaque original content that cannot safely be flattened.
    let answer = content(&draft.answer, hashes);
    let mut tokens = vec![content(&draft.stem, hashes).tokens];
    let mut correct_literal = Vec::new();
    let mut option_texts = Vec::with_capacity(draft.options.len());
    // Record where the literal answer occurs instead of storing transient option IDs.
    for (i, option) in draft.options.iter().enumerate() {
        let parsed = content(&option.content, hashes);
        if parsed.text.trim() == answer.text.trim() {
            correct_literal.push(i);
        }
        option_texts.push(parsed.text.trim().nfc().collect::<String>());
        tokens.push(parsed.tokens);
    }
    let folded: Vec<String> = option_texts
        .iter()
        .map(|s| super::choice_answer::fold_width(s))
        .collect();
    // Keep established width equivalence unless two options actually differ by it.
    let ordered_text: Vec<_> = folded
        .iter()
        .enumerate()
        .map(|(i, text)| {
            if folded
                .iter()
                .enumerate()
                .any(|(j, other)| text == other && option_texts[i] != option_texts[j])
            {
                vec![text, &option_texts[i]]
            } else {
                vec![text]
            }
        })
        .collect();
    tokens.push(answer.tokens);
    tokens.push(content(&draft.explanation, hashes).tokens);
    let identity = serde_json::json!([
        FINGERPRINT_VERSION,
        draft.question_type,
        draft.options.len(),
        tokens,
        correct_literal,
        ordered_text
    ]);
    Sha256::digest(identity.to_string().as_bytes()).to_vec()
}

pub fn comparable(draft: &QuestionDraftApi, hashes: &ResourceHashes) -> bool {
    fields(draft).all(|field| !content(field, hashes).unverified)
}

const REBUILD_BATCH_SIZE: i64 = 64;
type PendingQuestion = (String, String, String, String, String, String, String);
const PENDING_BATCH_SQL: &str = "SELECT id, question_type, subject_id, chapter_id, stem_json, answer_json, explanation_json \
     FROM questions WHERE id > ? AND fingerprint_version <> ? ORDER BY id LIMIT ?";

/// Rebuild derived fields without changing business JSON, question versions,
/// timestamps or paper snapshots. Each bounded batch commits atomically; a
/// retry skips committed rows and never rescans their prefix for every item.
#[cfg(test)]
pub async fn rebuild_pending(
    connection: &mut SqliteConnection,
    only_id: Option<&str>,
) -> CommandResult<usize> {
    rebuild_pending_with_progress(connection, only_id, |_, _| {}).await
}

pub async fn rebuild_pending_with_progress(
    connection: &mut SqliteConnection,
    only_id: Option<&str>,
    mut progress: impl FnMut(usize, usize),
) -> CommandResult<usize> {
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM questions WHERE fingerprint_version <> ? AND (? IS NULL OR id = ?)",
    )
    .bind(FINGERPRINT_VERSION)
    .bind(only_id)
    .bind(only_id)
    .fetch_one(&mut *connection)
    .await
    .map_err(CommandError::database)?;
    let total = usize::try_from(total).map_err(CommandError::database)?;
    let mut rebuilt = 0;
    let mut last_id = String::new();
    progress(0, total);
    loop {
        let mut transaction = connection.begin().await.map_err(CommandError::database)?;
        let batch_result = async {
            let rows = if let Some(id) = only_id {
                sqlx::query_as::<_, PendingQuestion>(
                    "SELECT id, question_type, subject_id, chapter_id, stem_json, answer_json, explanation_json \
                     FROM questions WHERE id = ? AND fingerprint_version <> ?"
                ).bind(id).bind(FINGERPRINT_VERSION).fetch_all(&mut *transaction).await
            } else {
                sqlx::query_as::<_, PendingQuestion>(PENDING_BATCH_SQL)
                    .bind(&last_id).bind(FINGERPRINT_VERSION).bind(REBUILD_BATCH_SIZE).fetch_all(&mut *transaction).await
            }.map_err(CommandError::database)?;
            let count = rows.len();
            let next_id = rows.last().map(|row| row.0.clone());
            for row in rows {
                rebuild_one(&mut transaction, row).await?;
            }
            Ok::<_, super::models::CommandError>((count, next_id))
        }.await;
        let (count, next_id) = match batch_result {
            Ok(batch) => batch,
            Err(error) => {
                // Finish rollback before the migration layer closes/removes
                // its candidate. Do not leave Windows cleanup racing SQLite.
                let _ = transaction.rollback().await;
                return Err(error);
            }
        };
        transaction.commit().await.map_err(CommandError::database)?;
        let Some(next_id) = next_id else {
            break;
        };
        last_id = next_id;
        rebuilt += count;
        progress(rebuilt, total);
        if only_id.is_some() {
            break;
        }
    }
    Ok(rebuilt)
}

async fn rebuild_one(connection: &mut SqliteConnection, row: PendingQuestion) -> CommandResult<()> {
    let (id, question_type, subject_id, chapter_id, stem, answer, explanation) = row;
    let rows = sqlx::query_as::<_, (String, i64, String)>(
        "SELECT id, position, content_json FROM question_options WHERE question_id = ? ORDER BY position"
    ).bind(&id).fetch_all(&mut *connection).await.map_err(CommandError::database)?;
    let mut options = Vec::with_capacity(rows.len());
    for (option_id, position, json) in rows {
        options.push(QuestionOptionApi {
            id: option_id,
            position: u32::try_from(position).map_err(CommandError::database)?,
            content: serde_json::from_str(&json).map_err(CommandError::database)?,
        });
    }
    let draft = normalize_search_fields(&QuestionDraftApi {
        unit_id: None,
        answer_review_required: false,
        id: None,
        question_id: Some(id.clone()),
        question_type,
        subject_id,
        chapter_id,
        stem: serde_json::from_str(&stem).map_err(CommandError::database)?,
        answer: serde_json::from_str(&answer).map_err(CommandError::database)?,
        explanation: serde_json::from_str(&explanation).map_err(CommandError::database)?,
        options,
        tag_ids: Vec::new(),
        resource_refs: Vec::new(),
        base_content_version: None,
    });
    let hashes = resource_hashes(connection, &[&draft]).await?;
    let fingerprint = fingerprint(&draft, &hashes);
    let options_plain = draft
        .options
        .iter()
        .map(|o| o.content.plain_text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    sqlx::query("UPDATE questions SET fingerprint_version = ?, fingerprint_comparable = ?, exact_fingerprint = ?, stem_plain = ?, \
        options_plain = ?, answer_plain = ?, explanation_plain = ? WHERE id = ?")
        .bind(FINGERPRINT_VERSION).bind(comparable(&draft, &hashes)).bind(fingerprint).bind(&draft.stem.plain_text).bind(options_plain)
        .bind(&draft.answer.plain_text).bind(&draft.explanation.plain_text).bind(&id)
        .execute(&mut *connection).await.map_err(CommandError::database)?;
    for option in &draft.options {
        sqlx::query("UPDATE question_options SET plain_text = ? WHERE id = ?")
            .bind(&option.content.plain_text)
            .bind(&option.id)
            .execute(&mut *connection)
            .await
            .map_err(CommandError::database)?;
    }
    Ok(())
}

#[cfg(test)]
mod startup_rebuild_tests {
    use super::*;

    #[test]
    fn list_shorthand_matches_longhand_and_distinguishes_decimal() {
        assert_eq!(
            list_marker(Some("list-style:inside upper-alpha"), None),
            Some("A")
        );
        assert_eq!(
            list_marker(
                Some("list-style:upper-alpha !important; list-style-type:decimal"),
                None
            ),
            Some("A")
        );
        assert_eq!(
            list_marker(
                Some("list-style-type:upper-alpha; list-style:decimal outside"),
                None
            ),
            Some("1")
        );
        // 空声明按 CSS 规范忽略，不退化为 disc；但仅指定位置的 `list-style: inside` 仍按简写重置为 disc
        assert_eq!(list_marker(Some("list-style:"), None), None);
        assert_eq!(list_marker(Some("list-style-type:   "), None), None);
        assert_eq!(list_marker(Some("list-style: !important"), None), None);
        assert_eq!(
            list_marker(Some("list-style: upper-alpha; list-style:"), None),
            Some("A")
        );
        assert_eq!(list_marker(Some("list-style: inside"), None), Some("disc"));
        assert_eq!(list_marker(Some("list-style: outside"), None), Some("disc"));

        let empty_style_ol = content(
            &RichContentApi {
                schema_version: 1,
                editor: None,
                editor_version: None,
                html: r#"<ol style="list-style:"><li>x</li></ol>"#.into(),
                plain_text: String::new(),
                document: None,
                source_ooxml: None,
            },
            &ResourceHashes::new(),
        );
        let plain_ol = content(
            &RichContentApi {
                schema_version: 1,
                editor: None,
                editor_version: None,
                html: "<ol><li>x</li></ol>".into(),
                plain_text: String::new(),
                document: None,
                source_ooxml: None,
            },
            &ResourceHashes::new(),
        );
        assert_eq!(empty_style_ol.tokens, plain_ol.tokens);

        let inside_ol = content(
            &RichContentApi {
                schema_version: 1,
                editor: None,
                editor_version: None,
                html: r#"<ol style="list-style: inside"><li>x</li></ol>"#.into(),
                plain_text: String::new(),
                document: None,
                source_ooxml: None,
            },
            &ResourceHashes::new(),
        );
        assert_eq!(
            inside_ol.tokens.first(),
            Some(&("open:ol".to_owned(), "1:disc".to_owned()))
        );

        // 纯空白 source_ooxml 必须被过滤，不产生 source-ooxml token；非空白则参与指纹
        let whitespace_ooxml = content(
            &RichContentApi {
                schema_version: 1,
                editor: None,
                editor_version: None,
                html: "<p>题干</p>".into(),
                plain_text: String::new(),
                document: None,
                source_ooxml: Some("   \n\t  ".into()),
            },
            &ResourceHashes::new(),
        );
        let no_ooxml = content(
            &RichContentApi {
                schema_version: 1,
                editor: None,
                editor_version: None,
                html: "<p>题干</p>".into(),
                plain_text: String::new(),
                document: None,
                source_ooxml: None,
            },
            &ResourceHashes::new(),
        );
        assert_eq!(whitespace_ooxml.tokens, no_ooxml.tokens);
        assert!(
            !whitespace_ooxml
                .tokens
                .iter()
                .any(|(kind, _)| kind == "source-ooxml")
        );

        let non_empty_ooxml = content(
            &RichContentApi {
                schema_version: 1,
                editor: None,
                editor_version: None,
                html: "<p>题干</p>".into(),
                plain_text: String::new(),
                document: None,
                source_ooxml: Some("<w:p><w:r><w:t>题干</w:t></w:r></w:p>".into()),
            },
            &ResourceHashes::new(),
        );
        assert!(
            non_empty_ooxml
                .tokens
                .iter()
                .any(|(kind, _)| kind == "source-ooxml")
        );
    }

    #[test]
    fn literal_code_tokens_agree_between_html_and_editor_documents() {
        let html = |source: &str| {
            let fragment = Html::parse_fragment(source);
            let mut output = Content::default();
            html_node(fragment.tree.root(), &mut output, &ResourceHashes::new());
            output.tokens
        };
        let mut structured = Content::default();
        json_node(
            &serde_json::json!({"type":"doc","content":[{"type":"codeBlock","content":[{"type":"text","text":"if x:\n    print(x)"}]}]}),
            &mut structured,
            &ResourceHashes::new(),
        );
        let indented = html("<pre><code>if x:\n    print(x)</code></pre>");
        assert_eq!(structured.tokens, indented);
        assert_ne!(indented, html("<pre><code>if x:\nprint(x)</code></pre>"));
        assert_ne!(html("<pre>AX</pre><pre>BY</pre>"), html("<pre>AXBY</pre>"));
        assert_ne!(
            html("<ol><li>x</li></ol>"),
            html("<ol><li value='8'>x</li></ol>")
        );
    }

    fn id(index: usize) -> String {
        format!("00000000-0000-7000-8000-{index:012}")
    }

    async fn fixture(count: usize) -> SqliteConnection {
        let mut connection = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations")
            .run_direct(&mut connection)
            .await
            .unwrap();
        let mut transaction = connection.begin().await.unwrap();
        sqlx::query("INSERT INTO subjects (id, name, name_key, created_at_ms, updated_at_ms) VALUES (?, 'test', 'test', 1, 1)")
            .bind(id(90000)).execute(&mut *transaction).await.unwrap();
        sqlx::query("INSERT INTO chapters (id, subject_id, name, name_key, created_at_ms, updated_at_ms) VALUES (?, ?, 'test', 'test', 1, 1)")
            .bind(id(90001)).bind(id(90000)).execute(&mut *transaction).await.unwrap();
        let rich = serde_json::json!({"schemaVersion":1,"html":"<p>x<sup>2</sup></p>","plainText":"stale"}).to_string();
        for index in 0..count {
            sqlx::query("INSERT INTO questions (id, question_type, subject_id, chapter_id, stem_json, answer_json, explanation_json, stem_plain, answer_plain, exact_fingerprint, content_version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, 'short_answer', ?, ?, ?, ?, ?, 'stale', 'stale', zeroblob(32), 4, 1, 7, ?)")
                .bind(id(index)).bind(id(90000)).bind(id(90001)).bind(&rich).bind(&rich).bind(&rich)
                .bind(if index % 7 == 0 { Some(9_i64) } else { None })
                .execute(&mut *transaction).await.unwrap();
            sqlx::query("INSERT INTO question_options (id, question_id, position, content_json, plain_text, created_at_ms, updated_at_ms) VALUES (?, ?, 0, ?, 'stale', 1, 7)")
                .bind(id(100000 + index)).bind(id(index)).bind(&rich).execute(&mut *transaction).await.unwrap();
        }
        transaction.commit().await.unwrap();
        connection
    }

    #[tokio::test]
    async fn failed_batch_rolls_back_options_and_questions_then_retry_completes_all_rows() {
        let mut connection = fixture(150).await;
        let original: String = sqlx::query_scalar("SELECT stem_json FROM questions WHERE id = ?")
            .bind(id(100))
            .fetch_one(&mut connection)
            .await
            .unwrap();
        sqlx::query("UPDATE questions SET stem_json = '{}' WHERE id = ?")
            .bind(id(100))
            .execute(&mut connection)
            .await
            .unwrap();
        let mut events = Vec::new();
        assert!(
            rebuild_pending_with_progress(&mut connection, None, |done, total| events
                .push((done, total)))
            .await
            .is_err()
        );
        assert_eq!(events, vec![(0, 150), (64, 150)]);
        let rebuilt: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM questions WHERE fingerprint_version = ?")
                .bind(FINGERPRINT_VERSION)
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert_eq!(rebuilt, 64);
        let uncommitted_options: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM question_options WHERE question_id >= ? AND plain_text <> 'stale'").bind(id(64)).fetch_one(&mut connection).await.unwrap();
        assert_eq!(uncommitted_options, 0);
        sqlx::query("UPDATE questions SET stem_json = ? WHERE id = ?")
            .bind(&original)
            .bind(id(100))
            .execute(&mut connection)
            .await
            .unwrap();
        events.clear();
        assert_eq!(
            rebuild_pending_with_progress(&mut connection, None, |done, total| events
                .push((done, total)))
            .await
            .unwrap(),
            86
        );
        assert_eq!(events, vec![(0, 86), (64, 86), (86, 86)]);
        let preserved: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM questions WHERE fingerprint_version = ? AND stem_json = ? AND content_version = 4 AND updated_at_ms = 7 AND stem_plain = 'x2'").bind(FINGERPRINT_VERSION).bind(&original).fetch_one(&mut connection).await.unwrap();
        assert_eq!(preserved, 150);
        let deleted: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM questions WHERE deleted_at_ms = 9 AND fingerprint_version = ?",
        )
        .bind(FINGERPRINT_VERSION)
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(deleted, 22);
        assert_eq!(rebuild_pending(&mut connection, None).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn bounded_cursor_uses_index_seek_and_single_id_rebuild_is_scoped() {
        use sqlx::Row;
        let mut connection = fixture(150).await;
        let plan = sqlx::query(&format!("EXPLAIN QUERY PLAN {PENDING_BATCH_SQL}"))
            .bind(id(100))
            .bind(FINGERPRINT_VERSION)
            .bind(REBUILD_BATCH_SIZE)
            .fetch_all(&mut connection)
            .await
            .unwrap();
        assert!(
            plan.iter().any(|row| {
                let detail: String = row.get("detail");
                detail.contains("SEARCH questions") && detail.contains("id>?")
            }),
            "a batch must seek past its cursor rather than rescan the processed prefix"
        );
        assert_eq!(
            rebuild_pending(&mut connection, Some(&id(99)))
                .await
                .unwrap(),
            1
        );
        let upgraded: Vec<String> =
            sqlx::query_scalar("SELECT id FROM questions WHERE fingerprint_version = ?")
                .bind(FINGERPRINT_VERSION)
                .fetch_all(&mut connection)
                .await
                .unwrap();
        assert_eq!(upgraded, vec![id(99)]);
        assert_eq!(
            rebuild_pending(&mut connection, Some(&id(999)))
                .await
                .unwrap(),
            0
        );
    }

    #[test]
    fn canonicalizes_nested_marks_empty_paragraphs_and_css_overrides() {
        let rich = |html: &str, document: Option<Value>| RichContentApi {
            schema_version: 1,
            editor: None,
            editor_version: None,
            html: html.into(),
            plain_text: String::new(),
            document,
            source_ooxml: None,
        };
        // 重叠行内格式拆分在 HTML 与 ProseMirror JSON 间应等价，不触发 document-differs-from-html
        let doc = serde_json::json!({
            "type": "doc",
            "content": [
                {
                    "type": "paragraph",
                    "content": [
                        { "type": "text", "text": "a", "marks": [{ "type": "bold" }] },
                        { "type": "text", "text": "b", "marks": [{ "type": "bold" }, { "type": "italic" }] }
                    ]
                },
                { "type": "paragraph" }
            ]
        });
        let parsed = content(
            &rich("<p><strong>a<em>b</em></strong></p><p><br></p>", Some(doc)),
            &ResourceHashes::new(),
        );
        assert!(
            !parsed.unverified,
            "重叠行内格式和空段落不应误报差异: {:?}",
            parsed.tokens
        );

        // CSS 显式关闭的语义标签与普通 span 等价，非法 !bogus 声明被忽略
        let a = content(
            &rich(
                r#"<p><strong style="font-weight:normal">x</strong><s style="text-decoration:none">y</s></p>"#,
                None,
            ),
            &ResourceHashes::new(),
        );
        let b = content(
            &rich("<p><span>x</span><span>y</span></p>", None),
            &ResourceHashes::new(),
        );
        assert_eq!(a.tokens, b.tokens);

        let c = content(
            &rich(
                r#"<p><span style="text-decoration:underline; text-decoration:none !bogus">z</span></p>"#,
                None,
            ),
            &ResourceHashes::new(),
        );
        let d = content(&rich("<p><u>z</u></p>", None), &ResourceHashes::new());
        assert_eq!(c.tokens, d.tokens);

        // 多子嵌套行内标记（如 <u>这是<strong>重点</strong></u>）与行内 code 嵌套在 HTML 与 Tiptap JSON 间应等价
        let multi_child_doc = serde_json::json!({
            "type": "doc",
            "content": [{
                "type": "paragraph",
                "content": [
                    { "type": "text", "text": "这是", "marks": [{ "type": "underline" }] },
                    { "type": "text", "text": "重点", "marks": [{ "type": "underline" }, { "type": "bold" }] }
                ]
            }]
        });
        let multi_parsed = content(
            &rich(
                "<p><u>这是<strong>重点</strong></u></p>",
                Some(multi_child_doc),
            ),
            &ResourceHashes::new(),
        );
        assert!(
            !multi_parsed.unverified,
            "多子嵌套行内标记不应误报 HTML/JSON 不一致: {:?}",
            multi_parsed.tokens
        );

        let inline_code_doc = serde_json::json!({
            "type": "doc",
            "content": [{
                "type": "paragraph",
                "content": [
                    { "type": "text", "text": "x", "marks": [{ "type": "code" }, { "type": "bold" }] }
                ]
            }]
        });
        let inline_code_parsed = content(
            &rich(
                "<p><code><strong>x</strong></code></p>",
                Some(inline_code_doc),
            ),
            &ResourceHashes::new(),
        );
        assert!(
            !inline_code_parsed.unverified,
            "行内 code 嵌套粗体不应误报 HTML/JSON 不一致: {:?}",
            inline_code_parsed.tokens
        );

        // <pre><code> 代码块应保留原块结构与空白
        let pre_a = content(
            &rich("<pre><code>a  b</code></pre>", None),
            &ResourceHashes::new(),
        );
        let pre_b = content(
            &rich("<pre><code>a b</code></pre>", None),
            &ResourceHashes::new(),
        );
        assert_ne!(pre_a.tokens, pre_b.tokens);

        // 行内样式包裹 mathNode 与受管 image 时，HTML 与 Tiptap JSON 必须保持一致且可精确比对
        let img_id = "018f4b00-0000-7000-8000-000000000099";
        let mut hashes = ResourceHashes::new();
        hashes.insert(img_id.to_owned(), "sha256-demo".to_owned());
        let styled_media_doc = serde_json::json!({
            "type": "doc",
            "content": [{
                "type": "paragraph",
                "content": [
                    { "type": "text", "text": "已知 ", "marks": [{ "type": "bold" }] },
                    { "type": "mathNode", "attrs": { "latex": "x+1" }, "marks": [{ "type": "bold" }] },
                    { "type": "image", "attrs": { "resourceId": img_id, "src": "", "alt": "" }, "marks": [{ "type": "bold" }] }
                ]
            }]
        });
        let styled_media_item = rich(
            &format!(
                "<p><strong>已知 <span class=\"math-node\" data-latex=\"x+1\">x+1</span><img data-resource-id=\"{img_id}\" src=\"\" alt=\"\"></strong></p>"
            ),
            Some(styled_media_doc),
        );
        let styled_media_parsed = content(&styled_media_item, &hashes);
        assert!(
            !styled_media_parsed.unverified,
            "带行内样式的公式与图片节点不应触发 document-differs-from-html: {:?}",
            styled_media_parsed.tokens
        );

        // 大写或带空白受管图片 UUID、多层下划线以及超 i32 范围列表属性在 HTML 与 Tiptap JSON 间应完全一致
        let upper_img_id = "  018F4B00-0000-7000-8000-000000000099 ";
        let upper_doc = serde_json::json!({
            "type": "doc",
            "content": [
                {
                    "type": "paragraph",
                    "content": [
                        {
                            "type": "text",
                            "text": "重点",
                            "marks": [
                                { "type": "underline", "attrs": { "lineStyle": "double" } },
                                { "type": "underline", "attrs": { "lineStyle": "wavy" } }
                            ]
                        },
                        { "type": "image", "attrs": { "resourceId": upper_img_id, "src": "", "alt": "" } }
                    ]
                },
                {
                    "type": "orderedList",
                    "attrs": { "start": 3_000_000_000_i64 },
                    "content": [{
                        "type": "listItem",
                        "attrs": { "value": 3_000_000_000_i64 },
                        "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "项" }] }]
                    }]
                }
            ]
        });
        let upper_html = format!(
            "<p><u style=\"text-decoration:underline double\"><u style=\"text-decoration:underline wavy\">重点</u></u><img data-resource-id=\"{img_id}\" src=\"\" alt=\"\"></p><ol start=\"3000000000\"><li value=\"3000000000\"><p>项</p></li></ol>"
        );
        let upper_parsed = content(&rich(&upper_html, Some(upper_doc)), &hashes);
        assert!(
            !upper_parsed.unverified,
            "大写 UUID、多层 underline 与超界列表整数必须与 HTML 精确一致: {:?}",
            upper_parsed.tokens
        );
    }
}

#[cfg(test)]
mod upgrade_acceptance_tests {
    use std::{fs, path::PathBuf};

    use sqlx::{Connection, migrate::Migrate};

    use crate::{
        db::{Database, DatabasePaths},
        startup::StartupProgress,
    };

    fn test_root(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "zhitiku-db-{name}-{}",
            uuid::Uuid::now_v7().simple()
        ))
    }

    #[tokio::test]
    async fn startup_retries_large_legacy_upgrade_from_original_after_interrupted_candidate() {
        let root = test_root("startup-interrupted-candidate");
        let paths = DatabasePaths::new(&root);
        paths.prepare().unwrap();
        let mut source = crate::db::connect_raw_connection(paths.database_file(), true)
            .await
            .unwrap();
        sqlx::query("PRAGMA application_id = 1515473749")
            .execute(&mut source)
            .await
            .unwrap();
        source.ensure_migrations_table().await.unwrap();
        for migration in crate::db::migrator()
            .iter()
            .filter(|migration| migration.version <= 21)
        {
            source.apply(migration).await.unwrap();
        }
        let subject = uuid::Uuid::now_v7().to_string();
        let chapter = uuid::Uuid::now_v7().to_string();
        let rich = serde_json::json!({"schemaVersion":1,"html":"<p>x<sup>2</sup></p>","plainText":"old-cache"}).to_string();
        let mut transaction = source.begin().await.unwrap();
        sqlx::query("INSERT INTO app_meta VALUES (1, ?, 'old-startup-test', 1)")
            .bind(uuid::Uuid::now_v7().to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("INSERT INTO subjects (id, name, name_key, created_at_ms, updated_at_ms) VALUES (?, 'test', 'test', 1, 1)").bind(&subject).execute(&mut *transaction).await.unwrap();
        sqlx::query("INSERT INTO chapters (id, subject_id, name, name_key, created_at_ms, updated_at_ms) VALUES (?, ?, 'test', 'test', 1, 1)").bind(&chapter).bind(&subject).execute(&mut *transaction).await.unwrap();
        for index in 0..1025 {
            sqlx::query("INSERT INTO questions (id, question_type, subject_id, chapter_id, stem_json, answer_json, explanation_json, stem_plain, answer_plain, exact_fingerprint, content_version, created_at_ms, updated_at_ms) VALUES (?, 'short_answer', ?, ?, ?, ?, ?, 'old-cache', 'old-cache', zeroblob(32), 4, 1, 7)")
                .bind(format!("00000000-0000-7000-8000-{index:012}")).bind(&subject).bind(&chapter).bind(&rich).bind(&rich).bind(&rich)
                .execute(&mut *transaction).await.unwrap();
        }
        transaction.commit().await.unwrap();

        // Model a previous process stopping after one committed rebuild batch.
        // Only the disposable candidate is deliberately damaged in this fixture.
        let abandoned = paths
            .database_file()
            .parent()
            .unwrap()
            .join(".zhitiku-migration-interrupted-test.sqlite3");
        Database::create_consistent_snapshot_for_test(&mut source, &abandoned)
            .await
            .unwrap();
        source.close().await.unwrap();
        let original = fs::read(paths.database_file()).unwrap();
        let mut candidate = crate::db::connect_raw_connection(&abandoned, false)
            .await
            .unwrap();
        crate::db::migrator()
            .run_direct(&mut candidate)
            .await
            .unwrap();
        sqlx::query("UPDATE questions SET stem_json = '{}' WHERE id = '00000000-0000-7000-8000-000000000065'").execute(&mut candidate).await.unwrap();
        assert!(
            crate::api::content_identity::rebuild_pending(&mut candidate, None)
                .await
                .is_err()
        );
        let rebuilt: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM questions WHERE fingerprint_version = ?")
                .bind(crate::api::content_identity::FINGERPRINT_VERSION)
                .fetch_one(&mut candidate)
                .await
                .unwrap();
        assert_eq!(rebuilt, 64);
        candidate.close().await.unwrap();
        assert_eq!(fs::read(paths.database_file()).unwrap(), original);
        let abandoned_bytes = fs::read(&abandoned).unwrap();

        let progress = StartupProgress::default();
        progress.start_logging(&root.join("diagnostics"), "test");
        let database = crate::api::open_database_with_progress(&root, "test", &progress)
            .await
            .unwrap();
        let preserved: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM questions WHERE fingerprint_version = ? AND stem_json = ? AND content_version = 4 AND updated_at_ms = 7 AND stem_plain = 'x2'")
            .bind(crate::api::content_identity::FINGERPRINT_VERSION)
            .bind(&rich)
            .fetch_one(database.pool())
            .await
            .unwrap();
        assert_eq!(preserved, 1025);
        database.close().await;
        assert_eq!(
            fs::read(&abandoned).unwrap(),
            abandoned_bytes,
            "a prior candidate must never replace the original on retry"
        );
        let backups: Vec<_> = fs::read_dir(paths.backup_dir())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(backups.len(), 1);
        let mut backup = crate::db::connect_raw_connection(&backups[0], false)
            .await
            .unwrap();
        let legacy_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM questions WHERE fingerprint_version = 1 AND stem_json = ?",
        )
        .bind(&rich)
        .fetch_one(&mut backup)
        .await
        .unwrap();
        assert_eq!(legacy_rows, 1025);
        backup.close().await.unwrap();
        let log = fs::read_to_string(root.join("diagnostics/logs/startup-latest.jsonl")).unwrap();
        assert!(log.contains("\"phase\":\"snapshot\""));
        assert!(log.contains("\"completed\":1025"));
        assert!(log.contains("\"phase\":\"switched_validation\""));
        drop(progress);
        crate::db::remove_test_root(&root).await;
    }

    #[tokio::test]
    async fn acceptance_v21_upgrade_rebuilds_math_identity_and_retains_original_database() {
        let root = test_root("v21-rich-identity");
        let paths = DatabasePaths::new(&root);
        paths.prepare().unwrap();
        let mut connection = crate::db::connect_raw_connection(paths.database_file(), true)
            .await
            .unwrap();
        sqlx::query("PRAGMA application_id = 1515473749")
            .execute(&mut connection)
            .await
            .unwrap();
        connection.ensure_migrations_table().await.unwrap();
        for migration in crate::db::migrator().iter().filter(|m| m.version <= 21) {
            connection.apply(migration).await.unwrap();
        }
        sqlx::query("INSERT INTO app_meta (singleton_id, database_uuid, created_by_app_version, created_at_ms) VALUES (1, ?, '0.1.83', 1)")
            .bind(uuid::Uuid::now_v7().to_string()).execute(&mut connection).await.unwrap();
        let subject = uuid::Uuid::now_v7().to_string();
        let chapter = uuid::Uuid::now_v7().to_string();
        sqlx::query("INSERT INTO subjects (id, name, name_key, sort_order, created_at_ms, updated_at_ms) VALUES (?, '验收', '验收', 0, 1, 1)")
            .bind(&subject).execute(&mut connection).await.unwrap();
        sqlx::query("INSERT INTO chapters (id, subject_id, name, name_key, sort_order, created_at_ms, updated_at_ms) VALUES (?, ?, '公式', '公式', 0, 1, 1)")
            .bind(&chapter).bind(&subject).execute(&mut connection).await.unwrap();
        let blank = serde_json::json!({"schemaVersion":1,"html":"","plainText":""}).to_string();
        for latex in ["x^2", "x^3"] {
            let rich = serde_json::json!({"schemaVersion":1,"html":format!("<p><span data-latex='{latex}'></span></p>"),"plainText":""}).to_string();
            sqlx::query("INSERT INTO questions (id, question_type, subject_id, chapter_id, stem_json, answer_json, explanation_json, stem_plain, answer_plain, exact_fingerprint, content_version, created_at_ms, updated_at_ms) VALUES (?, 'short_answer', ?, ?, ?, ?, ?, '', '', zeroblob(32), 4, 1, 7)")
                .bind(uuid::Uuid::now_v7().to_string()).bind(&subject).bind(&chapter).bind(&rich).bind(&rich).bind(&blank)
                .execute(&mut connection).await.unwrap();
        }
        connection.close().await.unwrap();
        let database = crate::api::open_database(&root, "0.1.84-test")
            .await
            .unwrap();
        let rebuilt: i64 = sqlx::query_scalar("SELECT COUNT(DISTINCT exact_fingerprint) FROM questions WHERE fingerprint_version = ? AND fingerprint_comparable = 1 AND content_version = 4 AND updated_at_ms = 7 AND stem_plain IN ('x^2', 'x^3')")
            .bind(crate::api::content_identity::FINGERPRINT_VERSION)
            .fetch_one(database.pool()).await.unwrap();
        assert_eq!(rebuilt, 2);
        assert!(
            fs::read_dir(paths.backup_dir())
                .unwrap()
                .filter_map(Result::ok)
                .any(|entry| entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("zhitiku-pre-migration-"))
        );
        database.close().await;
        drop(database);
        crate::db::remove_test_root(&root).await;
    }

    #[tokio::test]
    async fn v27_upgrade_separates_literal_choice_answers_and_preserves_source_rows() {
        verify_choice_upgrade(
            27,
            3,
            &[("AB CD", ["AB CD", "ABCD"]), ("ABCD", ["AB CD", "ABCD"])],
        )
        .await;
    }

    #[tokio::test]
    async fn v28_upgrade_separates_reordered_printed_options_with_identical_letter_answers() {
        verify_choice_upgrade(28, 4, &[("A", ["AB CD", "ABCD"]), ("A", ["ABCD", "AB CD"])]).await;
    }

    #[tokio::test]
    async fn v29_upgrade_separates_cobalt_and_carbon_monoxide() {
        verify_choice_upgrade(29, 5, &[("A", ["Co", "Cu"]), ("A", ["CO", "Cu"])]).await;
    }

    #[tokio::test]
    async fn v30_upgrade_separates_case_sensitive_reference_answers() {
        verify_choice_upgrade(30, 6, &[("Co", ["铜", "铁"]), ("CO", ["铜", "铁"])]).await;
    }

    #[tokio::test]
    async fn v31_upgrade_separates_quoted_reference_spacing() {
        verify_choice_upgrade(
            31,
            7,
            &[(r#""a b""#, ["甲", "乙"]), (r#""ab""#, ["甲", "乙"])],
        )
        .await;
    }

    #[tokio::test]
    async fn v32_upgrade_separates_word_boundaries() {
        verify_choice_upgrade(
            32,
            8,
            &[("now here", ["甲", "乙"]), ("nowhere", ["甲", "乙"])],
        )
        .await;
    }

    #[tokio::test]
    async fn v33_upgrade_separates_code_indentation() {
        verify_choice_upgrade(
            33,
            9,
            &[
                ("<code>if x:\n    print(x)</code>", ["甲", "乙"]),
                ("<code>if x:\nprint(x)</code>", ["甲", "乙"]),
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn v34_rebuilds_implicit_reverse_and_typed_list_fingerprints() {
        verify_choice_upgrade(
            34,
            10,
            &[
                (
                    "B",
                    [
                        "<ol reversed><li>甲</li><li>乙</li></ol>",
                        "<ol start='3' type='A'><li>下</li></ol>",
                    ],
                ),
                (
                    "B",
                    [
                        "<ol reversed start='1'><li>甲</li><li>乙</li></ol>",
                        "<ol start='3'><li>下</li></ol>",
                    ],
                ),
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn v35_rebuilds_css_alphabetic_and_numeric_list_fingerprints() {
        verify_choice_upgrade(
            35,
            11,
            &[
                (
                    "A",
                    [
                        "<ol start='3' style='list-style-type:upper-alpha'><li>甲</li></ol>",
                        "乙",
                    ],
                ),
                ("A", ["<ol start='3'><li>甲</li></ol>", "乙"]),
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn v36_rebuilds_colliding_shorthand_and_decimal_list_fingerprints() {
        verify_choice_upgrade(
            36,
            12,
            &[
                (
                    "A",
                    [
                        "<ol style='list-style:inside upper-alpha'><li>甲</li></ol>",
                        "乙",
                    ],
                ),
                (
                    "A",
                    ["<ol style='list-style-type:decimal'><li>甲</li></ol>", "乙"],
                ),
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn v37_rebuilds_indented_and_marked_options_without_editing_questions() {
        verify_choice_upgrade(
            37,
            13,
            &[
                ("A", ["    print(x)", "乙"]),
                ("A", ["print(x)", "乙"]),
                ("A", ["<ol style='list-style:none'><li>甲</li></ol>", "乙"]),
                (
                    "A",
                    [
                        "<ol style='list-style:decimal-leading-zero'><li>甲</li></ol>",
                        "乙",
                    ],
                ),
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn v38_rebuilds_underlined_text_and_unordered_markers_without_editing_questions() {
        verify_choice_upgrade(
            38,
            14,
            &[
                ("A", ["<ul style='list-style:none'><li>甲</li></ul>", "乙"]),
                (
                    "A",
                    ["<ul style='list-style:square'><li>甲</li></ul>", "乙"],
                ),
                ("A", ["<u>风</u>向", "乙"]),
                ("A", ["风<u>向</u>", "乙"]),
            ],
        )
        .await;
    }

    async fn verify_choice_upgrade(
        schema: i64,
        fingerprint_version: i64,
        questions: &[(&str, [&str; 2])],
    ) {
        let root = test_root("choice-positions");
        let paths = DatabasePaths::new(&root);
        paths.prepare().unwrap();
        let mut connection = crate::db::connect_raw_connection(paths.database_file(), true)
            .await
            .unwrap();
        sqlx::query("PRAGMA application_id = 1515473749")
            .execute(&mut connection)
            .await
            .unwrap();
        connection.ensure_migrations_table().await.unwrap();
        for migration in crate::db::migrator().iter().filter(|m| m.version <= schema) {
            connection.apply(migration).await.unwrap();
        }
        sqlx::query("INSERT INTO app_meta VALUES (1, ?, 'test', 1)")
            .bind(uuid::Uuid::now_v7().to_string())
            .execute(&mut connection)
            .await
            .unwrap();
        let subject = uuid::Uuid::now_v7().to_string();
        let chapter = uuid::Uuid::now_v7().to_string();
        sqlx::query("INSERT INTO subjects (id,name,name_key,sort_order,created_at_ms,updated_at_ms) VALUES (?,'学科','学科',0,1,1)").bind(&subject).execute(&mut connection).await.unwrap();
        sqlx::query("INSERT INTO chapters (id,subject_id,name,name_key,sort_order,created_at_ms,updated_at_ms) VALUES (?,?,'章','章',0,1,1)").bind(&chapter).bind(&subject).execute(&mut connection).await.unwrap();
        let field = |text: &str| {
            serde_json::json!({"schemaVersion":1,"html":format!("<p>{text}</p>"),"plainText":text})
                .to_string()
        };
        for &(answer, options) in questions {
            let id = uuid::Uuid::now_v7().to_string();
            sqlx::query("INSERT INTO questions(id,question_type,subject_id,chapter_id,stem_json,answer_json,explanation_json,stem_plain,answer_plain,exact_fingerprint,fingerprint_version,fingerprint_comparable,content_version,created_at_ms,updated_at_ms) VALUES(?,'single_choice',?,?,?,?,?,'选择',?,zeroblob(32),?,1,2,1,7)")
                .bind(&id).bind(&subject).bind(&chapter).bind(field("选择")).bind(field(answer)).bind(field("")).bind(answer).bind(fingerprint_version).execute(&mut connection).await.unwrap();
            for (i, text) in options.iter().enumerate() {
                sqlx::query("INSERT INTO question_options(id,question_id,position,content_json,plain_text,created_at_ms,updated_at_ms) VALUES(?,?,?,?,?,1,7)")
                    .bind(uuid::Uuid::now_v7().to_string()).bind(&id).bind(i as i64).bind(field(text)).bind(text).execute(&mut connection).await.unwrap();
            }
        }
        connection.close().await.unwrap();
        let db = crate::api::open_database(&root, "test").await.unwrap();
        let count: (i64,i64) = sqlx::query_as("SELECT count(*), count(DISTINCT exact_fingerprint) FROM questions WHERE fingerprint_version=? AND content_version=2 AND updated_at_ms=7")
            .bind(crate::api::content_identity::FINGERPRINT_VERSION)
            .fetch_one(db.pool()).await.unwrap();
        let expected = questions.len() as i64;
        assert_eq!(count, (expected, expected));
        db.close().await;
        crate::db::remove_test_root(&root).await;
    }
}
