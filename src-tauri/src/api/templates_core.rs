//! Filesystem-only core for managed Word templates.
//!
//! This module intentionally does not write SQLite. A command layer should
//! insert the returned metadata in one transaction and call
//! [`delete_managed_template_file`] to roll back the managed copy if that
//! transaction fails.

use std::{
    error::Error,
    ffi::OsStr,
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Cursor, Read, Write},
    path::{Component, Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::{
    docx::{
        Diagnostic, DocxError, DocxLimits, PackageKind, TemplateAnchor, TemplatePackageAnalysis,
        analyze_template_package_with_requirements, prepare_template_source,
        verify_and_sanitize_template_mathtype,
    },
    infra::lower_hex,
};

pub(crate) const TEMPLATE_ANALYSIS_SCHEMA_VERSION: u32 = 1;
pub(crate) const TEMPLATE_PARSER_VERSION: &str = "w1-opc-2";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ManagedTemplateFileMetadata {
    /// Random backend-generated single-component file name.
    pub managed_file_name: String,
    /// Path relative to `DatabasePaths::templates_dir()`.
    pub file_rel_path: String,
    pub file_sha256: [u8; 32],
    pub file_sha256_hex: String,
    pub file_byte_size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ManagedTemplateImportResult {
    pub imported: bool,
    /// Original base name only; the external absolute path is never retained.
    pub original_file_name: String,
    pub package_kind: PackageKind,
    pub archive_bytes: u64,
    pub part_count: usize,
    pub total_uncompressed_bytes: u64,
    pub file: Option<ManagedTemplateFileMetadata>,
    pub anchors: Vec<TemplateAnchor>,
    pub diagnostics: Vec<Diagnostic>,
    pub analysis_schema_version: u32,
    pub parser_version: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ManagedTemplateConfigurationResult {
    pub package_kind: PackageKind,
    pub archive_bytes: u64,
    pub part_count: usize,
    pub total_uncompressed_bytes: u64,
    pub file: ManagedTemplateFileMetadata,
    pub anchors: Vec<TemplateAnchor>,
    pub diagnostics: Vec<Diagnostic>,
    pub analysis_schema_version: u32,
    pub parser_version: &'static str,
}

#[derive(Debug)]
pub(crate) enum ManagedTemplateError {
    InvalidSource {
        code: &'static str,
        message: String,
    },
    UnsafeManagedFileName(String),
    Io {
        operation: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    Docx(DocxError),
}

impl ManagedTemplateError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::InvalidSource { code, .. } => code,
            Self::UnsafeManagedFileName(_) => "TEMPLATE_MANAGED_NAME_UNSAFE",
            Self::Io { .. } => "TEMPLATE_FILESYSTEM_ERROR",
            Self::Docx(_) => "TEMPLATE_DOCX_ERROR",
        }
    }

    fn io(operation: &'static str, path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::Io {
            operation,
            path: path.into(),
            source,
        }
    }
}

impl fmt::Display for ManagedTemplateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSource { message, .. } => formatter.write_str(message),
            Self::UnsafeManagedFileName(name) => {
                write!(formatter, "unsafe managed template file name: {name}")
            }
            Self::Io {
                operation,
                path,
                source,
            } => write!(
                formatter,
                "template filesystem operation '{operation}' failed for {}: {source}",
                path.display()
            ),
            Self::Docx(error) => write!(formatter, "template DOCX analysis failed: {error}"),
        }
    }
}

impl Error for ManagedTemplateError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Docx(error) => Some(error),
            Self::InvalidSource { .. } | Self::UnsafeManagedFileName(_) => None,
        }
    }
}

impl From<DocxError> for ManagedTemplateError {
    fn from(error: DocxError) -> Self {
        Self::Docx(error)
    }
}

fn map_template_mathtype_error(error: DocxError) -> ManagedTemplateError {
    if matches!(&error, DocxError::Xml { part_name, .. }
        if part_name == "MathType Equation Native"
            || part_name.starts_with("word/embeddings/"))
    {
        ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_EMBEDDED_OBJECT_UNSUPPORTED",
            message: format!(
                "模板包含无法安全处理的嵌入对象。模板导入只支持能够完整解析的 MathType 公式：{error}"
            ),
        }
    } else {
        ManagedTemplateError::Docx(error)
    }
}

