//! Safe, bounded MathType MTEF 5 decoding.
//!
//! MathType equations embedded in legacy Word OLE objects contain an
//! `Equation Native` stream.  The stream starts with a 28-byte OLE header and
//! then contains MTEF.  We only read that stream; the OLE object is never
//! activated or executed.

use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read, Seek},
};

use quick_xml::{
    events::{BytesStart, Event},
    reader::NsReader,
};

use super::{
    DocxError, DocxLimits, DocxResult,
    body_walker::{WordBodyContext, WordBodyVisitor, walk_document_body},
    package::{ValidatedPackage, read_package_bytes},
    xml::{NamespaceKind, attribute_value, classify_namespace, local_name, validate_safe_xml},
};

const DOCUMENT_PART: &str = "word/document.xml";
const DOCUMENT_RELS_PART: &str = "word/_rels/document.xml.rels";
const EQUATION_NATIVE_HEADER_BYTES: usize = 28;
const MAX_EQUATION_NATIVE_BYTES: usize = 1024 * 1024;
const MAX_TOTAL_MATHTYPE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_MATHTYPE_OCCURRENCES: usize = 512;
const MAX_MTEF_RECORDS: usize = 16_384;
const MAX_MTEF_DEPTH: usize = 128;
const MAX_MATRIX_CELLS: usize = 1_024;
const MAX_EMPTY_MATRIX_CELLS: usize = 64;
const MAX_SINGLE_MATHTYPE_LATEX_BYTES: usize = 64 * 1024;
const MAX_TOTAL_MATHTYPE_LATEX_BYTES: usize = 4 * 1024 * 1024;
const MAX_CHAR_EMBELLISHMENTS: usize = 16;
const MAX_UNSUPPORTED_MATHTYPE_FEATURES: usize = 64;
const MAX_ZERO_TERMINATED_BYTES: usize = 4_096;
const MAX_RELATIONSHIP_ID_CHARS: usize = 256;
const MAX_RELATIONSHIP_TARGET_CHARS: usize = 1_024;

const OPT_NUDGE: u8 = 0x08;
const OPT_CHAR_EMBELL: u8 = 0x01;
const OPT_CHAR_ENC_CHAR_8: u8 = 0x04;
const OPT_CHAR_ENC_CHAR_16: u8 = 0x10;
const OPT_CHAR_ENC_NO_MTCODE: u8 = 0x20;
const OPT_LINE_NULL: u8 = 0x01;
const OPT_LINE_RULER: u8 = 0x02;
const OPT_LINE_SPACING: u8 = 0x04;
const OPT_COLOR_CMYK: u8 = 0x01;
const OPT_COLOR_NAME: u8 = 0x04;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MathTypeConversion {
    pub latex: String,
    pub product_version: u8,
    pub product_subversion: u8,
    pub unsupported_features: Vec<String>,
}

/// One MathType equation occurrence converted into the editor's LaTeX model.
///
/// The original embedded object is not returned, activated or persisted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedMathTypeOccurrence {
    pub paragraph_index: usize,
    pub text_char_offset: usize,
    pub relationship_id: String,
    pub latex: String,
    pub product_version: u8,
    pub product_subversion: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MathTypeMarker {
    paragraph_index: usize,
    text_char_offset: usize,
    relationship_id: String,
}

/// Safely extracts MathType MTEF 5 objects from a DOCX and converts them to
/// editable LaTeX. Callers must opt in with `allow_mathtype_ole`; all other
/// embedded object types remain rejected.
pub fn read_mathtype_from_docx<R: Read + Seek>(
    source: R,
    limits: &DocxLimits,
) -> DocxResult<Vec<ExtractedMathTypeOccurrence>> {
    if !limits.allow_mathtype_ole {
        return Err(invalid_mathtype(
            "MathType extraction was requested without the Word-import safety policy",
        ));
    }
    let bytes = read_package_bytes(source, limits)?;
    read_mathtype_from_package(&mut ValidatedPackage::open(&bytes, limits)?)
}

pub(crate) fn read_mathtype_from_package(
    package: &mut ValidatedPackage<'_>,
) -> DocxResult<Vec<ExtractedMathTypeOccurrence>> {
    let limits = package.limits().clone();
    if !limits.allow_mathtype_ole {
        return Err(invalid_mathtype(
            "MathType extraction was requested without the Word-import safety policy",
        ));
    }
    let styles = super::numbering::run_styles(package)?;
    let parsed = parse_mathtype_markers(package.xml_part(DOCUMENT_PART)?, &limits, &styles)?;
    let embedding_parts = package
        .inspection()
        .parts
        .iter()
        .filter(|part| {
            !part.is_directory
                && part
                    .name
                    .to_ascii_lowercase()
                    .starts_with("word/embeddings/")
        })
        .map(|part| part.name.clone())
        .collect::<HashSet<_>>();

    let all_part_names = package
        .inspection()
        .parts
        .iter()
        .filter(|part| !part.is_directory)
        .map(|part| part.name.clone())
        .collect::<HashSet<_>>();
    let mut rels_part_names = all_part_names
        .iter()
        .filter(|name| name.to_ascii_lowercase().ends_with(".rels"))
        .cloned()
        .collect::<Vec<_>>();
    rels_part_names.sort();

    let relationships = if all_part_names.contains(DOCUMENT_RELS_PART) {
        let relationships_xml = package.xml_part(DOCUMENT_RELS_PART)?;
        parse_mathtype_relationships(relationships_xml, &limits)?
    } else {
        if !parsed.visible.is_empty() || !parsed.skipped_relationship_ids.is_empty() {
            return Err(invalid_mathtype(
                "MathType objects require word/_rels/document.xml.rels",
            ));
        }
        HashMap::new()
    };
    let referenced_ids = parsed
        .visible
        .iter()
        .map(|marker| marker.relationship_id.as_str())
        .chain(parsed.skipped_relationship_ids.iter().map(String::as_str))
        .collect::<HashSet<_>>();
    let relationship_ids = relationships
        .keys()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    if referenced_ids != relationship_ids {
        return Err(invalid_mathtype(
            "every embedded OLE relationship must be a MathType equation occurrence",
        ));
    }

    // 扫描页眉/页脚/批注/脚注/尾注等非正文部件的独立 .rels，验证每个 OLE 关系均对应合法的 Equation.* 嵌入对象，
    // 既允许含非正文 MathType 的合规试卷导入，又对全包所有 OLE 二进制执行统一的 MTEF 安全校验。
    let mut all_ole_targets: Vec<(String, String)> = relationships
        .iter()
        .map(|(id, target)| (id.clone(), target.clone()))
        .collect();
    for rels_part in rels_part_names {
        if rels_part == DOCUMENT_RELS_PART {
            continue;
        }
        let rels_xml = package.xml_part(&rels_part)?;
        let part_ole_rels = parse_mathtype_relationships_in_part(rels_xml, &rels_part, &limits)?;
        if part_ole_rels.is_empty() {
            continue;
        }
        let Some(owner_xml_part) = non_body_word_xml_for_rels(&rels_part) else {
            return Err(invalid_mathtype(format!(
                "MathType OLE relationship is not allowed in {rels_part}"
            )));
        };
        if !all_part_names.contains(&owner_xml_part) {
            return Err(invalid_mathtype(format!(
                "MathType OLE relationship in {rels_part} has no owner part {owner_xml_part}"
            )));
        }
        let owner_xml = package.xml_part(&owner_xml_part)?;
        let non_body_ids = collect_non_body_mathtype_ids(owner_xml, &owner_xml_part, &limits)?;
        let rel_ids = part_ole_rels.keys().cloned().collect::<HashSet<_>>();
        if non_body_ids != rel_ids {
            return Err(invalid_mathtype(format!(
                "every embedded OLE relationship in {rels_part} must be a MathType equation in {owner_xml_part}"
            )));
        }
        for (rel_id, target) in part_ole_rels {
            all_ole_targets.push((format!("{rels_part}#{rel_id}"), target));
        }
    }

    let relationship_parts = all_ole_targets
        .iter()
        .map(|(_, target)| target.clone())
        .collect::<HashSet<_>>();
    if embedding_parts != relationship_parts {
        return Err(invalid_mathtype(
            "every embedded object part must be referenced by a MathType equation",
        ));
    }
    if all_ole_targets.is_empty() {
        return Ok(Vec::new());
    }

    // 对文档内全部 OLE 关系（含页眉/页脚/批注/脚注/隐藏/修订/文本框内被跳过的公式）统一执行字节限额与 MTEF 安全解析校验，
    // 防止非可见区域藏匿伪造 ProgID 的异常 OLE 载荷，最后仅返回正文可见公式定位结果。
    let mut converted_by_part = HashMap::<String, MathTypeConversion>::new();
    let mut total_bytes = 0u64;
    all_ole_targets.sort_by(|a, b| a.0.cmp(&b.0));
    for (rel_id, target_part) in &all_ole_targets {
        if !converted_by_part.contains_key(target_part) {
            let ole_bytes = package
                .read_part(target_part, MAX_EQUATION_NATIVE_BYTES as u64)
                .map_err(|error| match error {
                    DocxError::LimitExceeded { actual, .. } => DocxError::LimitExceeded {
                        resource: target_part.clone(),
                        limit: MAX_EQUATION_NATIVE_BYTES as u64,
                        actual,
                    },
                    _ => invalid_mathtype(format!(
                        "MathType relationship {rel_id} points to a missing or unreadable object"
                    )),
                })?;
            total_bytes = total_bytes
                .checked_add(u64::try_from(ole_bytes.len()).unwrap_or(u64::MAX))
                .ok_or_else(|| DocxError::LimitExceeded {
                    resource: "DOCX MathType object bytes".to_owned(),
                    limit: MAX_TOTAL_MATHTYPE_BYTES,
                    actual: u64::MAX,
                })?;
            if total_bytes > MAX_TOTAL_MATHTYPE_BYTES {
                return Err(DocxError::LimitExceeded {
                    resource: "DOCX MathType object bytes".to_owned(),
                    limit: MAX_TOTAL_MATHTYPE_BYTES,
                    actual: total_bytes,
                });
            }
            let conversion = convert_equation_native_to_latex(&ole_bytes)?;
            if !conversion.unsupported_features.is_empty() {
                return Err(invalid_mathtype(format!(
                    "MathType equation {rel_id} contains unsupported constructs: {}",
                    conversion.unsupported_features.join(", ")
                )));
            }
            converted_by_part.insert(target_part.clone(), conversion);
        }
    }

    let mut total_latex_bytes = 0usize;
    let mut output = Vec::with_capacity(parsed.visible.len());
    for marker in parsed.visible {
        let target_part = relationships
            .get(&marker.relationship_id)
            .ok_or_else(|| invalid_mathtype("MathType relationship disappeared during parsing"))?;
        let conversion = converted_by_part
            .get(target_part)
            .expect("converted MathType object was inserted above");
        total_latex_bytes = total_latex_bytes.saturating_add(conversion.latex.len());
        if total_latex_bytes > MAX_TOTAL_MATHTYPE_LATEX_BYTES {
            return Err(DocxError::LimitExceeded {
                resource: "DOCX MathType LaTeX bytes".to_owned(),
                limit: MAX_TOTAL_MATHTYPE_LATEX_BYTES as u64,
                actual: total_latex_bytes as u64,
            });
        }
        output.push(ExtractedMathTypeOccurrence {
            paragraph_index: marker.paragraph_index,
            text_char_offset: marker.text_char_offset,
            relationship_id: marker.relationship_id,
            latex: conversion.latex.clone(),
            product_version: conversion.product_version,
            product_subversion: conversion.product_subversion,
        });
    }
    Ok(output)
}

