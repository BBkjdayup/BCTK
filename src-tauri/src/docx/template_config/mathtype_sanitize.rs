//! 模板页眉、页脚、批注、脚注与尾注中的 MathType OLE 核验与自动净化逻辑。

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
    sync::Arc,
};

use quick_xml::{
    Writer,
    events::{BytesStart, Event},
    reader::NsReader,
};

use crate::{
    docx::{
        Diagnostic, DiagnosticSeverity, DocxError, DocxLimits, DocxResult, inspect_docx,
        package::{parse_content_types, read_part_limited, scan_relationships},
        raw_copy_with_replacements_and_removals, read_mathtype_from_docx,
        xml::{
            NamespaceBinding, NamespaceKind, NamespaceScopeStack, WML_TRANSITIONAL,
            attribute_value, classify_namespace,
        },
    },
    zip_guard::open_zip_archive_known_zero,
};

use super::{CONTENT_TYPES_PART, DOCUMENT_PART, DOCUMENT_RELS_PART, side_seal::namespace_matches};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OleContainerKind {
    Object,
    Pict,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct MathTypeObjectRelationships {
    pub(super) ole_ids: BTreeSet<String>,
    pub(super) resource_ids: BTreeSet<String>,
}

#[derive(Debug)]
struct ContainerRelationshipFrame {
    kind: OleContainerKind,
    depth: usize,
    events: Vec<Event<'static>>,
    inherited_xmlns: Arc<[NamespaceBinding]>,
    direct_ole_ids: BTreeSet<String>,
    direct_resource_ids: BTreeSet<String>,
    direct_retained_ids: BTreeSet<String>,
    has_non_mathtype_content: bool,
    vml_shape_count: usize,
}

impl ContainerRelationshipFrame {
    fn new(kind: OleContainerKind, inherited_xmlns: Arc<[NamespaceBinding]>) -> Self {
        Self {
            kind,
            depth: 1,
            events: Vec::new(),
            inherited_xmlns,
            direct_ole_ids: BTreeSet::new(),
            direct_resource_ids: BTreeSet::new(),
            direct_retained_ids: BTreeSet::new(),
            has_non_mathtype_content: false,
            vml_shape_count: 0,
        }
    }
}

pub(crate) fn verify_and_sanitize_template_mathtype(
    package_bytes: Vec<u8>,
    limits: &DocxLimits,
) -> DocxResult<(Vec<u8>, usize, bool)> {
    let visible_count = read_mathtype_from_docx(Cursor::new(&package_bytes), limits)?.len();
    let (clean_bytes, body_has_ole) =
        sanitize_non_body_mathtype_preverified(package_bytes, limits)?;
    Ok((clean_bytes, visible_count, body_has_ole))
}

/// 若模板正文不含 MathType 公式、但页眉/页脚/批注等非正文部件含已通过安全验证的 MathType OLE，
/// 直接在导入阶段剥离非正文 OLE 节点与嵌入部件，使已具备 `{{ZT_QUESTIONS}}` 锚点的模板可直接使用；
/// 返回 `(处理后的字节, 是否仍残留需要区域配置清理的正文 MathType)`。
#[cfg(test)]
pub(crate) fn sanitize_non_body_mathtype_if_body_clean(
    package_bytes: Vec<u8>,
    limits: &DocxLimits,
) -> DocxResult<(Vec<u8>, bool)> {
    let mut archive = open_zip_archive_known_zero(Cursor::new(package_bytes.as_slice()))?;
    let document_xml = read_part_limited(&mut archive, DOCUMENT_PART, limits.max_xml_part_bytes)?;
    let body_refs =
        collect_mathtype_object_relationships_in_part(&document_xml, DOCUMENT_PART, limits)?;
    if !body_refs.ole_ids.is_empty() {
        return Ok((package_bytes, true));
    }
    drop(archive);
    if !package_has_non_body_mathtype_or_embeddings(&package_bytes, limits)? {
        return Ok((package_bytes, false));
    }
    let _verified = read_mathtype_from_docx(Cursor::new(&package_bytes), limits)?;
    sanitize_non_body_mathtype_preverified(package_bytes, limits)
}

fn sanitize_non_body_mathtype_preverified(
    package_bytes: Vec<u8>,
    limits: &DocxLimits,
) -> DocxResult<(Vec<u8>, bool)> {
    let mut archive = open_zip_archive_known_zero(Cursor::new(package_bytes.as_slice()))?;
    let document_xml = read_part_limited(&mut archive, DOCUMENT_PART, limits.max_xml_part_bytes)?;
    let body_refs =
        collect_mathtype_object_relationships_in_part(&document_xml, DOCUMENT_PART, limits)?;
    if !body_refs.ole_ids.is_empty() {
        return Ok((package_bytes, true));
    }
    drop(archive);
    if !package_has_non_body_mathtype_or_embeddings(&package_bytes, limits)? {
        return Ok((package_bytes, false));
    }
    let (replacements, removals) =
        sanitize_mathtype_package_parts(&package_bytes, &body_refs, limits)?;
    let exported = raw_copy_with_replacements_and_removals(
        Cursor::new(&package_bytes),
        Cursor::new(Vec::new()),
        &replacements,
        &removals,
        limits,
    )?;
    let clean_bytes = exported.output.into_inner();
    let strict_limits = DocxLimits {
        allow_mathtype_ole: false,
        ..limits.clone()
    };
    inspect_docx(Cursor::new(&clean_bytes), &strict_limits)?.ensure_acceptable()?;
    Ok((clean_bytes, false))
}

pub(super) fn package_has_non_body_mathtype_or_embeddings(
    package_bytes: &[u8],
    limits: &DocxLimits,
) -> DocxResult<bool> {
    let mut archive = open_zip_archive_known_zero(Cursor::new(package_bytes))?;
    let mut xml_parts = Vec::new();
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name();
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("word/embeddings/") {
            return Ok(true);
        }
        if let Some(stem) = name.strip_prefix("word/")
            && !stem.contains('/')
            && stem.to_ascii_lowercase().ends_with(".xml")
            && !stem.eq_ignore_ascii_case("document.xml")
        {
            xml_parts.push(name.to_owned());
        }
    }
    for part_name in xml_parts {
        let xml = read_part_limited(&mut archive, &part_name, limits.max_xml_part_bytes)?;
        let refs = collect_mathtype_object_relationships_in_part(&xml, &part_name, limits)?;
        if !refs.ole_ids.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

const VML_NS: &[u8] = b"urn:schemas-microsoft-com:vml";

fn ole_container_kind(namespace: NamespaceKind, local_name: &[u8]) -> Option<OleContainerKind> {
    if namespace != NamespaceKind::Word {
        return None;
    }
    match local_name {
        b"object" => Some(OleContainerKind::Object),
        b"pict" => Some(OleContainerKind::Pict),
        _ => None,
    }
}

fn mark_pict_non_mathtype_content(
    frame: &mut ContainerRelationshipFrame,
    raw_namespace: &quick_xml::name::ResolveResult<'_>,
    namespace: NamespaceKind,
    local_name: &[u8],
) {
    if frame.kind != OleContainerKind::Pict {
        return;
    }
    if namespace == NamespaceKind::Word
        && matches!(
            local_name,
            b"txbxContent" | b"p" | b"t" | b"drawing" | b"tbl"
        )
    {
        frame.has_non_mathtype_content = true;
    }
    if namespace_matches(raw_namespace, VML_NS)
        && matches!(
            local_name,
            b"shape"
                | b"rect"
                | b"oval"
                | b"roundrect"
                | b"line"
                | b"polyline"
                | b"group"
                | b"arc"
                | b"curve"
                | b"image"
        )
    {
        frame.vml_shape_count = frame.vml_shape_count.saturating_add(1);
        if frame.vml_shape_count > 1 {
            frame.has_non_mathtype_content = true;
        }
    }
}

fn collect_relationship_attrs(
    reader: &NsReader<&[u8]>,
    start: &BytesStart<'_>,
    part_name: &str,
    target: &mut BTreeSet<String>,
) -> DocxResult<()> {
    for attr_name in [b"id".as_slice(), b"embed".as_slice(), b"link".as_slice()] {
        if let Some(rid) = attribute_value(
            reader,
            start,
            attr_name,
            Some(NamespaceKind::OfficeRelationships),
            part_name,
        )? {
            target.insert(rid);
        }
    }
    Ok(())
}

pub(super) fn collect_all_relationship_ids_in_part(
    xml: &[u8],
    part_name: &str,
    limits: &DocxLimits,
) -> DocxResult<BTreeSet<String>> {
    if xml.len() as u64 > limits.max_xml_part_bytes {
        return Err(DocxError::LimitExceeded {
            resource: part_name.to_owned(),
            limit: limits.max_xml_part_bytes,
            actual: xml.len() as u64,
        });
    }
    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut ids = BTreeSet::new();
    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                collect_relationship_attrs(&reader, start, part_name, &mut ids)?;
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Ok(ids)
}

pub(super) fn collect_mathtype_object_relationships_in_part(
    xml: &[u8],
    part_name: &str,
    limits: &DocxLimits,
) -> DocxResult<MathTypeObjectRelationships> {
    if xml.len() as u64 > limits.max_xml_part_bytes {
        return Err(DocxError::LimitExceeded {
            resource: part_name.to_owned(),
            limit: limits.max_xml_part_bytes,
            actual: xml.len() as u64,
        });
    }
    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut stack: Vec<ContainerRelationshipFrame> = Vec::new();
    let mut standalone_ole_depth = 0usize;
    let mut result = MathTypeObjectRelationships::default();

    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) => {
                if standalone_ole_depth > 0 {
                    collect_relationship_attrs(
                        &reader,
                        start,
                        part_name,
                        &mut result.resource_ids,
                    )?;
                    standalone_ole_depth = standalone_ole_depth.saturating_add(1);
                    buffer.clear();
                    continue;
                }
                let (raw_ns, _) = reader.resolver().resolve_element(start.name());
                let namespace = classify_namespace(raw_ns.clone());
                let local = start.local_name();
                if let Some(kind) = ole_container_kind(namespace, local.as_ref()) {
                    let mut frame = ContainerRelationshipFrame::new(kind, Arc::from([]));
                    collect_frame_relationship(
                        &reader,
                        start,
                        namespace,
                        local.as_ref(),
                        part_name,
                        &mut frame,
                    )?;
                    stack.push(frame);
                } else if let Some(frame) = stack.last_mut() {
                    frame.depth = frame.depth.saturating_add(1);
                    mark_pict_non_mathtype_content(frame, &raw_ns, namespace, local.as_ref());
                    collect_frame_relationship(
                        &reader,
                        start,
                        namespace,
                        local.as_ref(),
                        part_name,
                        frame,
                    )?;
                } else if namespace == NamespaceKind::Office && local.as_ref() == b"OLEObject" {
                    collect_relationship_attrs(
                        &reader,
                        start,
                        part_name,
                        &mut result.resource_ids,
                    )?;
                    if let Some(relationship_id) = attribute_value(
                        &reader,
                        start,
                        b"id",
                        Some(NamespaceKind::OfficeRelationships),
                        part_name,
                    )? {
                        result.ole_ids.insert(relationship_id);
                    }
                    standalone_ole_depth = 1;
                }
            }
            Event::Empty(ref start) => {
                if standalone_ole_depth > 0 {
                    collect_relationship_attrs(
                        &reader,
                        start,
                        part_name,
                        &mut result.resource_ids,
                    )?;
                    buffer.clear();
                    continue;
                }
                let (raw_ns, _) = reader.resolver().resolve_element(start.name());
                let namespace = classify_namespace(raw_ns.clone());
                let local = start.local_name();
                if let Some(frame) = stack.last_mut() {
                    mark_pict_non_mathtype_content(frame, &raw_ns, namespace, local.as_ref());
                    collect_frame_relationship(
                        &reader,
                        start,
                        namespace,
                        local.as_ref(),
                        part_name,
                        frame,
                    )?;
                } else if namespace == NamespaceKind::Office && local.as_ref() == b"OLEObject" {
                    collect_relationship_attrs(
                        &reader,
                        start,
                        part_name,
                        &mut result.resource_ids,
                    )?;
                    if let Some(relationship_id) = attribute_value(
                        &reader,
                        start,
                        b"id",
                        Some(NamespaceKind::OfficeRelationships),
                        part_name,
                    )? {
                        result.ole_ids.insert(relationship_id);
                    }
                }
            }
            Event::End(_) => {
                if standalone_ole_depth > 0 {
                    standalone_ole_depth = standalone_ole_depth.saturating_sub(1);
                } else if let Some(frame) = stack.last_mut() {
                    frame.depth = frame.depth.saturating_sub(1);
                    if frame.depth == 0 {
                        let completed = stack.pop().expect("container frame exists");
                        if !completed.direct_ole_ids.is_empty() {
                            result
                                .ole_ids
                                .extend(completed.direct_ole_ids.iter().cloned());
                            if completed.kind == OleContainerKind::Object
                                || !completed.has_non_mathtype_content
                            {
                                result.resource_ids.extend(completed.direct_resource_ids);
                            } else {
                                result.resource_ids.extend(completed.direct_ole_ids);
                            }
                        } else if let Some(parent) = stack.last_mut() {
                            parent
                                .direct_resource_ids
                                .extend(completed.direct_retained_ids.iter().cloned());
                            parent
                                .direct_retained_ids
                                .extend(completed.direct_retained_ids);
                            parent.has_non_mathtype_content = true;
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Ok(result)
}

fn collect_frame_relationship(
    reader: &NsReader<&[u8]>,
    start: &BytesStart<'_>,
    namespace: NamespaceKind,
    local_name: &[u8],
    part_name: &str,
    frame: &mut ContainerRelationshipFrame,
) -> DocxResult<()> {
    let mut attrs = BTreeSet::new();
    collect_relationship_attrs(reader, start, part_name, &mut attrs)?;
    frame.direct_retained_ids.extend(attrs.iter().cloned());
    frame.direct_resource_ids.extend(attrs);
    if namespace == NamespaceKind::Office
        && local_name == b"OLEObject"
        && let Some(relationship_id) = attribute_value(
            reader,
            start,
            b"id",
            Some(NamespaceKind::OfficeRelationships),
            part_name,
        )?
    {
        frame.direct_ole_ids.insert(relationship_id);
    }
    Ok(())
}

fn append_xmlns_binding(wrapped: &mut Vec<u8>, prefix: Option<&[u8]>, uri: &[u8]) {
    if let Some(prefix) = prefix {
        if prefix.is_empty()
            || prefix.iter().any(|b| {
                b.is_ascii_whitespace() || matches!(b, b'=' | b'"' | b'\'' | b'<' | b'>' | b'/')
            })
        {
            return;
        }
        wrapped.extend_from_slice(b" xmlns:");
        wrapped.extend_from_slice(prefix);
    } else {
        wrapped.extend_from_slice(b" xmlns");
    }
    wrapped.extend_from_slice(b"=\"");
    for &byte in uri {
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

/// 混合 `<w:pict>` 同时包含非 MathType 内容（如文本框 `<w:txbxContent>` 或多个 VML 图形）和直接 `<o:OLEObject>` 时，
/// 仅精确剥离 `<o:OLEObject>` 子树，完整保留外层 `<w:pict>` 与非 MathType 内容。
fn strip_direct_ole_events_from_mixed_pict(
    events: &[Event<'static>],
    inherited_xmlns: &[NamespaceBinding],
    part_name: &str,
) -> DocxResult<(Vec<Event<'static>>, BTreeSet<String>, BTreeSet<String>)> {
    let mut serializer = Writer::new(Vec::new());
    for event in events {
        serializer.write_event(event.borrow())?;
    }
    let fragment = serializer.into_inner();
    let mut wrapped = Vec::with_capacity(fragment.len() + 256);
    wrapped.extend_from_slice(b"<_tk_pict_ctx");
    let mut seen_prefixes: BTreeSet<Option<Vec<u8>>> = BTreeSet::new();
    for binding in inherited_xmlns {
        if seen_prefixes.insert(binding.prefix.clone()) {
            append_xmlns_binding(&mut wrapped, binding.prefix.as_deref(), &binding.uri);
        }
    }
    for (prefix, uri) in [
        (b"w".as_slice(), WML_TRANSITIONAL),
        (b"o".as_slice(), crate::docx::xml::OFFICE_VML_NS),
        (
            b"r".as_slice(),
            crate::docx::xml::OFFICE_RELATIONSHIPS_TRANSITIONAL,
        ),
        (b"v".as_slice(), VML_NS),
    ] {
        if seen_prefixes.insert(Some(prefix.to_vec())) {
            append_xmlns_binding(&mut wrapped, Some(prefix), uri);
        }
    }
    wrapped.push(b'>');
    wrapped.extend_from_slice(&fragment);
    wrapped.extend_from_slice(b"</_tk_pict_ctx>");

    let mut reader = NsReader::from_reader(wrapped.as_slice());
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut skipped_ole_depth = 0usize;
    let mut kept_events = Vec::with_capacity(events.len());
    let mut removed_ids = BTreeSet::new();
    let mut retained_ids = BTreeSet::new();

    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) => {
                depth += 1;
                if depth == 1 {
                    buffer.clear();
                    continue;
                }
                if skipped_ole_depth > 0 {
                    collect_relationship_attrs(&reader, start, part_name, &mut removed_ids)?;
                    skipped_ole_depth += 1;
                    buffer.clear();
                    continue;
                }
                let namespace = {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    classify_namespace(namespace)
                };
                if namespace == NamespaceKind::Office && start.local_name().as_ref() == b"OLEObject"
                {
                    collect_relationship_attrs(&reader, start, part_name, &mut removed_ids)?;
                    skipped_ole_depth = 1;
                } else {
                    collect_relationship_attrs(&reader, start, part_name, &mut retained_ids)?;
                    kept_events.push(event.into_owned());
                }
            }
            Event::Empty(ref start) => {
                if skipped_ole_depth > 0 {
                    collect_relationship_attrs(&reader, start, part_name, &mut removed_ids)?;
                    buffer.clear();
                    continue;
                }
                let namespace = {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    classify_namespace(namespace)
                };
                if namespace == NamespaceKind::Office && start.local_name().as_ref() == b"OLEObject"
                {
                    collect_relationship_attrs(&reader, start, part_name, &mut removed_ids)?;
                } else {
                    collect_relationship_attrs(&reader, start, part_name, &mut retained_ids)?;
                    kept_events.push(event.into_owned());
                }
            }
            Event::End(_) => {
                let current_depth = depth;
                depth = depth.saturating_sub(1);
                if current_depth == 1 {
                    buffer.clear();
                    continue;
                }
                if skipped_ole_depth > 0 {
                    skipped_ole_depth = skipped_ole_depth.saturating_sub(1);
                } else {
                    kept_events.push(event.into_owned());
                }
            }
            Event::Eof => break,
            other => {
                if depth > 1 && skipped_ole_depth == 0 {
                    kept_events.push(other.into_owned());
                }
            }
        }
        buffer.clear();
    }
    Ok((kept_events, removed_ids, retained_ids))
}

pub(super) fn strip_mathtype_objects_from_xml(
    xml: &[u8],
    part_name: &str,
    limits: &DocxLimits,
) -> DocxResult<(Vec<u8>, BTreeSet<String>)> {
    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(false);
    let mut writer = Writer::new(Vec::with_capacity(xml.len()));
    let mut buffer = Vec::new();
    let mut xml_depth = 0usize;
    let mut ns_stack = NamespaceScopeStack::default();
    let mut stack: Vec<ContainerRelationshipFrame> = Vec::new();
    let mut skipped_standalone_ole_depth = 0usize;
    let mut removed_resource_ids = BTreeSet::new();
    let mut retained_relationship_ids = BTreeSet::new();

    loop {
        let event_start = reader.buffer_position();
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) => {
                xml_depth = xml_depth.saturating_add(1);
                ns_stack.push_from_start(xml_depth, start, part_name, event_start)?;
                if skipped_standalone_ole_depth > 0 {
                    collect_relationship_attrs(
                        &reader,
                        start,
                        part_name,
                        &mut removed_resource_ids,
                    )?;
                    skipped_standalone_ole_depth = skipped_standalone_ole_depth.saturating_add(1);
                    buffer.clear();
                    continue;
                }
                let (raw_ns, _) = reader.resolver().resolve_element(start.name());
                let namespace = classify_namespace(raw_ns.clone());
                let local = start.local_name();
                if let Some(kind) = ole_container_kind(namespace, local.as_ref()) {
                    let mut frame = ContainerRelationshipFrame::new(
                        kind,
                        ns_stack.active_bindings_before_depth(xml_depth),
                    );
                    collect_frame_relationship(
                        &reader,
                        start,
                        namespace,
                        local.as_ref(),
                        part_name,
                        &mut frame,
                    )?;
                    frame.events.push(event.into_owned());
                    stack.push(frame);
                } else if let Some(frame) = stack.last_mut() {
                    frame.depth = frame.depth.saturating_add(1);
                    mark_pict_non_mathtype_content(frame, &raw_ns, namespace, local.as_ref());
                    collect_frame_relationship(
                        &reader,
                        start,
                        namespace,
                        local.as_ref(),
                        part_name,
                        frame,
                    )?;
                    frame.events.push(event.into_owned());
                } else if namespace == NamespaceKind::Office && local.as_ref() == b"OLEObject" {
                    collect_relationship_attrs(
                        &reader,
                        start,
                        part_name,
                        &mut removed_resource_ids,
                    )?;
                    skipped_standalone_ole_depth = 1;
                } else {
                    collect_relationship_attrs(
                        &reader,
                        start,
                        part_name,
                        &mut retained_relationship_ids,
                    )?;
                    writer.write_event(event.into_owned())?;
                }
            }
            Event::Empty(ref start) => {
                if skipped_standalone_ole_depth > 0 {
                    collect_relationship_attrs(
                        &reader,
                        start,
                        part_name,
                        &mut removed_resource_ids,
                    )?;
                    buffer.clear();
                    continue;
                }
                let (raw_ns, _) = reader.resolver().resolve_element(start.name());
                let namespace = classify_namespace(raw_ns.clone());
                let local = start.local_name();
                if let Some(frame) = stack.last_mut() {
                    mark_pict_non_mathtype_content(frame, &raw_ns, namespace, local.as_ref());
                    collect_frame_relationship(
                        &reader,
                        start,
                        namespace,
                        local.as_ref(),
                        part_name,
                        frame,
                    )?;
                    frame.events.push(event.into_owned());
                } else if namespace == NamespaceKind::Office && local.as_ref() == b"OLEObject" {
                    collect_relationship_attrs(
                        &reader,
                        start,
                        part_name,
                        &mut removed_resource_ids,
                    )?;
                } else {
                    collect_relationship_attrs(
                        &reader,
                        start,
                        part_name,
                        &mut retained_relationship_ids,
                    )?;
                    writer.write_event(event.into_owned())?;
                }
            }
            Event::End(_) => {
                if skipped_standalone_ole_depth > 0 {
                    skipped_standalone_ole_depth = skipped_standalone_ole_depth.saturating_sub(1);
                } else if let Some(frame) = stack.last_mut() {
                    frame.depth = frame.depth.saturating_sub(1);
                    frame.events.push(event.into_owned());
                    if frame.depth == 0 {
                        let completed = stack.pop().expect("container frame exists");
                        if completed.direct_ole_ids.is_empty() {
                            // 非 MathType 容器完整保留；若存在父容器则并入父容器并标记其含非 MathType 内容，
                            // 同时将其资源关系并入 parent.direct_resource_ids，确保外层 <w:object> 整块剥离时不残留悬挂关系。
                            if let Some(parent) = stack.last_mut() {
                                parent.events.extend(completed.events);
                                parent
                                    .direct_resource_ids
                                    .extend(completed.direct_retained_ids.iter().cloned());
                                parent
                                    .direct_retained_ids
                                    .extend(completed.direct_retained_ids);
                                parent.has_non_mathtype_content = true;
                            } else {
                                retained_relationship_ids.extend(completed.direct_retained_ids);
                                for item in completed.events {
                                    writer.write_event(item)?;
                                }
                            }
                        } else if completed.kind == OleContainerKind::Object
                            || !completed.has_non_mathtype_content
                        {
                            // 仅剥离直接包裹 MathType 的最内层 <w:object> 或纯 MathType 包装的 <w:pict>。
                            removed_resource_ids.extend(completed.direct_resource_ids);
                        } else {
                            // 混合 <w:pict> 同时含非 MathType 内容与直接 <o:OLEObject>：仅移除 <o:OLEObject>，保留外层内容。
                            let (kept_events, removed_ids, retained_ids) =
                                strip_direct_ole_events_from_mixed_pict(
                                    &completed.events,
                                    &completed.inherited_xmlns,
                                    part_name,
                                )?;
                            removed_resource_ids.extend(removed_ids);
                            if let Some(parent) = stack.last_mut() {
                                parent.events.extend(kept_events);
                                parent
                                    .direct_resource_ids
                                    .extend(retained_ids.iter().cloned());
                                parent.direct_retained_ids.extend(retained_ids);
                                parent.has_non_mathtype_content = true;
                            } else {
                                retained_relationship_ids.extend(retained_ids);
                                for item in kept_events {
                                    writer.write_event(item)?;
                                }
                            }
                        }
                    }
                } else {
                    writer.write_event(event.into_owned())?;
                }
                ns_stack.pop_depth(xml_depth);
                xml_depth = xml_depth.saturating_sub(1);
            }
            Event::Eof => break,
            other => {
                if skipped_standalone_ole_depth > 0 {
                    // 跳过独立 OLEObject 子树内非元素事件
                } else if let Some(frame) = stack.last_mut() {
                    frame.events.push(other.into_owned());
                } else {
                    writer.write_event(other.into_owned())?;
                }
            }
        }
        buffer.clear();
    }

    for retained in retained_relationship_ids {
        removed_resource_ids.remove(&retained);
    }
    let output = writer.into_inner();
    crate::docx::xml::validate_safe_xml(&output, part_name, limits)?;
    Ok((output, removed_resource_ids))
}

pub(super) type SanitizedPackageParts = (BTreeMap<String, Vec<u8>>, BTreeSet<String>);

pub(super) fn sanitize_mathtype_package_parts(
    package_bytes: &[u8],
    references: &MathTypeObjectRelationships,
    limits: &DocxLimits,
) -> DocxResult<SanitizedPackageParts> {
    let mut archive = open_zip_archive_known_zero(Cursor::new(package_bytes))?;
    let mut replacements = BTreeMap::new();

    if !references.resource_ids.is_empty() {
        let relationships_xml =
            read_part_limited(&mut archive, DOCUMENT_RELS_PART, limits.max_xml_part_bytes)?;
        let sanitized_relationships = remove_relationships_in_part(
            &relationships_xml,
            DOCUMENT_RELS_PART,
            &references.resource_ids,
            limits,
        )?;
        replacements.insert(DOCUMENT_RELS_PART.to_owned(), sanitized_relationships);
    }

    let mut non_body_xml_parts = Vec::new();
    let mut removals = BTreeSet::new();
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_owned();
        if name.to_ascii_lowercase().starts_with("word/embeddings/") {
            removals.insert(name);
            continue;
        }
        if let Some(stem) = name.strip_prefix("word/")
            && !stem.contains('/')
            && stem.to_ascii_lowercase().ends_with(".xml")
            && !stem.eq_ignore_ascii_case("document.xml")
        {
            non_body_xml_parts.push((name.clone(), format!("word/_rels/{stem}.rels")));
        }
    }

    for (xml_part, rels_part) in non_body_xml_parts {
        let xml = read_part_limited(&mut archive, &xml_part, limits.max_xml_part_bytes)?;
        let part_refs = collect_mathtype_object_relationships_in_part(&xml, &xml_part, limits)?;
        if part_refs.ole_ids.is_empty() {
            continue;
        }
        let (clean_xml, drop_rids) = strip_mathtype_objects_from_xml(&xml, &xml_part, limits)?;
        let rels_xml = read_part_limited(&mut archive, &rels_part, limits.max_xml_part_bytes)?;
        let clean_rels = remove_relationships_in_part(&rels_xml, &rels_part, &drop_rids, limits)?;
        replacements.insert(xml_part, clean_xml);
        replacements.insert(rels_part, clean_rels);
    }

    let content_types_xml =
        read_part_limited(&mut archive, CONTENT_TYPES_PART, limits.max_xml_part_bytes)?;
    let sanitized_content_types = remove_ole_content_types(&content_types_xml, limits)?;
    replacements.insert(CONTENT_TYPES_PART.to_owned(), sanitized_content_types);

    if removals.is_empty() {
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "TEMPLATE_MATHTYPE_PARTS_MISSING",
            Some("word/embeddings"),
            "MathType 公式关系存在，但没有找到对应的嵌入对象部件。",
        )]));
    }

    Ok((replacements, removals))
}