/// Prepares a bounded import copy, then analyzes and stores those exact bytes.
/// The external source is never changed. Invalid or ambiguous templates return
/// `Ok(imported = false)` with diagnostics and never create a managed file.
pub(crate) fn import_managed_template(
    source_path: &Path,
    templates_dir: &Path,
    required_anchor_names: &[&str],
    limits: &DocxLimits,
) -> Result<ManagedTemplateImportResult, ManagedTemplateError> {
    let source_extension = source_extension(source_path)?;
    let canonical_source = fs::canonicalize(source_path)
        .map_err(|error| ManagedTemplateError::io("canonicalize source", source_path, error))?;
    let source_metadata = fs::metadata(&canonical_source).map_err(|error| {
        ManagedTemplateError::io("read source metadata", &canonical_source, error)
    })?;
    if !source_metadata.is_file() {
        return Err(ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_SOURCE_NOT_FILE",
            message: "selected template path is not a regular file".to_owned(),
        });
    }
    let original_file_name = canonical_source
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_SOURCE_NAME_INVALID",
            message: "template file name is not valid UTF-8".to_owned(),
        })?
        .to_owned();

    if source_metadata.len() > limits.max_archive_bytes {
        return Ok(rejected_import(
            original_file_name,
            TemplatePackageAnalysis {
                archive_bytes: source_metadata.len(),
                diagnostics: vec![Diagnostic::error(
                    "DOCX_ARCHIVE_TOO_LARGE",
                    None::<String>,
                    format!(
                        "package is {} bytes; the configured limit is {} bytes",
                        source_metadata.len(),
                        limits.max_archive_bytes
                    ),
                )],
                ..TemplatePackageAnalysis::default()
            },
        ));
    }

    let bytes = read_bounded_source(&canonical_source, source_metadata.len(), limits)?;
    let (bytes, detached_template) = match prepare_template_source(bytes, limits) {
        Ok(prepared) => prepared,
        Err(DocxError::Rejected { diagnostics }) => {
            return Ok(rejected_import(
                original_file_name,
                TemplatePackageAnalysis {
                    archive_bytes: source_metadata.len(),
                    diagnostics,
                    ..TemplatePackageAnalysis::default()
                },
            ));
        }
        Err(error) => return Err(error.into()),
    };
    let mut analysis = analyze_template_package_with_requirements(
        Cursor::new(&bytes),
        required_anchor_names,
        limits,
    )?;
    if detached_template {
        analysis.diagnostics.push(Diagnostic::warning(
            "TEMPLATE_ATTACHED_TEMPLATE_REMOVED",
            Some("word/settings.xml"),
            "已解除旧 Word 模板关联，保留文档现有内容和样式；原文件未修改。",
        ));
    }
    let expected_kind = match source_extension {
        "docx" => PackageKind::Document,
        "dotx" => PackageKind::Template,
        _ => unreachable!("source_extension only returns supported extensions"),
    };
    if analysis.package_kind != PackageKind::Unknown && analysis.package_kind != expected_kind {
        analysis.diagnostics.push(Diagnostic::error(
            "DOCX_TEMPLATE_EXTENSION_MISMATCH",
            None::<String>,
            format!(
                "file extension '.{source_extension}' does not match package kind {:?}",
                analysis.package_kind
            ),
        ));
    }
    if !analysis.is_acceptable() {
        return Ok(rejected_import(original_file_name, analysis));
    }

    // General package/anchor errors must be reported before MathType extraction,
    // otherwise ordinary DOCX problems are mislabeled as embedded-object errors.
    let (bytes, mathtype_formula_count, body_has_mathtype) = if limits.allow_mathtype_ole {
        verify_and_sanitize_template_mathtype(bytes, limits).map_err(map_template_mathtype_error)?
    } else {
        (bytes, 0, false)
    };
    if mathtype_formula_count > 0 || body_has_mathtype {
        let display_count = mathtype_formula_count.max(1);
        if expected_kind == PackageKind::Template {
            analysis.diagnostics.push(Diagnostic::error(
                "TEMPLATE_DOTX_MATHTYPE_UNSUPPORTED",
                Some("word/document.xml"),
                format!(
                    "检测到 {display_count} 个正文 MathType 公式。Word 模板文件（.dotx）不支持在线区域配置清理公式，请在 Word 中另存为 .docx 或先删除正文中的 MathType 公式后再导入。"
                ),
            ));
            return Ok(rejected_import(original_file_name, analysis));
        }
        analysis.diagnostics.push(Diagnostic::warning(
            "TEMPLATE_MATHTYPE_REQUIRES_CONFIGURATION",
            Some("word/document.xml"),
            format!(
                "检测到 {display_count} 个 MathType 公式。请在“调整区域”中完整选择试题范围；保存正式模板时会删除这些 OLE 对象。"
            ),
        ));
    } else if limits.allow_mathtype_ole {
        // 无正文 MathType（可能标为 ready 入库）时，使用严格无 OLE 策略复检最终包，
        // 并基于净化后的实际字节重算 archive_bytes、part_count 与 total_uncompressed_bytes。
        let strict_limits = DocxLimits {
            allow_mathtype_ole: false,
            ..limits.clone()
        };
        let mut strict_analysis = analyze_template_package_with_requirements(
            Cursor::new(&bytes),
            required_anchor_names,
            &strict_limits,
        )?;
        if detached_template {
            strict_analysis.diagnostics.push(Diagnostic::warning(
                "TEMPLATE_ATTACHED_TEMPLATE_REMOVED",
                Some("word/settings.xml"),
                "已解除旧 Word 模板关联，保留文档现有内容和样式；原文件未修改。",
            ));
        }
        if strict_analysis.package_kind != PackageKind::Unknown
            && strict_analysis.package_kind != expected_kind
        {
            strict_analysis.diagnostics.push(Diagnostic::error(
                "DOCX_TEMPLATE_EXTENSION_MISMATCH",
                None::<String>,
                format!(
                    "file extension '.{source_extension}' does not match package kind {:?}",
                    strict_analysis.package_kind
                ),
            ));
        }
        if !strict_analysis.is_acceptable() {
            return Ok(rejected_import(original_file_name, strict_analysis));
        }
        analysis = strict_analysis;
    }

    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    let digest_hex = lower_hex(&digest);
    let canonical_templates_dir = prepare_templates_dir(templates_dir)?;
    let managed_file_name = format!("{}.{}", uuid::Uuid::now_v7(), source_extension);
    debug_assert!(is_managed_template_file_name(&managed_file_name));
    let final_path = canonical_templates_dir.join(&managed_file_name);
    let temporary_path = canonical_templates_dir.join(format!(
        ".{}.{}.importing",
        managed_file_name,
        uuid::Uuid::now_v7()
    ));

    if path_entry_exists(&final_path).map_err(|error| {
        ManagedTemplateError::io("check managed destination", &final_path, error)
    })? {
        return Err(ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_MANAGED_NAME_COLLISION",
            message: "generated managed template name already exists".to_owned(),
        });
    }

    let write_result = write_managed_file(&temporary_path, &final_path, &bytes);
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    write_result?;

    Ok(ManagedTemplateImportResult {
        imported: true,
        original_file_name,
        package_kind: analysis.package_kind,
        archive_bytes: analysis.archive_bytes,
        part_count: analysis.part_count,
        total_uncompressed_bytes: analysis.total_uncompressed_bytes,
        file: Some(ManagedTemplateFileMetadata {
            managed_file_name: managed_file_name.clone(),
            file_rel_path: managed_file_name,
            file_sha256: digest,
            file_sha256_hex: digest_hex,
            file_byte_size: bytes.len() as u64,
        }),
        anchors: analysis.anchors,
        diagnostics: analysis.diagnostics,
        analysis_schema_version: TEMPLATE_ANALYSIS_SCHEMA_VERSION,
        parser_version: TEMPLATE_PARSER_VERSION,
    })
}