#[derive(Default)]
struct ParsedMathTypeMarkers {
    visible: Vec<MathTypeMarker>,
    skipped_relationship_ids: HashSet<String>,
}

#[derive(Default)]
struct MathTypeMarkerVisitor {
    output: ParsedMathTypeMarkers,
}

impl WordBodyVisitor for MathTypeMarkerVisitor {
    fn on_element(
        &mut self,
        reader: &NsReader<&[u8]>,
        start: &BytesStart<'_>,
        namespace: NamespaceKind,
        local: &[u8],
        ctx: WordBodyContext<'_>,
    ) -> DocxResult<()> {
        if namespace == NamespaceKind::Office && local == b"OLEObject" {
            push_mathtype_marker(
                reader,
                start,
                ctx.paragraph_chars,
                ctx.paragraph_index,
                ctx.skipped,
                &mut self.output,
            )?;
        }
        Ok(())
    }
}

fn parse_mathtype_markers(
    xml: &[u8],
    limits: &DocxLimits,
    styles: &HashMap<String, super::numbering::RunStyle>,
) -> DocxResult<ParsedMathTypeMarkers> {
    let mut visitor = MathTypeMarkerVisitor::default();
    walk_document_body(xml, limits, styles, &mut visitor)?;
    Ok(visitor.output)
}

fn push_mathtype_marker(
    reader: &NsReader<&[u8]>,
    start: &quick_xml::events::BytesStart<'_>,
    paragraph_chars: Option<&mut usize>,
    paragraph_index: usize,
    skipped: bool,
    output: &mut ParsedMathTypeMarkers,
) -> DocxResult<()> {
    let object_type = attribute_value(
        reader,
        start,
        b"Type",
        Some(NamespaceKind::Unbound),
        DOCUMENT_PART,
    )?
    .unwrap_or_default();
    if !object_type.eq_ignore_ascii_case("Embed") {
        return Err(invalid_mathtype(
            "linked or non-embedded OLE objects are not allowed",
        ));
    }
    let prog_id = attribute_value(
        reader,
        start,
        b"ProgID",
        Some(NamespaceKind::Unbound),
        DOCUMENT_PART,
    )?
    .unwrap_or_default();
    if !prog_id.to_ascii_lowercase().starts_with("equation.") {
        return Err(invalid_mathtype(format!(
            "embedded OLE object {prog_id:?} is not a MathType equation"
        )));
    }
    let relationship_id = attribute_value(
        reader,
        start,
        b"id",
        Some(NamespaceKind::OfficeRelationships),
        DOCUMENT_PART,
    )?
    .ok_or_else(|| invalid_mathtype("MathType OLEObject is missing r:id"))?;
    validate_relationship_id(&relationship_id)?;
    if skipped {
        output.skipped_relationship_ids.insert(relationship_id);
        return Ok(());
    }
    let chars = paragraph_chars
        .ok_or_else(|| invalid_mathtype("MathType OLEObject occurs outside a Word paragraph"))?;
    if output.visible.len() == MAX_MATHTYPE_OCCURRENCES {
        return Err(DocxError::LimitExceeded {
            resource: "DOCX MathType occurrences".to_owned(),
            limit: MAX_MATHTYPE_OCCURRENCES as u64,
            actual: (MAX_MATHTYPE_OCCURRENCES + 1) as u64,
        });
    }
    let text_char_offset = *chars;
    *chars = chars.saturating_add(1);
    output.visible.push(MathTypeMarker {
        paragraph_index,
        text_char_offset,
        relationship_id,
    });
    Ok(())
}

fn non_body_word_xml_for_rels(rels_part: &str) -> Option<String> {
    let file_name = rels_part
        .strip_prefix("word/_rels/")?
        .strip_suffix(".rels")?;
    if file_name.is_empty()
        || file_name.contains('/')
        || !file_name.to_ascii_lowercase().ends_with(".xml")
        || file_name.eq_ignore_ascii_case("document.xml")
    {
        return None;
    }
    Some(format!("word/{file_name}"))
}

fn collect_non_body_mathtype_ids(
    xml: &[u8],
    part_name: &str,
    limits: &DocxLimits,
) -> DocxResult<HashSet<String>> {
    validate_safe_xml(xml, part_name, limits)?;
    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut ids = HashSet::new();
    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        if let Event::Start(ref start) | Event::Empty(ref start) = event {
            let namespace = {
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                classify_namespace(namespace)
            };
            if namespace == NamespaceKind::Office && local_name(start) == b"OLEObject" {
                let object_type = attribute_value(
                    &reader,
                    start,
                    b"Type",
                    Some(NamespaceKind::Unbound),
                    part_name,
                )?
                .unwrap_or_default();
                if !object_type.eq_ignore_ascii_case("Embed") {
                    return Err(invalid_mathtype(
                        "linked or non-embedded OLE objects are not allowed",
                    ));
                }
                let prog_id = attribute_value(
                    &reader,
                    start,
                    b"ProgID",
                    Some(NamespaceKind::Unbound),
                    part_name,
                )?
                .unwrap_or_default();
                if !prog_id.to_ascii_lowercase().starts_with("equation.") {
                    return Err(invalid_mathtype(format!(
                        "embedded OLE object {prog_id:?} in {part_name} is not a MathType equation"
                    )));
                }
                let relationship_id = attribute_value(
                    &reader,
                    start,
                    b"id",
                    Some(NamespaceKind::OfficeRelationships),
                    part_name,
                )?
                .ok_or_else(|| invalid_mathtype("MathType OLEObject is missing r:id"))?;
                validate_relationship_id(&relationship_id)?;
                ids.insert(relationship_id);
            }
        }
        if matches!(event, Event::Eof) {
            break;
        }
        buffer.clear();
    }
    Ok(ids)
}

fn parse_mathtype_relationships(
    xml: &[u8],
    limits: &DocxLimits,
) -> DocxResult<HashMap<String, String>> {
    parse_mathtype_relationships_in_part(xml, DOCUMENT_RELS_PART, limits)
}

fn parse_mathtype_relationships_in_part(
    xml: &[u8],
    part_name: &str,
    limits: &DocxLimits,
) -> DocxResult<HashMap<String, String>> {
    validate_safe_xml(xml, part_name, limits)?;
    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut all_ids = HashSet::new();
    let mut equations = HashMap::new();
    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        if let Event::Start(ref start) | Event::Empty(ref start) = event {
            let namespace = {
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                classify_namespace(namespace)
            };
            if namespace == NamespaceKind::Relationships && local_name(start) == b"Relationship" {
                let id = attribute_value(
                    &reader,
                    start,
                    b"Id",
                    Some(NamespaceKind::Unbound),
                    part_name,
                )?
                .ok_or_else(|| invalid_mathtype("Relationship is missing Id"))?;
                validate_relationship_id(&id)?;
                if !all_ids.insert(id.clone()) {
                    return Err(invalid_mathtype(format!("duplicate relationship Id {id}")));
                }
                let relationship_type = attribute_value(
                    &reader,
                    start,
                    b"Type",
                    Some(NamespaceKind::Unbound),
                    part_name,
                )?
                .ok_or_else(|| invalid_mathtype("Relationship is missing Type"))?;
                if !relationship_type
                    .to_ascii_lowercase()
                    .ends_with("/oleobject")
                {
                    buffer.clear();
                    continue;
                }
                let target = attribute_value(
                    &reader,
                    start,
                    b"Target",
                    Some(NamespaceKind::Unbound),
                    part_name,
                )?
                .ok_or_else(|| invalid_mathtype("OLE relationship is missing Target"))?;
                let target_mode = attribute_value(
                    &reader,
                    start,
                    b"TargetMode",
                    Some(NamespaceKind::Unbound),
                    part_name,
                )?;
                if target_mode
                    .as_deref()
                    .is_some_and(|mode| !mode.eq_ignore_ascii_case("internal"))
                {
                    return Err(invalid_mathtype(
                        "external MathType relationship targets are not allowed",
                    ));
                }
                equations.insert(id, resolve_mathtype_target(&target)?);
            }
        }
        if matches!(event, Event::Eof) {
            break;
        }
        buffer.clear();
    }
    Ok(equations)
}

fn validate_relationship_id(value: &str) -> DocxResult<()> {
    if value.is_empty()
        || value.len() > MAX_RELATIONSHIP_ID_CHARS.saturating_mul(4)
        || value.chars().count() > MAX_RELATIONSHIP_ID_CHARS
        || value.chars().any(char::is_control)
        || value.trim() != value
    {
        return Err(invalid_mathtype("MathType relationship Id is invalid"));
    }
    Ok(())
}

