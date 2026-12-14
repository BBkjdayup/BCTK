use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

use quick_xml::{
    events::{BytesRef, BytesStart, Event},
    name::{Namespace, ResolveResult},
    reader::NsReader,
};

use super::{DocxError, DocxLimits, DocxResult, ValidatedPackage};

pub(crate) const WML_TRANSITIONAL: &[u8] =
    b"http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub(crate) const WML_STRICT: &[u8] = b"http://purl.oclc.org/ooxml/wordprocessingml/main";
pub(crate) const OMML_TRANSITIONAL: &[u8] =
    b"http://schemas.openxmlformats.org/officeDocument/2006/math";
pub(crate) const OMML_STRICT: &[u8] = b"http://purl.oclc.org/ooxml/officeDocument/math";
pub(crate) const DRAWINGML_TRANSITIONAL: &[u8] =
    b"http://schemas.openxmlformats.org/drawingml/2006/main";
pub(crate) const DRAWINGML_STRICT: &[u8] = b"http://purl.oclc.org/ooxml/drawingml/main";
pub(crate) const OFFICE_RELATIONSHIPS_TRANSITIONAL: &[u8] =
    b"http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub(crate) const OFFICE_RELATIONSHIPS_STRICT: &[u8] =
    b"http://purl.oclc.org/ooxml/officeDocument/relationships";
pub(crate) const OFFICE_VML_NS: &[u8] = b"urn:schemas-microsoft-com:office:office";
pub(crate) const VML_NS: &[u8] = b"urn:schemas-microsoft-com:vml";
pub(crate) const CONTENT_TYPES_NS: &[u8] =
    b"http://schemas.openxmlformats.org/package/2006/content-types";
pub(crate) const RELATIONSHIPS_NS: &[u8] =
    b"http://schemas.openxmlformats.org/package/2006/relationships";
pub(crate) const MARKUP_COMPATIBILITY_NS: &[u8] =
    b"http://schemas.openxmlformats.org/markup-compatibility/2006";

/// 当外层已知 OOXML 前缀在内层被重绑定到未知 URI 时使用的轻量占位 URI，
/// 用于准确保留遮蔽语义同时避免存储恶意巨型自定义 URI。
const SHADOWED_NAMESPACE_URI: &[u8] = b"urn:tkup:shadowed";
const MAX_XMLNS_PREFIX_BYTES: usize = 512;
const MAX_XMLNS_URI_BYTES: usize = 512;
const MAX_XMLNS_RAW_ATTR_BYTES: usize = 8 * 1024;
const MAX_ACTIVE_XMLNS_ENTRIES: usize = 128;