/// Stores a newly configured package under a fresh managed name. The existing
/// catalogue file remains untouched until the command layer commits the new
/// metadata, so database failure can be rolled back by deleting this file.
pub(crate) fn store_configured_managed_template(
    bytes: &[u8],
    templates_dir: &Path,
    limits: &DocxLimits,
) -> Result<ManagedTemplateConfigurationResult, ManagedTemplateError> {
    let analysis =
        analyze_template_package_with_requirements(Cursor::new(bytes), &["ZT_QUESTIONS"], limits)?;
    if !analysis.is_acceptable() || analysis.package_kind != PackageKind::Document {
        return Err(ManagedTemplateError::Docx(DocxError::Rejected {
            diagnostics: analysis.diagnostics,
        }));
    }
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    let digest_hex = lower_hex(&digest);
    let canonical_templates_dir = prepare_templates_dir(templates_dir)?;
    let managed_file_name = format!("{}.docx", uuid::Uuid::now_v7());
    let final_path = canonical_templates_dir.join(&managed_file_name);
    let temporary_path = canonical_templates_dir.join(format!(
        ".{}.{}.configuring",
        managed_file_name,
        uuid::Uuid::now_v7()
    ));
    let write_result = write_managed_file(&temporary_path, &final_path, bytes);
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    write_result?;

    Ok(ManagedTemplateConfigurationResult {
        package_kind: analysis.package_kind,
        archive_bytes: analysis.archive_bytes,
        part_count: analysis.part_count,
        total_uncompressed_bytes: analysis.total_uncompressed_bytes,
        file: ManagedTemplateFileMetadata {
            managed_file_name: managed_file_name.clone(),
            file_rel_path: managed_file_name,
            file_sha256: digest,
            file_sha256_hex: digest_hex,
            file_byte_size: bytes.len() as u64,
        },
        anchors: analysis.anchors,
        diagnostics: analysis.diagnostics,
        analysis_schema_version: TEMPLATE_ANALYSIS_SCHEMA_VERSION,
        parser_version: TEMPLATE_PARSER_VERSION,
    })
}

/// 仅删除受管模板目录内由后端生成的单个常规模板文件；客户端路径或符号链接一律拒绝。
pub(crate) fn delete_managed_template_file(
    templates_dir: &Path,
    managed_file_name: &str,
) -> Result<bool, ManagedTemplateError> {
    if !is_managed_template_file_name(managed_file_name) {
        return Err(ManagedTemplateError::UnsafeManagedFileName(
            managed_file_name.to_owned(),
        ));
    }
    let canonical_templates_dir = canonical_templates_dir(templates_dir)?;
    let candidate = canonical_templates_dir.join(managed_file_name);
    let metadata = match fs::symlink_metadata(&candidate) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(ManagedTemplateError::io(
                "read managed template metadata",
                candidate,
                error,
            ));
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(ManagedTemplateError::UnsafeManagedFileName(
            managed_file_name.to_owned(),
        ));
    }
    match fs::remove_file(&candidate) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(ManagedTemplateError::io(
            "delete managed template file",
            candidate,
            error,
        )),
    }
}

/// Reads a catalogue-owned template only from the private templates directory
/// and verifies all immutable database metadata before returning bytes.
/// Friendly names and external absolute paths are deliberately not accepted.
pub(crate) fn read_verified_managed_template(
    templates_dir: &Path,
    managed_file_name: &str,
    expected_byte_size: u64,
    expected_sha256: &[u8; 32],
    limits: &DocxLimits,
) -> Result<Vec<u8>, ManagedTemplateError> {
    if !is_managed_template_file_name(managed_file_name) {
        return Err(ManagedTemplateError::UnsafeManagedFileName(
            managed_file_name.to_owned(),
        ));
    }
    if expected_byte_size > limits.max_archive_bytes {
        return Err(ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_MANAGED_SIZE_INVALID",
            message: "managed template size exceeds the DOCX safety limit".to_owned(),
        });
    }

    let canonical_dir = canonical_templates_dir(templates_dir)?;
    let candidate = canonical_dir.join(managed_file_name);
    let metadata = fs::symlink_metadata(&candidate).map_err(|error| {
        ManagedTemplateError::io("read managed template metadata", &candidate, error)
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_MANAGED_FILE_UNSAFE",
            message: "managed template is not a regular non-symlink file".to_owned(),
        });
    }
    if metadata.len() != expected_byte_size {
        return Err(ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_MANAGED_SIZE_MISMATCH",
            message: format!(
                "managed template size changed: expected {expected_byte_size}, actual {}",
                metadata.len()
            ),
        });
    }

    let canonical_file = fs::canonicalize(&candidate).map_err(|error| {
        ManagedTemplateError::io("canonicalize managed template", &candidate, error)
    })?;
    if canonical_file.parent() != Some(canonical_dir.as_path()) {
        return Err(ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_MANAGED_PATH_ESCAPE",
            message: "managed template resolved outside the private templates directory".to_owned(),
        });
    }
    let bytes = read_bounded_source(&canonical_file, expected_byte_size, limits)?;
    if bytes.len() as u64 != expected_byte_size {
        return Err(ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_MANAGED_SIZE_CHANGED_DURING_READ",
            message: "managed template size changed while it was being read".to_owned(),
        });
    }
    let actual_sha256: [u8; 32] = Sha256::digest(&bytes).into();
    if &actual_sha256 != expected_sha256 {
        return Err(ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_MANAGED_HASH_MISMATCH",
            message: "managed template content no longer matches its catalogue hash".to_owned(),
        });
    }
    Ok(bytes)
}