fn resolve_mathtype_target(target: &str) -> DocxResult<String> {
    if target.is_empty()
        || target.len() > MAX_RELATIONSHIP_TARGET_CHARS.saturating_mul(4)
        || target.chars().count() > MAX_RELATIONSHIP_TARGET_CHARS
        || target.trim() != target
        || target.chars().any(char::is_control)
        || target
            .chars()
            .any(|character| matches!(character, '\\' | ':' | '?' | '#' | '%'))
        || target.starts_with('/')
    {
        return Err(invalid_mathtype("MathType relationship target is unsafe"));
    }
    let segments = target.split('/').collect::<Vec<_>>();
    if segments.len() < 2
        || segments.first() != Some(&"embeddings")
        || segments
            .iter()
            .any(|segment| segment.is_empty() || *segment == "." || *segment == "..")
    {
        return Err(invalid_mathtype(
            "MathType relationship must stay under word/embeddings",
        ));
    }
    Ok(format!("word/{target}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MtefNode {
    Line(Vec<MtefNode>),
    Char {
        mt_code: Option<u16>,
        font_position: Option<u16>,
        embellishments: Vec<u8>,
    },
    Template {
        selector: u8,
        variation: u16,
        children: Vec<MtefNode>,
    },
    Pile(Vec<MtefNode>),
    Matrix {
        rows: u8,
        cols: u8,
        cells: Vec<MtefNode>,
    },
}

#[derive(Debug)]
struct ParsedMtef {
    product_version: u8,
    product_subversion: u8,
    nodes: Vec<MtefNode>,
}

/// 在调用 `cfb::CompoundFile::open` 之前严格预检 512 字节 CFB 头部与 DIFAT 表，
/// 封堵攻击者在 DIFAT 链或头部 DIFAT 表中重复引用同一 FAT sector 触发 `cfb-0.14.0`
/// 分配 1 GB 以上内存导致 OOM 闪退的缺陷。
fn preflight_cfb_header(ole_bytes: &[u8]) -> DocxResult<()> {
    const CFB_HEADER_BYTES: usize = 512;
    const CFB_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    const CFB_BYTE_ORDER_LE: u16 = 0xFFFE;
    const CFB_MINI_SECTOR_SHIFT: u16 = 6;
    const CFB_MINI_STREAM_CUTOFF: u32 = 4096;
    const CFB_END_OF_CHAIN: u32 = 0xFFFF_FFFE;
    const CFB_FREE_SECTOR: u32 = 0xFFFF_FFFF;
    const CFB_HEADER_DIFAT_OFFSET: usize = 76;
    const CFB_HEADER_DIFAT_COUNT: usize = 109;

    if ole_bytes.len() < CFB_HEADER_BYTES {
        return Err(invalid_mathtype(
            "invalid OLE compound file: header is shorter than 512 bytes",
        ));
    }
    if ole_bytes[0..8] != CFB_MAGIC {
        return Err(invalid_mathtype(
            "invalid OLE compound file: wrong CFB magic signature",
        ));
    }
    let read_u16 = |off: usize| u16::from_le_bytes([ole_bytes[off], ole_bytes[off + 1]]);
    let read_u32 = |off: usize| {
        u32::from_le_bytes([
            ole_bytes[off],
            ole_bytes[off + 1],
            ole_bytes[off + 2],
            ole_bytes[off + 3],
        ])
    };

    let major_version = read_u16(26);
    let byte_order = read_u16(28);
    if byte_order != CFB_BYTE_ORDER_LE {
        return Err(invalid_mathtype(
            "invalid OLE compound file: unsupported CFB byte order mark",
        ));
    }
    let sector_shift = read_u16(30);
    let sector_len: usize = match (major_version, sector_shift) {
        (3, 9) => 512,
        (4, 12) => 4096,
        _ => {
            return Err(invalid_mathtype(format!(
                "invalid OLE compound file: unsupported CFB version {major_version} / sector shift {sector_shift}"
            )));
        }
    };
    if ole_bytes.len() < sector_len {
        return Err(invalid_mathtype(
            "invalid OLE compound file: shorter than one CFB sector",
        ));
    }
    let mini_sector_shift = read_u16(32);
    if mini_sector_shift != CFB_MINI_SECTOR_SHIFT {
        return Err(invalid_mathtype(
            "invalid OLE compound file: invalid mini sector shift",
        ));
    }
    let num_fat_sectors = read_u32(44);
    let mini_stream_cutoff = read_u32(56);
    if mini_stream_cutoff != CFB_MINI_STREAM_CUTOFF {
        return Err(invalid_mathtype(
            "invalid OLE compound file: invalid mini stream cutoff",
        ));
    }
    let first_difat_sector = read_u32(68);
    let num_difat_sectors = read_u32(72);

    // 单个 MathType OLE 对象上限为 1 MiB，109 个头部 DIFAT 项在 V3 下可索引 7 MiB+、
    // V4 下可索引 446 MiB+，因此合法小对象绝不需要外部 DIFAT 扇区链。
    if num_difat_sectors != 0
        || (first_difat_sector != CFB_END_OF_CHAIN && first_difat_sector != CFB_FREE_SECTOR)
    {
        return Err(invalid_mathtype(
            "invalid OLE compound file: unexpected external DIFAT chain in MathType object",
        ));
    }

    let num_sectors = ole_bytes
        .len()
        .saturating_sub(sector_len)
        .div_ceil(sector_len);
    if num_sectors == 0 {
        return Err(invalid_mathtype(
            "invalid OLE compound file: archive contains no regular CFB sectors",
        ));
    }
    let entries_per_fat_sector = sector_len / 4;
    let max_fat_sectors = num_sectors.div_ceil(entries_per_fat_sector).max(1);
    if num_fat_sectors == 0 || (num_fat_sectors as usize) > max_fat_sectors {
        return Err(invalid_mathtype(format!(
            "invalid OLE compound file: FAT sector count {num_fat_sectors} exceeds safe bound {max_fat_sectors}"
        )));
    }

    let mut seen_fat_sectors = HashSet::with_capacity(max_fat_sectors.min(CFB_HEADER_DIFAT_COUNT));
    for slot in 0..CFB_HEADER_DIFAT_COUNT {
        let sector_id = read_u32(CFB_HEADER_DIFAT_OFFSET + slot * 4);
        if sector_id == CFB_FREE_SECTOR {
            break;
        }
        if (sector_id as usize) >= num_sectors {
            return Err(invalid_mathtype(format!(
                "invalid OLE compound file: DIFAT refers to out-of-range FAT sector {sector_id} (sector count {num_sectors})"
            )));
        }
        if !seen_fat_sectors.insert(sector_id) {
            return Err(invalid_mathtype(format!(
                "invalid OLE compound file: DIFAT contains duplicate FAT sector {sector_id}"
            )));
        }
        if seen_fat_sectors.len() > max_fat_sectors {
            return Err(invalid_mathtype(format!(
                "invalid OLE compound file: DIFAT references more than {max_fat_sectors} FAT sectors"
            )));
        }
    }
    if seen_fat_sectors.is_empty() {
        return Err(invalid_mathtype(
            "invalid OLE compound file: header DIFAT contains no FAT sector",
        ));
    }
    Ok(())
}

fn convert_equation_native_to_latex(ole_bytes: &[u8]) -> DocxResult<MathTypeConversion> {
    if ole_bytes.len() > MAX_EQUATION_NATIVE_BYTES {
        return Err(invalid_mathtype(format!(
            "MathType OLE object is larger than the {} byte safety limit",
            MAX_EQUATION_NATIVE_BYTES
        )));
    }
    preflight_cfb_header(ole_bytes)?;
    // WPS/MathType commonly leaves unused MiniFAT entries in embedded objects.
    // The regular parser tolerates that producer quirk; all bytes and stream
    // reads remain bounded below and no OLE content is activated.
    let mut compound = cfb::CompoundFile::open(Cursor::new(ole_bytes))
        .map_err(|error| invalid_mathtype(format!("invalid OLE compound file: {error}")))?;
    if !compound.is_stream("/Equation Native") {
        return Err(invalid_mathtype(
            "MathType OLE object does not contain an Equation Native stream",
        ));
    }
    let mut equation_native = Vec::new();
    compound
        .open_stream("/Equation Native")
        .and_then(|mut stream| {
            (&mut stream)
                .take((MAX_EQUATION_NATIVE_BYTES + 1) as u64)
                .read_to_end(&mut equation_native)
        })
        .map_err(|error| invalid_mathtype(format!("cannot read Equation Native: {error}")))?;
    if equation_native.len() > MAX_EQUATION_NATIVE_BYTES {
        return Err(invalid_mathtype(format!(
            "Equation Native is larger than the {} byte safety limit",
            MAX_EQUATION_NATIVE_BYTES
        )));
    }
    let mtef = equation_native
        .get(EQUATION_NATIVE_HEADER_BYTES..)
        .ok_or_else(|| invalid_mathtype("Equation Native is shorter than its 28-byte header"))?;
    convert_mtef_to_latex(mtef)
}

fn convert_mtef_to_latex(bytes: &[u8]) -> DocxResult<MathTypeConversion> {
    let parsed = MtefParser::new(bytes).parse()?;
    let mut renderer = LatexRenderer::default();
    let mut latex = renderer.render_nodes(&parsed.nodes)?;
    latex = latex.trim().to_owned();
    if latex.len() > MAX_SINGLE_MATHTYPE_LATEX_BYTES {
        return Err(DocxError::LimitExceeded {
            resource: "MathType LaTeX output".to_owned(),
            limit: MAX_SINGLE_MATHTYPE_LATEX_BYTES as u64,
            actual: latex.len() as u64,
        });
    }
    if latex.is_empty() {
        return Err(invalid_mathtype(
            "MathType equation was decoded but did not contain editable mathematical content",
        ));
    }
    Ok(MathTypeConversion {
        latex,
        product_version: parsed.product_version,
        product_subversion: parsed.product_subversion,
        unsupported_features: renderer.unsupported_features,
    })
}

struct MtefParser<'a> {
    bytes: &'a [u8],
    position: usize,
    records: usize,
}

impl<'a> MtefParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            position: 0,
            records: 0,
        }
    }

    fn parse(mut self) -> DocxResult<ParsedMtef> {
        let version = self.read_u8()?;
        if version != 5 {
            return Err(invalid_mathtype(format!(
                "unsupported MathType MTEF version {version}; version 5 is required"
            )));
        }
        let _platform = self.read_u8()?;
        let _product = self.read_u8()?;
        let product_version = self.read_u8()?;
        let product_subversion = self.read_u8()?;
        let _application_key = self.read_stringz(MAX_ZERO_TERMINATED_BYTES)?;
        let _equation_options = self.read_u8()?;
        let nodes = self.parse_list(0)?;
        if self.position != self.bytes.len() {
            let trailing = &self.bytes[self.position..];
            if trailing.iter().any(|byte| *byte != 0) {
                return Err(invalid_mathtype(format!(
                    "{} unexpected bytes follow the MTEF equation",
                    trailing.len()
                )));
            }
        }
        Ok(ParsedMtef {
            product_version,
            product_subversion,
            nodes,
        })
    }

    fn parse_list(&mut self, depth: usize) -> DocxResult<Vec<MtefNode>> {
        if depth > MAX_MTEF_DEPTH {
            return Err(invalid_mathtype(format!(
                "MathType structure exceeds the nesting limit of {MAX_MTEF_DEPTH}"
            )));
        }
        let mut nodes = Vec::new();
        loop {
            let record_type = self.read_u8()?;
            self.records += 1;
            if self.records > MAX_MTEF_RECORDS {
                return Err(invalid_mathtype(format!(
                    "MathType structure exceeds the record limit of {MAX_MTEF_RECORDS}"
                )));
            }
            if record_type == 0 {
                break;
            }
            if let Some(node) = self.parse_record(record_type, depth + 1)? {
                nodes.push(node);
            }
        }
        Ok(nodes)
    }

    fn parse_record(&mut self, record_type: u8, depth: usize) -> DocxResult<Option<MtefNode>> {
        match record_type {
            1 => {
                let options = self.read_u8()?;
                self.skip_nudge(options)?;
                if options & OPT_LINE_SPACING != 0 {
                    self.skip(2)?;
                }
                if options & OPT_LINE_RULER != 0 {
                    self.skip_ruler()?;
                }
                let children = if options & OPT_LINE_NULL == 0 {
                    self.parse_list(depth)?
                } else {
                    Vec::new()
                };
                Ok(Some(MtefNode::Line(children)))
            }
            2 => {
                let options = self.read_u8()?;
                self.skip_nudge(options)?;
                let _typeface = self.read_u8()?;
                let mt_code = if options & OPT_CHAR_ENC_NO_MTCODE == 0 {
                    Some(self.read_u16()?)
                } else {
                    None
                };
                let font_position = if options & OPT_CHAR_ENC_CHAR_8 != 0 {
                    Some(u16::from(self.read_u8()?))
                } else if options & OPT_CHAR_ENC_CHAR_16 != 0 {
                    Some(self.read_u16()?)
                } else {
                    None
                };
                let embellishments = if options & OPT_CHAR_EMBELL != 0 {
                    self.parse_embellishment_list(depth)?
                } else {
                    Vec::new()
                };
                Ok(Some(MtefNode::Char {
                    mt_code,
                    font_position,
                    embellishments,
                }))
            }
            3 => {
                let options = self.read_u8()?;
                self.skip_nudge(options)?;
                let selector = self.read_u8()?;
                let first = self.read_u8()?;
                let variation = if first & 0x80 != 0 {
                    u16::from(first & 0x7f) | (u16::from(self.read_u8()?) << 8)
                } else {
                    u16::from(first)
                };
                let _template_options = self.read_u8()?;
                let children = self.parse_list(depth)?;
                Ok(Some(MtefNode::Template {
                    selector,
                    variation,
                    children,
                }))
            }
            4 => {
                let options = self.read_u8()?;
                self.skip_nudge(options)?;
                self.skip(2)?;
                if options & OPT_LINE_RULER != 0 {
                    self.skip_ruler()?;
                }
                Ok(Some(MtefNode::Pile(self.parse_list(depth)?)))
            }
            5 => {
                let options = self.read_u8()?;
                self.skip_nudge(options)?;
                self.skip(3)?;
                let rows = self.read_u8()?;
                let cols = self.read_u8()?;
                if rows == 0 || cols == 0 {
                    return Err(invalid_mathtype("MathType matrix has zero rows or columns"));
                }
                let cell_count = usize::from(rows).saturating_mul(usize::from(cols));
                if cell_count > MAX_MATRIX_CELLS {
                    return Err(DocxError::LimitExceeded {
                        resource: "MathType matrix cells".to_owned(),
                        limit: MAX_MATRIX_CELLS as u64,
                        actual: cell_count as u64,
                    });
                }
                self.skip(partition_bytes(rows))?;
                self.skip(partition_bytes(cols))?;
                let cells = self.parse_list(depth)?;
                if cells.is_empty() && cell_count > MAX_EMPTY_MATRIX_CELLS {
                    return Err(DocxError::LimitExceeded {
                        resource: "MathType empty matrix cells".to_owned(),
                        limit: MAX_EMPTY_MATRIX_CELLS as u64,
                        actual: cell_count as u64,
                    });
                }
                Ok(Some(MtefNode::Matrix { rows, cols, cells }))
            }
            6 => {
                let options = self.read_u8()?;
                self.skip_nudge(options)?;
                self.skip(1)?;
                Ok(None)
            }
            7 => {
                self.skip_ruler()?;
                Ok(None)
            }
            8 => {
                self.skip(2)?;
                Ok(None)
            }
            9 => {
                let size_select = self.read_u8()?;
                match size_select {
                    100 => self.skip(3)?,
                    101 => self.skip(2)?,
                    _ => self.skip(1)?,
                }
                Ok(None)
            }
            10..=14 => Ok(None),
            15 => {
                self.skip(1)?;
                Ok(None)
            }
            16 => {
                let options = self.read_u8()?;
                self.skip(if options & OPT_COLOR_CMYK != 0 { 8 } else { 6 })?;
                if options & OPT_COLOR_NAME != 0 {
                    self.read_stringz(MAX_ZERO_TERMINATED_BYTES)?;
                }
                Ok(None)
            }
            17 => {
                self.skip(1)?;
                self.read_stringz(MAX_ZERO_TERMINATED_BYTES)?;
                Ok(None)
            }
            18 => {
                self.skip_equation_preferences()?;
                Ok(None)
            }
            19 => {
                self.read_stringz(MAX_ZERO_TERMINATED_BYTES)?;
                Ok(None)
            }
            100..=u8::MAX => {
                let length = usize::from(self.read_u8()?);
                self.skip(length)?;
                Ok(None)
            }
            _ => Err(invalid_mathtype(format!(
                "unsupported MTEF record type {record_type} at byte {}",
                self.position.saturating_sub(1)
            ))),
        }
    }

    fn parse_embellishment_list(&mut self, depth: usize) -> DocxResult<Vec<u8>> {
        if depth > MAX_MTEF_DEPTH {
            return Err(invalid_mathtype(
                "MathType embellishment nesting is too deep",
            ));
        }
        let mut result = Vec::new();
        loop {
            let record_type = self.read_u8()?;
            self.records += 1;
            if self.records > MAX_MTEF_RECORDS {
                return Err(invalid_mathtype(format!(
                    "MathType structure exceeds the record limit of {MAX_MTEF_RECORDS}"
                )));
            }
            if record_type == 0 {
                break;
            }
            if record_type == 6 {
                let options = self.read_u8()?;
                self.skip_nudge(options)?;
                let embellishment = self.read_u8()?;
                if result.len() >= MAX_CHAR_EMBELLISHMENTS {
                    return Err(DocxError::LimitExceeded {
                        resource: "MathType character embellishments".to_owned(),
                        limit: MAX_CHAR_EMBELLISHMENTS as u64,
                        actual: (result.len() + 1) as u64,
                    });
                }
                result.push(embellishment);
                continue;
            }
            // Some MathType producers insert formatting and definition records
            // between a character and its EMBELL records. They affect display
            // state only, so consume them with the same bounded parser used by
            // the surrounding object list while retaining the embellishments.
            if matches!(record_type, 7..=19 | 100..=u8::MAX) {
                if self.parse_record(record_type, depth + 1)?.is_some() {
                    return Err(invalid_mathtype(
                        "structural record occurred inside a MathType embellishment list",
                    ));
                }
                continue;
            }
            return Err(invalid_mathtype(format!(
                "unexpected record {record_type} at byte {} in MathType embellishment list",
                self.position.saturating_sub(1)
            )));
        }
        Ok(result)
    }

    fn skip_equation_preferences(&mut self) -> DocxResult<()> {
        self.skip(1)?;
        let sizes_count = usize::from(self.read_u8()?);
        self.skip_dimension_entries(sizes_count)?;
        let spaces_count = usize::from(self.read_u8()?);
        self.skip_dimension_entries(spaces_count)?;
        let styles_count = usize::from(self.read_u8()?);
        for _ in 0..styles_count {
            let font_def = self.read_u8()?;
            if font_def != 0 {
                self.skip(1)?;
            }
        }
        Ok(())
    }

    fn skip_dimension_entries(&mut self, count: usize) -> DocxResult<()> {
        let mut high_nibble = true;
        for _ in 0..count {
            let _unit = self.read_nibble(&mut high_nibble)?;
            loop {
                if self.read_nibble(&mut high_nibble)? == 0x0f {
                    break;
                }
            }
        }
        if !high_nibble {
            self.position += 1;
        }
        self.ensure_position()
    }

    fn read_nibble(&mut self, high_nibble: &mut bool) -> DocxResult<u8> {
        let byte = *self
            .bytes
            .get(self.position)
            .ok_or_else(|| invalid_mathtype("unexpected end of MTEF dimension array"))?;
        let value = if *high_nibble { byte >> 4 } else { byte & 0x0f };
        if !*high_nibble {
            self.position += 1;
        }
        *high_nibble = !*high_nibble;
        Ok(value)
    }

    fn skip_nudge(&mut self, options: u8) -> DocxResult<()> {
        if options & OPT_NUDGE == 0 {
            return Ok(());
        }
        let dx = self.read_u8()?;
        let dy = self.read_u8()?;
        if dx == 128 && dy == 128 {
            self.skip(4)?;
        }
        Ok(())
    }

    fn skip_ruler(&mut self) -> DocxResult<()> {
        let stops = usize::from(self.read_u8()?);
        self.skip(stops.saturating_mul(3))
    }

    fn read_stringz(&mut self, max_bytes: usize) -> DocxResult<String> {
        let start = self.position;
        let remaining = self.bytes.get(start..).unwrap_or_default();
        let relative_end = remaining
            .iter()
            .take(max_bytes.saturating_add(1))
            .position(|byte| *byte == 0)
            .ok_or_else(|| invalid_mathtype("unterminated or oversized MTEF string"))?;
        self.position = start + relative_end + 1;
        Ok(String::from_utf8_lossy(&self.bytes[start..start + relative_end]).into_owned())
    }

    fn read_u8(&mut self) -> DocxResult<u8> {
        let value = *self
            .bytes
            .get(self.position)
            .ok_or_else(|| invalid_mathtype("unexpected end of MTEF data"))?;
        self.position += 1;
        Ok(value)
    }

    fn read_u16(&mut self) -> DocxResult<u16> {
        let bytes = self
            .bytes
            .get(self.position..self.position.saturating_add(2))
            .ok_or_else(|| invalid_mathtype("unexpected end of MTEF 16-bit value"))?;
        self.position += 2;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn skip(&mut self, length: usize) -> DocxResult<()> {
        self.position = self
            .position
            .checked_add(length)
            .ok_or_else(|| invalid_mathtype("MTEF byte position overflow"))?;
        self.ensure_position()
    }

    fn ensure_position(&self) -> DocxResult<()> {
        if self.position > self.bytes.len() {
            Err(invalid_mathtype("unexpected end of MTEF data"))
        } else {
            Ok(())
        }
    }
}