fn remove_relationships_in_part(
    relationships_xml: &[u8],
    rels_part_name: &str,
    relationship_ids: &BTreeSet<String>,
    limits: &DocxLimits,
) -> DocxResult<Vec<u8>> {
    let mut reader = NsReader::from_reader(relationships_xml);
    reader.config_mut().trim_text(false);
    let mut writer = Writer::new(Vec::with_capacity(relationships_xml.len()));
    let mut buffer = Vec::new();
    let mut removed_ids = BTreeSet::new();
    let mut skipped_depth = 0usize;

    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(rels_part_name, reader.error_position(), error))?;
        if skipped_depth > 0 {
            match event {
                Event::Start(_) => skipped_depth = skipped_depth.saturating_add(1),
                Event::End(_) => skipped_depth = skipped_depth.saturating_sub(1),
                Event::Eof => break,
                _ => {}
            }
            buffer.clear();
            continue;
        }

        let remove = match &event {
            Event::Start(start) | Event::Empty(start) => {
                let namespace = {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    classify_namespace(namespace)
                };
                if namespace == NamespaceKind::Relationships
                    && start.local_name().as_ref() == b"Relationship"
                {
                    let id = attribute_value(
                        &reader,
                        start,
                        b"Id",
                        Some(NamespaceKind::Unbound),
                        rels_part_name,
                    )?
                    .unwrap_or_default();
                    if relationship_ids.contains(&id) {
                        removed_ids.insert(id);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            _ => false,
        };
        let is_eof = matches!(&event, Event::Eof);
        if remove {
            if matches!(&event, Event::Start(_)) {
                skipped_depth = 1;
            }
        } else {
            writer.write_event(event.into_owned())?;
        }
        if is_eof {
            break;
        }
        buffer.clear();
    }

    if removed_ids != *relationship_ids {
        let missing = relationship_ids
            .difference(&removed_ids)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "TEMPLATE_MATHTYPE_RELATIONSHIP_MISSING",
            Some(rels_part_name),
            format!("无法找到需要清理的公式关系：{missing}"),
        )]));
    }
    let output = writer.into_inner();
    let mut strict_limits = limits.clone();
    strict_limits.allow_mathtype_ole = false;
    let mut diagnostics = Vec::new();
    scan_relationships(&output, rels_part_name, &strict_limits, &mut diagnostics)?;
    if diagnostics
        .iter()
        .any(|item| item.severity == DiagnosticSeverity::Error)
    {
        return Err(DocxError::rejected(diagnostics));
    }
    Ok(output)
}