pub(crate) fn is_managed_template_file_name(name: &str) -> bool {
    let path = Path::new(name);
    let mut components = path.components();
    if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
        return false;
    }
    let Some(extension) = path.extension().and_then(OsStr::to_str) else {
        return false;
    };
    if extension != "docx" && extension != "dotx" {
        return false;
    }
    let Some(stem) = path.file_stem().and_then(OsStr::to_str) else {
        return false;
    };
    is_lowercase_uuid_v7(stem)
}

fn source_extension(path: &Path) -> Result<&str, ManagedTemplateError> {
    let extension = path.extension().and_then(OsStr::to_str).ok_or_else(|| {
        ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_SOURCE_TYPE_UNSUPPORTED",
            message: "template must use a .docx or .dotx extension".to_owned(),
        }
    })?;
    if extension.eq_ignore_ascii_case("docx") {
        Ok("docx")
    } else if extension.eq_ignore_ascii_case("dotx") {
        Ok("dotx")
    } else {
        Err(ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_SOURCE_TYPE_UNSUPPORTED",
            message: "template must use a .docx or .dotx extension".to_owned(),
        })
    }
}

fn read_bounded_source(
    path: &Path,
    declared_size: u64,
    limits: &DocxLimits,
) -> Result<Vec<u8>, ManagedTemplateError> {
    let file = File::open(path)
        .map_err(|error| ManagedTemplateError::io("open source template", path, error))?;
    let capacity =
        usize::try_from(declared_size).map_err(|_| ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_SOURCE_TOO_LARGE",
            message: "template size cannot be represented on this platform".to_owned(),
        })?;
    let mut bytes = Vec::with_capacity(capacity);
    file.take(limits.max_archive_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| ManagedTemplateError::io("read source template", path, error))?;
    if bytes.len() as u64 > limits.max_archive_bytes {
        return Err(ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_SOURCE_CHANGED_OR_TOO_LARGE",
            message: "template grew beyond the configured limit while it was being read".to_owned(),
        });
    }
    Ok(bytes)
}

fn prepare_templates_dir(path: &Path) -> Result<PathBuf, ManagedTemplateError> {
    fs::create_dir_all(path)
        .map_err(|error| ManagedTemplateError::io("create templates directory", path, error))?;
    canonical_templates_dir(path)
}

fn canonical_templates_dir(path: &Path) -> Result<PathBuf, ManagedTemplateError> {
    let canonical = fs::canonicalize(path).map_err(|error| {
        ManagedTemplateError::io("canonicalize templates directory", path, error)
    })?;
    if !canonical.is_dir() {
        return Err(ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_DIRECTORY_INVALID",
            message: "managed templates path is not a directory".to_owned(),
        });
    }
    Ok(canonical)
}

fn write_managed_file(
    temporary_path: &Path,
    final_path: &Path,
    bytes: &[u8],
) -> Result<(), ManagedTemplateError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary_path)
        .map_err(|error| {
            ManagedTemplateError::io(
                "create managed template temporary file",
                temporary_path,
                error,
            )
        })?;
    file.write_all(bytes).map_err(|error| {
        ManagedTemplateError::io(
            "write managed template temporary file",
            temporary_path,
            error,
        )
    })?;
    file.flush().map_err(|error| {
        ManagedTemplateError::io(
            "flush managed template temporary file",
            temporary_path,
            error,
        )
    })?;
    file.sync_all().map_err(|error| {
        ManagedTemplateError::io(
            "sync managed template temporary file",
            temporary_path,
            error,
        )
    })?;
    drop(file);

    if path_entry_exists(final_path).map_err(|error| {
        ManagedTemplateError::io("check managed template destination", final_path, error)
    })? {
        return Err(ManagedTemplateError::InvalidSource {
            code: "TEMPLATE_MANAGED_NAME_COLLISION",
            message: "managed template destination appeared during import".to_owned(),
        });
    }
    fs::rename(temporary_path, final_path).map_err(|error| {
        ManagedTemplateError::io("commit managed template file", final_path, error)
    })?;
    Ok(())
}

fn rejected_import(
    original_file_name: String,
    analysis: TemplatePackageAnalysis,
) -> ManagedTemplateImportResult {
    ManagedTemplateImportResult {
        imported: false,
        original_file_name,
        package_kind: analysis.package_kind,
        archive_bytes: analysis.archive_bytes,
        part_count: analysis.part_count,
        total_uncompressed_bytes: analysis.total_uncompressed_bytes,
        file: None,
        anchors: analysis.anchors,
        diagnostics: analysis.diagnostics,
        analysis_schema_version: TEMPLATE_ANALYSIS_SCHEMA_VERSION,
        parser_version: TEMPLATE_PARSER_VERSION,
    }
}