fn partition_bytes(parts: u8) -> usize {
    (usize::from(parts).saturating_add(1).saturating_mul(2)).div_ceil(8)
}

#[derive(Default)]
struct LatexRenderer {
    unsupported_features: Vec<String>,
    unsupported_feature_set: HashSet<String>,
    emitted_bytes: usize,
}

impl LatexRenderer {
    fn charge(&mut self, bytes: usize) -> DocxResult<()> {
        self.emitted_bytes = self.emitted_bytes.saturating_add(bytes);
        if self.emitted_bytes > MAX_SINGLE_MATHTYPE_LATEX_BYTES {
            return Err(DocxError::LimitExceeded {
                resource: "MathType LaTeX output".to_owned(),
                limit: MAX_SINGLE_MATHTYPE_LATEX_BYTES as u64,
                actual: self.emitted_bytes as u64,
            });
        }
        Ok(())
    }

    fn render_nodes(&mut self, nodes: &[MtefNode]) -> DocxResult<String> {
        let mut output = String::new();
        for node in nodes {
            let fragment = self.render_node(node)?;
            output.push_str(&fragment);
            if output.len() > MAX_SINGLE_MATHTYPE_LATEX_BYTES {
                return Err(DocxError::LimitExceeded {
                    resource: "MathType LaTeX output".to_owned(),
                    limit: MAX_SINGLE_MATHTYPE_LATEX_BYTES as u64,
                    actual: output.len() as u64,
                });
            }
        }
        Ok(output)
    }