/// 判断给定 URI 是否属于业务或标准 OOXML / Word / Math / Drawing / VML 命名空间集合。
fn is_tracked_namespace_uri(uri: &[u8]) -> bool {
    matches!(
        uri,
        WML_TRANSITIONAL
            | WML_STRICT
            | OMML_TRANSITIONAL
            | OMML_STRICT
            | DRAWINGML_TRANSITIONAL
            | DRAWINGML_STRICT
            | OFFICE_VML_NS
            | VML_NS
            | OFFICE_RELATIONSHIPS_TRANSITIONAL
            | OFFICE_RELATIONSHIPS_STRICT
            | CONTENT_TYPES_NS
            | RELATIONSHIPS_NS
            | MARKUP_COMPATIBILITY_NS
            | b"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            | b"http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing"
            | b"http://schemas.openxmlformats.org/drawingml/2006/picture"
            | b"http://purl.oclc.org/ooxml/drawingml/picture"
            | b"http://schemas.openxmlformats.org/drawingml/2006/chart"
            | b"http://purl.oclc.org/ooxml/drawingml/chart"
            | b"http://schemas.openxmlformats.org/drawingml/2006/diagram"
            | b"http://purl.oclc.org/ooxml/drawingml/diagram"
            | b"http://schemas.openxmlformats.org/drawingml/2006/lockedCanvas"
            | b"http://purl.oclc.org/ooxml/drawingml/lockedCanvas"
            | b"http://schemas.microsoft.com/office/word/2010/wordml"
            | b"http://schemas.microsoft.com/office/word/2012/wordml"
            | b"http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing"
            | b"http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas"
            | b"http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
            | b"http://schemas.microsoft.com/office/word/2010/wordprocessingGroup"
            | b"http://www.w3.org/XML/1998/namespace"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NamespaceKind {
    Word,
    Math,
    Drawing,
    Office,
    OfficeRelationships,
    ContentTypes,
    Relationships,
    MarkupCompatibility,
    Other,
    Unbound,
}

pub(crate) fn classify_namespace(namespace: ResolveResult<'_>) -> NamespaceKind {
    match namespace {
        ResolveResult::Bound(Namespace(uri)) if uri == WML_TRANSITIONAL || uri == WML_STRICT => {
            NamespaceKind::Word
        }
        ResolveResult::Bound(Namespace(uri)) if uri == OMML_TRANSITIONAL || uri == OMML_STRICT => {
            NamespaceKind::Math
        }
        ResolveResult::Bound(Namespace(uri))
            if uri == DRAWINGML_TRANSITIONAL || uri == DRAWINGML_STRICT =>
        {
            NamespaceKind::Drawing
        }
        ResolveResult::Bound(Namespace(uri)) if uri == OFFICE_VML_NS => NamespaceKind::Office,
        ResolveResult::Bound(Namespace(uri))
            if uri == OFFICE_RELATIONSHIPS_TRANSITIONAL || uri == OFFICE_RELATIONSHIPS_STRICT =>
        {
            NamespaceKind::OfficeRelationships
        }
        ResolveResult::Bound(Namespace(uri)) if uri == CONTENT_TYPES_NS => {
            NamespaceKind::ContentTypes
        }
        ResolveResult::Bound(Namespace(uri)) if uri == RELATIONSHIPS_NS => {
            NamespaceKind::Relationships
        }
        ResolveResult::Bound(Namespace(uri)) if uri == MARKUP_COMPATIBILITY_NS => {
            NamespaceKind::MarkupCompatibility
        }
        ResolveResult::Bound(_) | ResolveResult::Unknown(_) => NamespaceKind::Other,
        ResolveResult::Unbound => NamespaceKind::Unbound,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct NamespaceBinding {
    pub prefix: Option<Vec<u8>>,
    pub uri: Vec<u8>,
}

/// 跟踪文档解析期间当前活跃的已知 OOXML XML 命名空间声明，并以共享不可变 `Arc` 零拷贝透传给局部子树解析器。
///
/// 防御约束：
/// - 仅记录已知 OOXML 命名空间 URI（任意前缀名），无关自定义 URI 仅在遮蔽已跟踪前缀时压入轻量占位覆盖；
/// - 限制活跃命名空间栈总条目数（<= 128）及单前缀/URI 长度（<= 512B），防止巨型 `xmlns` 声明引发 OOM；
/// - 基于栈变更版本号懒重建 `Arc<[NamespaceBinding]>` 并以 `HashMap` `O(K)` 去重，杜绝按公式深拷贝与 `O(M × K²)` 卡死。
#[derive(Clone, Debug, Default)]
pub(crate) struct NamespaceScopeStack {
    entries: Vec<(usize, NamespaceBinding)>,
    cached_snapshot: Option<(u64, usize, Arc<[NamespaceBinding]>)>,
    generation: u64,
}

impl NamespaceScopeStack {
    fn current_binding(&self, prefix: Option<&[u8]>) -> Option<&[u8]> {
        self.entries
            .iter()
            .rev()
            .find(|(_, item)| item.prefix.as_deref() == prefix)
            .map(|(_, item)| item.uri.as_slice())
    }

    pub(crate) fn push_from_start(
        &mut self,
        depth: usize,
        start: &BytesStart<'_>,
        part_name: &str,
        position: u64,
    ) -> DocxResult<()> {
        let decoder = start.decoder();
        for attribute in start.attributes() {
            let attribute =
                attribute.map_err(|error| DocxError::xml(part_name, position, error))?;
            let key = attribute.key.as_ref();
            let prefix_slice = if key == b"xmlns" {
                None
            } else if let Some(rest) = key.strip_prefix(b"xmlns:") {
                Some(rest)
            } else {
                continue;
            };

            let raw_val = attribute.value.as_ref();
            let current_uri = self.current_binding(prefix_slice);

            // 优先在无实体转义时零分配判定是否命中已知 OOXML URI；
            // 对含实体转义且在安全扫描窗内的属性值反转义后判定，超长无关 URI 绝不分配内存。
            let tracked_uri: Option<Vec<u8>> = if !raw_val.contains(&b'&') {
                if raw_val.len() <= MAX_XMLNS_URI_BYTES && is_tracked_namespace_uri(raw_val) {
                    Some(raw_val.to_vec())
                } else {
                    None
                }
            } else if raw_val.len() <= MAX_XMLNS_RAW_ATTR_BYTES {
                #[allow(deprecated)]
                let unescaped = attribute
                    .decode_and_unescape_value(decoder)
                    .map_err(|error| DocxError::xml(part_name, position, error))?;
                let bytes = unescaped.as_bytes();
                if bytes.len() <= MAX_XMLNS_URI_BYTES && is_tracked_namespace_uri(bytes) {
                    Some(bytes.to_vec())
                } else {
                    None
                }
            } else {
                None
            };

            let next_uri = if let Some(uri) = tracked_uri {
                if let Some(prefix) = prefix_slice
                    && prefix.len() > MAX_XMLNS_PREFIX_BYTES
                {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML namespace prefix in {part_name}"),
                        limit: MAX_XMLNS_PREFIX_BYTES as u64,
                        actual: prefix.len() as u64,
                    });
                }
                if current_uri == Some(uri.as_slice()) {
                    continue;
                }
                uri
            } else if let Some(existing_uri) = current_uri {
                // 外层已跟踪的前缀被重绑定到无关 URI：以轻量短占位覆盖以保留遮蔽语义。
                let shadow_uri = if prefix_slice.is_none() {
                    b"".as_slice()
                } else {
                    SHADOWED_NAMESPACE_URI
                };
                if existing_uri == shadow_uri {
                    continue;
                }
                shadow_uri.to_vec()
            } else {
                // 既不是已知 OOXML 命名空间，也未遮蔽任何已跟踪前缀：直接跳过，避免无界堆积。
                continue;
            };

            if self.entries.len() >= MAX_ACTIVE_XMLNS_ENTRIES {
                return Err(DocxError::LimitExceeded {
                    resource: format!("active XML namespace bindings in {part_name}"),
                    limit: MAX_ACTIVE_XMLNS_ENTRIES as u64,
                    actual: (self.entries.len() + 1) as u64,
                });
            }

            self.entries.push((
                depth,
                NamespaceBinding {
                    prefix: prefix_slice.map(<[u8]>::to_vec),
                    uri: next_uri,
                },
            ));
            self.generation = self.generation.wrapping_add(1);
        }
        Ok(())
    }

    pub(crate) fn pop_depth(&mut self, depth: usize) {
        let original_len = self.entries.len();
        while self.entries.last().is_some_and(|(d, _)| *d >= depth) {
            self.entries.pop();
        }
        if self.entries.len() != original_len {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub(crate) fn active_bindings_before_depth(&mut self, depth: usize) -> Arc<[NamespaceBinding]> {
        let mut prefix_len = self.entries.len();
        while prefix_len > 0 && self.entries[prefix_len - 1].0 >= depth {
            prefix_len -= 1;
        }
        if prefix_len == 0 {
            return Arc::from([]);
        }
        if let Some((cached_gen, cached_len, ref cached)) = self.cached_snapshot
            && cached_gen == self.generation
            && cached_len == prefix_len
        {
            return Arc::clone(cached);
        }

        let mut active: Vec<NamespaceBinding> = Vec::with_capacity(prefix_len);
        let mut index_by_prefix: HashMap<Option<&[u8]>, usize> = HashMap::with_capacity(prefix_len);
        for (_, binding) in &self.entries[..prefix_len] {
            if let Some(&existing_index) = index_by_prefix.get(&binding.prefix.as_deref()) {
                active[existing_index].uri.clone_from(&binding.uri);
            } else {
                let next_index = active.len();
                index_by_prefix.insert(binding.prefix.as_deref(), next_index);
                active.push(binding.clone());
            }
        }
        let snapshot: Arc<[NamespaceBinding]> = Arc::from(active);
        self.cached_snapshot = Some((self.generation, prefix_len, Arc::clone(&snapshot)));
        snapshot
    }
}

pub(crate) fn local_name(start: &BytesStart<'_>) -> Vec<u8> {
    start.local_name().as_ref().to_vec()
}

/// 读取元素上匹配指定本地名与命名空间的属性值。
///
/// 安全约束：
/// - 完整遍历元素的全部属性，禁止因命中首个属性而忽略后续同名或歧义属性；
/// - 跳过 XML 命名空间声明属性（`xmlns` / `xmlns:*`），避免前缀名与目标属性名重合时误判；
/// - 若同元素上存在多个匹配目标的属性，直接返回 XML 错误；
/// - 当要求无前缀属性（`Some(NamespaceKind::Unbound)`）时，若同元素上存在任意带前缀且
///   `local_name` 相同的歧义属性（例如 `x:Type`、`x:TargetMode`、`x:ContentType`、`x:ProgID`），
///   直接返回 XML 错误，防止带前缀诱饵属性绕过远程模板与活动内容拦截。
pub(crate) fn attribute_value(
    reader: &NsReader<&[u8]>,
    start: &BytesStart<'_>,
    local: &[u8],
    expected_namespace: Option<NamespaceKind>,
    part_name: &str,
) -> DocxResult<Option<String>> {
    let decoder = start.decoder();
    let mut matched: Option<String> = None;
    for attribute in start.attributes() {
        let attribute =
            attribute.map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        let raw_key = attribute.key.as_ref();
        if raw_key == b"xmlns" || raw_key.starts_with(b"xmlns:") {
            continue;
        }
        if attribute.key.local_name().as_ref() != local {
            continue;
        }
        if let Some(expected) = expected_namespace {
            let (namespace, _) = reader.resolver().resolve_attribute(attribute.key);
            let actual = classify_namespace(namespace);
            if actual != expected || (expected == NamespaceKind::Unbound && raw_key.contains(&b':'))
            {
                if expected == NamespaceKind::Unbound {
                    return Err(DocxError::xml(
                        part_name,
                        reader.error_position(),
                        format!(
                            "ambiguous prefixed attribute '{}' for unbound attribute '{}'",
                            String::from_utf8_lossy(raw_key),
                            String::from_utf8_lossy(local),
                        ),
                    ));
                }
                continue;
            }
        }
        if matched.is_some() {
            return Err(DocxError::xml(
                part_name,
                reader.error_position(),
                format!(
                    "duplicate attribute '{}' on element",
                    String::from_utf8_lossy(local),
                ),
            ));
        }
        #[allow(deprecated)]
        let value = attribute
            .decode_and_unescape_value(decoder)
            .map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        matched = Some(value.into_owned());
    }
    Ok(matched)
}

pub(crate) fn decode_reference(
    reference: &BytesRef<'_>,
    part_name: &str,
    position: u64,
) -> DocxResult<char> {
    if let Some(value) = reference
        .resolve_char_ref()
        .map_err(|error| DocxError::xml(part_name, position, error))?
    {
        return Ok(value);
    }

    let name = reference
        .decode()
        .map_err(|error| DocxError::xml(part_name, position, error))?;
    match name.as_ref() {
        "lt" => Ok('<'),
        "gt" => Ok('>'),
        "amp" => Ok('&'),
        "apos" => Ok('\''),
        "quot" => Ok('"'),
        _ => Err(DocxError::xml(
            part_name,
            position,
            format!("custom entity '&{name};' is not allowed"),
        )),
    }
}

/// Parses an XML part without building a tree, rejecting DTDs and excessive
/// nesting.  This is used for replacement parts that the narrow readers do not
/// otherwise interpret.
pub(crate) fn validate_safe_xml(
    xml: &[u8],
    part_name: &str,
    limits: &DocxLimits,
) -> DocxResult<()> {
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
    let mut depth = 0usize;
    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        match event {
            Event::Start(_) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML depth in {part_name}"),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
            }
            Event::End(_) => depth = depth.saturating_sub(1),
            Event::DocType(_) => {
                return Err(DocxError::xml(
                    part_name,
                    reader.buffer_position(),
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Event::Eof => return Ok(()),
            _ => {}
        }
        buffer.clear();
    }
}

/// `word/document.xml` 根元素所使用的 WordprocessingML 命名空间探测结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WordDocumentNamespace {
    Supported(&'static str),
    Unsupported,
    MissingRoot,
}

/// 扫描 `word/document.xml` 根元素，返回其声明的 WordprocessingML 命名空间类型。
///
/// 各调用方按自身业务错误码处理 `Unsupported` 与 `MissingRoot`，同时共用统一的
/// XML 深度限制与 DOCTYPE 拒绝逻辑。
pub(crate) fn detect_document_word_namespace(
    document_xml: &[u8],
    part_name: &str,
    limits: &DocxLimits,
) -> DocxResult<WordDocumentNamespace> {
    let mut reader = NsReader::from_reader(document_xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    loop {
        let start_position = reader.buffer_position();
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(part_name, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML depth in {part_name}"),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                if start.local_name().as_ref() == b"document" {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    return Ok(match namespace {
                        ResolveResult::Bound(Namespace(uri)) if uri == WML_TRANSITIONAL => {
                            WordDocumentNamespace::Supported(
                                "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
                            )
                        }
                        ResolveResult::Bound(Namespace(uri)) if uri == WML_STRICT => {
                            WordDocumentNamespace::Supported(
                                "http://purl.oclc.org/ooxml/wordprocessingml/main",
                            )
                        }
                        _ => WordDocumentNamespace::Unsupported,
                    });
                }
            }
            Event::DocType(_) => {
                return Err(DocxError::xml(
                    part_name,
                    start_position,
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Ok(WordDocumentNamespace::MissingRoot)
}

/// 扫描 XML 部件中所有 `docPr`（如 `wp:docPr`）与 `cNvPr`（如 `pic:cNvPr`）元素的 `id` 属性，
/// 返回下一个可用的非冲突 DrawingML 对象 ID（`max_id.saturating_add(1).max(1)`）。
///
/// 使用 `quick-xml` 严格事件扫描而非正则匹配，自动覆盖自闭合/成对标签与实体转义；
/// 当文档不含任何图形对象时返回 `1`。
pub(crate) fn next_available_drawing_id(xml_bytes: &[u8]) -> u32 {
    let mut reader = NsReader::from_reader(xml_bytes);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut max_id = 0u32;

    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(ref start)) | Ok(Event::Empty(ref start)) => {
                let local = start.local_name();
                if matches!(local.as_ref(), b"docPr" | b"cNvPr") {
                    let decoder = start.decoder();
                    for attribute in start.attributes().flatten() {
                        let raw_key = attribute.key.as_ref();
                        if raw_key == b"xmlns" || raw_key.starts_with(b"xmlns:") {
                            continue;
                        }
                        if attribute.key.local_name().as_ref() != b"id" {
                            continue;
                        }
                        #[allow(deprecated)]
                        if let Ok(value) = attribute.decode_and_unescape_value(decoder)
                            && let Ok(parsed) = value.trim().parse::<u32>()
                        {
                            max_id = max_id.max(parsed);
                        }
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
        buffer.clear();
    }

    max_id.saturating_add(1).max(1)
}

/// 判断部件路径是否属于 `word/` 目录下的 XML 内容部件（如 `word/document.xml`、`word/header*.xml`、`word/footer*.xml` 等）。
fn is_word_xml_part_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("word/") && lower.ends_with(".xml")
}

/// 扫描 DOCX 包内所有未被替换或移除的 `word/*.xml` 部件，计算全局最大起始安全 DrawingML 对象 ID。
///
/// 通过 `ValidatedPackage` 执行受限安全读取，遍历正文、页眉、页脚、脚注、尾注、批注等部件并调用
/// `next_available_drawing_id` 取最大值；当所有扫描部件均不含图形对象时返回 `1`。
pub(crate) fn next_available_drawing_id_in_package(
    package_bytes: &[u8],
    excluded_parts: &BTreeSet<String>,
    limits: &DocxLimits,
) -> DocxResult<u32> {
    let mut package = ValidatedPackage::open(package_bytes, limits)?;
    let part_names: Vec<String> = package
        .inspection()
        .parts
        .iter()
        .filter(|part| {
            !part.is_directory
                && !excluded_parts.contains(&part.name)
                && is_word_xml_part_name(&part.name)
        })
        .map(|part| part.name.clone())
        .collect();
    let mut next_id = 1u32;
    for name in part_names {
        let xml_bytes = package.read_part(&name, limits.max_xml_part_bytes)?;
        next_id = next_id.max(next_available_drawing_id(&xml_bytes));
    }
    Ok(next_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn namespace_scope_stack_filters_unknown_uris_preserves_shadowing_and_shares_arc_snapshot() {
        // 1. 跨 25 层嵌套累计声明 5,000 个无关长 xmlns（每层 200 个，绕过 quick-xml 单元素 256 限制）
        //    必须被完全过滤不入栈，且多次取快照共享同一 Arc 指针（O(1) 零拷贝）
        let mut xml = String::with_capacity(600_000);
        xml.push_str(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:wml="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
        );
        for layer in 0..25 {
            xml.push_str("<w:sdt");
            for j in 0..200 {
                let idx = layer * 200 + j;
                xml.push_str(&format!(
                    r#" xmlns:evil{idx}="http://example.com/ns/{idx}/{}""#,
                    "x".repeat(80)
                ));
            }
            xml.push('>');
        }
        xml.push_str(
            r#"<w:body><w:p xmlns:w="http://example.com/shadow-word"><w:r/></w:p></w:body>"#,
        );
        for _ in 0..25 {
            xml.push_str("</w:sdt>");
        }
        xml.push_str("</w:document>");

        let started = Instant::now();
        let mut reader = NsReader::from_reader(xml.as_bytes());
        let mut buf = Vec::new();
        let mut stack = NamespaceScopeStack::default();
        let mut depth = 0usize;
        let mut snap_body = None;
        let mut snap_body_again = None;
        let mut snap_shadowed_r = None;
        let mut snap_after_pop = None;

        loop {
            buf.clear();
            let pos = reader.buffer_position();
            match reader.read_event_into(&mut buf).unwrap() {
                Event::Start(ref start) => {
                    depth += 1;
                    stack
                        .push_from_start(depth, start, "word/document.xml", pos)
                        .unwrap();
                    match start.local_name().as_ref() {
                        b"body" => {
                            snap_body = Some(stack.active_bindings_before_depth(depth));
                            snap_body_again = Some(stack.active_bindings_before_depth(depth + 1));
                        }
                        b"p" => {
                            snap_shadowed_r = Some(stack.active_bindings_before_depth(depth + 1));
                        }
                        _ => {}
                    }
                }
                Event::End(ref end) => {
                    let is_p = end.local_name().as_ref() == b"p";
                    stack.pop_depth(depth);
                    depth -= 1;
                    if is_p {
                        snap_after_pop = Some(stack.active_bindings_before_depth(depth + 1));
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        assert!(
            started.elapsed().as_secs() < 2,
            "5,000 个无关 xmlns 不得触发慢速路径：{:?}",
            started.elapsed()
        );

        let body = snap_body.unwrap();
        let body_again = snap_body_again.unwrap();
        assert!(
            Arc::ptr_eq(&body, &body_again),
            "相同活跃作用域下必须零拷贝共享同一 Arc<[NamespaceBinding]>"
        );
        assert_eq!(body.len(), 3, "仅保留已知 OOXML 命名空间（w/m/wml）");

        let shadowed = snap_shadowed_r.unwrap();
        let w_shadowed = shadowed
            .iter()
            .find(|b| b.prefix.as_deref() == Some(b"w"))
            .expect("被遮蔽的 w 前缀应存在轻量占位覆盖");
        assert_ne!(w_shadowed.uri.as_slice(), WML_TRANSITIONAL);
        assert_eq!(w_shadowed.uri.as_slice(), SHADOWED_NAMESPACE_URI);

        let restored = snap_after_pop.unwrap();
        let w_restored = restored
            .iter()
            .find(|b| b.prefix.as_deref() == Some(b"w"))
            .expect("退出遮蔽作用域后 w 应恢复为 WML_TRANSITIONAL");
        assert_eq!(w_restored.uri.as_slice(), WML_TRANSITIONAL);

        // 2. 超过 128 个已知 OOXML 命名空间前缀声明必须触发 LimitExceeded
        let mut flood = String::from("<w:document");
        for i in 0..130 {
            flood.push_str(&format!(
                r#" xmlns:w{i}="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#
            ));
        }
        flood.push_str("/>");
        let mut flood_reader = NsReader::from_reader(flood.as_bytes());
        let mut flood_buf = Vec::new();
        let mut flood_stack = NamespaceScopeStack::default();
        if let Event::Empty(ref start) = flood_reader.read_event_into(&mut flood_buf).unwrap() {
            let err = flood_stack
                .push_from_start(1, start, "word/document.xml", 0)
                .expect_err("超过 128 个活跃命名空间必须触发 LimitExceeded");
            assert!(matches!(err, DocxError::LimitExceeded { .. }), "{err:?}");
        } else {
            panic!("预期解析到 Empty 元素");
        }

        // 3. 单前缀超 512 字节绑定到已知 URI 必须触发 LimitExceeded
        let long_prefix = "p".repeat(MAX_XMLNS_PREFIX_BYTES + 1);
        let long_prefix_xml = format!(
            r#"<root xmlns:{long_prefix}="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#
        );
        let mut lp_reader = NsReader::from_reader(long_prefix_xml.as_bytes());
        let mut lp_buf = Vec::new();
        let mut lp_stack = NamespaceScopeStack::default();
        if let Event::Empty(ref start) = lp_reader.read_event_into(&mut lp_buf).unwrap() {
            let err = lp_stack
                .push_from_start(1, start, "word/document.xml", 0)
                .expect_err("超长前缀必须触发 LimitExceeded");
            assert!(matches!(err, DocxError::LimitExceeded { .. }), "{err:?}");
        } else {
            panic!("预期解析到 Empty 元素");
        }
    }

    #[test]
    fn attribute_value_rejects_prefixed_decoy_and_duplicate_attributes_but_skips_xmlns() {
        let read_attr = |xml: &str, local: &[u8], expected: Option<NamespaceKind>| {
            let mut reader = NsReader::from_reader(xml.as_bytes());
            let mut buf = Vec::new();
            match reader.read_event_into(&mut buf).unwrap() {
                Event::Empty(ref start) | Event::Start(ref start) => {
                    attribute_value(&reader, start, local, expected, "test.xml")
                }
                other => panic!("预期解析到元素，实际：{other:?}"),
            }
        };

        // 1. 前置/后置/单独的带前缀同名属性在 Unbound 模式下必须全部拒收
        for decoy_xml in [
            r#"<Relationship xmlns:x="urn:decoy" x:Type="urn:benign" Type="urn:evil"/>"#,
            r#"<Relationship xmlns:x="urn:decoy" Type="urn:evil" x:Type="urn:benign"/>"#,
            r#"<Relationship xmlns:x="urn:decoy" x:Type="urn:benign"/>"#,
        ] {
            let err = read_attr(decoy_xml, b"Type", Some(NamespaceKind::Unbound))
                .expect_err("Unbound 属性不得接受带前缀同名歧义属性");
            assert!(matches!(err, DocxError::Xml { .. }), "{err:?}");
        }

        // 2. 同命名空间由不同前缀重复绑定的属性必须被拒绝
        let dup_ns_xml = r#"<a:blip xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r1="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:r2="http://schemas.openxmlformats.org/officeDocument/2006/relationships" r1:embed="rId1" r2:embed="rId2"/>"#;
        let err = read_attr(
            dup_ns_xml,
            b"embed",
            Some(NamespaceKind::OfficeRelationships),
        )
        .expect_err("同一命名空间重复绑定属性必须被拒绝");
        assert!(matches!(err, DocxError::Xml { .. }), "{err:?}");

        // 3. xmlns:w 等命名空间声明前缀与目标无前缀属性同名时必须跳过，不得误杀合法 DrawingML 元素
        let valid_xml = r#"<a:ln xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" w="19050"/>"#;
        assert_eq!(
            read_attr(valid_xml, b"w", Some(NamespaceKind::Unbound)).unwrap(),
            Some("19050".to_owned())
        );
    }

    #[test]
    fn next_available_drawing_id_scans_docpr_and_cnvpr_safely() {
        assert_eq!(
            next_available_drawing_id(
                br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/></w:body></w:document>"#
            ),
            1
        );
        assert_eq!(
            next_available_drawing_id(br#"<root><wp:docPr id="0" name="zero"/></root>"#),
            1
        );
        assert_eq!(
            next_available_drawing_id(
                r#"<root><wp:docPr id="1" name="装订密封线"/></root>"#.as_bytes()
            ),
            2
        );
        assert_eq!(
            next_available_drawing_id(
                br#"<root><wp:docPr id="2" name="a"/><pic:cNvPr id="7" name="b"/><wp:docPr id="&#57;" name="c"/></root>"#
            ),
            10
        );
        assert_eq!(
            next_available_drawing_id(
                format!(r#"<root><wp:docPr id="{}" name="max"/></root>"#, u32::MAX).as_bytes()
            ),
            u32::MAX
        );
    }

    #[test]
    fn next_available_drawing_id_in_package_scans_retained_headers_and_footers() {
        use crate::docx::package::test_support::{CONTENT_TYPES, ROOT_RELS, package_with_entries};

        let doc_xml = br#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/></w:body></w:document>"#;
        let header_xml = br#"<?xml version="1.0" encoding="UTF-8"?><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><w:p><w:r><w:drawing><wp:inline><wp:docPr id="1" name="HeaderLogo"/></wp:inline></w:drawing></w:r></w:p></w:hdr>"#;
        let footer_xml = br#"<?xml version="1.0" encoding="UTF-8"?><w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:p><w:r><pic:cNvPr id="4" name="FooterBadge"/></w:r></w:p></w:ftr>"#;
        let pkg = package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", doc_xml),
            ("word/header1.xml", header_xml),
            ("word/footer1.xml", footer_xml),
        ]);

        assert_eq!(
            next_available_drawing_id_in_package(&pkg, &BTreeSet::new(), &DocxLimits::default())
                .unwrap(),
            5
        );
        let exclude_footer = BTreeSet::from(["word/footer1.xml".to_owned()]);
        assert_eq!(
            next_available_drawing_id_in_package(&pkg, &exclude_footer, &DocxLimits::default())
                .unwrap(),
            2
        );
        let exclude_all_hf =
            BTreeSet::from(["word/header1.xml".to_owned(), "word/footer1.xml".to_owned()]);
        assert_eq!(
            next_available_drawing_id_in_package(&pkg, &exclude_all_hf, &DocxLimits::default())
                .unwrap(),
            1
        );
    }
}