fn remove_ole_content_types(content_types_xml: &[u8], limits: &DocxLimits) -> DocxResult<Vec<u8>> {
    let mut reader = NsReader::from_reader(content_types_xml);
    reader.config_mut().trim_text(false);
    let mut writer = Writer::new(Vec::with_capacity(content_types_xml.len()));
    let mut buffer = Vec::new();
    let mut skipped_depth = 0usize;

    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(CONTENT_TYPES_PART, reader.error_position(), error))?;
        if skipped_depth > 0 {
            match event {
                Event::Start(_) => skipped_depth = skipped_depth.saturating_add(1),
                Event::End(_) => skipped_depth = skipped_depth.saturating_sub(1),
                Event::Eof => break,
                _ => {}
            }
            buffer.clear();
            continue;
        }

        let remove = match &event {
            Event::Start(start) | Event::Empty(start) => {
                let namespace = {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    classify_namespace(namespace)
                };
                if namespace == NamespaceKind::ContentTypes
                    && (start.local_name().as_ref() == b"Default"
                        || start.local_name().as_ref() == b"Override")
                {
                    let content_type = attribute_value(
                        &reader,
                        start,
                        b"ContentType",
                        Some(NamespaceKind::Unbound),
                        CONTENT_TYPES_PART,
                    )?
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                    let part_name = attribute_value(
                        &reader,
                        start,
                        b"PartName",
                        Some(NamespaceKind::Unbound),
                        CONTENT_TYPES_PART,
                    )?
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                    content_type.contains("oleobject") || part_name.starts_with("/word/embeddings/")
                } else {
                    false
                }
            }
            _ => false,
        };
        let is_eof = matches!(&event, Event::Eof);
        if remove {
            if matches!(&event, Event::Start(_)) {
                skipped_depth = 1;
            }
        } else {
            writer.write_event(event.into_owned())?;
        }
        if is_eof {
            break;
        }
        buffer.clear();
    }

    let output = writer.into_inner();
    let mut strict_limits = limits.clone();
    strict_limits.allow_mathtype_ole = false;
    parse_content_types(&output, &strict_limits)?;
    Ok(output)
}