    fn render_node(&mut self, node: &MtefNode) -> DocxResult<String> {
        match node {
            MtefNode::Line(children) => self.render_nodes(children),
            MtefNode::Pile(lines) => {
                let mut rows = Vec::with_capacity(lines.len());
                for line in lines {
                    rows.push(self.render_node(line)?);
                }
                let joined = rows.join(r" \\ ");
                let result = format!(r"\begin{{aligned}}{joined}\end{{aligned}}");
                self.charge(result.len())?;
                Ok(result)
            }
            MtefNode::Matrix { rows, cols, cells } => {
                let mut output = String::new();
                let cell_count = usize::from(*rows).saturating_mul(usize::from(*cols));
                for index in 0..cell_count {
                    if index > 0 {
                        if index % usize::from(*cols) == 0 {
                            output.push_str(r" \\ ");
                            self.charge(4)?;
                        } else {
                            output.push_str(" & ");
                            self.charge(3)?;
                        }
                    }
                    if let Some(cell) = cells.get(index) {
                        output.push_str(&self.render_node(cell)?);
                    }
                    if output.len() > MAX_SINGLE_MATHTYPE_LATEX_BYTES {
                        return Err(DocxError::LimitExceeded {
                            resource: "MathType LaTeX output".to_owned(),
                            limit: MAX_SINGLE_MATHTYPE_LATEX_BYTES as u64,
                            actual: output.len() as u64,
                        });
                    }
                }
                let result = format!(r"\begin{{matrix}}{output}\end{{matrix}}");
                self.charge(28)?;
                Ok(result)
            }
            MtefNode::Char {
                mt_code,
                font_position,
                embellishments,
            } => {
                if embellishments.len() > MAX_CHAR_EMBELLISHMENTS {
                    return Err(DocxError::LimitExceeded {
                        resource: "MathType character embellishments".to_owned(),
                        limit: MAX_CHAR_EMBELLISHMENTS as u64,
                        actual: embellishments.len() as u64,
                    });
                }
                let mut value = match mt_code.and_then(mt_code_to_latex) {
                    Some(value) => value,
                    None => {
                        self.note_unsupported(format!(
                            "character mt={:?} font={:?}",
                            mt_code, font_position
                        ));
                        font_position
                            .and_then(|position| char::from_u32(u32::from(position)))
                            .map(escape_latex_char)
                            .unwrap_or_else(|| r"\square".to_owned())
                    }
                };
                self.charge(value.len())?;
                for embellishment in embellishments {
                    // 每次嵌套修饰前先对本轮预期分配长度计费，杜绝在计费前发生二次方堆膨胀。
                    let next_len = value
                        .len()
                        .saturating_add(embellishment_extra_bytes(*embellishment));
                    self.charge(next_len)?;
                    value = apply_embellishment(*embellishment, value, self);
                }
                Ok(value)
            }
            MtefNode::Template {
                selector,
                variation,
                children,
            } => self.render_template(*selector, *variation, children),
        }
    }

    fn render_template(
        &mut self,
        selector: u8,
        variation: u16,
        children: &[MtefNode],
    ) -> DocxResult<String> {
        let mut rendered = Vec::with_capacity(children.len());
        for child in children {
            rendered.push(self.render_node(child)?);
        }
        let child = |index: usize| rendered.get(index).cloned().unwrap_or_default();
        let output = match selector {
            0..=8 => {
                let (left, right) = fence_pair(selector);
                let left = if variation & 0x0001 != 0 { left } else { "." };
                let right = if variation & 0x0002 != 0 { right } else { "." };
                format!(r"\left{left}{}\right{right}", child(0))
            }
            9 => {
                let left = match variation & 0x000f {
                    1 => ")",
                    2 => "[",
                    3 => "]",
                    _ => "(",
                };
                let right = match variation & 0x00f0 {
                    0x10 => ")",
                    0x20 => "[",
                    0x30 => "]",
                    _ => "(",
                };
                format!(r"\left{left}{}\right{right}", child(0))
            }
            10 => {
                if variation & 0x0001 != 0 {
                    format!(r"\sqrt[{}]{{{}}}", child(1), child(0))
                } else {
                    format!(r"\sqrt{{{}}}", child(0))
                }
            }
            11 => {
                if variation & 0x0002 != 0 {
                    format!(r"{{{}}}/{{{}}}", child(0), child(1))
                } else {
                    format!(r"\frac{{{}}}{{{}}}", child(0), child(1))
                }
            }
            12 => format!(r"\underline{{{}}}", child(0)),
            13 => format!(r"\overline{{{}}}", child(0)),
            14 => {
                let arrow = if variation & 0x0001 != 0 {
                    r"\Longleftrightarrow"
                } else if variation & 0x0010 != 0 {
                    r"\longleftarrow"
                } else {
                    r"\longrightarrow"
                };
                match (variation & 0x0004 != 0, variation & 0x0008 != 0) {
                    (true, true) => {
                        format!(
                            r"\mathop{{{arrow}}}\limits^{{{}}}_{{{}}}",
                            child(0),
                            child(1)
                        )
                    }
                    (true, false) => format!(r"\mathop{{{arrow}}}\limits^{{{}}}", child(0)),
                    (false, true) => format!(r"\mathop{{{arrow}}}\limits_{{{}}}", child(0)),
                    _ => arrow.to_owned(),
                }
            }
            15 => render_large_operator(integral_symbol(variation), variation, &rendered),
            16 => render_large_operator(r"\sum", variation, &rendered),
            17 => render_large_operator(r"\prod", variation, &rendered),
            18 => render_large_operator(r"\coprod", variation, &rendered),
            19 => render_large_operator(r"\bigcup", variation, &rendered),
            20 => render_large_operator(r"\bigcap", variation, &rendered),
            21 | 22 => {
                let operator = rendered
                    .first()
                    .cloned()
                    .unwrap_or_else(|| r"\mathop{}".to_owned());
                render_large_operator(&operator, variation, &rendered[rendered.len().min(1)..])
            }
            23 => {
                let body = child(0);
                let limit = child(1);
                if variation & 0x0001 != 0 {
                    format!(r"\mathop{{{body}}}\limits^{{{limit}}}")
                } else {
                    format!(r"\mathop{{{body}}}\limits_{{{limit}}}")
                }
            }
            24 => {
                if variation & 0x0001 != 0 {
                    format!(r"\overbrace{{{}}}^{{{}}}", child(0), child(1))
                } else {
                    format!(r"\underbrace{{{}}}_{{{}}}", child(0), child(1))
                }
            }
            25 => {
                if variation & 0x0001 != 0 {
                    format!(r"\overline{{{}}}^{{{}}}", child(0), child(1))
                } else {
                    format!(r"\underline{{{}}}_{{{}}}", child(0), child(1))
                }
            }
            26 => {
                self.note_unsupported("long division template".to_owned());
                format!(
                    r"\overline{{{}}}\mathbin{{\backslash}}{}",
                    child(0),
                    child(1)
                )
            }
            27 => render_script(variation, &child(0), "", true),
            // MathType stores superscript content in slot 2; slot 1 is the
            // null subscript placeholder.
            28 => {
                let mut superscript = child(1);
                if let Some(inner) = superscript
                    .strip_prefix("^{")
                    .and_then(|value| value.strip_suffix('}'))
                {
                    superscript = inner.to_owned();
                }
                render_script(variation, "", &superscript, true)
            }
            29 => render_script(variation, &child(0), &child(1), true),
            30 => format!(
                r"\left\langle {}\middle|{}\right\rangle",
                child(0),
                child(1)
            ),
            31 => {
                if variation & 0x0004 != 0 {
                    format!(r"\underset{{\longrightarrow}}{{{}}}", child(0))
                } else if variation & 0x0001 != 0 {
                    format!(r"\overleftarrow{{{}}}", child(0))
                } else {
                    format!(r"\overrightarrow{{{}}}", child(0))
                }
            }
            32 => format!(r"\widetilde{{{}}}", child(0)),
            33 => format!(r"\widehat{{{}}}", child(0)),
            34 => format!(r"\overset{{\frown}}{{{}}}", child(0)),
            35 => {
                self.note_unsupported("joint-status template".to_owned());
                format!(r"\widehat{{{}}}", child(0))
            }
            36 => {
                self.note_unsupported("strike template".to_owned());
                format!(r"\cancel{{{}}}", child(0))
            }
            37 => format!(r"\boxed{{{}}}", child(0)),
            _ => {
                self.note_unsupported(format!("template selector {selector}"));
                rendered.join("")
            }
        };
        let extra = output
            .len()
            .saturating_sub(rendered.iter().map(String::len).sum::<usize>());
        self.charge(extra)?;
        if output.len() > MAX_SINGLE_MATHTYPE_LATEX_BYTES {
            return Err(DocxError::LimitExceeded {
                resource: "MathType LaTeX output".to_owned(),
                limit: MAX_SINGLE_MATHTYPE_LATEX_BYTES as u64,
                actual: output.len() as u64,
            });
        }
        Ok(output)
    }

    fn note_unsupported(&mut self, feature: String) {
        if self.unsupported_features.len() >= MAX_UNSUPPORTED_MATHTYPE_FEATURES {
            return;
        }
        if self.unsupported_feature_set.insert(feature.clone()) {
            self.unsupported_features.push(feature);
        }
    }
}

fn fence_pair(selector: u8) -> (&'static str, &'static str) {
    match selector {
        0 => (r"\langle", r"\rangle"),
        1 => ("(", ")"),
        2 => (r"\{", r"\}"),
        3 => ("[", "]"),
        4 => ("|", "|"),
        5 => (r"\|", r"\|"),
        6 => (r"\lfloor", r"\rfloor"),
        7 => (r"\lceil", r"\rceil"),
        8 => (r"\llbracket", r"\rrbracket"),
        _ => (".", "."),
    }
}

fn integral_symbol(variation: u16) -> &'static str {
    match variation & 0x000f {
        2 => r"\iint",
        3 => r"\iiint",
        4 => r"\oint",
        8 => r"\varointclockwise",
        12 => r"\ointctrclockwise",
        _ => r"\int",
    }
}

fn render_large_operator(operator: &str, variation: u16, children: &[String]) -> String {
    let mut index = 0usize;
    let lower = if variation & 0x0010 != 0 {
        let value = children.get(index).cloned().unwrap_or_default();
        index += 1;
        Some(value)
    } else {
        None
    };
    let upper = if variation & 0x0020 != 0 {
        let value = children.get(index).cloned().unwrap_or_default();
        index += 1;
        Some(value)
    } else {
        None
    };
    let body = children.get(index).cloned().unwrap_or_default();
    let limits = if variation & 0x0040 != 0 {
        r"\limits"
    } else {
        ""
    };
    let mut output = format!("{operator}{limits}");
    if let Some(lower) = lower {
        output.push_str(&format!("_{{{lower}}}"));
    }
    if let Some(upper) = upper {
        output.push_str(&format!("^{{{upper}}}"));
    }
    output.push_str(&body);
    output
}

fn render_script(variation: u16, subscript: &str, superscript: &str, braces: bool) -> String {
    let mut output = String::new();
    if variation & 0x0001 != 0 {
        output.push_str("{}");
    }
    if !subscript.is_empty() {
        output.push_str(&format!("_{{{subscript}}}"));
    }
    if !superscript.is_empty() {
        output.push_str(&format!("^{{{superscript}}}"));
    }
    if braces && output.is_empty() {
        "{}".to_owned()
    } else {
        output
    }
}

