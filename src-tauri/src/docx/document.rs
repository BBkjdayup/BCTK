use std::{collections::HashMap, sync::Arc};

use super::numbering::{DEFAULT_CHARACTER, RunStyle, RunVisibility};
use quick_xml::{events::Event, reader::NsReader};

use super::{
    ByteSpan, Diagnostic, DocxError, DocxLimits, DocxResult,
    xml::{
        NamespaceBinding, NamespaceKind, NamespaceScopeStack, attribute_value, classify_namespace,
        decode_reference, local_name,
    },
};

const DOCUMENT_PART: &str = "word/document.xml";

/// Stable logical-text marker inserted where an OMML expression occurs.
pub const FORMULA_PLACEHOLDER: char = '\u{fffc}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MathKind {
    Inline,
    Display,
}

/// Exact OMML bytes plus their location in the source XML and logical text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MathFragment {
    pub kind: MathKind,
    pub source_span: ByteSpan,
    pub raw_xml: Vec<u8>,
    pub paragraph_index: Option<usize>,
    pub text_char_offset: Option<usize>,
    pub(crate) paragraph_style: Option<String>,
    pub(crate) inherited_hidden: Option<bool>,
    pub(crate) inherited_xmlns: Arc<[NamespaceBinding]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paragraph {
    pub index: usize,
    pub logical_text: String,
    pub source_span: ByteSpan,
    /// Indices into [`ParsedDocument::math_fragments`].
    pub math_fragment_indices: Vec<usize>,
    /// Word text runs whose visual script is not represented by OMML.
    pub script_runs: Vec<ScriptRun>,
    pub underline_ranges: Vec<[usize; 2]>,
    pub underline_styles: Vec<String>,
    pub emphasis_ranges: Vec<[usize; 2]>,
    pub emphasis_styles: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptKind {
    Superscript,
    Subscript,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptRun {
    pub start_char_offset: usize,
    pub end_char_offset: usize,
    pub kind: ScriptKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentTableCell {
    pub paragraph_indices: Vec<usize>,
    pub col_span: usize,
    pub row_span: usize,
    pub grid_column: usize,
    vertical_restart: Option<bool>,
    horizontal_restart: Option<bool>,
}
impl Default for DocumentTableCell {
    fn default() -> Self {
        Self {
            paragraph_indices: Vec::new(),
            col_span: 1,
            row_span: 1,
            grid_column: 0,
            vertical_restart: None,
            horizontal_restart: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentTable {
    pub index: usize,
    pub rows: Vec<Vec<DocumentTableCell>>,
    pub hidden_paragraphs: Vec<usize>,
    pub width_px: Option<u32>,
    pub column_widths_px: Vec<u32>,
    pub row_min_heights_px: Vec<Option<u32>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedDocument {
    pub marked_export_fields: bool,
    pub empty_field_paragraphs: Vec<usize>,
    pub paragraphs: Vec<Paragraph>,
    pub math_fragments: Vec<MathFragment>,
    pub tables: Vec<DocumentTable>,
    pub diagnostics: Vec<Diagnostic>,
    pub(super) styles: HashMap<String, RunStyle>,
}

#[derive(Debug)]
struct ParagraphBuilder {
    style: Option<String>,
    start: usize,
    logical_text: String,
    logical_char_count: usize,
    math_fragment_indices: Vec<usize>,
    script_runs: Vec<ScriptRun>,
    underline_ranges: Vec<[usize; 2]>,
    underline_styles: Vec<String>,
    emphasis_ranges: Vec<[usize; 2]>,
    emphasis_styles: Vec<String>,
}

impl ParagraphBuilder {
    fn push_char(&mut self, character: char) {
        self.logical_text.push(character);
        self.logical_char_count += 1;
    }

    fn push_str(&mut self, text: &str) {
        self.logical_text.push_str(text);
        self.logical_char_count += text.chars().count();
    }
}

#[derive(Debug)]
struct RunCapture {
    bold: Option<bool>,
    strike: Option<bool>,
    italic: Option<bool>,
    visibility: RunVisibility,
    start_char_offset: usize,
    start_byte_offset: usize,
    script_kind: Option<Option<ScriptKind>>,
    underline: Option<String>,
}

#[derive(Debug)]
struct MathCapture {
    kind: MathKind,
    start: usize,
    depth: usize,
    paragraph_index: Option<usize>,
    paragraph_style: Option<String>,
    inherited_hidden: Option<bool>,
    inherited_xmlns: Arc<[NamespaceBinding]>,
}

#[derive(Debug, Default)]
struct TableBuilder {
    rows: Vec<Vec<DocumentTableCell>>,
    width_px: Option<u32>,
    column_widths_px: Vec<u32>,
    row_min_heights_px: Vec<Option<u32>>,
}

/// Reads paragraph logical text while preserving each outermost OMML subtree as
/// exact source bytes.  Text split over many `w:r`/`w:t` nodes is concatenated;
/// deleted/moved-from text and field instructions are excluded.
pub fn parse_document_xml(xml: &[u8], limits: &DocxLimits) -> DocxResult<ParsedDocument> {
    parse_document_with_styles(xml, limits, &Default::default())
}

pub(super) fn parse_document_with_styles(
    xml: &[u8],
    limits: &DocxLimits,
    styles: &std::collections::HashMap<String, super::numbering::RunStyle>,
) -> DocxResult<ParsedDocument> {
    if xml.len() as u64 > limits.max_xml_part_bytes {
        return Err(DocxError::LimitExceeded {
            resource: DOCUMENT_PART.to_owned(),
            limit: limits.max_xml_part_bytes,
            actual: xml.len() as u64,
        });
    }

    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut result = ParsedDocument {
        styles: styles.clone(),
        ..ParsedDocument::default()
    };
    let mut ns_stack = NamespaceScopeStack::default();
    let mut paragraph: Option<ParagraphBuilder> = None;
    let mut run_stack: Vec<RunCapture> = Vec::new();
    let mut paragraph_depth = 0usize;
    let mut math_capture: Option<MathCapture> = None;
    let mut total_omml_xml_bytes = 0usize;
    let mut skipped_math_depth = 0usize;
    let mut xml_depth = 0usize;
    let mut excluded_depth = 0usize;
    let mut instruction_depth = 0usize;
    let mut fallback_depth = 0usize;
    let mut text_depth = 0usize;
    let mut text_box_depth = 0usize;
    let mut table_depth = 0usize;
    let mut table: Option<TableBuilder> = None;
    let mut table_row: Option<Vec<DocumentTableCell>> = None;
    let mut table_cell: Option<DocumentTableCell> = None;
    let mut saw_document_root = false;
    let is_hidden = |stack: &[RunCapture], paragraph_style: Option<&str>| {
        stack.last().map_or_else(
            || RunVisibility::default().hidden(styles, paragraph_style),
            |run| run.visibility.hidden(styles, paragraph_style),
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
                ensure_xml_depth(xml_depth, limits)?;
                ns_stack.push_from_start(xml_depth, start, DOCUMENT_PART, event_start as u64)?;
                let namespace = {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    classify_namespace(namespace)
                };
                let local = local_name(start);

                if namespace == NamespaceKind::MarkupCompatibility && local == b"Fallback" {
                    fallback_depth += 1;
                    buffer.clear();
                    continue;
                }
                if fallback_depth > 0 {
                    buffer.clear();
                    continue;
                }

                if namespace == NamespaceKind::Word && local == b"txbxContent" {
                    text_box_depth += 1;
                    buffer.clear();
                    continue;
                }
                if text_box_depth > 0 {
                    buffer.clear();
                    continue;
                }

                if let Some(capture) = math_capture.as_mut() {
                    capture.depth += 1;
                    buffer.clear();
                    continue;
                }

                if skipped_math_depth > 0 {
                    skipped_math_depth += 1;
                    buffer.clear();
                    continue;
                }

                if namespace == NamespaceKind::Math && (local == b"oMath" || local == b"oMathPara")
                {
                    let paragraph_style = paragraph.as_ref().and_then(|p| p.style.as_deref());
                    if excluded_depth == 0
                        && instruction_depth == 0
                        && (run_stack.is_empty() || !is_hidden(&run_stack, paragraph_style))
                    {
                        let kind = if local == b"oMathPara" {
                            MathKind::Display
                        } else {
                            MathKind::Inline
                        };
                        let paragraph_index = paragraph.as_ref().map(|_| result.paragraphs.len());
                        let inherited_hidden =
                            (!run_stack.is_empty()).then(|| is_hidden(&run_stack, paragraph_style));
                        // 延后到闭合标签处结合段落样式、外层显式可见性、内层 vanish="0" 与外层命名空间判定是否可见。
                        math_capture = Some(MathCapture {
                            kind,
                            start: event_start,
                            depth: 1,
                            paragraph_index,
                            paragraph_style: paragraph_style.map(str::to_owned),
                            inherited_hidden,
                            inherited_xmlns: ns_stack.active_bindings_before_depth(xml_depth),
                        });
                    } else {
                        // 跳过整个隐藏 run 或排除态数学子树，阻止内部的 <w:vanish w:val="0"/> 污染外层 run 隐藏态。
                        skipped_math_depth = 1;
                    }
                    buffer.clear();
                    continue;
                }

                if namespace == NamespaceKind::Word {
                    match local.as_slice() {
                        b"document" => saw_document_root = true,
                        b"r" if excluded_depth == 0 && instruction_depth == 0 => {
                            if let Some(paragraph) = paragraph.as_ref() {
                                let inherited = run_stack.last().map(|r| {
                                    r.visibility.hidden(styles, paragraph.style.as_deref())
                                });
                                run_stack.push(RunCapture {
                                    bold: None,
                                    strike: None,
                                    italic: None,
                                    visibility: RunVisibility {
                                        inherited,
                                        ..Default::default()
                                    },
                                    start_char_offset: paragraph.logical_char_count,
                                    start_byte_offset: paragraph.logical_text.len(),
                                    script_kind: None,
                                    underline: None,
                                });
                            }
                        }
                        b"b" | b"i" | b"strike" | b"pStyle"
                            if excluded_depth == 0 && instruction_depth == 0 =>
                        {
                            capture_text_property(
                                &reader,
                                start,
                                &local,
                                run_stack.last_mut(),
                                &mut paragraph,
                            )?;
                        }
                        b"vanish" if excluded_depth == 0 && instruction_depth == 0 => {
                            if let Some(run) = run_stack.last_mut() {
                                let val = attribute_value(
                                    &reader,
                                    start,
                                    b"val",
                                    Some(NamespaceKind::Word),
                                    DOCUMENT_PART,
                                )?;
                                let enabled = super::numbering::on_off(val.as_deref());
                                run.visibility.direct = Some(enabled);
                            }
                        }
                        b"rStyle" if excluded_depth == 0 && instruction_depth == 0 => {
                            if let Some(run) = run_stack.last_mut() {
                                run.visibility.style = attribute_value(
                                    &reader,
                                    start,
                                    b"val",
                                    Some(NamespaceKind::Word),
                                    DOCUMENT_PART,
                                )?;
                            }
                        }
                        b"u" if excluded_depth == 0 && instruction_depth == 0 => {
                            if let Some(run) = run_stack.last_mut() {
                                run.underline = Some(
                                    attribute_value(
                                        &reader,
                                        start,
                                        b"val",
                                        Some(NamespaceKind::Word),
                                        DOCUMENT_PART,
                                    )?
                                    .unwrap_or_else(|| "single".into()),
                                );
                            }
                        }
                        b"vertAlign" if excluded_depth == 0 && instruction_depth == 0 => {
                            if let Some(run) = run_stack.last_mut() {
                                run.script_kind = Some(word_script_kind(&reader, start)?);
                            }
                        }
                        b"tbl" if excluded_depth == 0 => {
                            table_depth += 1;
                            if table_depth == 1 {
                                table = Some(TableBuilder::default());
                            }
                        }
                        b"tr" if excluded_depth == 0 && table_depth == 1 => {
                            table_row = Some(Vec::new());
                            if let Some(table) = table.as_mut() {
                                table.row_min_heights_px.push(None);
                            }
                        }
                        b"tc" if excluded_depth == 0 && table_depth == 1 => {
                            table_cell = Some(DocumentTableCell::default());
                        }
                        b"p" if excluded_depth == 0 => {
                            if paragraph_depth != 0 || paragraph.is_some() {
                                return Err(DocxError::xml(
                                    DOCUMENT_PART,
                                    event_start as u64,
                                    "nested w:p elements outside text boxes are not supported",
                                ));
                            }
                            paragraph = Some(ParagraphBuilder {
                                style: None,
                                start: event_start,
                                logical_text: String::new(),
                                logical_char_count: 0,
                                math_fragment_indices: Vec::new(),
                                script_runs: Vec::new(),
                                underline_ranges: Vec::new(),
                                underline_styles: Vec::new(),
                                emphasis_ranges: Vec::new(),
                                emphasis_styles: Vec::new(),
                            });
                            paragraph_depth = 1;
                        }
                        b"del" | b"moveFrom" | b"rPrChange" | b"pPrChange" | b"tcPrChange"
                        | b"trPrChange" | b"tblPrChange" | b"rt" => excluded_depth += 1,
                        b"instrText" => instruction_depth += 1,
                        b"t" => text_depth += 1,
                        b"altChunk" => {
                            return Err(DocxError::xml(
                                DOCUMENT_PART,
                                event_start as u64,
                                "w:altChunk is not allowed",
                            ));
                        }
                        _ => {}
                    }
                    if table_depth == 1 && excluded_depth == 0 && instruction_depth == 0 {
                        capture_table_geometry(&reader, start, &local, table.as_mut())?;
                        capture_cell_span(
                            &reader,
                            start,
                            &local,
                            table_cell.as_mut(),
                            table_row.as_mut(),
                        )?;
                    }
                }
            }
            Event::Empty(ref start) => {
                let namespace = {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    classify_namespace(namespace)
                };
                let local = local_name(start);
                if fallback_depth > 0 || text_box_depth > 0 {
                    buffer.clear();
                    continue;
                }
                if math_capture.is_some() || skipped_math_depth > 0 {
                    buffer.clear();
                    continue;
                }
                if namespace == NamespaceKind::Word
                    && table_depth == 1
                    && excluded_depth == 0
                    && instruction_depth == 0
                {
                    capture_table_geometry(&reader, start, &local, table.as_mut())?;
                    capture_cell_span(
                        &reader,
                        start,
                        &local,
                        table_cell.as_mut(),
                        table_row.as_mut(),
                    )?;
                }
                if namespace == NamespaceKind::Math && (local == b"oMath" || local == b"oMathPara")
                {
                    // 自闭合空公式不含任何可见数学文本，直接安静跳过，不写入占位符也不入 math_fragments。
                } else if namespace == NamespaceKind::Word {
                    if local == b"altChunk" {
                        return Err(DocxError::xml(
                            DOCUMENT_PART,
                            event_start as u64,
                            "w:altChunk is not allowed",
                        ));
                    }
                    if local == b"p" && excluded_depth == 0 {
                        if paragraph_depth != 0 || paragraph.is_some() {
                            return Err(DocxError::xml(
                                DOCUMENT_PART,
                                event_start as u64,
                                "nested w:p elements outside text boxes are not supported",
                            ));
                        }
                        let paragraph_index = result.paragraphs.len();
                        result.paragraphs.push(Paragraph {
                            index: paragraph_index,
                            logical_text: String::new(),
                            source_span: ByteSpan::new(event_start, event_end),
                            math_fragment_indices: Vec::new(),
                            script_runs: Vec::new(),
                            underline_ranges: Vec::new(),
                            underline_styles: Vec::new(),
                            emphasis_ranges: Vec::new(),
                            emphasis_styles: Vec::new(),
                        });
                        if table_depth > 0
                            && let Some(cell) = table_cell.as_mut()
                        {
                            cell.paragraph_indices.push(paragraph_index);
                        }
                    } else if excluded_depth == 0 && instruction_depth == 0 {
                        if local == b"vertAlign" {
                            if let Some(run) = run_stack.last_mut() {
                                run.script_kind = Some(word_script_kind(&reader, start)?);
                            }
                        } else if matches!(local.as_slice(), b"b" | b"i" | b"strike" | b"pStyle") {
                            capture_text_property(
                                &reader,
                                start,
                                &local,
                                run_stack.last_mut(),
                                &mut paragraph,
                            )?;
                        } else if local == b"vanish" {
                            if let Some(run) = run_stack.last_mut() {
                                let val = attribute_value(
                                    &reader,
                                    start,
                                    b"val",
                                    Some(NamespaceKind::Word),
                                    DOCUMENT_PART,
                                )?;
                                let enabled = super::numbering::on_off(val.as_deref());
                                run.visibility.direct = Some(enabled);
                            }
                        } else if local == b"rStyle" {
                            if let Some(run) = run_stack.last_mut() {
                                run.visibility.style = attribute_value(
                                    &reader,
                                    start,
                                    b"val",
                                    Some(NamespaceKind::Word),
                                    DOCUMENT_PART,
                                )?;
                            }
                        } else if local == b"u" {
                            if let Some(run) = run_stack.last_mut() {
                                run.underline = Some(
                                    attribute_value(
                                        &reader,
                                        start,
                                        b"val",
                                        Some(NamespaceKind::Word),
                                        DOCUMENT_PART,
                                    )?
                                    .unwrap_or_else(|| "single".into()),
                                );
                            }
                        } else if !is_hidden(
                            &run_stack,
                            paragraph.as_ref().and_then(|p| p.style.as_deref()),
                        ) && let Some(paragraph) = paragraph.as_mut()
                        {
                            match local.as_slice() {
                                b"tab" => paragraph.push_char('\t'),
                                b"br" | b"cr" => paragraph.push_char('\n'),
                                b"noBreakHyphen" => paragraph.push_char('\u{2011}'),
                                b"softHyphen" => paragraph.push_char('\u{00ad}'),
                                _ => {}
                            }
                        }
                    }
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
                    ns_stack.pop_depth(xml_depth);
                    xml_depth = xml_depth.saturating_sub(1);
                    buffer.clear();
                    continue;
                }

                if text_box_depth > 0 {
                    if namespace == NamespaceKind::Word && local == b"txbxContent" {
                        text_box_depth = text_box_depth.saturating_sub(1);
                    }
                    ns_stack.pop_depth(xml_depth);
                    xml_depth = xml_depth.saturating_sub(1);
                    buffer.clear();
                    continue;
                }

                if let Some(capture) = math_capture.as_mut() {
                    capture.depth = capture.depth.saturating_sub(1);
                    if capture.depth == 0 {
                        let capture = math_capture.take().expect("math capture must exist");
                        let raw_slice = &xml[capture.start..event_end];
                        total_omml_xml_bytes = total_omml_xml_bytes.saturating_add(raw_slice.len());
                        if total_omml_xml_bytes > super::omml::MAX_TOTAL_OMML_XML_BYTES {
                            return Err(DocxError::LimitExceeded {
                                resource: "total OMML XML bytes".to_owned(),
                                limit: super::omml::MAX_TOTAL_OMML_XML_BYTES as u64,
                                actual: total_omml_xml_bytes as u64,
                            });
                        }
                        if super::omml::omml_has_visible_content(
                            raw_slice,
                            styles,
                            capture.paragraph_style.as_deref(),
                            capture.inherited_hidden,
                            &capture.inherited_xmlns,
                        )? {
                            let text_char_offset = paragraph.as_mut().map(|paragraph| {
                                let offset = paragraph.logical_char_count;
                                paragraph.push_char(FORMULA_PLACEHOLDER);
                                offset
                            });
                            if capture.paragraph_index.is_none() {
                                result.diagnostics.push(Diagnostic::warning(
                                    "DOCX_MATH_OUTSIDE_PARAGRAPH",
                                    Some(DOCUMENT_PART),
                                    "an OMML expression occurs outside a Word paragraph",
                                ));
                            }
                            let fragment_index = result.math_fragments.len();
                            result.math_fragments.push(MathFragment {
                                kind: capture.kind,
                                source_span: ByteSpan::new(capture.start, event_end),
                                raw_xml: raw_slice.to_vec(),
                                paragraph_index: capture.paragraph_index,
                                text_char_offset,
                                paragraph_style: capture.paragraph_style,
                                inherited_hidden: capture.inherited_hidden,
                                inherited_xmlns: capture.inherited_xmlns,
                            });
                            if let Some(paragraph) = paragraph.as_mut() {
                                paragraph.math_fragment_indices.push(fragment_index);
                            }
                        }
                    }
                    ns_stack.pop_depth(xml_depth);
                    xml_depth = xml_depth.saturating_sub(1);
                    buffer.clear();
                    continue;
                }

                if skipped_math_depth > 0 {
                    skipped_math_depth = skipped_math_depth.saturating_sub(1);
                    ns_stack.pop_depth(xml_depth);
                    xml_depth = xml_depth.saturating_sub(1);
                    buffer.clear();
                    continue;
                }

                if namespace == NamespaceKind::Word {
                    match local.as_slice() {
                        b"r" if excluded_depth == 0 && instruction_depth == 0 => {
                            if let (Some(run), Some(paragraph)) =
                                (run_stack.pop(), paragraph.as_mut())
                            {
                                let end_char_offset = paragraph.logical_char_count;
                                let paragraph_style = paragraph
                                    .style
                                    .as_ref()
                                    .and_then(|id| styles.get(id))
                                    .or_else(|| styles.get(""));
                                let character_style = styles.get(
                                    run.visibility.style.as_deref().unwrap_or(DEFAULT_CHARACTER),
                                );
                                let paragraph_bold =
                                    paragraph_style.and_then(|s| s.bold).unwrap_or(false);
                                let bold = run.bold.unwrap_or_else(|| {
                                    character_style
                                        .map(|s| s.bold_effect.apply_to(paragraph_bold))
                                        .unwrap_or(paragraph_bold)
                                });
                                let paragraph_strike =
                                    paragraph_style.and_then(|s| s.strike).unwrap_or(false);
                                let strike = run.strike.unwrap_or_else(|| {
                                    character_style
                                        .map(|s| s.strike_effect.apply_to(paragraph_strike))
                                        .unwrap_or(paragraph_strike)
                                });
                                let base_italic =
                                    paragraph_style.and_then(|s| s.italic).unwrap_or(false);
                                let italic = run.italic.unwrap_or_else(|| {
                                    character_style.map_or(base_italic, |s| {
                                        s.italic_effect.apply_to(base_italic)
                                    })
                                });
                                if (bold || strike || italic)
                                    && end_char_offset > run.start_char_offset
                                {
                                    paragraph
                                        .emphasis_ranges
                                        .push([run.start_char_offset, end_char_offset]);
                                    paragraph.emphasis_styles.push(
                                        [(bold, "bold"), (strike, "strike"), (italic, "italic")]
                                            .into_iter()
                                            .filter_map(|(enabled, name)| enabled.then_some(name))
                                            .collect::<Vec<_>>()
                                            .join(" "),
                                    );
                                }
                                let underline = run
                                    .underline
                                    .as_ref()
                                    .or_else(|| character_style.and_then(|s| s.underline.as_ref()))
                                    .or_else(|| paragraph_style.and_then(|s| s.underline.as_ref()));
                                if let Some(underline) = underline
                                    .filter(|v| !matches!(v.as_str(), "none" | "false" | "0"))
                                    && end_char_offset > run.start_char_offset
                                {
                                    let blank = preserve_underlined_blank(
                                        &mut paragraph.logical_text,
                                        run.start_byte_offset,
                                        run.start_char_offset,
                                        end_char_offset,
                                    );
                                    let line = match underline.as_str() {
                                        "double" => "double",
                                        "dotted" => "dotted",
                                        "dottedHeavy" => "dotted-heavy",
                                        "dash" | "dashLong" => "dashed",
                                        "dashedHeavy" => "dashed-heavy",
                                        "wave" => "wavy",
                                        "wavyHeavy" => "wavy-heavy",
                                        "thick" => "solid-heavy",
                                        "single" | "true" | "1" => "solid",
                                        other => {
                                            result.diagnostics.push(Diagnostic::warning("DOCX_UNDERLINE_APPROXIMATED",Some(DOCUMENT_PART),
                                                format!("第 {} 段的下划线样式 {} 无法完整显示，请对照原卷核对。",result.paragraphs.len()+1,other)));
                                            "solid"
                                        }
                                    };
                                    paragraph
                                        .underline_ranges
                                        .push([run.start_char_offset, end_char_offset]);
                                    paragraph.underline_styles.push(if blank {
                                        format!("blank {line}")
                                    } else {
                                        line.into()
                                    });
                                }
                                let script = run.script_kind.unwrap_or_else(|| {
                                    let value =
                                        character_style.and_then(|s| s.script.as_deref()).or_else(
                                            || paragraph_style.and_then(|s| s.script.as_deref()),
                                        );
                                    script_kind(value)
                                });
                                if let Some(kind) = script
                                    && end_char_offset > run.start_char_offset
                                {
                                    paragraph.script_runs.push(ScriptRun {
                                        start_char_offset: run.start_char_offset,
                                        end_char_offset,
                                        kind,
                                    });
                                }
                            }
                        }
                        b"t" => text_depth = text_depth.saturating_sub(1),
                        b"instrText" => instruction_depth = instruction_depth.saturating_sub(1),
                        b"del" | b"moveFrom" | b"rPrChange" | b"pPrChange" | b"tcPrChange"
                        | b"trPrChange" | b"tblPrChange" | b"rt" => {
                            excluded_depth = excluded_depth.saturating_sub(1)
                        }
                        b"p" if excluded_depth == 0 => {
                            if paragraph_depth == 0 {
                                return Err(DocxError::xml(
                                    DOCUMENT_PART,
                                    event_start as u64,
                                    "w:p closing tag has no matching opening tag",
                                ));
                            }
                            paragraph_depth -= 1;
                            run_stack.clear();
                            let paragraph = paragraph.take().ok_or_else(|| {
                                DocxError::xml(
                                    DOCUMENT_PART,
                                    event_start as u64,
                                    "w:p closing tag has no matching opening tag",
                                )
                            })?;
                            let paragraph_index = result.paragraphs.len();
                            result.paragraphs.push(Paragraph {
                                index: paragraph_index,
                                logical_text: paragraph.logical_text,
                                source_span: ByteSpan::new(paragraph.start, event_end),
                                math_fragment_indices: paragraph.math_fragment_indices,
                                script_runs: paragraph.script_runs,
                                underline_ranges: paragraph.underline_ranges,
                                underline_styles: paragraph.underline_styles,
                                emphasis_ranges: paragraph.emphasis_ranges,
                                emphasis_styles: paragraph.emphasis_styles,
                            });
                            if table_depth > 0
                                && let Some(cell) = table_cell.as_mut()
                            {
                                cell.paragraph_indices.push(paragraph_index);
                            }
                        }
                        b"tc" if excluded_depth == 0 && table_depth == 1 => {
                            let cell = table_cell.take().ok_or_else(|| {
                                DocxError::xml(
                                    DOCUMENT_PART,
                                    event_start as u64,
                                    "w:tc closing tag has no matching opening tag",
                                )
                            })?;
                            table_row
                                .as_mut()
                                .ok_or_else(|| {
                                    DocxError::xml(
                                        DOCUMENT_PART,
                                        event_start as u64,
                                        "w:tc occurs outside a table row",
                                    )
                                })?
                                .push(cell);
                        }
                        b"tr" if excluded_depth == 0 && table_depth == 1 => {
                            let row = table_row.take().ok_or_else(|| {
                                DocxError::xml(
                                    DOCUMENT_PART,
                                    event_start as u64,
                                    "w:tr closing tag has no matching opening tag",
                                )
                            })?;
                            table
                                .as_mut()
                                .ok_or_else(|| {
                                    DocxError::xml(
                                        DOCUMENT_PART,
                                        event_start as u64,
                                        "w:tr occurs outside a table",
                                    )
                                })?
                                .rows
                                .push(row);
                        }
                        b"tbl" if excluded_depth == 0 => {
                            if table_depth == 0 {
                                return Err(DocxError::xml(
                                    DOCUMENT_PART,
                                    event_start as u64,
                                    "w:tbl closing tag has no matching opening tag",
                                ));
                            }
                            if table_depth == 1 {
                                let table = table.take().ok_or_else(|| {
                                    DocxError::xml(
                                        DOCUMENT_PART,
                                        event_start as u64,
                                        "w:tbl closing tag has no matching opening tag",
                                    )
                                })?;
                                result.tables.push(DocumentTable {
                                    index: result.tables.len(),
                                    hidden_paragraphs: table
                                        .rows
                                        .iter()
                                        .flatten()
                                        .filter(|cell| cell.horizontal_restart == Some(false))
                                        .flat_map(|cell| cell.paragraph_indices.iter().copied())
                                        .collect(),
                                    rows: merged_table_rows(table.rows)?,
                                    width_px: table.width_px,
                                    column_widths_px: table.column_widths_px,
                                    row_min_heights_px: table.row_min_heights_px,
                                });
                            }
                            table_depth = table_depth.saturating_sub(1);
                        }
                        _ => {}
                    }
                }
                ns_stack.pop_depth(xml_depth);
                xml_depth = xml_depth.saturating_sub(1);
            }
            Event::Text(ref text) => {
                if math_capture.is_none()
                    && skipped_math_depth == 0
                    && fallback_depth == 0
                    && text_box_depth == 0
                    && text_depth > 0
                    && excluded_depth == 0
                    && instruction_depth == 0
                    && !is_hidden(
                        &run_stack,
                        paragraph.as_ref().and_then(|p| p.style.as_deref()),
                    )
                    && let Some(paragraph) = paragraph.as_mut()
                {
                    let decoded = text.xml10_content().map_err(|error| {
                        DocxError::xml(DOCUMENT_PART, event_start as u64, error)
                    })?;
                    paragraph.push_str(&decoded);
                }
            }
            Event::CData(ref text) => {
                if math_capture.is_none()
                    && skipped_math_depth == 0
                    && fallback_depth == 0
                    && text_box_depth == 0
                    && text_depth > 0
                    && excluded_depth == 0
                    && instruction_depth == 0
                    && !is_hidden(
                        &run_stack,
                        paragraph.as_ref().and_then(|p| p.style.as_deref()),
                    )
                    && let Some(paragraph) = paragraph.as_mut()
                {
                    let decoded = text.xml10_content().map_err(|error| {
                        DocxError::xml(DOCUMENT_PART, event_start as u64, error)
                    })?;
                    paragraph.push_str(&decoded);
                }
            }
            Event::GeneralRef(ref reference) => {
                if math_capture.is_none()
                    && skipped_math_depth == 0
                    && fallback_depth == 0
                    && text_box_depth == 0
                    && text_depth > 0
                    && excluded_depth == 0
                    && instruction_depth == 0
                    && !is_hidden(
                        &run_stack,
                        paragraph.as_ref().and_then(|p| p.style.as_deref()),
                    )
                    && let Some(paragraph) = paragraph.as_mut()
                {
                    paragraph.push_char(decode_reference(
                        reference,
                        DOCUMENT_PART,
                        event_start as u64,
                    )?);
                }
            }
            Event::PI(pi) if paragraph.is_none() && xml_depth > 0 => {
                let instruction: &[u8] = &pi;
                match instruction {
                    b"tkup-export fields-v2" => result.marked_export_fields = true,
                    b"tkup-empty field" if result.marked_export_fields => {
                        result.empty_field_paragraphs.push(result.paragraphs.len())
                    }
                    _ => {}
                }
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

    if !saw_document_root {
        return Err(DocxError::xml(
            DOCUMENT_PART,
            0,
            "missing WordprocessingML document root",
        ));
    }
    if paragraph.is_some()
        || paragraph_depth != 0
        || fallback_depth != 0
        || text_box_depth != 0
        || math_capture.is_some()
        || skipped_math_depth != 0
        || table_depth != 0
        || table.is_some()
        || table_row.is_some()
        || table_cell.is_some()
    {
        return Err(DocxError::xml(
            DOCUMENT_PART,
            reader.buffer_position(),
            "document ended inside a paragraph or OMML expression",
        ));
    }
    Ok(result)
}

fn capture_cell_span(
    reader: &NsReader<&[u8]>,
    start: &quick_xml::events::BytesStart<'_>,
    local: &[u8],
    cell: Option<&mut DocumentTableCell>,
    row: Option<&mut Vec<DocumentTableCell>>,
) -> DocxResult<()> {
    if local == b"gridBefore"
        && let Some(row) = row.filter(|r| r.is_empty())
    {
        let span = attribute_value(
            reader,
            start,
            b"val",
            Some(NamespaceKind::Word),
            DOCUMENT_PART,
        )?
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n <= 1000)
        .ok_or_else(|| DocxError::xml(DOCUMENT_PART, 0, "表格起始列无效"))?;
        if span > 0 {
            row.push(DocumentTableCell {
                col_span: span,
                ..Default::default()
            });
        }
    }
    if let Some(cell) = cell
        && matches!(local, b"gridSpan" | b"vMerge" | b"hMerge")
    {
        let value = attribute_value(
            reader,
            start,
            b"val",
            Some(NamespaceKind::Word),
            DOCUMENT_PART,
        )?;
        if local == b"gridSpan" {
            cell.col_span = value
                .and_then(|s| s.parse().ok())
                .filter(|n| (1..=1000).contains(n))
                .ok_or_else(|| DocxError::xml(DOCUMENT_PART, 0, "表格跨列数无效"))?;
        } else if local == b"hMerge" {
            cell.horizontal_restart = Some(value.as_deref() == Some("restart"));
        } else {
            cell.vertical_restart = Some(value.as_deref() == Some("restart"));
        }
    }
    Ok(())
}

fn merged_table_rows(rows: Vec<Vec<DocumentTableCell>>) -> DocxResult<Vec<Vec<DocumentTableCell>>> {
    let mut result: Vec<Vec<DocumentTableCell>> = Vec::with_capacity(rows.len());
    let mut previous = std::collections::HashMap::<usize, (usize, usize)>::new();
    for (r, source) in rows.into_iter().enumerate() {
        let mut row = Vec::new();
        let mut active = std::collections::HashMap::new();
        let mut column = 0;
        let mut horizontal: Vec<DocumentTableCell> = Vec::new();
        for cell in source {
            if cell.horizontal_restart == Some(false) {
                let origin = horizontal
                    .last_mut()
                    .filter(|c| c.horizontal_restart == Some(true))
                    .ok_or_else(|| DocxError::xml(DOCUMENT_PART, 0, "横向合并缺少起始单元格"))?;
                origin.col_span += cell.col_span;
                if origin.col_span > 1000 {
                    return Err(DocxError::xml(DOCUMENT_PART, 0, "横向合并跨度过大"));
                }
                // Horizontal continuation contents are hidden in the printed Word table.
            } else {
                horizontal.push(cell);
            }
        }
        for mut cell in horizontal {
            cell.grid_column = column;
            column += cell.col_span;
            match cell.vertical_restart.take() {
                Some(false) => {
                    let &(origin_row, origin_cell) =
                        previous.get(&cell.grid_column).ok_or_else(|| {
                            DocxError::xml(DOCUMENT_PART, 0, "纵向合并单元格缺少起始单元格")
                        })?;
                    let origin = &mut result[origin_row][origin_cell];
                    if origin.col_span != cell.col_span || origin.row_span >= 1000 {
                        return Err(DocxError::xml(DOCUMENT_PART, 0, "纵向合并单元格跨度无效"));
                    }
                    origin.row_span += 1;
                    origin.paragraph_indices.extend(cell.paragraph_indices);
                    active.insert(cell.grid_column, (origin_row, origin_cell));
                }
                restart => {
                    if restart == Some(true) {
                        active.insert(cell.grid_column, (r, row.len()));
                    }
                    row.push(cell);
                }
            }
        }
        result.push(row);
        previous = active;
    }
    Ok(result)
}

fn capture_table_geometry(
    reader: &NsReader<&[u8]>,
    start: &quick_xml::events::BytesStart<'_>,
    local: &[u8],
    table: Option<&mut TableBuilder>,
) -> DocxResult<()> {
    let Some(table) = table else {
        return Ok(());
    };
    if !matches!(local, b"tblW" | b"gridCol" | b"trHeight") {
        return Ok(());
    }
    let attribute = |name: &[u8]| {
        attribute_value(
            reader,
            start,
            name,
            Some(NamespaceKind::Word),
            DOCUMENT_PART,
        )
    };
    if local == b"tblW" && attribute(b"type")?.as_deref() != Some("dxa") {
        return Ok(());
    }
    let value = attribute(if local == b"trHeight" { b"val" } else { b"w" })?
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| (1..=150_000).contains(value))
        .map(|value| ((value + 7) / 15).max(1));
    match local {
        b"tblW" => table.width_px = value,
        b"gridCol" if table.column_widths_px.len() < 256 => {
            if let Some(value) = value {
                table.column_widths_px.push(value);
            }
        }
        b"trHeight" => {
            if let Some(height) = table.row_min_heights_px.last_mut() {
                *height = value;
            }
        }
        _ => {}
    }
    Ok(())
}

fn word_script_kind(
    reader: &NsReader<&[u8]>,
    start: &quick_xml::events::BytesStart<'_>,
) -> DocxResult<Option<ScriptKind>> {
    Ok(script_kind(
        attribute_value(
            reader,
            start,
            b"val",
            Some(NamespaceKind::Word),
            DOCUMENT_PART,
        )?
        .as_deref(),
    ))
}

fn script_kind(value: Option<&str>) -> Option<ScriptKind> {
    match value {
        Some("superscript") => Some(ScriptKind::Superscript),
        Some("subscript") => Some(ScriptKind::Subscript),
        _ => None,
    }
}

fn capture_text_property(
    reader: &NsReader<&[u8]>,
    start: &quick_xml::events::BytesStart<'_>,
    name: &[u8],
    run: Option<&mut RunCapture>,
    paragraph: &mut Option<ParagraphBuilder>,
) -> DocxResult<()> {
    let value = attribute_value(
        reader,
        start,
        b"val",
        Some(NamespaceKind::Word),
        DOCUMENT_PART,
    )?;
    if name == b"pStyle" {
        if let Some(p) = paragraph.as_mut() {
            p.style = value;
        }
    } else if let Some(run) = run {
        let on = Some(super::numbering::on_off(value.as_deref()));
        if name == b"b" {
            run.bold = on;
        } else if name == b"i" {
            run.italic = on;
        } else {
            run.strike = on;
        }
    }
    Ok(())
}

/// 将全由空格/全角空格/不换行空格组成的下划线 run 原地替换为等字符数的 `'_'`；
/// 仅扫描并修改当前 run 字节区间，将复杂度从整段 O(N) 降至 O(run_len)。
fn preserve_underlined_blank(
    text: &mut String,
    start_byte: usize,
    start_char: usize,
    end_char: usize,
) -> bool {
    let expected_chars = end_char.saturating_sub(start_char);
    if expected_chars == 0 {
        return false;
    }
    let Some(run_slice) = text.get(start_byte..) else {
        return false;
    };
    let mut count = 0usize;
    for character in run_slice.chars() {
        if !matches!(character, ' ' | '\u{3000}' | '\u{00a0}') {
            return false;
        }
        count += 1;
    }
    if count != expected_chars {
        return false;
    }
    text.truncate(start_byte);
    text.extend(std::iter::repeat_n('_', count));
    true
}

fn ensure_xml_depth(depth: usize, limits: &DocxLimits) -> DocxResult<()> {
    if depth > limits.max_xml_depth {
        Err(DocxError::LimitExceeded {
            resource: format!("XML depth in {DOCUMENT_PART}"),
            limit: limits.max_xml_depth as u64,
            actual: depth as u64,
        })
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_the_printed_word_questions_and_choices() {
        use crate::docx::package::ValidatedPackage;
        let parse = |bytes: &[u8]| {
            ValidatedPackage::open(bytes, &DocxLimits::default())
                .unwrap()
                .read_document()
                .unwrap()
                .paragraphs
        };
        let hidden = parse(include_bytes!(
            "../../tests/fixtures/print-import/styled-hidden.docx"
        ));
        assert_eq!(hidden[1].logical_text, "1. 选择第二项。");
        let web = parse(include_bytes!(
            "../../tests/fixtures/print-import/web-print.docx"
        ));
        assert_eq!(web[1].logical_text, "1. 热水不能直接饮用时应选择哪一项？");
        let italic = parse(include_bytes!(
            "../../tests/fixtures/print-import/word-italic.docx"
        ));
        assert!(italic[2].emphasis_styles.is_empty());
        assert_eq!(italic[3].emphasis_styles, ["italic"]);
        let square = parse(include_bytes!(
            "../../tests/fixtures/print-import/styled-exponent.docx"
        ));
        assert!(square[2].script_runs.is_empty());
        assert_eq!(square[3].script_runs[0].kind, ScriptKind::Superscript);
    }

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
    <w:p>
      <w:r><w:t>Hello &amp; </w:t></w:r><w:r><w:t>world</w:t><w:tab/><w:br/></w:r>
      <w:del><w:r><w:delText>deleted</w:delText></w:r></w:del>
      <w:r><w:instrText>PAGE</w:instrText><w:t>visible</w:t></w:r>
      <m:oMath><m:r><m:t>x</m:t></m:r></m:oMath>
    </w:p>
  </w:body>
</w:document>"#;

    #[test]
    fn joins_split_runs_and_captures_exact_omml() {
        let parsed = parse_document_xml(XML.as_bytes(), &DocxLimits::default()).unwrap();
        assert_eq!(parsed.paragraphs.len(), 1);
        assert_eq!(
            parsed.paragraphs[0].logical_text,
            format!("Hello & world\t\nvisible{FORMULA_PLACEHOLDER}")
        );
        assert_eq!(parsed.math_fragments.len(), 1);
        assert_eq!(parsed.math_fragments[0].kind, MathKind::Inline);
        assert_eq!(
            parsed.math_fragments[0].raw_xml,
            b"<m:oMath><m:r><m:t>x</m:t></m:r></m:oMath>"
        );
        assert_eq!(parsed.paragraphs[0].math_fragment_indices, vec![0]);
    }

    #[test]
    fn records_formatted_word_scripts_without_confusing_them_with_omml() {
        let xml = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p>
          <w:r><w:t>x</w:t></w:r><w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:t>2</w:t></w:r>
          <w:r><w:t>+a</w:t></w:r><w:r><w:rPr><w:vertAlign w:val="subscript"/></w:rPr><w:t>1</w:t></w:r>
        </w:p></w:body></w:document>"#;
        let parsed = parse_document_xml(xml, &DocxLimits::default()).unwrap();
        assert_eq!(parsed.paragraphs[0].logical_text, "x2+a1");
        assert_eq!(
            parsed.paragraphs[0].script_runs,
            vec![
                ScriptRun {
                    start_char_offset: 1,
                    end_char_offset: 2,
                    kind: ScriptKind::Superscript
                },
                ScriptRun {
                    start_char_offset: 4,
                    end_char_offset: 5,
                    kind: ScriptKind::Subscript
                },
            ]
        );
        assert!(parsed.math_fragments.is_empty());
    }

    #[test]
    fn preserves_word_underlined_blanks_without_changing_math_offsets_or_answer_text() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body>
          <w:p><w:r><w:t>m的值为</w:t></w:r><w:r><w:rPr><w:u w:val="single"/></w:rPr><w:t xml:space="preserve">　    　</w:t></w:r><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></w:p>
          <w:p><w:r><w:rPr><w:u w:val="single"/></w:rPr><w:t>﹣2</w:t></w:r><w:r><w:rPr><w:u w:val="none"/></w:rPr><w:t xml:space="preserve">  </w:t></w:r></w:p>
        </w:body></w:document>"#;
        let parsed = parse_document_xml(xml.as_bytes(), &DocxLimits::default()).unwrap();
        assert_eq!(
            parsed.paragraphs[0].logical_text,
            format!("m的值为______{FORMULA_PLACEHOLDER}")
        );
        assert_eq!(parsed.math_fragments[0].text_char_offset, Some(10));
        assert_eq!(parsed.paragraphs[1].logical_text, "﹣2  ");
    }

    #[test]
    fn skips_nested_text_box_paragraphs() {
        let xml =
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>before</w:t></w:r><w:r><w:drawing><w:txbxContent>
      <w:p><w:r><w:t>inside</w:t></w:r></w:p>
    </w:txbxContent></w:drawing><w:t>after</w:t></w:r></w:p>
    <w:p><w:r><w:t>next</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let parsed = parse_document_xml(xml, &DocxLimits::default()).unwrap();
        assert_eq!(parsed.paragraphs.len(), 2);
        assert_eq!(parsed.paragraphs[0].logical_text, "beforeafter");
        assert_eq!(parsed.paragraphs[1].logical_text, "next");
    }

    #[test]
    fn still_rejects_nested_paragraphs_outside_text_boxes() {
        let xml =
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:p><w:r><w:t>invalid</w:t></w:r></w:p></w:p></w:body>
</w:document>"#;

        assert!(parse_document_xml(xml, &DocxLimits::default()).is_err());
    }

    #[test]
    fn rejects_doctype_even_without_entity_expansion() {
        let xml = br#"<!DOCTYPE w:document [<!ENTITY x "boom">]>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body/></w:document>"#;
        assert!(parse_document_xml(xml, &DocxLimits::default()).is_err());
    }

    #[test]
    fn enforces_xml_depth() {
        let xml = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/></w:body></w:document>"#;
        let limits = DocxLimits {
            max_xml_depth: 1,
            ..DocxLimits::default()
        };
        assert!(matches!(
            parse_document_xml(xml, &limits),
            Err(DocxError::LimitExceeded { .. })
        ));
    }

    #[test]
    fn keeps_a_vertical_merge_in_its_original_grid_columns() {
        let xml = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:tbl>
          <w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/><w:vMerge w:val="restart"/></w:tcPr><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr>
          <w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/><w:vMerge/></w:tcPr><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr>
        </w:tbl></w:body></w:document>"#;
        let parsed = parse_document_xml(xml, &DocxLimits::default()).unwrap();
        let rows = &parsed.tables[0].rows;
        assert_eq!((rows[0][0].row_span, rows[0][0].col_span), (2, 2));
        assert_eq!(rows[0][0].paragraph_indices, [0, 2]);
        assert_eq!(rows[1].len(), 1);
        assert_eq!(rows[1][0].grid_column, 2);
    }

    #[test]
    fn captures_table_rows_cells_and_their_paragraph_indices() {
        let xml =
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>before</w:t></w:r></w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>x</w:t></w:r></w:p></w:tc>
        <w:tc><w:p/></w:tc>
        <w:tc><w:p/></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>y</w:t></w:r></w:p></w:tc>
        <w:tc><w:p/></w:tc>
        <w:tc><w:p/></w:tc>
      </w:tr>
    </w:tbl>
    <w:p><w:r><w:t>after</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let parsed = parse_document_xml(xml, &DocxLimits::default()).unwrap();
        assert_eq!(parsed.paragraphs.len(), 8);
        assert_eq!(parsed.tables.len(), 1);
        assert_eq!(
            parsed.tables[0].rows,
            vec![
                vec![
                    DocumentTableCell {
                        paragraph_indices: vec![1],
                        grid_column: 0,
                        ..Default::default()
                    },
                    DocumentTableCell {
                        paragraph_indices: vec![2],
                        grid_column: 1,
                        ..Default::default()
                    },
                    DocumentTableCell {
                        paragraph_indices: vec![3],
                        grid_column: 2,
                        ..Default::default()
                    },
                ],
                vec![
                    DocumentTableCell {
                        paragraph_indices: vec![4],
                        grid_column: 0,
                        ..Default::default()
                    },
                    DocumentTableCell {
                        paragraph_indices: vec![5],
                        grid_column: 1,
                        ..Default::default()
                    },
                    DocumentTableCell {
                        paragraph_indices: vec![6],
                        grid_column: 2,
                        ..Default::default()
                    },
                ],
            ]
        );
        assert_eq!(parsed.paragraphs[7].logical_text, "after");
    }

    #[test]
    fn imports_table_grid_width_and_row_minimum_in_pixels() {
        let xml = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:tbl><w:tblPr><w:tblW w:type="dxa" w:w="8325"/></w:tblPr><w:tblGrid><w:gridCol w:w="1385"/><w:gridCol w:w="1388"/></w:tblGrid>
<w:tr><w:trPr><w:trHeight w:val="600" w:hRule="exact"/></w:trPr><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr>
<w:tr><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr></w:tbl>
<w:tbl><w:tblPr><w:tblW w:type="pct" w:w="5000"/></w:tblPr><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>
</w:body></w:document>"#;
        let parsed = parse_document_xml(xml, &DocxLimits::default()).unwrap();
        assert_eq!(parsed.tables[0].width_px, Some(555));
        assert_eq!(parsed.tables[0].column_widths_px, [92, 93]);
        assert_eq!(parsed.tables[0].row_min_heights_px, [Some(40), None]);
        assert_eq!(
            parsed.tables[1].width_px, None,
            "percentage widths are not pixels"
        );
    }

    #[test]
    fn nested_runs_inherit_and_restore_hidden_state() {
        let xml = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p>
  <w:r><w:t>A</w:t></w:r>
  <w:r><w:rPr><w:vanish/></w:rPr><w:t>H1</w:t><w:r><w:t>H2</w:t></w:r><w:t>H3</w:t></w:r>
  <w:r><w:t>B</w:t></w:r>
</w:p>
</w:body></w:document>"#;
        let parsed = parse_document_xml(xml, &DocxLimits::default()).unwrap();
        assert_eq!(parsed.paragraphs[0].logical_text, "AB");
    }

    #[test]
    fn skipped_hidden_math_does_not_corrupt_outer_run_visibility_and_hidden_paragraph_style_hides_direct_math()
     {
        let xml =
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
    <w:p>
      <w:r><w:t>A</w:t></w:r>
      <w:r>
        <w:rPr><w:vanish/></w:rPr>
        <m:oMath><m:r><w:rPr><w:vanish w:val="0"/></w:rPr><m:t>x</m:t></m:r></m:oMath>
        <w:t>SECRET</w:t>
      </w:r>
      <w:r><w:t>B</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="HiddenPara"/></w:pPr>
      <m:oMath><m:r><m:t>y</m:t></m:r></m:oMath>
      <m:oMathPara><m:oMath><m:r><m:t>z</m:t></m:r></m:oMath></m:oMathPara>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:t>VISIBLE</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let mut styles = std::collections::HashMap::new();
        styles.insert(
            "HiddenPara".to_owned(),
            super::super::numbering::RunStyle {
                hidden: Some(true),
                ..Default::default()
            },
        );
        let parsed = parse_document_with_styles(xml, &DocxLimits::default(), &styles).unwrap();
        assert_eq!(parsed.paragraphs[0].logical_text, "AB");
        assert!(parsed.paragraphs[0].math_fragment_indices.is_empty());
        assert_eq!(parsed.paragraphs[1].logical_text, "VISIBLE");
        assert!(parsed.paragraphs[1].math_fragment_indices.is_empty());
        assert!(parsed.math_fragments.is_empty());
    }

    #[test]
    fn hidden_paragraph_style_keeps_explicitly_visible_direct_omml_and_skips_unoverridden_math() {
        let xml =
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="HiddenPara"/></w:pPr>
      <m:oMath><m:r><m:t>still_hidden</m:t></m:r></m:oMath>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:t>OK</w:t></w:r>
      <m:oMath><m:r><w:rPr><w:vanish w:val="0"/></w:rPr><m:t>x+1</m:t></m:r></m:oMath>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:t>!</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let mut styles = std::collections::HashMap::new();
        styles.insert(
            "HiddenPara".to_owned(),
            super::super::numbering::RunStyle {
                hidden: Some(true),
                ..Default::default()
            },
        );
        let parsed = parse_document_with_styles(xml, &DocxLimits::default(), &styles).unwrap();
        assert_eq!(
            parsed.paragraphs[0].logical_text,
            format!("OK{FORMULA_PLACEHOLDER}!")
        );
        assert_eq!(parsed.math_fragments.len(), 1);
        assert_eq!(parsed.math_fragments[0].text_char_offset, Some(2));
        let formulas = super::super::omml::read_omml_from_document(&parsed).unwrap();
        assert_eq!(formulas.len(), 1);
        assert_eq!(formulas[0].latex, "x+1");
        assert_eq!(formulas[0].text_char_offset, 2);
    }

    #[test]
    fn many_unknown_xmlns_and_formulas_share_arc_and_total_omml_xml_limit_is_enforced() {
        use std::time::Instant;

        // 1. 跨 10 层嵌套累计 2,000 个无关长 xmlns（每层 200 个，绕过 quick-xml 单元素 256 限制）+ 300 条公式：
        //    毫秒级解析完毕，且全部 MathFragment 零拷贝共享同一 Arc
        let mut xml = String::with_capacity(400_000);
        xml.push_str(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body>"#,
        );
        for layer in 0..10 {
            xml.push_str("<w:sdt");
            for j in 0..200 {
                let idx = layer * 200 + j;
                xml.push_str(&format!(
                    r#" xmlns:u{idx}="http://example.com/unrelated/{idx}/{}""#,
                    "z".repeat(120)
                ));
            }
            xml.push('>');
        }
        xml.push_str("<w:p>");
        for i in 0..300 {
            xml.push_str(&format!("<m:oMath><m:r><m:t>x{i}</m:t></m:r></m:oMath>"));
        }
        xml.push_str("</w:p>");
        for _ in 0..10 {
            xml.push_str("</w:sdt>");
        }
        xml.push_str("</w:body></w:document>");

        let started = Instant::now();
        let parsed = parse_document_xml(xml.as_bytes(), &DocxLimits::default()).unwrap();
        assert!(
            started.elapsed().as_secs() < 2,
            "多无关 xmlns + 多公式解析耗时过长：{:?}",
            started.elapsed()
        );
        assert_eq!(parsed.math_fragments.len(), 300);
        let first_ns = &parsed.math_fragments[0].inherited_xmlns;
        assert_eq!(first_ns.len(), 2, "仅保留已知 w/m 命名空间");
        for fragment in &parsed.math_fragments[1..] {
            assert!(
                Arc::ptr_eq(first_ns, &fragment.inherited_xmlns),
                "同作用域所有公式必须共享同一 Arc<[NamespaceBinding]>"
            );
        }

        // 2. 内层重绑定遮蔽 w 前缀后，公式内 <w:vanish/> 不得再被误判为 Word 隐藏
        let shadowed_xml = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
    <w:p>
      <w:sdt xmlns:w="http://example.com/custom-not-word">
        <m:oMath><m:r><w:rPr><w:vanish/></w:rPr><m:t>visible</m:t></m:r></m:oMath>
      </w:sdt>
    </w:p>
  </w:body>
</w:document>"#;
        let shadowed = parse_document_xml(shadowed_xml, &DocxLimits::default()).unwrap();
        assert_eq!(shadowed.math_fragments.len(), 1);
        let formulas = super::super::omml::read_omml_from_document(&shadowed).unwrap();
        assert_eq!(formulas.len(), 1);
        assert_eq!(formulas[0].latex, "visible");

        // 3. 整文档累计 OMML XML 超过 16 MiB（单条均合法 <= 1 MiB）必须触发 total OMML XML bytes LimitExceeded
        let payload_len = 900 * 1024;
        let single_formula = format!(
            "<m:oMath><m:r><m:t>{}</m:t></m:r></m:oMath>",
            "a".repeat(payload_len)
        );
        let mut total_bomb = String::with_capacity(20 * (payload_len + 64));
        total_bomb.push_str(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body><w:p>"#,
        );
        for _ in 0..20 {
            total_bomb.push_str(&single_formula);
        }
        total_bomb.push_str("</w:p></w:body></w:document>");
        let err = parse_document_xml(total_bomb.as_bytes(), &DocxLimits::default())
            .expect_err("整文档累计超 16 MiB OMML XML 必须触发 LimitExceeded");
        assert!(
            matches!(
                err,
                DocxError::LimitExceeded { ref resource, .. } if resource == "total OMML XML bytes"
            ),
            "期望 total OMML XML bytes LimitExceeded，实际：{err:?}"
        );
    }

    #[test]
    fn many_runs_and_underlined_blanks_parse_in_linear_time_with_exact_offsets() {
        use std::time::Instant;

        // 单段落包含 8,000 个交替普通文本 run 与下划线空白 run（含全角空格、半角空格、NBSP），
        // 验证 O(N) 字符计数与 O(run_len) 原地下划线空白替换在亚秒级完成且偏移准确。
        let pairs = 4_000usize;
        let mut xml = String::with_capacity(pairs * 140 + 256);
        xml.push_str(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body><w:p>"#,
        );
        for _ in 0..pairs {
            xml.push_str(
                "<w:r><w:t>甲</w:t></w:r><w:r><w:rPr><w:u w:val=\"single\"/></w:rPr><w:t xml:space=\"preserve\">　 \u{00a0}</w:t></w:r>",
            );
        }
        xml.push_str("<m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></w:p></w:body></w:document>");

        let started = Instant::now();
        let parsed = parse_document_xml(xml.as_bytes(), &DocxLimits::default()).unwrap();
        assert!(
            started.elapsed().as_secs() < 2,
            "单段落 8,000 个 run（含下划线空格）解析耗时过长：{:?}",
            started.elapsed()
        );
        let para = &parsed.paragraphs[0];
        assert_eq!(para.logical_text.chars().count(), pairs * 4 + 1);
        assert!(para.logical_text.starts_with("甲___甲___"));
        assert_eq!(para.underline_ranges.len(), pairs);
        assert_eq!(para.underline_ranges[0], [1, 4]);
        assert_eq!(para.underline_ranges[pairs - 1], [pairs * 4 - 3, pairs * 4]);
        assert_eq!(para.underline_styles[0], "blank solid");
        assert_eq!(parsed.math_fragments[0].text_char_offset, Some(pairs * 4));
    }

    #[test]
    fn deleted_revision_tables_are_ignored_without_corrupting_subsequent_tables() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:del>
      <w:tbl>
        <w:tblPr><w:tblW w:w="9000" w:type="dxa"/></w:tblPr>
        <w:tr><w:tc><w:p><w:r><w:delText>已删表格</w:delText></w:r></w:p></w:tc></w:tr>
      </w:tbl>
    </w:del>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>保留单元格A</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>保留单元格B</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let parsed = parse_document_xml(xml.as_bytes(), &DocxLimits::default()).unwrap();
        assert_eq!(parsed.tables.len(), 1, "修订删除内的表格不得生成表格记录");
        assert_eq!(parsed.tables[0].rows.len(), 1);
        assert_eq!(parsed.tables[0].rows[0].len(), 2);
        assert_eq!(parsed.paragraphs.len(), 2);
        assert_eq!(parsed.paragraphs[0].logical_text, "保留单元格A");
        assert_eq!(parsed.paragraphs[1].logical_text, "保留单元格B");
    }
}
