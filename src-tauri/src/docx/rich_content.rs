//! Converts the bounded HTML stored in `RichContent` into a small, explicit
//! document model that the DOCX writer can render without executing HTML.

use ego_tree::NodeRef;
use scraper::{Html, Node};

const MAX_RICH_NODES: usize = 100_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaperRichContent {
    pub blocks: Vec<PaperBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaperBlock {
    Paragraph(PaperParagraph),
    Table(PaperTable),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaperParagraph {
    pub inlines: Vec<PaperInline>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaperInline {
    Text(PaperTextRun),
    Formula { latex: String },
    Image(PaperImage),
    LineBreak,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaperTextRun {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub underline_style: Option<&'static str>,
    pub strike: bool,
    pub superscript: bool,
    pub subscript: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaperImage {
    pub resource_id: String,
    pub width_px: Option<u32>,
    pub height_px: Option<u32>,
    pub alt: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaperTable {
    pub rows: Vec<PaperTableRow>,
    pub width_px: Option<u32>,
    pub column_widths_px: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaperTableRow {
    pub cells: Vec<PaperTableCell>,
    pub min_height_px: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaperTableCell {
    pub blocks: Vec<PaperBlock>,
    pub column_span: u32,
    pub row_span: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RichContentParse {
    pub content: PaperRichContent,
    pub unsupported: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default)]
struct TextStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    underline_style: Option<&'static str>,
    strike: bool,
    superscript: bool,
    subscript: bool,
    preserve_newlines: bool,
}

pub fn parse_rich_content(html: &str, plain_text: &str) -> RichContentParse {
    if html.trim().is_empty() {
        return RichContentParse {
            content: plain_content(plain_text),
            unsupported: Vec::new(),
        };
    }

    let fragment = Html::parse_fragment(html);
    if fragment.tree.nodes().count() > MAX_RICH_NODES {
        return RichContentParse {
            content: plain_content(plain_text),
            unsupported: vec!["富文本节点数量超过安全上限".to_owned()],
        };
    }

    let mut result = RichContentParse::default();
    for child in fragment.tree.root().children() {
        collect_blocks(
            TextStyle::default(),
            child,
            0,
            false,
            &mut result.content.blocks,
            &mut result.unsupported,
        );
    }
    if result.content.blocks.is_empty() && !plain_text.is_empty() {
        result.content = plain_content(plain_text);
    }
    result
}

fn plain_content(value: &str) -> PaperRichContent {
    let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
    let blocks = normalized
        .split('\n')
        .map(|line| {
            PaperBlock::Paragraph(PaperParagraph {
                inlines: vec![PaperInline::Text(PaperTextRun {
                    text: line.to_owned(),
                    ..PaperTextRun::default()
                })],
            })
        })
        .collect();
    PaperRichContent { blocks }
}

fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "blockquote"
            | "pre"
            | "ul"
            | "ol"
            | "table"
    )
}

fn has_block_children(node: NodeRef<'_, Node>) -> bool {
    node.children().any(|child| {
        child
            .value()
            .as_element()
            .is_some_and(|el| is_block_tag(el.name()))
    })
}

const MAX_HTML_NESTING_DEPTH: usize = 128;

fn record_depth_limit(unsupported: &mut Vec<String>) {
    const MESSAGE: &str = "富文本 HTML 嵌套层数过深，已截断超出安全上限的部分";
    if !unsupported.iter().any(|item| item == MESSAGE) {
        unsupported.push(MESSAGE.to_owned());
    }
}

fn collect_blocks(
    style: TextStyle,
    node: NodeRef<'_, Node>,
    depth: usize,
    in_table_cell: bool,
    blocks: &mut Vec<PaperBlock>,
    unsupported: &mut Vec<String>,
) {
    if depth > MAX_HTML_NESTING_DEPTH {
        record_depth_limit(unsupported);
        return;
    }
    match node.value() {
        Node::Text(text) => {
            if !text.trim().is_empty() {
                let mut inlines = Vec::new();
                collect_inlines(node, style, depth + 1, &mut inlines, unsupported);
                push_paragraph(blocks, inlines);
            }
        }
        Node::Element(element) => match element.name() {
            "html" | "body" => {
                for child in node.children() {
                    collect_blocks(style, child, depth + 1, in_table_cell, blocks, unsupported);
                }
            }
            "div" | "blockquote" if has_block_children(node) => {
                let nested_style = element_style(style, element);
                let mut pending = Vec::new();
                for child in node.children() {
                    if child
                        .value()
                        .as_element()
                        .is_some_and(|el| is_block_tag(el.name()))
                    {
                        if !pending.is_empty() {
                            push_paragraph(blocks, std::mem::take(&mut pending));
                        }
                        collect_blocks(
                            nested_style,
                            child,
                            depth + 1,
                            in_table_cell,
                            blocks,
                            unsupported,
                        );
                    } else if !matches!(child.value(), Node::Text(t) if t.trim().is_empty() && pending.is_empty())
                    {
                        collect_inlines(child, nested_style, depth + 1, &mut pending, unsupported);
                    }
                }
                if !pending.is_empty() {
                    push_paragraph(blocks, pending);
                }
            }
            "pre" => {
                let mut pre_style = element_style(style, element);
                pre_style.preserve_newlines = true;
                let mut inlines = Vec::new();
                for child in node.children() {
                    collect_inlines(child, pre_style, depth + 1, &mut inlines, unsupported);
                }
                push_paragraph(blocks, inlines);
            }
            "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" => {
                let mut inlines = Vec::new();
                for child in node.children() {
                    collect_inlines(
                        child,
                        element_style(style, element),
                        depth + 1,
                        &mut inlines,
                        unsupported,
                    );
                }
                push_paragraph(blocks, inlines);
            }
            "ul" => collect_list(
                element_style(style, element),
                node,
                false,
                depth + 1,
                in_table_cell,
                blocks,
                unsupported,
            ),
            "ol" => collect_list(
                element_style(style, element),
                node,
                true,
                depth + 1,
                in_table_cell,
                blocks,
                unsupported,
            ),
            "table" if in_table_cell => {
                unsupported.push("暂不支持表格中嵌套表格".to_owned());
            }
            "table" => blocks.push(PaperBlock::Table(parse_table(
                element_style(style, element),
                node,
                depth + 1,
                unsupported,
            ))),
            "script" | "style" | "iframe" | "object" | "embed" => {
                unsupported.push(format!("不支持的 HTML 元素 <{}>", element.name()));
            }
            _ => {
                let mut inlines = Vec::new();
                collect_inlines(node, style, depth + 1, &mut inlines, unsupported);
                push_paragraph(blocks, inlines);
            }
        },
        _ => {
            for child in node.children() {
                collect_blocks(style, child, depth + 1, in_table_cell, blocks, unsupported);
            }
        }
    }
}

fn collect_list(
    style: TextStyle,
    node: NodeRef<'_, Node>,
    ordered: bool,
    depth: usize,
    in_table_cell: bool,
    blocks: &mut Vec<PaperBlock>,
    unsupported: &mut Vec<String>,
) {
    if depth > MAX_HTML_NESTING_DEPTH {
        record_depth_limit(unsupported);
        return;
    }
    let Some(list) = node.value().as_element() else {
        return;
    };
    let inherited = crate::rich_style::list_marker(list.attr("style"), list.attr("type"))
        .unwrap_or(if ordered { "1" } else { "disc" });
    let reversed = list.attr("reversed").is_some();
    let mut index = list
        .attr("start")
        .and_then(|s| s.trim().parse::<i32>().ok())
        .unwrap_or_else(|| {
            if reversed {
                node.children()
                    .filter(|c| c.value().as_element().is_some_and(|e| e.name() == "li"))
                    .count() as i32
            } else {
                1
            }
        });
    for child in node.children() {
        let Some(element) = child.value().as_element().filter(|e| e.name() == "li") else {
            continue;
        };
        if let Some(value) = element.attr("value").and_then(|v| v.trim().parse().ok()) {
            index = value;
        }
        let marker = crate::rich_style::list_marker(element.attr("style"), element.attr("type"))
            .unwrap_or(inherited);
        let prefix = match marker {
            "disc" => "• ".into(),
            "circle" => "○ ".into(),
            "square" => "▪ ".into(),
            "none" => String::new(),
            "1" | "01" | "a" | "A" | "i" | "I" => {
                let fmt = match marker {
                    "01" => "decimalZero",
                    "a" => "lowerLetter",
                    "A" => "upperLetter",
                    "i" => "lowerRoman",
                    "I" => "upperRoman",
                    _ => "decimal",
                };
                format!(
                    "{}. ",
                    super::numbering::number(index, fmt).unwrap_or_else(|_| index.to_string())
                )
            }
            _ => {
                unsupported.push("暂不能还原此列表标记".into());
                String::new()
            }
        };
        index = index.saturating_add(if reversed { -1 } else { 1 });
        let li_style = element_style(style, element);
        let mut pending_prefix = Some(prefix);
        let mut inlines: Vec<PaperInline> = Vec::new();
        let flush_inlines = |pending_prefix: &mut Option<String>,
                             inlines: &mut Vec<PaperInline>,
                             blocks: &mut Vec<PaperBlock>| {
            if !inlines.is_empty() {
                let mut paragraph = Vec::with_capacity(inlines.len() + 1);
                if let Some(prefix_text) = pending_prefix.take() {
                    paragraph.push(PaperInline::Text(PaperTextRun {
                        text: prefix_text,
                        ..Default::default()
                    }));
                }
                paragraph.append(inlines);
                push_paragraph(blocks, paragraph);
            }
        };
        for grandchild in child.children() {
            if let Some(child_el) = grandchild.value().as_element() {
                if matches!(child_el.name(), "ol" | "ul") {
                    flush_inlines(&mut pending_prefix, &mut inlines, blocks);
                    if let Some(prefix_text) = pending_prefix.take()
                        && !prefix_text.is_empty()
                    {
                        push_paragraph(
                            blocks,
                            vec![PaperInline::Text(PaperTextRun {
                                text: prefix_text,
                                ..Default::default()
                            })],
                        );
                    }
                    collect_list(
                        element_style(li_style, child_el),
                        grandchild,
                        child_el.name() == "ol",
                        depth + 1,
                        in_table_cell,
                        blocks,
                        unsupported,
                    );
                } else if child_el.name() == "table" {
                    if in_table_cell {
                        unsupported.push("暂不支持表格中嵌套表格".to_owned());
                        continue;
                    }
                    flush_inlines(&mut pending_prefix, &mut inlines, blocks);
                    if let Some(prefix_text) = pending_prefix.take()
                        && !prefix_text.is_empty()
                    {
                        push_paragraph(
                            blocks,
                            vec![PaperInline::Text(PaperTextRun {
                                text: prefix_text,
                                ..Default::default()
                            })],
                        );
                    }
                    blocks.push(PaperBlock::Table(parse_table(
                        element_style(li_style, child_el),
                        grandchild,
                        depth + 1,
                        unsupported,
                    )));
                } else if is_block_tag(child_el.name()) {
                    flush_inlines(&mut pending_prefix, &mut inlines, blocks);
                    let mut child_blocks = Vec::new();
                    collect_blocks(
                        li_style,
                        grandchild,
                        depth + 1,
                        in_table_cell,
                        &mut child_blocks,
                        unsupported,
                    );
                    if let Some(prefix_text) = pending_prefix.take() {
                        if let Some(PaperBlock::Paragraph(first_para)) = child_blocks.first_mut() {
                            first_para.inlines.insert(
                                0,
                                PaperInline::Text(PaperTextRun {
                                    text: prefix_text,
                                    ..Default::default()
                                }),
                            );
                        } else if !prefix_text.is_empty() {
                            push_paragraph(
                                blocks,
                                vec![PaperInline::Text(PaperTextRun {
                                    text: prefix_text,
                                    ..Default::default()
                                })],
                            );
                        }
                    }
                    blocks.extend(child_blocks);
                } else {
                    collect_inlines(grandchild, li_style, depth + 1, &mut inlines, unsupported);
                }
            } else if !matches!(grandchild.value(), Node::Text(t) if t.trim().is_empty() && inlines.is_empty())
            {
                collect_inlines(grandchild, li_style, depth + 1, &mut inlines, unsupported);
            }
        }
        flush_inlines(&mut pending_prefix, &mut inlines, blocks);
        if let Some(prefix_text) = pending_prefix.take() {
            push_paragraph(
                blocks,
                vec![PaperInline::Text(PaperTextRun {
                    text: prefix_text,
                    ..Default::default()
                })],
            );
        }
    }
}

fn parse_table(
    style: TextStyle,
    node: NodeRef<'_, Node>,
    depth: usize,
    unsupported: &mut Vec<String>,
) -> PaperTable {
    let mut rows = Vec::new();
    collect_table_rows(style, node, depth + 1, &mut rows, unsupported);
    let width_px = node.value().as_element().and_then(|element| {
        table_pixel_attribute(element.attr("data-table-width"))
            .or_else(|| pixel_style(element.attr("style"), "width"))
    });
    let column_widths_px = node
        .children()
        .filter(|child| {
            child
                .value()
                .as_element()
                .is_some_and(|element| element.name() == "colgroup")
        })
        .flat_map(|group| group.children())
        .filter_map(|child| child.value().as_element())
        .filter(|element| element.name() == "col")
        .take(256)
        .map(|element| {
            table_pixel_attribute(element.attr("width"))
                .or_else(|| pixel_style(element.attr("style"), "width"))
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();
    PaperTable {
        rows,
        width_px,
        column_widths_px,
    }
}

fn collect_table_rows(
    style: TextStyle,
    node: NodeRef<'_, Node>,
    depth: usize,
    rows: &mut Vec<PaperTableRow>,
    unsupported: &mut Vec<String>,
) {
    if depth > MAX_HTML_NESTING_DEPTH {
        record_depth_limit(unsupported);
        return;
    }
    for child in node.children() {
        let Some(element) = child.value().as_element() else {
            continue;
        };
        match element.name() {
            "tr" => {
                let mut cells = Vec::new();
                for cell_node in child.children() {
                    let Some(cell_element) = cell_node.value().as_element() else {
                        continue;
                    };
                    if !matches!(cell_element.name(), "td" | "th") {
                        continue;
                    }
                    let mut blocks = Vec::new();
                    for cell_child in cell_node.children() {
                        collect_blocks(
                            element_style(element_style(style, element), cell_element),
                            cell_child,
                            depth + 1,
                            true,
                            &mut blocks,
                            unsupported,
                        );
                    }
                    if blocks.is_empty() {
                        blocks.push(PaperBlock::Paragraph(PaperParagraph::default()));
                    }
                    let row_span = positive_attribute(cell_element.attr("rowspan"));
                    if row_span > 1 {
                        unsupported.push("暂不支持带纵向合并单元格的表格".to_owned());
                    }
                    cells.push(PaperTableCell {
                        blocks,
                        column_span: positive_attribute(cell_element.attr("colspan")),
                        row_span,
                    });
                }
                if !cells.is_empty() {
                    rows.push(PaperTableRow {
                        cells,
                        min_height_px: table_pixel_attribute(element.attr("data-row-min-height"))
                            .or_else(|| pixel_style(element.attr("style"), "height")),
                    });
                }
            }
            "table" => unsupported.push("暂不支持表格中嵌套表格".to_owned()),
            _ => collect_table_rows(
                element_style(style, element),
                child,
                depth + 1,
                rows,
                unsupported,
            ),
        }
    }
}

fn positive_attribute(value: Option<&str>) -> u32 {
    value
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| (1..=64).contains(value))
        .unwrap_or(1)
}

fn table_pixel_attribute(value: Option<&str>) -> Option<u32> {
    value
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0 && *value <= 10_000.0)
        .map(|value| value.round().max(1.0) as u32)
}

fn pixel_style(style: Option<&str>, property: &str) -> Option<u32> {
    style?
        .split(';')
        .filter_map(|declaration| declaration.split_once(':'))
        .filter(|(name, _)| name.trim().eq_ignore_ascii_case(property))
        .filter_map(|(_, value)| table_pixel_attribute(value.trim().strip_suffix("px")))
        .next_back()
}

fn push_paragraph(blocks: &mut Vec<PaperBlock>, inlines: Vec<PaperInline>) {
    blocks.push(PaperBlock::Paragraph(PaperParagraph { inlines }));
}

fn element_style(mut style: TextStyle, element: &scraper::node::Element) -> TextStyle {
    let decoration = crate::rich_style::text_decoration(element.name(), element.attr("style"));
    if let Some(bold) = decoration.bold {
        style.bold = bold;
    }
    if let Some(italic) = decoration.italic {
        style.italic = italic;
    }
    if let Some(strike) = decoration.strike_explicit {
        style.strike = strike;
    }
    if let Some(line) = decoration.underline {
        style.underline = true;
        style.underline_style = Some(line);
    } else if decoration.underline_explicit {
        style.underline = false;
        style.underline_style = None;
    }
    match element.name() {
        "sup" => {
            style.superscript = true;
            style.subscript = false;
        }
        "sub" => {
            style.subscript = true;
            style.superscript = false;
        }
        _ => {}
    }
    style
}

fn collect_inlines(
    node: NodeRef<'_, Node>,
    style: TextStyle,
    depth: usize,
    output: &mut Vec<PaperInline>,
    unsupported: &mut Vec<String>,
) {
    if depth > MAX_HTML_NESTING_DEPTH {
        record_depth_limit(unsupported);
        return;
    }
    match node.value() {
        Node::Text(text) => push_text(output, text, style),
        Node::Element(element) => {
            let name = element.name();
            if is_formula(element) {
                match element.attr("data-latex").map(str::trim) {
                    Some(latex) if !latex.is_empty() => {
                        if let Err(message) = tex2word_math::try_to_omath(latex) {
                            unsupported.push(format!("公式无法安全导出：{message}"));
                        }
                        output.push(PaperInline::Formula {
                            latex: latex.to_owned(),
                        });
                    }
                    _ => unsupported.push("发现缺少 LaTeX 内容的公式节点".to_owned()),
                }
                return;
            }
            match name {
                "img" => match element.attr("data-resource-id").map(str::trim) {
                    Some(resource_id) if !resource_id.is_empty() => {
                        let normalized_id = uuid::Uuid::parse_str(resource_id)
                            .map(|parsed| parsed.to_string())
                            .unwrap_or_else(|_| resource_id.to_ascii_lowercase());
                        output.push(PaperInline::Image(PaperImage {
                            resource_id: normalized_id,
                            width_px: pixel_attribute(element.attr("width")),
                            height_px: pixel_attribute(element.attr("height")),
                            alt: element.attr("alt").unwrap_or("题目图片").to_owned(),
                        }));
                    }
                    _ => unsupported.push("发现没有受管资源 ID 的图片".to_owned()),
                },
                "br" => output.push(PaperInline::LineBreak),
                "table" => unsupported.push("表格不能嵌入普通文字段落".to_owned()),
                "svg" | "math" | "canvas" | "video" | "audio" | "iframe" | "object" | "embed" => {
                    unsupported.push(format!("不支持的 HTML 元素 <{name}>"))
                }
                "script" | "style" => {
                    unsupported.push(format!("不允许导出的 HTML 元素 <{name}>"));
                }
                _ => {
                    let nested = element_style(style, element);
                    for child in node.children() {
                        collect_inlines(child, nested, depth + 1, output, unsupported);
                    }
                }
            }
        }
        _ => {
            for child in node.children() {
                collect_inlines(child, style, depth + 1, output, unsupported);
            }
        }
    }
}

fn is_formula(element: &scraper::node::Element) -> bool {
    element.attr("data-latex").is_some()
        || element.attr("class").is_some_and(|classes| {
            classes
                .split_ascii_whitespace()
                .any(|value| value == "math-node")
        })
}

fn pixel_attribute(value: Option<&str>) -> Option<u32> {
    value
        .and_then(|value| value.trim().trim_end_matches("px").parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0 && *value <= 20_000.0)
        .map(|value| value.round() as u32)
}

fn push_text(output: &mut Vec<PaperInline>, text: &str, style: TextStyle) {
    if text.is_empty() {
        return;
    }
    if style.preserve_newlines && text.contains(['\n', '\r']) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut lines = normalized.split('\n').peekable();
        let mut plain_style = style;
        plain_style.preserve_newlines = false;
        while let Some(line) = lines.next() {
            if !line.is_empty() {
                push_text(output, line, plain_style);
            }
            if lines.peek().is_some() {
                output.push(PaperInline::LineBreak);
            }
        }
        return;
    }
    if let Some(PaperInline::Text(previous)) = output.last_mut()
        && previous.bold == style.bold
        && previous.italic == style.italic
        && previous.underline == style.underline
        && previous.underline_style == style.underline_style
        && previous.strike == style.strike
        && previous.superscript == style.superscript
        && previous.subscript == style.subscript
    {
        previous.text.push_str(text);
        return;
    }
    output.push(PaperInline::Text(PaperTextRun {
        text: text.to_owned(),
        bold: style.bold,
        italic: style.italic,
        underline: style.underline,
        underline_style: style.underline_style,
        strike: style.strike,
        superscript: style.superscript,
        subscript: style.subscript,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_marks_reach_exported_runs_in_paragraphs_lists_and_tables() {
        let html = r#"<p style="text-decoration:underline double !important;text-decoration:none">标题</p><ul style="font-weight:bold"><li>列表</li></ul><table style="text-decoration:line-through"><tr><td>单元格</td></tr></table>"#;
        let r = parse_rich_content(html, "");
        let PaperBlock::Paragraph(p) = &r.content.blocks[0] else {
            panic!("paragraph")
        };
        assert!(matches!(&p.inlines[0],PaperInline::Text(t) if t.underline_style==Some("double")));
        let PaperBlock::Paragraph(p) = &r.content.blocks[1] else {
            panic!("list")
        };
        assert!(
            p.inlines
                .iter()
                .any(|i| matches!(i,PaperInline::Text(t) if t.text=="列表" && t.bold))
        );
        let PaperBlock::Table(table) = &r.content.blocks[2] else {
            panic!("table")
        };
        let PaperBlock::Paragraph(p) = &table.rows[0].cells[0].blocks[0] else {
            panic!("cell")
        };
        assert!(matches!(&p.inlines[0],PaperInline::Text(t) if t.strike));
    }

    #[test]
    fn parses_formula_and_managed_image_dimensions() {
        let parsed = parse_rich_content(
            r#"<p><strong>题目</strong><span class="math-node" data-latex="\frac{1}{2}">x</span><img data-resource-id="image-1" width="320" alt="图"></p>"#,
            "题目",
        );
        assert!(parsed.unsupported.is_empty());
        let PaperBlock::Paragraph(paragraph) = &parsed.content.blocks[0] else {
            panic!("expected paragraph")
        };
        assert!(matches!(&paragraph.inlines[0], PaperInline::Text(run) if run.bold));
        assert!(
            matches!(&paragraph.inlines[1], PaperInline::Formula { latex } if latex == r"\frac{1}{2}")
        );
        assert!(
            matches!(&paragraph.inlines[2], PaperInline::Image(image) if image.resource_id == "image-1" && image.width_px == Some(320))
        );
    }

    #[test]
    fn parses_native_table_cells() {
        let parsed = parse_rich_content(
            "<table><tbody><tr><td><p>x</p></td><td><p>1</p></td></tr><tr><td><p>y</p></td><td><p>0</p></td></tr></tbody></table>",
            "x 1 y 0",
        );
        assert!(parsed.unsupported.is_empty());
        assert!(
            matches!(&parsed.content.blocks[0], PaperBlock::Table(table) if table.rows.len() == 2 && table.rows[0].cells.len() == 2)
        );
    }

    #[test]
    fn rejects_unmanaged_image() {
        let parsed = parse_rich_content(r#"<p><img src="https://example.invalid/a.png"></p>"#, "");
        assert_eq!(parsed.unsupported, vec!["发现没有受管资源 ID 的图片"]);
    }

    #[test]
    fn rejects_nested_tables_inside_table_cells_and_cell_lists() {
        let direct = parse_rich_content(
            "<table><tbody><tr><td><table><tr><td>inner</td></tr></table></td></tr></tbody></table>",
            "",
        );
        assert!(
            direct
                .unsupported
                .iter()
                .any(|item| item == "暂不支持表格中嵌套表格"),
            "<td> 内直接嵌套 <table> 必须被拒收：{:?}",
            direct.unsupported
        );
        let PaperBlock::Table(table) = &direct.content.blocks[0] else {
            panic!("outer table should exist");
        };
        assert!(
            table.rows[0].cells[0]
                .blocks
                .iter()
                .all(|block| !matches!(block, PaperBlock::Table(_))),
            "单元格内不得残留嵌套 PaperBlock::Table"
        );
        assert!(matches!(
            table.rows[0].cells[0].blocks.last(),
            Some(PaperBlock::Paragraph(_))
        ));

        let via_list = parse_rich_content(
            "<table><tbody><tr><td><ul><li><table><tr><td>inner</td></tr></table></li></ul></td></tr></tbody></table>",
            "",
        );
        assert!(
            via_list
                .unsupported
                .iter()
                .any(|item| item == "暂不支持表格中嵌套表格"),
            "<td><ul><li><table> 嵌套表格必须被拒收：{:?}",
            via_list.unsupported
        );
        let PaperBlock::Table(list_table) = &via_list.content.blocks[0] else {
            panic!("outer table should exist");
        };
        assert!(
            list_table.rows[0].cells[0]
                .blocks
                .iter()
                .all(|block| !matches!(block, PaperBlock::Table(_))),
            "列表路径下的单元格同样不得残留嵌套 PaperBlock::Table"
        );
    }
}