/// 返回单个 MathType 字符修饰符在 `apply_embellishment` 中引入的固定包装字节增量，用于渲染前预扣预算。
fn embellishment_extra_bytes(embellishment: u8) -> usize {
    match embellishment {
        2 => 6,
        3 => 7,
        4 => 15,
        5 | 7 => 1,
        6 => 2,
        8 => 8,
        9 | 10 | 16 | 17 => 6,
        11 | 14 => 17,
        12 | 15 => 16,
        13 => 21,
        18 => 3,
        19 | 20 => 18,
        25 => 14,
        26 => 15,
        29 => 12,
        30 => 17,
        33 | 36 => 28,
        34 | 37 => 27,
        35 => 32,
        _ => 0,
    }
}

fn apply_embellishment(embellishment: u8, value: String, renderer: &mut LatexRenderer) -> String {
    match embellishment {
        2 => format!(r"\dot{{{value}}}"),
        3 => format!(r"\ddot{{{value}}}"),
        4 => format!(r"\overset{{...}}{{{value}}}"),
        5 => format!("{value}'"),
        6 => format!("{value}''"),
        7 => format!("'{value}"),
        8 => format!(r"\tilde{{{value}}}"),
        9 => format!(r"\hat{{{value}}}"),
        10 => format!(r"\not{{{value}}}"),
        11 | 14 => format!(r"\overrightarrow{{{value}}}"),
        12 | 15 => format!(r"\overleftarrow{{{value}}}"),
        13 => format!(r"\overleftrightarrow{{{value}}}"),
        16 | 17 => format!(r"\bar{{{value}}}"),
        18 => format!("{value}'''"),
        19 => format!(r"\overset{{\frown}}{{{value}}}"),
        20 => format!(r"\overset{{\smile}}{{{value}}}"),
        25 => format!(r"\underset{{.}}{{{value}}}"),
        26 => format!(r"\underset{{..}}{{{value}}}"),
        29 => format!(r"\underline{{{value}}}"),
        30 => format!(r"\underset{{\sim}}{{{value}}}"),
        33 | 36 => format!(r"\underset{{\longrightarrow}}{{{value}}}"),
        34 | 37 => format!(r"\underset{{\longleftarrow}}{{{value}}}"),
        35 => format!(r"\underset{{\longleftrightarrow}}{{{value}}}"),
        _ => {
            renderer.note_unsupported(format!("embellishment {embellishment}"));
            value
        }
    }
}

fn mt_code_to_latex(code: u16) -> Option<String> {
    let value = match code {
        0x0009 => r"\quad ".to_owned(),
        0x0020 => " ".to_owned(),
        0x00a0 => r"\ ".to_owned(),
        0x00b0 => r"^{\circ}".to_owned(),
        0x00b1 => r"\pm ".to_owned(),
        0x00b7 => r"\cdot ".to_owned(),
        0x00d7 => r"\times ".to_owned(),
        0x00f7 => r"\div ".to_owned(),
        0x0192 => r"\mathit{f}".to_owned(),
        0x02c6 => r"\hat{}".to_owned(),
        0x0302 => r"\hat{}".to_owned(),
        0x03b1 => r"\alpha ".to_owned(),
        0x03b2 => r"\beta ".to_owned(),
        0x03b3 => r"\gamma ".to_owned(),
        0x03b4 => r"\delta ".to_owned(),
        0x03b5 => r"\varepsilon ".to_owned(),
        0x03b6 => r"\zeta ".to_owned(),
        0x03b7 => r"\eta ".to_owned(),
        0x03b8 => r"\theta ".to_owned(),
        0x03bb => r"\lambda ".to_owned(),
        0x03bc => r"\mu ".to_owned(),
        0x03c0 => r"\pi ".to_owned(),
        0x03c1 => r"\rho ".to_owned(),
        0x03c3 => r"\sigma ".to_owned(),
        0x03c6 => r"\varphi ".to_owned(),
        0x03c9 => r"\omega ".to_owned(),
        0x0393 => r"\Gamma ".to_owned(),
        0x0394 => r"\Delta ".to_owned(),
        0x0398 => r"\Theta ".to_owned(),
        0x039b => r"\Lambda ".to_owned(),
        0x03a0 => r"\Pi ".to_owned(),
        0x03a3 => r"\Sigma ".to_owned(),
        0x03a6 => r"\Phi ".to_owned(),
        0x03a9 => r"\Omega ".to_owned(),
        0x2013 => "-".to_owned(),
        0x2022 => r"\bullet ".to_owned(),
        0x22c5 => r"\cdot ".to_owned(),
        0x2026 => r"\ldots ".to_owned(),
        0x2032 => "'".to_owned(),
        0x2033 => "''".to_owned(),
        0x2103 => r"^{\circ}\mathrm{C}".to_owned(),
        0x2190 => r"\leftarrow ".to_owned(),
        0x2192 => r"\rightarrow ".to_owned(),
        0x2194 => r"\leftrightarrow ".to_owned(),
        0x21d2 => r"\Rightarrow ".to_owned(),
        0x21d4 => r"\Leftrightarrow ".to_owned(),
        0x2200 => r"\forall ".to_owned(),
        0x2202 => r"\partial ".to_owned(),
        0x2203 => r"\exists ".to_owned(),
        0x2205 => r"\varnothing ".to_owned(),
        0x2206 => r"\Delta ".to_owned(),
        0x2207 => r"\nabla ".to_owned(),
        0x2208 => r"\in ".to_owned(),
        0x2209 => r"\notin ".to_owned(),
        0x220b => r"\ni ".to_owned(),
        0x220f => r"\prod ".to_owned(),
        0x2211 => r"\sum ".to_owned(),
        0x2212 => "-".to_owned(),
        0x221a => r"\sqrt{}".to_owned(),
        0x221d => r"\propto ".to_owned(),
        0x221e => r"\infty ".to_owned(),
        0x2220 => r"\angle ".to_owned(),
        0x2223 => r"\mid ".to_owned(),
        0x2225 => r"\parallel ".to_owned(),
        0x222b => r"\int ".to_owned(),
        0x2234 => r"\therefore ".to_owned(),
        0x2235 => r"\because ".to_owned(),
        0x223c => r"\sim ".to_owned(),
        0x2236 => r"\mathbin{:}".to_owned(),
        0x2248 => r"\approx ".to_owned(),
        0x2260 => r"\ne ".to_owned(),
        0x2261 => r"\equiv ".to_owned(),
        0x2264 => r"\le ".to_owned(),
        0x2265 => r"\ge ".to_owned(),
        0x2282 => r"\subset ".to_owned(),
        0x2283 => r"\supset ".to_owned(),
        0x2286 => r"\subseteq ".to_owned(),
        0x2287 => r"\supseteq ".to_owned(),
        0x2295 => r"\oplus ".to_owned(),
        0x22a5 => r"\perp ".to_owned(),
        // MTCode uses the Unicode private-use range for non-marking
        // spacing characters. They must be translated before handing the
        // formula to KaTeX; emitting the raw private-use character makes the
        // entire formula fail to render. EF0A is emitted by WPS-produced
        // MathType objects for the same visual separation between a value
        // and its physical unit.
        0xef01 => String::new(),
        0xef02 => r"\,".to_owned(),
        0xef03 => r"\;".to_owned(),
        0xef04 => r"\ ".to_owned(),
        0xef05 => r"\quad ".to_owned(),
        0xef06 => r"\qquad ".to_owned(),
        0xef0a => r"\,".to_owned(),
        0xef22 => r"\!".to_owned(),
        _ => {
            let character = char::from_u32(u32::from(code))?;
            if character.is_control() {
                return None;
            }
            escape_latex_char(character)
        }
    };
    Some(value)
}

fn escape_latex_char(character: char) -> String {
    match character {
        '#' => r"\#".to_owned(),
        '$' => r"\$".to_owned(),
        '%' => r"\%".to_owned(),
        '&' => r"\&".to_owned(),
        '_' => r"\_".to_owned(),
        '{' => r"\{".to_owned(),
        '}' => r"\}".to_owned(),
        '\\' => r"\backslash ".to_owned(),
        '^' => r"\hat{}".to_owned(),
        '~' => r"\sim ".to_owned(),
        other => other.to_string(),
    }
}