fn path_entry_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn is_lowercase_uuid_v7(stem: &str) -> bool {
    let bytes = stem.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().copied().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if byte != b'-' {
                return false;
            }
        } else if !byte.is_ascii_digit() && !(b'a'..=b'f').contains(&byte) {
            return false;
        }
    }
    bytes[14] == b'7' && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        env,
        io::{Read, Write},
    };

    use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

    use super::*;
    use crate::docx::{
        DocxLimits, PaperContentMode, PaperRichDocument, PaperRichItem,
        TemplateRegionConfiguration, TemplateRegionPlacement, TemplateStyleSelection,
        analyze_template_package, configure_template_package, inspect_docx, parse_document_xml,
        parse_rich_content, preview_template_configuration, raw_copy_with_replacements,
        render_rich_paper_document_xml_with_styles,
    };

    const DOCUMENT: &str = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body><w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p></w:body></w:document>"#;
    const CONTENT_TYPES: &str = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;
    const ROOT_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

    struct TestWorkspace(PathBuf);

    impl TestWorkspace {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "zhitiku-managed-template-test-{}",
                uuid::Uuid::now_v7()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestWorkspace {
        fn drop(&mut self) {
            if self
                .0
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.starts_with("zhitiku-managed-template-test-"))
            {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }

    fn minimal_docx() -> Vec<u8> {
        let cursor = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(cursor);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in [
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", DOCUMENT.as_bytes()),
        ] {
            writer.start_file(name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn mathtype_limits() -> DocxLimits {
        DocxLimits {
            allow_mathtype_ole: true,
            ..DocxLimits::default()
        }
    }

    fn unsupported_ole_docx() -> Vec<u8> {
        const OLE_DOCUMENT: &str = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body><w:p><w:r><w:object><o:OLEObject Type="Embed" ProgID="Package" r:id="rId2"/></w:object></w:r></w:p></w:body></w:document>"#;
        const OLE_CONTENT_TYPES: &str = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Default Extension="bin" ContentType="application/vnd.openxmlformats-officedocument.oleObject"/>
<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;
        const DOCUMENT_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
</Relationships>"#;

        let cursor = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(cursor);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in [
            ("[Content_Types].xml", OLE_CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", OLE_DOCUMENT.as_bytes()),
            ("word/_rels/document.xml.rels", DOCUMENT_RELS.as_bytes()),
            ("word/embeddings/oleObject1.bin", b"not-a-mathtype-object"),
        ] {
            writer.start_file(name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn template_reference_fixture(extra_relationship: &str) -> Vec<u8> {
        let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>试卷标题</w:t></w:r></w:p><w:p><w:r><w:t>旧题目</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"#;
        let settings = r#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:attachedTemplate r:id="old"/></w:settings>"#;
        let relationships = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="old" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/attachedTemplate" Target="file:///D:/missing.dot" TargetMode="External"/>{extra_relationship}</Relationships>"#
        );
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in [
            ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            ("_rels/.rels", ROOT_RELS.as_bytes()),
            ("word/document.xml", document.as_bytes()),
            ("word/settings.xml", settings.as_bytes()),
            ("word/_rels/settings.xml.rels", relationships.as_bytes()),
        ] {
            writer
                .start_file(name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn zip_parts(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
        let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut parts = BTreeMap::new();
        for index in 0..archive.len() {
            let mut file = archive.by_index(index).unwrap();
            let mut content = Vec::new();
            file.read_to_end(&mut content).unwrap();
            parts.insert(file.name().to_owned(), content);
        }
        parts
    }

    fn import_configure_export_detached_template(source: &Path) -> Vec<u8> {
        let original = fs::read(source).unwrap();
        let workspace = TestWorkspace::new();
        let templates = workspace.0.join("templates");
        let result = import_managed_template(source, &templates, &[], &mathtype_limits()).unwrap();
        assert!(result.imported, "{:?}", result.diagnostics);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|item| item.code == "TEMPLATE_ATTACHED_TEMPLATE_REMOVED")
        );
        assert!(result.anchors.is_empty());
        let file = result.file.unwrap();
        let prepared = read_verified_managed_template(
            &templates,
            &file.managed_file_name,
            file.file_byte_size,
            &file.file_sha256,
            &mathtype_limits(),
        )
        .unwrap();
        assert_eq!(
            fs::read(source).unwrap(),
            original,
            "the original must never be edited"
        );
        assert_ne!(prepared, original);
        assert_eq!(result.archive_bytes, prepared.len() as u64);
        let original_parts = zip_parts(&original);
        let prepared_parts = zip_parts(&prepared);
        assert_eq!(
            original_parts.keys().collect::<Vec<_>>(),
            prepared_parts.keys().collect::<Vec<_>>()
        );
        for (name, bytes) in &original_parts {
            if !matches!(
                name.as_str(),
                "word/settings.xml" | "word/_rels/settings.xml.rels"
            ) {
                assert_eq!(prepared_parts.get(name), Some(bytes), "{name} changed");
            }
        }

        let limits = DocxLimits::default();
        let preview = preview_template_configuration(&prepared, &limits).unwrap();
        assert!(preview.paragraphs.len() >= 2);
        let configured = configure_template_package(
            &prepared,
            &TemplateRegionConfiguration {
                questions: TemplateRegionPlacement::ReplaceRange {
                    start_paragraph: 1,
                    end_paragraph: preview.paragraphs.last().unwrap().index,
                },
                title: Some(TemplateRegionPlacement::ReplaceParagraph(0)),
                styles: TemplateStyleSelection::default(),
            },
            &limits,
        )
        .unwrap();
        let stored =
            store_configured_managed_template(&configured.bytes, &templates, &limits).unwrap();
        let configured_bytes = read_verified_managed_template(
            &templates,
            &stored.file.managed_file_name,
            stored.file.file_byte_size,
            &stored.file.file_sha256,
            &limits,
        )
        .unwrap();
        let analysis = analyze_template_package(Cursor::new(&configured_bytes), &limits).unwrap();
        assert!(analysis.is_acceptable());
        let paper = PaperRichDocument {
            title: "解除关联回归试卷".to_owned(),
            mode: PaperContentMode::PaperOnly,
            omit_empty_field_placeholders: false,
            items: vec![PaperRichItem {
                question_type: "single_choice".to_owned(),
                question_type_label: "单选题".to_owned(),
                stem: parse_rich_content("<p>新的回归试题</p>", "新的回归试题").content,
                options: vec![parse_rich_content("<p>选项甲</p>", "选项甲").content],
                answer: Default::default(),
                explanation: Default::default(),
            }],
        };
        let rendered = render_rich_paper_document_xml_with_styles(
            analysis.document_xml.as_ref().unwrap(),
            &paper,
            &BTreeMap::new(),
            configured.style_profile.as_ref(),
            &limits,
        )
        .unwrap();
        let exported = raw_copy_with_replacements(
            Cursor::new(&configured_bytes),
            Cursor::new(Vec::new()),
            &BTreeMap::from([("word/document.xml".to_owned(), rendered.document_xml)]),
            &limits,
        )
        .unwrap()
        .output
        .into_inner();
        inspect_docx(Cursor::new(&exported), &limits)
            .unwrap()
            .ensure_acceptable()
            .unwrap();
        let exported_parts = zip_parts(&exported);
        for (name, bytes) in &prepared_parts {
            if name != "word/document.xml" {
                assert_eq!(
                    exported_parts.get(name),
                    Some(bytes),
                    "{name} changed during export"
                );
            }
        }
        let parsed = parse_document_xml(&exported_parts["word/document.xml"], &limits).unwrap();
        let text = parsed
            .paragraphs
            .iter()
            .map(|paragraph| paragraph.logical_text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("新的回归试题"));
        assert!(text.contains("解除关联回归试卷"));
        assert!(!text.contains("旧题目"));
        assert!(!text.contains("ZT_QUESTIONS"));
        exported
    }

    #[test]
    fn detached_template_import_configure_and_export_preserve_the_source() {
        let workspace = TestWorkspace::new();
        let source = workspace.0.join("old-template.docx");
        fs::write(&source, template_reference_fixture("")).unwrap();
        import_configure_export_detached_template(&source);
    }

    #[test]
    #[ignore = "set TK_TEMPLATE_IMPORT_DOCX to an external regression document"]
    fn supplied_template_import_configure_and_export() {
        let source = env::var_os("TK_TEMPLATE_IMPORT_DOCX").expect("fixture path required");
        let exported = import_configure_export_detached_template(Path::new(&source));
        if let Some(output) = env::var_os("TK_TEMPLATE_EXPORT_OUTPUT") {
            fs::write(output, exported).unwrap();
        }
    }

    #[test]
    fn package_errors_keep_the_real_diagnostics_and_create_no_managed_file() {
        let workspace = TestWorkspace::new();
        let source = workspace.0.join("external-image.docx");
        let templates = workspace.0.join("templates");
        let extra = r#"<Relationship Id="img" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://invalid.example/image" TargetMode="External"/>"#;
        fs::write(&source, template_reference_fixture(extra)).unwrap();
        let result = import_managed_template(&source, &templates, &[], &mathtype_limits()).unwrap();
        assert!(!result.imported);
        assert!(result.file.is_none());
        assert!(!templates.exists());
        let diagnostic = result
            .diagnostics
            .iter()
            .find(|item| item.code == "DOCX_EXTERNAL_RELATIONSHIP")
            .unwrap();
        assert!(diagnostic.message.contains("外部引用"));
        assert!(!diagnostic.message.contains("MathType"));
    }

    #[test]
    fn plain_template_without_relationships_does_not_require_mathtype() {
        let workspace = TestWorkspace::new();
        let source = workspace.0.join("plain.docx");
        fs::write(&source, minimal_docx()).unwrap();
        let result = import_managed_template(
            &source,
            &workspace.0.join("templates"),
            &[],
            &mathtype_limits(),
        )
        .unwrap();
        assert!(result.imported, "{:?}", result.diagnostics);
    }

    #[test]
    fn imports_the_analyzed_bytes_under_a_random_internal_name() {
        let workspace = TestWorkspace::new();
        let source = workspace.0.join("user-visible-name.docx");
        let templates = workspace.0.join("templates");
        let bytes = minimal_docx();
        fs::write(&source, &bytes).unwrap();

        let result = import_managed_template(
            &source,
            &templates,
            &["ZT_QUESTIONS"],
            &DocxLimits::default(),
        )
        .unwrap();

        assert!(result.imported, "{:?}", result.diagnostics);
        assert_eq!(result.original_file_name, "user-visible-name.docx");
        assert_eq!(result.anchors.len(), 1);
        let metadata = result.file.unwrap();
        assert!(is_managed_template_file_name(&metadata.managed_file_name));
        assert_eq!(metadata.file_rel_path, metadata.managed_file_name);
        assert_eq!(metadata.file_byte_size, bytes.len() as u64);
        assert_eq!(metadata.file_sha256_hex.len(), 64);
        assert_eq!(
            fs::read(templates.join(metadata.managed_file_name)).unwrap(),
            bytes
        );
    }

    #[test]
    fn imports_the_supplied_mathtype_exam_for_region_configuration_when_available() {
        let Ok(path) = env::var("ZHITIKU_MATHTYPE_DOCX") else {
            return;
        };
        let workspace = TestWorkspace::new();
        let templates = workspace.0.join("templates");
        let source_bytes = fs::read(&path).expect("supplied MathType fixture should be readable");

        let result = import_managed_template(Path::new(&path), &templates, &[], &mathtype_limits())
            .expect("fully parseable MathType should be accepted as a staging source");

        assert!(result.imported, "{:?}", result.diagnostics);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|item| item.code == "TEMPLATE_MATHTYPE_REQUIRES_CONFIGURATION")
        );
        let metadata = result.file.expect("accepted source should be copied");
        assert_eq!(
            fs::read(templates.join(metadata.managed_file_name)).unwrap(),
            source_bytes
        );
    }

    #[test]
    fn rejects_non_mathtype_ole_even_when_mathtype_staging_is_enabled() {
        let workspace = TestWorkspace::new();
        let source = workspace.0.join("unsupported-ole.docx");
        let templates = workspace.0.join("templates");
        fs::write(&source, unsupported_ole_docx()).unwrap();

        let error = import_managed_template(&source, &templates, &[], &mathtype_limits())
            .expect_err("arbitrary embedded packages must remain blocked");

        assert_eq!(error.code(), "TEMPLATE_EMBEDDED_OBJECT_UNSUPPORTED");
        assert!(!templates.exists());
    }

    #[test]
    fn configured_package_is_stored_under_a_fresh_verified_name() {
        let workspace = TestWorkspace::new();
        let templates = workspace.0.join("templates");
        let bytes = minimal_docx();

        let result =
            store_configured_managed_template(&bytes, &templates, &DocxLimits::default()).unwrap();

        assert_eq!(result.package_kind, PackageKind::Document);
        assert_eq!(result.anchors.len(), 1);
        assert_eq!(result.anchors[0].name, "ZT_QUESTIONS");
        assert!(is_managed_template_file_name(
            &result.file.managed_file_name
        ));
        assert_eq!(
            read_verified_managed_template(
                &templates,
                &result.file.managed_file_name,
                result.file.file_byte_size,
                &result.file.file_sha256,
                &DocxLimits::default(),
            )
            .unwrap(),
            bytes
        );
    }

    #[test]
    fn rejected_template_creates_no_managed_file() {
        let workspace = TestWorkspace::new();
        let source = workspace.0.join("missing-anchor.docx");
        let templates = workspace.0.join("templates");
        fs::write(&source, minimal_docx()).unwrap();

        let result =
            import_managed_template(&source, &templates, &["ZT_ANSWERS"], &DocxLimits::default())
                .unwrap();

        assert!(!result.imported);
        assert!(result.file.is_none());
        assert!(!templates.exists());
        assert!(
            result
                .diagnostics
                .iter()
                .any(|item| item.code == "DOCX_TEMPLATE_ANCHOR_MISSING")
        );
    }

    #[test]
    fn deletion_accepts_only_generated_single_component_names() {
        let workspace = TestWorkspace::new();
        let templates = workspace.0.join("templates");
        fs::create_dir(&templates).unwrap();
        let name = format!("{}.docx", uuid::Uuid::now_v7());
        fs::write(templates.join(&name), b"managed").unwrap();

        assert!(delete_managed_template_file(&templates, &name).unwrap());
        assert!(!delete_managed_template_file(&templates, &name).unwrap());
        assert!(delete_managed_template_file(&templates, "../outside.docx").is_err());
        assert!(delete_managed_template_file(&templates, "friendly-name.docx").is_err());
    }

    #[test]
    fn verified_reader_rejects_changed_content_and_unsafe_names() {
        let workspace = TestWorkspace::new();
        let templates = workspace.0.join("templates");
        fs::create_dir(&templates).unwrap();
        let name = format!("{}.docx", uuid::Uuid::now_v7());
        let bytes = minimal_docx();
        let expected_hash: [u8; 32] = Sha256::digest(&bytes).into();
        fs::write(templates.join(&name), &bytes).unwrap();

        assert_eq!(
            read_verified_managed_template(
                &templates,
                &name,
                bytes.len() as u64,
                &expected_hash,
                &DocxLimits::default(),
            )
            .unwrap(),
            bytes
        );
        fs::write(templates.join(&name), vec![b'x'; bytes.len()]).unwrap();
        let error = read_verified_managed_template(
            &templates,
            &name,
            bytes.len() as u64,
            &expected_hash,
            &DocxLimits::default(),
        )
        .unwrap_err();
        assert_eq!(error.code(), "TEMPLATE_MANAGED_HASH_MISMATCH");
        assert!(
            read_verified_managed_template(
                &templates,
                "../outside.docx",
                0,
                &[0; 32],
                &DocxLimits::default(),
            )
            .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn verified_reader_rejects_symbolic_links() {
        use std::os::unix::fs::symlink;

        let workspace = TestWorkspace::new();
        let templates = workspace.0.join("templates");
        fs::create_dir(&templates).unwrap();
        let outside = workspace.0.join("outside.docx");
        let bytes = minimal_docx();
        fs::write(&outside, &bytes).unwrap();
        let name = format!("{}.docx", uuid::Uuid::now_v7());
        symlink(&outside, templates.join(&name)).unwrap();
        let hash: [u8; 32] = Sha256::digest(&bytes).into();

        let error = read_verified_managed_template(
            &templates,
            &name,
            bytes.len() as u64,
            &hash,
            &DocxLimits::default(),
        )
        .unwrap_err();
        assert_eq!(error.code(), "TEMPLATE_MANAGED_FILE_UNSAFE");
    }

    #[test]
    fn sanitized_non_body_mathtype_template_recomputes_package_metadata_and_passes_strict_check() {
        let mut ole_cursor = Cursor::new(Vec::new());
        {
            let mut comp = cfb::CompoundFile::create(&mut ole_cursor).unwrap();
            let mut stream = comp.create_stream("/Equation Native").unwrap();
            let mut payload = vec![0u8; 28];
            payload[0] = 28;
            payload
                .extend_from_slice(&[5, 1, 0, 7, 0, b'T', 0, 1, 1, 0, 2, 0, 0x81, b'x', 0, 0, 0]);
            stream.write_all(&payload).unwrap();
        }
        let ole_bytes = ole_cursor.into_inner();

        let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="bin" ContentType="application/vnd.openxmlformats-officedocument.oleObject"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;
        let root_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p></w:body>
</w:document>"#;
        let header_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:p><w:r><w:pict><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rHdrEq"/></w:pict></w:r></w:p>
</w:hdr>"#;
        let header_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rHdrEq" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
</Relationships>"#;

        let mut source_cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut source_cursor);
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in [
                ("[Content_Types].xml", content_types.as_bytes()),
                ("_rels/.rels", root_rels.as_bytes()),
                ("word/document.xml", doc_xml.as_bytes()),
                ("word/header1.xml", header_xml.as_bytes()),
                ("word/_rels/header1.xml.rels", header_rels.as_bytes()),
                ("word/embeddings/oleObject1.bin", ole_bytes.as_slice()),
            ] {
                zip.start_file(name, options).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
        }
        let source_bytes = source_cursor.into_inner();

        let workspace = TestWorkspace::new();
        let source = workspace.0.join("header-mathtype.docx");
        let templates = workspace.0.join("templates");
        fs::write(&source, &source_bytes).unwrap();

        let result = import_managed_template(&source, &templates, &[], &mathtype_limits()).unwrap();
        assert!(result.imported, "{:?}", result.diagnostics);
        assert!(
            !result
                .diagnostics
                .iter()
                .any(|item| item.code == "TEMPLATE_MATHTYPE_REQUIRES_CONFIGURATION")
        );

        let file_meta = result.file.expect("净化后的模板应生成托管文件");
        let stored_bytes = fs::read(templates.join(&file_meta.managed_file_name)).unwrap();
        // 验证最终元数据与净化落盘后的实际包一致（非净化前原始包数据）
        assert_eq!(result.archive_bytes, file_meta.file_byte_size);
        assert_eq!(result.archive_bytes, stored_bytes.len() as u64);
        assert_eq!(
            result.part_count, 5,
            "word/embeddings/oleObject1.bin 移除后应剩余 5 个部件"
        );
        let strict = analyze_template_package_with_requirements(
            Cursor::new(&stored_bytes),
            &[],
            &DocxLimits::default(),
        )
        .unwrap();
        assert!(strict.is_acceptable(), "{:?}", strict.diagnostics);
        assert_eq!(result.part_count, strict.part_count);
        assert_eq!(
            result.total_uncompressed_bytes,
            strict.total_uncompressed_bytes
        );
    }

    #[test]
    fn rejects_dotx_with_body_mathtype_at_import_and_allows_non_body_sanitized_dotx() {
        let mut ole_cursor = Cursor::new(Vec::new());
        {
            let mut comp = cfb::CompoundFile::create(&mut ole_cursor).unwrap();
            let mut stream = comp.create_stream("/Equation Native").unwrap();
            let mut payload = vec![0u8; 28];
            payload[0] = 28;
            payload
                .extend_from_slice(&[5, 1, 0, 7, 0, b'T', 0, 1, 1, 0, 2, 0, 0x81, b'x', 0, 0, 0]);
            stream.write_all(&payload).unwrap();
        }
        let ole_bytes = ole_cursor.into_inner();

        let template_content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="bin" ContentType="application/vnd.openxmlformats-officedocument.oleObject"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml"/>
</Types>"#;
        let root_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

        // 1. 含正文 MathType 的 .dotx 必须在导入阶段直接拒收，绝不入库
        let body_mt_doc = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p><w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rBodyEq"/></w:object></w:r></w:p>
    <w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p>
  </w:body>
</w:document>"#;
        let body_mt_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rBodyEq" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
</Relationships>"#;
        let mut body_dotx_cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut body_dotx_cursor);
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in [
                ("[Content_Types].xml", template_content_types.as_bytes()),
                ("_rels/.rels", root_rels.as_bytes()),
                ("word/document.xml", body_mt_doc.as_bytes()),
                ("word/_rels/document.xml.rels", body_mt_rels.as_bytes()),
                ("word/embeddings/oleObject1.bin", ole_bytes.as_slice()),
            ] {
                zip.start_file(name, options).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
        }
        let workspace = TestWorkspace::new();
        let body_dotx = workspace.0.join("body-mathtype.dotx");
        let templates = workspace.0.join("templates");
        fs::write(&body_dotx, body_dotx_cursor.into_inner()).unwrap();
        let rejected =
            import_managed_template(&body_dotx, &templates, &[], &mathtype_limits()).unwrap();
        assert!(!rejected.imported, "含正文 MathType 的 .dotx 必须直接拒收");
        assert!(rejected.file.is_none());
        assert!(!templates.exists());
        assert!(
            rejected
                .diagnostics
                .iter()
                .any(|d| d.code == "TEMPLATE_DOTX_MATHTYPE_UNSUPPORTED"),
            "{:?}",
            rejected.diagnostics
        );

        // 2. 仅页眉含 MathType、正文干净的 .dotx 自动净化后可安全入库
        let clean_doc = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p></w:body>
</w:document>"#;
        let header_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:p><w:r><w:object><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rHdrEq"/></w:object></w:r></w:p>
</w:hdr>"#;
        let header_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rHdrEq" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
</Relationships>"#;
        let mut header_dotx_cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut header_dotx_cursor);
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in [
                ("[Content_Types].xml", template_content_types.as_bytes()),
                ("_rels/.rels", root_rels.as_bytes()),
                ("word/document.xml", clean_doc.as_bytes()),
                ("word/header1.xml", header_xml.as_bytes()),
                ("word/_rels/header1.xml.rels", header_rels.as_bytes()),
                ("word/embeddings/oleObject1.bin", ole_bytes.as_slice()),
            ] {
                zip.start_file(name, options).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
        }
        let header_dotx = workspace.0.join("header-mathtype.dotx");
        fs::write(&header_dotx, header_dotx_cursor.into_inner()).unwrap();
        let accepted =
            import_managed_template(&header_dotx, &templates, &[], &mathtype_limits()).unwrap();
        assert!(accepted.imported, "{:?}", accepted.diagnostics);
        assert_eq!(accepted.package_kind, PackageKind::Template);
    }
}