fn invalid_mathtype(message: impl Into<String>) -> DocxError {
    DocxError::Xml {
        part_name: "MathType Equation Native".to_owned(),
        position: 0,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs::File};
    use zip::ZipArchive;

    #[test]
    fn renders_basic_mtef_characters() {
        let bytes = [
            5, 1, 0, 7, 0, b'T', 0, 1, // header
            1, 0, // line
            2, 0, 0x81, b'x', 0, // x
            2, 0, 0x81, b'+', 0, // +
            2, 0, 0x81, b'1', 0, // 1
            0, // line end
            0, // equation end
        ];
        let converted = convert_mtef_to_latex(&bytes).expect("MTEF should parse");
        assert_eq!(converted.latex, "x+1");
        assert!(converted.unsupported_features.is_empty());
    }

    #[test]
    fn renders_embellishment_when_a_color_record_precedes_it() {
        let bytes = [
            5,
            1,
            0,
            7,
            0,
            b'T',
            0,
            1, // header
            1,
            0, // line
            2,
            OPT_CHAR_EMBELL,
            0x83,
            b'm',
            0, // m with an embellishment list
            15,
            0, // reset the color before rendering the embellishment
            6,
            0,
            5, // single-prime embellishment
            0, // embellishment-list end
            0, // line end
            0, // equation end
        ];
        let converted = convert_mtef_to_latex(&bytes).expect("MTEF should parse");
        assert_eq!(converted.latex, "m'");
        assert!(converted.unsupported_features.is_empty());
    }

    #[test]
    fn converts_mathtype_spacing_and_common_physics_symbols_to_katex_latex() {
        assert_eq!(mt_code_to_latex(0xef01).as_deref(), Some(""));
        assert_eq!(mt_code_to_latex(0xef02).as_deref(), Some(r"\,"));
        assert_eq!(mt_code_to_latex(0xef04).as_deref(), Some(r"\ "));
        assert_eq!(mt_code_to_latex(0xef0a).as_deref(), Some(r"\,"));
        assert_eq!(
            mt_code_to_latex(0x2103).as_deref(),
            Some(r"^{\circ}\mathrm{C}")
        );
        assert_eq!(mt_code_to_latex(0x2236).as_deref(), Some(r"\mathbin{:}"));
    }

    #[test]
    fn rejects_non_mtef_five() {
        let error =
            convert_mtef_to_latex(&[3, 0, 0, 0, 0, 0, 0]).expect_err("old MTEF must be rejected");
        assert!(error.to_string().contains("version 3"));
    }

    #[test]
    fn rejects_oversized_empty_mathtype_matrix_and_skips_hidden_ole_markers() {
        // 255x255 空矩阵：20 字节以内就能尝试放大出数万字符，必须在解析阶段拦截。
        let mut bytes = vec![
            5, 0, 0, 7, 0, b'T', 0, 1, // header
            1, 0, // line
            5, 0, 0, 0, 0, 255, 255, // matrix 255x255
        ];
        bytes.extend(std::iter::repeat_n(0u8, partition_bytes(255) * 2));
        bytes.extend([0, 0, 0]);
        let err = convert_mtef_to_latex(&bytes).expect_err("超大矩阵必须被拒绝");
        assert!(matches!(err, DocxError::LimitExceeded { .. }));

        // 隐藏态与嵌套 <w:r> 中的 MathType OLE 不得被提取，也不得推进字符偏移。
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
 xmlns:o="urn:schemas-microsoft-com:office:office"
 xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
 <w:body>
  <w:p>
   <w:r><w:t>a</w:t></w:r>
   <w:r><w:rPr><w:vanish/></w:rPr><w:t>hid</w:t><w:r><w:t>inner</w:t><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rHid"/></w:r><w:t>tail</w:t></w:r>
   <w:r><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rVis"/></w:r>
  </w:p>
 </w:body>
</w:document>"#;
        let parsed =
            parse_mathtype_markers(xml, &DocxLimits::default(), &Default::default()).unwrap();
        assert_eq!(parsed.visible.len(), 1);
        assert_eq!(parsed.visible[0].relationship_id, "rVis");
        assert_eq!(parsed.visible[0].text_char_offset, 1);
        assert!(parsed.skipped_relationship_ids.contains("rHid"));
    }

    #[test]
    fn imports_docx_with_header_mathtype_and_sanitizes_header_only_template() {
        use crate::docx::package::test_support::{CONTENT_TYPES, ROOT_RELS, package_with_entries};
        use std::io::Write;

        // 构造真实 CFB 复合文档含 `/Equation Native` 流（28 字节头 + MTEF 5 "x+1"）
        let mut ole_cursor = Cursor::new(Vec::new());
        {
            let mut comp = cfb::CompoundFile::create(&mut ole_cursor).unwrap();
            let mut stream = comp.create_stream("/Equation Native").unwrap();
            let mut payload = vec![0u8; EQUATION_NATIVE_HEADER_BYTES];
            payload[0] = 28; // cbHdr = 28
            payload.extend_from_slice(&[
                5, 1, 0, 7, 0, b'T', 0, 1, // MTEF 5 header
                1, 0, // line
                2, 0, 0x81, b'x', 0, // x
                2, 0, 0x81, b'+', 0, // +
                2, 0, 0x81, b'1', 0, // 1
                0, 0, // end
            ]);
            stream.write_all(&payload).unwrap();
        }
        let ole_bytes = ole_cursor.into_inner();

        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p>
  </w:body>
</w:document>"#;
        let header_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
       xmlns:o="urn:schemas-microsoft-com:office:office"
       xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:p>
    <w:r><w:t>校标公式</w:t></w:r>
    <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rHdrEq"/></w:object></w:r>
  </w:p>
</w:hdr>"#;
        let header_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rHdrEq" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
</Relationships>"#;

        let docx_bytes = package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
            ("word/header1.xml", header_xml.as_bytes()),
            ("word/_rels/header1.xml.rels", header_rels),
            ("word/embeddings/oleObject1.bin", &ole_bytes),
        ]);

        let import_limits = DocxLimits {
            allow_mathtype_ole: true,
            ..DocxLimits::default()
        };
        let body_formulas =
            read_mathtype_from_docx(Cursor::new(&docx_bytes), &import_limits).unwrap();
        assert!(body_formulas.is_empty(), "页眉公式不应混入正文题目公式列表");

        // 校验模板导入自动净化非正文 MathType 后可通过严格无 OLE 门禁
        let (sanitized, body_has_ole) =
            crate::docx::sanitize_non_body_mathtype_if_body_clean(docx_bytes, &import_limits)
                .unwrap();
        assert!(!body_has_ole);
        let strict_inspection =
            crate::docx::inspect_docx(Cursor::new(&sanitized), &DocxLimits::default()).unwrap();
        assert!(
            strict_inspection.is_acceptable(),
            "净化页眉 MathType 后的包必须通过严格门禁: {:?}",
            strict_inspection.diagnostics
        );
    }

    #[test]
    fn converts_supplied_math_exam_formulas_when_available() {
        let Ok(path) = env::var("ZHITIKU_MATHTYPE_DOCX") else {
            return;
        };
        let file = File::open(&path).expect("fixture DOCX should open");
        let mut archive = ZipArchive::new(file).expect("fixture should be a ZIP package");
        let mut names = (0..archive.len())
            .filter_map(|index| {
                archive
                    .by_index(index)
                    .ok()
                    .map(|entry| entry.name().to_owned())
            })
            .filter(|name| name.starts_with("word/embeddings/") && name.ends_with(".bin"))
            .collect::<Vec<_>>();
        names.sort();

        let mut converted = Vec::new();
        for name in names {
            let mut bytes = Vec::new();
            archive
                .by_name(&name)
                .expect("embedding should exist")
                .read_to_end(&mut bytes)
                .expect("embedding should be readable");
            let formula = convert_equation_native_to_latex(&bytes)
                .unwrap_or_else(|error| panic!("{name} failed: {error}"));
            converted.push(formula);
        }

        assert_eq!(converted.len(), 135, "fixture formula count changed");
        assert!(
            converted.iter().all(|formula| !formula.latex.is_empty()),
            "every MathType object should yield editable LaTeX"
        );
        assert!(
            converted
                .iter()
                .all(|formula| formula.unsupported_features.is_empty()),
            "fixture contains an unsupported MathType construct"
        );
        assert!(
            converted
                .iter()
                .all(|formula| !formula.latex.contains("{}")),
            "fixture conversion must not contain empty script placeholders"
        );
        assert!(
            converted
                .iter()
                .any(|formula| formula.latex.contains(r"x^{2}+y^{2}=16")),
            "fixture should preserve ordinary superscripts"
        );
        assert!(
            converted
                .iter()
                .any(|formula| formula.latex.contains(r"2022^{\circ}")),
            "fixture should preserve degree superscripts without double nesting"
        );

        let limits = DocxLimits {
            allow_mathtype_ole: true,
            ..DocxLimits::default()
        };
        let occurrences =
            read_mathtype_from_docx(File::open(path).expect("fixture should reopen"), &limits)
                .expect("complete DOCX MathType extraction should succeed");
        assert_eq!(occurrences.len(), 135);
        assert!(
            occurrences
                .iter()
                .all(|formula| formula.product_version >= 6 && !formula.latex.is_empty())
        );
    }

    #[test]
    fn hidden_paragraph_direct_math_and_hidden_run_math_keep_mathtype_offsets_exact() {
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p>
      <w:r><w:t>a</w:t></w:r>
      <w:r>
        <w:rPr><w:vanish/></w:rPr>
        <m:oMath><m:r><w:rPr><w:vanish w:val="0"/></w:rPr><m:t>m</m:t></m:r></m:oMath>
        <w:t>secret</w:t>
        <w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rHidden"/></w:object>
      </w:r>
      <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rVis1"/></w:object></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="HiddenPara"/></w:pPr>
      <m:oMath><m:r><m:t>hidden</m:t></m:r></m:oMath>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:t>xy</w:t><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rVis2"/></w:object></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let mut styles = HashMap::new();
        styles.insert(
            "HiddenPara".to_owned(),
            super::super::numbering::RunStyle {
                hidden: Some(true),
                ..Default::default()
            },
        );
        let parsed = parse_mathtype_markers(xml, &DocxLimits::default(), &styles).unwrap();
        assert!(parsed.skipped_relationship_ids.contains("rHidden"));
        assert_eq!(parsed.visible.len(), 2);
        assert_eq!(parsed.visible[0].relationship_id, "rVis1");
        assert_eq!(parsed.visible[0].paragraph_index, 0);
        assert_eq!(parsed.visible[0].text_char_offset, 1);
        assert_eq!(parsed.visible[1].relationship_id, "rVis2");
        assert_eq!(parsed.visible[1].paragraph_index, 1);
        assert_eq!(parsed.visible[1].text_char_offset, 2);
    }

    #[test]
    fn collects_ole_objects_inside_visible_and_skipped_math_subtrees_for_rels_reconciliation() {
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p>
      <m:oMath>
        <m:r><m:t>x</m:t></m:r>
        <w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rInMathEmpty"/></w:object>
        <w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rInMathStart"></o:OLEObject></w:object>
      </m:oMath>
      <w:r>
        <w:rPr><w:vanish/></w:rPr>
        <m:oMath>
          <m:r><m:t>y</m:t></m:r>
          <w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rInSkipMathEmpty"/></w:object>
          <w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rInSkipMathStart"></o:OLEObject></w:object>
        </m:oMath>
      </w:r>
      <w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rVisible"/></w:object></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let parsed = parse_mathtype_markers(xml, &DocxLimits::default(), &HashMap::new()).unwrap();
        for skipped_id in [
            "rInMathEmpty",
            "rInMathStart",
            "rInSkipMathEmpty",
            "rInSkipMathStart",
        ] {
            assert!(
                parsed.skipped_relationship_ids.contains(skipped_id),
                "数学子树内的 OLE 关系 {skipped_id} 必须进入 skipped_relationship_ids"
            );
        }
        assert_eq!(parsed.visible.len(), 1);
        assert_eq!(parsed.visible[0].relationship_id, "rVisible");
        assert_eq!(parsed.visible[0].text_char_offset, 1);
    }

    #[test]
    fn hidden_paragraph_explicit_visible_math_and_outer_sdt_pstyle_keep_mathtype_offsets_exact() {
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="HiddenPara"/></w:pPr>
      <m:oMath><m:r><m:t>hidden</m:t></m:r></m:oMath>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:t>ab</w:t></w:r>
      <m:oMath><m:r><w:rPr><w:vanish w:val="0"/></w:rPr><m:t>x</m:t></m:r></m:oMath>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rMt1"/></w:object></w:r>
    </w:p>
    <w:sdt>
      <w:sdtPr><w:pPr><w:pStyle w:val="HiddenPara"/></w:pPr></w:sdtPr>
      <w:sdtContent>
        <w:p>
          <w:r><w:t>hi</w:t><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rMt2"/></w:object></w:r>
        </w:p>
      </w:sdtContent>
    </w:sdt>
  </w:body>
</w:document>"#;
        let mut styles = HashMap::new();
        styles.insert(
            "HiddenPara".to_owned(),
            super::super::numbering::RunStyle {
                hidden: Some(true),
                ..Default::default()
            },
        );
        let parsed = parse_mathtype_markers(xml, &DocxLimits::default(), &styles).unwrap();
        assert_eq!(parsed.visible.len(), 2);
        assert_eq!(parsed.visible[0].relationship_id, "rMt1");
        assert_eq!(parsed.visible[0].paragraph_index, 0);
        assert_eq!(parsed.visible[0].text_char_offset, 3);
        assert_eq!(parsed.visible[1].relationship_id, "rMt2");
        assert_eq!(parsed.visible[1].paragraph_index, 1);
        assert_eq!(parsed.visible[1].text_char_offset, 2);
    }

    #[test]
    fn preflight_cfb_header_blocks_duplicate_difat_fat_sectors_and_external_difat_chain() {
        use std::io::Write;

        // 1. 合法 CFB V4（cfb::CompoundFile::create 默认 V4）与 V3 均必须通过预检并正常转换
        let mut valid_v4_cursor = Cursor::new(Vec::new());
        {
            let mut comp = cfb::CompoundFile::create(&mut valid_v4_cursor).unwrap();
            let mut stream = comp.create_stream("/Equation Native").unwrap();
            let mut payload = vec![0u8; EQUATION_NATIVE_HEADER_BYTES];
            payload[0] = 28;
            payload
                .extend_from_slice(&[5, 1, 0, 7, 0, b'T', 0, 1, 1, 0, 2, 0, 0x81, b'y', 0, 0, 0]);
            stream.write_all(&payload).unwrap();
        }
        let valid_v4 = valid_v4_cursor.into_inner();
        let converted_v4 = convert_equation_native_to_latex(&valid_v4)
            .expect("合法 CFB V4 MathType OLE 必须通过预检并正常转换");
        assert_eq!(converted_v4.latex, "y");

        let mut valid_v3_cursor = Cursor::new(Vec::new());
        {
            let mut comp =
                cfb::CompoundFile::create_with_version(cfb::Version::V3, &mut valid_v3_cursor)
                    .unwrap();
            let mut stream = comp.create_stream("/Equation Native").unwrap();
            let mut payload = vec![0u8; EQUATION_NATIVE_HEADER_BYTES];
            payload[0] = 28;
            payload
                .extend_from_slice(&[5, 1, 0, 7, 0, b'T', 0, 1, 1, 0, 2, 0, 0x81, b'z', 0, 0, 0]);
            stream.write_all(&payload).unwrap();
        }
        let valid_v3 = valid_v3_cursor.into_inner();
        let converted_v3 = convert_equation_native_to_latex(&valid_v3)
            .expect("合法 CFB V3 MathType OLE 必须通过预检并正常转换");
        assert_eq!(converted_v3.latex, "z");

        // 2. 头部 109 项 DIFAT 重复指向同一 FAT sector 0（若无预检会被 cfb 反复读取放大内存）
        let mut dup_header_difat = valid_v3.clone();
        for slot in 0..109 {
            let offset = 76 + slot * 4;
            dup_header_difat[offset..offset + 4].copy_from_slice(&0u32.to_le_bytes());
        }
        let err = convert_equation_native_to_latex(&dup_header_difat)
            .expect_err("头部 DIFAT 重复引用同一 FAT sector 必须在预检阶段立即拒收");
        assert!(
            err.to_string().contains("duplicate FAT sector"),
            "期望 duplicate FAT sector 错误，实际：{err}"
        );

        // 3. 外部 DIFAT 扇区链（经典 1 MiB V4 -> 1.61 GB FAT OOM 向量）：
        //    声明 num_difat_sectors = 250 且 first_difat_sector = 1，在预检阶段瞬间拦截
        let mut external_difat = vec![0u8; 8192];
        external_difat[..512].copy_from_slice(&valid_v4[..512]);
        external_difat[68..72].copy_from_slice(&1u32.to_le_bytes()); // first_difat_sector
        external_difat[72..76].copy_from_slice(&250u32.to_le_bytes()); // num_difat_sectors
        let err = convert_equation_native_to_latex(&external_difat)
            .expect_err("携带外部 DIFAT 链的恶意 CFB 必须在预检阶段立即拒收");
        assert!(
            err.to_string().contains("external DIFAT chain"),
            "期望 external DIFAT chain 错误，实际：{err}"
        );

        // 4. 伪造 num_fat_sectors 超出文件扇区合理上界
        let mut bogus_fat_count = valid_v3;
        bogus_fat_count[44..48].copy_from_slice(&99u32.to_le_bytes());
        let err = convert_equation_native_to_latex(&bogus_fat_count)
            .expect_err("num_fat_sectors 超出合理上界必须被预检拒收");
        assert!(
            err.to_string().contains("exceeds safe bound"),
            "期望 exceeds safe bound 错误，实际：{err}"
        );
    }

    #[test]
    fn blocks_excessive_char_embellishments_and_bounds_unsupported_feature_set() {
        // 1. 解析层：单 Char 携带 17 个 EMBELL 记录（超过 MAX_CHAR_EMBELLISHMENTS = 16）-> LimitExceeded
        let mut mtef_17 = vec![
            5,
            1,
            0,
            7,
            0,
            b'T',
            0,
            1, // MTEF 5 header
            1,
            0, // LINE
            2,
            OPT_CHAR_EMBELL,
            0x81,
            b'x',
            0x00, // CHAR 'x' + OPT_CHAR_EMBELL
        ];
        for _ in 0..17 {
            mtef_17.extend_from_slice(&[6, 0, 35]); // EMBELL 35 (\underset{\longleftrightarrow}{...})
        }
        mtef_17.extend_from_slice(&[0, 0, 0]); // END embell list, END line, END top list
        let err = convert_mtef_to_latex(&mtef_17)
            .expect_err("单 Char 超过 16 个修饰符必须在解析层返回 LimitExceeded");
        assert!(
            matches!(
                err,
                DocxError::LimitExceeded { ref resource, .. }
                    if resource == "MathType character embellishments"
            ),
            "{err:?}"
        );

        // 2. 渲染层纵深防御：直接构造含 17 个修饰符的 MtefNode::Char 也必须触发 LimitExceeded
        let mut renderer = LatexRenderer::default();
        let oversized_node = MtefNode::Char {
            mt_code: Some(u16::from(b'x')),
            font_position: None,
            embellishments: vec![35; MAX_CHAR_EMBELLISHMENTS + 1],
        };
        let err = renderer
            .render_node(&oversized_node)
            .expect_err("渲染层对超 16 个修饰符也必须触发 LimitExceeded");
        assert!(matches!(err, DocxError::LimitExceeded { .. }), "{err:?}");

        // 3. 合法 2 层修饰符（dot + hat）正常渲染
        let mtef_ok = [
            5,
            1,
            0,
            7,
            0,
            b'T',
            0,
            1,
            1,
            0,
            2,
            OPT_CHAR_EMBELL,
            0x81,
            b'x',
            0x00,
            6,
            0,
            2,
            6,
            0,
            9,
            0,
            0,
            0,
        ];
        let ok = convert_mtef_to_latex(&mtef_ok).expect("合法 2 层修饰符应正常渲染");
        assert_eq!(ok.latex, r"\hat{\dot{x}}");

        // 4. 修饰循环内每次迭代前计费：连续多个满载 16 个长修饰符字符应精准触发 64 KiB 预算拦截
        let mut multi_embell_renderer = LatexRenderer::default();
        let heavy_char = MtefNode::Char {
            mt_code: Some(u16::from(b'x')),
            font_position: None,
            embellishments: vec![35; MAX_CHAR_EMBELLISHMENTS],
        };
        let mut hit_budget = false;
        for _ in 0..32 {
            match multi_embell_renderer.render_node(&heavy_char) {
                Ok(_) => {}
                Err(DocxError::LimitExceeded { ref resource, .. })
                    if resource == "MathType LaTeX output" =>
                {
                    hit_budget = true;
                    break;
                }
                Err(other) => panic!("期望触发输出字节预算，实际：{other:?}"),
            }
        }
        assert!(
            hit_budget,
            "连续多个 16 层重修饰字符必须触发 64 KiB 预算上限"
        );

        // 5. unsupported_feature_set O(1) 去重且上限 64 项
        let mut feature_renderer = LatexRenderer::default();
        for i in 0..500 {
            feature_renderer.note_unsupported(format!("feature {}", i % 100));
        }
        assert_eq!(
            feature_renderer.unsupported_features.len(),
            MAX_UNSUPPORTED_MATHTYPE_FEATURES
        );
        assert_eq!(
            feature_renderer.unsupported_feature_set.len(),
            MAX_UNSUPPORTED_MATHTYPE_FEATURES
        );
        assert_eq!(feature_renderer.unsupported_features[0], "feature 0");
        assert_eq!(feature_renderer.unsupported_features[63], "feature 63");
    }

    #[test]
    fn rejects_prefixed_decoy_attributes_on_ole_object_and_relationships() {
        // 1. 正文 <o:OLEObject> 前置 x:Type="Embed" x:ProgID="Equation.DSMT4" 掩盖非公式或链接型 OLE -> 必须拒绝
        let decoy_doc = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
 xmlns:o="urn:schemas-microsoft-com:office:office"
 xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
 xmlns:x="urn:decoy">
 <w:body>
  <w:p>
   <w:r>
    <o:OLEObject x:Type="Embed" Type="Link" x:ProgID="Equation.DSMT4" ProgID="Package" r:id="rObj"/>
   </w:r>
  </w:p>
 </w:body>
</w:document>"#;
        let err = parse_mathtype_markers(decoy_doc, &DocxLimits::default(), &Default::default())
            .err()
            .expect("正文 <o:OLEObject> 前置 x:Type/x:ProgID 必须被明确拒绝");
        assert!(matches!(err, DocxError::Xml { .. }), "{err:?}");

        // 2. 非正文部件（如 header1.xml）中 <o:OLEObject> 前置 x:Type/x:ProgID 同样必须拒绝
        let decoy_header = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
 xmlns:o="urn:schemas-microsoft-com:office:office"
 xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
 xmlns:x="urn:decoy">
 <w:p>
  <w:r>
   <o:OLEObject x:Type="Embed" Type="Embed" x:ProgID="Equation.DSMT4" ProgID="Equation.DSMT4" r:id="rHdr"/>
  </w:r>
 </w:p>
</w:hdr>"#;
        let err =
            collect_non_body_mathtype_ids(decoy_header, "word/header1.xml", &DocxLimits::default())
                .expect_err("非正文 <o:OLEObject> 含带前缀歧义属性必须被明确拒绝");
        assert!(matches!(err, DocxError::Xml { .. }), "{err:?}");

        // 3. MathType 关系部件含 x:TargetMode="Internal" TargetMode="External" -> 必须拒绝
        let decoy_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships" xmlns:x="urn:decoy">
 <Relationship Id="rEq1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin" x:TargetMode="Internal" TargetMode="External"/>
</Relationships>"#;
        let err = parse_mathtype_relationships(decoy_rels, &DocxLimits::default())
            .expect_err("MathType 关系部件前置 x:TargetMode 必须被明确拒绝");
        assert!(matches!(err, DocxError::Xml { .. }), "{err:?}");

        // 4. 正常无前缀 <o:OLEObject> 与正常关系表完全不受影响
        let valid_doc = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
 xmlns:o="urn:schemas-microsoft-com:office:office"
 xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
 <w:body>
  <w:p><w:r><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rEq1"/></w:r></w:p>
 </w:body>
</w:document>"#;
        let parsed = parse_mathtype_markers(valid_doc, &DocxLimits::default(), &Default::default())
            .expect("正常 <o:OLEObject> 必须正常解析");
        assert_eq!(parsed.visible.len(), 1);
        assert_eq!(parsed.visible[0].relationship_id, "rEq1");

        let valid_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Id="rEq1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
</Relationships>"#;
        let rels = parse_mathtype_relationships(valid_rels, &DocxLimits::default())
            .expect("正常 MathType 关系表必须正常解析");
        assert_eq!(
            rels.get("rEq1").map(String::as_str),
            Some("word/embeddings/oleObject1.bin")
        );
    }
}
