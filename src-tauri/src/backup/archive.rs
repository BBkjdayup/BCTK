use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};
use uuid::Uuid;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::infra::{is_symlink_or_reparse_point, lower_hex, now_millis_u64 as now_millis};

use super::{
    BACKUP_FORMAT, BACKUP_FORMAT_VERSION, BackupCreation, BackupError, BackupFileRole,
    BackupInspection, BackupLimits, BackupManifest, BackupManifestFile, BackupResult,
    CreateBackupRequest, DATABASE_ARCHIVE_PATH, ExtractedBackup, MANIFEST_PATH,
    path::{
        archive_name_to_path, cleanup_staging, ensure_empty_staging, ensure_safe_parent,
        relative_archive_path, require_absolute, require_tqb_extension, validate_archive_name,
        validate_no_path_collisions,
    },
};

#[derive(Clone, Debug)]
struct SourceFile {
    archive_path: String,
    role: BackupFileRole,
    source_path: PathBuf,
}

struct TemporaryFileGuard {
    path: PathBuf,
    active: bool,
}

impl TemporaryFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for TemporaryFileGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[derive(Clone, Debug)]
struct EntryMetadata {
    index: usize,
    name: String,
    size: u64,
}

#[derive(Clone, Debug)]
struct ValidatedArchive {
    inspection: BackupInspection,
    entries: BTreeMap<String, EntryMetadata>,
}

#[derive(Clone, Debug)]
struct RawCentralEntry {
    name: String,
    name_bytes: Vec<u8>,
    flags: u16,
    compression_method: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
}

#[derive(Clone, Debug)]
struct PreflightCentralDirectory {
    central_directory_offset: u64,
    entries: Vec<RawCentralEntry>,
}

pub fn create_backup(
    request: &CreateBackupRequest,
    limits: &BackupLimits,
) -> BackupResult<BackupCreation> {
    validate_create_request(request)?;
    let sources = collect_sources(request, limits)?;
    if sources.len().saturating_add(1) > limits.max_entries {
        return Err(BackupError::LimitExceeded {
            resource: "archive entries".to_owned(),
            limit: limits.max_entries as u64,
            actual: sources.len().saturating_add(1) as u64,
        });
    }

    let parent = request.output_path.parent().ok_or_else(|| {
        BackupError::invalid("backup output path does not have a parent directory")
    })?;
    let parent_metadata = fs::symlink_metadata(parent).map_err(|error| {
        BackupError::io(
            format!(
                "cannot inspect backup output directory {}",
                parent.display()
            ),
            error,
        )
    })?;
    if is_symlink_or_reparse_point(&parent_metadata) || !parent_metadata.is_dir() {
        return Err(BackupError::invalid(format!(
            "backup output parent must be a real directory: {}",
            parent.display()
        )));
    }
    if path_exists(&request.output_path)? {
        return Err(BackupError::invalid(format!(
            "backup destination already exists; choose a new filename: {}",
            request.output_path.display()
        )));
    }

    let temporary_path = parent.join(format!(
        ".{}.{}.partial.tqb",
        request
            .output_path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("backup"),
        Uuid::now_v7()
    ));
    let mut temporary_guard = TemporaryFileGuard::new(temporary_path.clone());
    let (manifest, manifest_hash, payload_size) =
        create_archive_file(&temporary_path, request, &sources, limits)?;
    let verified = inspect_backup(&temporary_path, limits)?;
    if verified.manifest != manifest
        || verified.manifest_sha256_hex != manifest_hash
        || verified.payload_size_bytes != payload_size
    {
        return Err(BackupError::integrity(
            MANIFEST_PATH,
            "the completed archive did not match the data written by the creator",
        ));
    }
    if path_exists(&request.output_path)? {
        return Err(BackupError::invalid(format!(
            "backup destination appeared while the archive was being created: {}",
            request.output_path.display()
        )));
    }
    fs::rename(&temporary_path, &request.output_path).map_err(|error| {
        BackupError::io(
            format!(
                "cannot commit backup archive to {}",
                request.output_path.display()
            ),
            error,
        )
    })?;
    temporary_guard.disarm();
    Ok(BackupCreation {
        output_path: request.output_path.clone(),
        inspection: verified,
    })
}

pub fn inspect_backup(path: &Path, limits: &BackupLimits) -> BackupResult<BackupInspection> {
    let (mut archive, archive_size, archive_hash, preflight) = open_backup_archive(path, limits)?;
    let validated = validate_archive(
        &mut archive,
        archive_size,
        archive_hash.clone(),
        &preflight,
        limits,
    )?;
    verify_archive_unchanged(archive.into_inner(), archive_size, &archive_hash, limits)?;
    Ok(validated.inspection)
}

pub fn extract_backup(
    archive_path: &Path,
    staging_dir: &Path,
    limits: &BackupLimits,
) -> BackupResult<ExtractedBackup> {
    let (mut archive, archive_size, archive_hash, preflight) =
        open_backup_archive(archive_path, limits)?;
    let validated = validate_archive(
        &mut archive,
        archive_size,
        archive_hash.clone(),
        &preflight,
        limits,
    )?;
    let staging_root = ensure_empty_staging(staging_dir)?;

    let extraction = extract_validated_archive(&mut archive, &validated, &staging_root, limits);
    if let Err(error) = extraction {
        return Err(cleanup_after_failed_extraction(&staging_root, error));
    }
    if let Err(error) =
        verify_archive_unchanged(archive.into_inner(), archive_size, &archive_hash, limits)
    {
        return Err(cleanup_after_failed_extraction(&staging_root, error));
    }

    let database_path = archive_name_to_path(&staging_root, DATABASE_ARCHIVE_PATH);
    Ok(ExtractedBackup {
        staging_dir: staging_root,
        database_path,
        #[cfg(test)]
        resources_dir: {
            let path = staging_dir.join("resources");
            path.is_dir().then_some(path)
        },
        #[cfg(test)]
        templates_dir: {
            let path = staging_dir.join("templates");
            path.is_dir().then_some(path)
        },
        inspection: validated.inspection,
    })
}

fn validate_create_request(request: &CreateBackupRequest) -> BackupResult<()> {
    require_absolute(&request.output_path, "backup output")?;
    require_tqb_extension(&request.output_path)?;
    require_absolute(&request.database_snapshot_path, "database snapshot")?;
    if request.metadata.application_version.trim().is_empty() {
        return Err(BackupError::invalid("application version cannot be empty"));
    }
    Uuid::parse_str(&request.metadata.database_uuid)
        .map_err(|_| BackupError::invalid("database UUID is invalid"))?;
    Ok(())
}

fn collect_sources(
    request: &CreateBackupRequest,
    limits: &BackupLimits,
) -> BackupResult<Vec<SourceFile>> {
    let mut sources = vec![SourceFile {
        archive_path: DATABASE_ARCHIVE_PATH.to_owned(),
        role: BackupFileRole::Database,
        source_path: checked_regular_file(&request.database_snapshot_path, "database snapshot")?,
    }];
    if let Some(resources) = request.resources_dir.as_deref() {
        collect_directory(
            resources,
            "resources",
            BackupFileRole::Resource,
            limits,
            &mut sources,
        )?;
    }
    if let Some(templates) = request.templates_dir.as_deref() {
        collect_directory(
            templates,
            "templates",
            BackupFileRole::Template,
            limits,
            &mut sources,
        )?;
    }
    sources.sort_by(|left, right| left.archive_path.cmp(&right.archive_path));
    let mut names = sources
        .iter()
        .map(|source| source.archive_path.as_str())
        .collect::<Vec<_>>();
    names.push(MANIFEST_PATH);
    validate_no_path_collisions(names)?;
    Ok(sources)
}

fn checked_regular_file(path: &Path, purpose: &str) -> BackupResult<PathBuf> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        BackupError::io(
            format!("cannot inspect {purpose} {}", path.display()),
            error,
        )
    })?;
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() {
        return Err(BackupError::invalid(format!(
            "{purpose} must be a real regular file: {}",
            path.display()
        )));
    }
    fs::canonicalize(path).map_err(|error| {
        BackupError::io(
            format!("cannot canonicalize {purpose} {}", path.display()),
            error,
        )
    })
}

fn collect_directory(
    root: &Path,
    prefix: &str,
    role: BackupFileRole,
    limits: &BackupLimits,
    output: &mut Vec<SourceFile>,
) -> BackupResult<()> {
    require_absolute(root, prefix)?;
    let metadata = fs::symlink_metadata(root).map_err(|error| {
        BackupError::io(
            format!("cannot inspect {prefix} directory {}", root.display()),
            error,
        )
    })?;
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_dir() {
        return Err(BackupError::invalid(format!(
            "{prefix} source must be a real directory: {}",
            root.display()
        )));
    }
    let canonical_root = fs::canonicalize(root).map_err(|error| {
        BackupError::io(
            format!("cannot canonicalize {prefix} directory {}", root.display()),
            error,
        )
    })?;
    let mut stack = vec![canonical_root.clone()];
    let mut visited_nodes = 0usize;
    while let Some(current) = stack.pop() {
        let mut entries = fs::read_dir(&current)
            .map_err(|error| {
                BackupError::io(
                    format!("cannot read backup source {}", current.display()),
                    error,
                )
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| {
                BackupError::io(
                    format!("cannot enumerate backup source {}", current.display()),
                    error,
                )
            })?;
        entries.sort_by_key(|entry| entry.file_name());
        let mut child_directories = Vec::new();
        for entry in entries {
            let path = entry.path();
            let relative = path.strip_prefix(&canonical_root).map_err(|_| {
                BackupError::invalid(format!(
                    "backup source escaped its root: {}",
                    path.display()
                ))
            })?;
            if should_skip_transient_source(prefix, relative) {
                continue;
            }
            visited_nodes = visited_nodes.saturating_add(1);
            if visited_nodes > limits.max_entries {
                return Err(BackupError::LimitExceeded {
                    resource: format!("{prefix} source entries"),
                    limit: limits.max_entries as u64,
                    actual: visited_nodes as u64,
                });
            }
            let depth = relative.components().count().saturating_add(1);
            if depth > limits.max_path_depth {
                return Err(BackupError::rejected(format!(
                    "backup source is nested too deeply: {}",
                    path.display()
                )));
            }
            let metadata = fs::symlink_metadata(&path).map_err(|error| {
                BackupError::io(
                    format!("cannot inspect backup source {}", path.display()),
                    error,
                )
            })?;
            if is_symlink_or_reparse_point(&metadata) {
                return Err(BackupError::invalid(format!(
                    "backup sources cannot contain symbolic links: {}",
                    path.display()
                )));
            }
            if metadata.is_dir() {
                child_directories.push(path);
            } else if metadata.is_file() {
                if output.len().saturating_add(2) > limits.max_entries {
                    return Err(BackupError::LimitExceeded {
                        resource: "archive entries".to_owned(),
                        limit: limits.max_entries as u64,
                        actual: output.len().saturating_add(2) as u64,
                    });
                }
                let canonical = fs::canonicalize(&path).map_err(|error| {
                    BackupError::io(
                        format!("cannot canonicalize backup source {}", path.display()),
                        error,
                    )
                })?;
                if !canonical.starts_with(&canonical_root) {
                    return Err(BackupError::invalid(format!(
                        "backup source resolves outside its root: {}",
                        path.display()
                    )));
                }
                output.push(SourceFile {
                    archive_path: relative_archive_path(relative, prefix, limits)?,
                    role,
                    source_path: canonical,
                });
            } else {
                return Err(BackupError::invalid(format!(
                    "backup source contains a non-file entry: {}",
                    path.display()
                )));
            }
        }
        child_directories.reverse();
        stack.extend(child_directories);
    }
    Ok(())
}

fn should_skip_transient_source(prefix: &str, relative: &Path) -> bool {
    let Some(first) = relative
        .components()
        .next()
        .and_then(|component| component.as_os_str().to_str())
    else {
        return false;
    };
    if prefix == "resources" && first.eq_ignore_ascii_case(".staging") {
        return true;
    }
    if prefix != "templates" || relative.components().count() != 1 {
        return false;
    }
    let lower = first.to_ascii_lowercase();
    (lower.starts_with(".zt-import-") && lower.ends_with(".partial"))
        || (lower.starts_with(".zt-delete-") && lower.ends_with(".tombstone"))
        || (lower.starts_with('.')
            && (lower.ends_with(".importing") || lower.ends_with(".configuring")))
}

fn create_archive_file(
    temporary_path: &Path,
    request: &CreateBackupRequest,
    sources: &[SourceFile],
    limits: &BackupLimits,
) -> BackupResult<(BackupManifest, String, u64)> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary_path)
        .map_err(|error| {
            BackupError::io(
                format!(
                    "cannot create backup temporary file {}",
                    temporary_path.display()
                ),
                error,
            )
        })?;
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o600);
    let mut manifest_files = Vec::with_capacity(sources.len());
    let mut total_payload = 0u64;
    let mut buffer = vec![0u8; 128 * 1024];

    for source in sources {
        writer.start_file(&source.archive_path, options)?;
        ensure_writer_size(&writer, limits)?;
        let source_metadata = fs::symlink_metadata(&source.source_path).map_err(|error| {
            BackupError::io(
                format!(
                    "cannot re-check backup source {}",
                    source.source_path.display()
                ),
                error,
            )
        })?;
        if is_symlink_or_reparse_point(&source_metadata) || !source_metadata.is_file() {
            return Err(BackupError::invalid(format!(
                "backup source changed into a non-file: {}",
                source.source_path.display()
            )));
        }
        let source_file = File::open(&source.source_path).map_err(|error| {
            BackupError::io(
                format!("cannot open backup source {}", source.source_path.display()),
                error,
            )
        })?;
        let opened_metadata = source_file.metadata().map_err(|error| {
            BackupError::io(
                format!(
                    "cannot inspect opened backup source {}",
                    source.source_path.display()
                ),
                error,
            )
        })?;
        if !opened_metadata.is_file() {
            return Err(BackupError::invalid(format!(
                "opened backup source is not a regular file: {}",
                source.source_path.display()
            )));
        }
        let initial_size = opened_metadata.len();
        if initial_size > limits.max_entry_bytes {
            return Err(BackupError::LimitExceeded {
                resource: source.archive_path.clone(),
                limit: limits.max_entry_bytes,
                actual: initial_size,
            });
        }
        let projected_total = total_payload
            .checked_add(initial_size)
            .ok_or_else(|| BackupError::rejected("total backup payload size overflows"))?;
        if projected_total > limits.max_total_uncompressed_bytes {
            return Err(BackupError::LimitExceeded {
                resource: "total backup payload".to_owned(),
                limit: limits.max_total_uncompressed_bytes,
                actual: projected_total,
            });
        }
        let initial_modified = opened_metadata.modified().ok();
        let mut reader = BufReader::new(source_file);
        let mut hasher = Sha256::new();
        let mut written = 0u64;
        loop {
            let count = reader.read(&mut buffer).map_err(|error| {
                BackupError::io(
                    format!("cannot read backup source {}", source.source_path.display()),
                    error,
                )
            })?;
            if count == 0 {
                break;
            }
            written = written.saturating_add(count as u64);
            if written > limits.max_entry_bytes {
                return Err(BackupError::LimitExceeded {
                    resource: source.archive_path.clone(),
                    limit: limits.max_entry_bytes,
                    actual: written,
                });
            }
            total_payload = total_payload.saturating_add(count as u64);
            if total_payload > limits.max_total_uncompressed_bytes {
                return Err(BackupError::LimitExceeded {
                    resource: "total backup payload".to_owned(),
                    limit: limits.max_total_uncompressed_bytes,
                    actual: total_payload,
                });
            }
            hasher.update(&buffer[..count]);
            writer.write_all(&buffer[..count]).map_err(|error| {
                BackupError::io(
                    format!("cannot write {} into backup archive", source.archive_path),
                    error,
                )
            })?;
            ensure_writer_size(&writer, limits)?;
        }
        let final_metadata = reader.get_ref().metadata().map_err(|error| {
            BackupError::io(
                format!(
                    "cannot re-check opened backup source {}",
                    source.source_path.display()
                ),
                error,
            )
        })?;
        if written != initial_size
            || final_metadata.len() != initial_size
            || initial_modified
                .zip(final_metadata.modified().ok())
                .is_some_and(|(before, after)| before != after)
        {
            return Err(BackupError::integrity(
                &source.archive_path,
                "source file changed while the backup was being created",
            ));
        }
        manifest_files.push(BackupManifestFile {
            path: source.archive_path.clone(),
            role: source.role,
            size_bytes: written,
            sha256_hex: lower_hex(&hasher.finalize()),
        });
    }

    let manifest = BackupManifest {
        format: BACKUP_FORMAT.to_owned(),
        version: BACKUP_FORMAT_VERSION,
        created_at_unix_ms: now_millis(),
        application_version: request.metadata.application_version.trim().to_owned(),
        database_schema_version: request.metadata.database_schema_version,
        database_uuid: request.metadata.database_uuid.clone(),
        files: manifest_files,
    };
    let manifest_bytes = serde_json::to_vec(&manifest)?;
    if manifest_bytes.len() as u64 > limits.max_manifest_bytes {
        return Err(BackupError::LimitExceeded {
            resource: MANIFEST_PATH.to_owned(),
            limit: limits.max_manifest_bytes,
            actual: manifest_bytes.len() as u64,
        });
    }
    let manifest_hash = lower_hex(&Sha256::digest(&manifest_bytes));
    writer.start_file(MANIFEST_PATH, options)?;
    ensure_writer_size(&writer, limits)?;
    writer
        .write_all(&manifest_bytes)
        .map_err(|error| BackupError::io("cannot write backup manifest", error))?;
    ensure_writer_size(&writer, limits)?;
    let mut file = writer.finish()?;
    file.flush()
        .map_err(|error| BackupError::io("cannot flush completed backup archive", error))?;
    file.sync_all()
        .map_err(|error| BackupError::io("cannot sync completed backup archive", error))?;
    let archive_size = file
        .metadata()
        .map_err(|error| BackupError::io("cannot inspect completed backup temporary file", error))?
        .len();
    if archive_size > limits.max_archive_bytes {
        return Err(BackupError::LimitExceeded {
            resource: "backup archive".to_owned(),
            limit: limits.max_archive_bytes,
            actual: archive_size,
        });
    }
    Ok((manifest, manifest_hash, total_payload))
}

fn ensure_writer_size(writer: &ZipWriter<File>, limits: &BackupLimits) -> BackupResult<()> {
    let file = writer
        .get_ref()
        .ok_or_else(|| BackupError::rejected("backup ZIP writer closed unexpectedly"))?;
    let actual = file
        .metadata()
        .map_err(|error| BackupError::io("cannot inspect backup archive while writing", error))?
        .len();
    if actual > limits.max_archive_bytes {
        return Err(BackupError::LimitExceeded {
            resource: "backup archive".to_owned(),
            limit: limits.max_archive_bytes,
            actual,
        });
    }
    Ok(())
}

fn open_backup_archive(
    path: &Path,
    limits: &BackupLimits,
) -> BackupResult<(ZipArchive<File>, u64, String, PreflightCentralDirectory)> {
    require_absolute(path, "backup archive")?;
    require_tqb_extension(path)?;
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        BackupError::io(
            format!("cannot inspect backup archive {}", path.display()),
            error,
        )
    })?;
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() {
        return Err(BackupError::invalid(format!(
            "backup archive must be a real regular file: {}",
            path.display()
        )));
    }
    if metadata.len() > limits.max_archive_bytes {
        return Err(BackupError::LimitExceeded {
            resource: "backup archive".to_owned(),
            limit: limits.max_archive_bytes,
            actual: metadata.len(),
        });
    }
    let mut file = File::open(path).map_err(|error| {
        BackupError::io(
            format!("cannot open backup archive {}", path.display()),
            error,
        )
    })?;
    let (actual_size, archive_hash) = hash_open_file(
        &mut file,
        limits.max_archive_bytes,
        &format!("backup archive {}", path.display()),
    )?;
    if actual_size != metadata.len() {
        return Err(BackupError::integrity(
            path.display().to_string(),
            "archive size changed while it was opened",
        ));
    }
    let preflight = preflight_standard_zip(&mut file, actual_size, limits)?;
    file.seek(SeekFrom::Start(0)).map_err(|error| {
        BackupError::io(
            format!("cannot rewind backup archive {}", path.display()),
            error,
        )
    })?;
    let archive = crate::zip_guard::open_zip_archive_known_zero(file)?;
    // 打开 ZipArchive 后立即纵深校验中央目录起点、前导偏移与条目总数，
    // 防止任何异常 EOCD 扫描路径让 zip 内部索引与预检结果分裂。
    if archive.offset() != 0 {
        return Err(BackupError::rejected("data appears before the ZIP archive"));
    }
    if archive.central_directory_start() != preflight.central_directory_offset {
        return Err(BackupError::rejected(
            "ZIP archive central directory start disagrees with preflight inspection",
        ));
    }
    if archive.len() != preflight.entries.len() {
        return Err(BackupError::rejected(
            "ZIP archive entry count disagrees with preflight central directory",
        ));
    }
    Ok((archive, actual_size, archive_hash, preflight))
}

/// 校验 `.tqb` 中央目录条目的 `extra` 字节流：
/// 1. 严格逐块核验 TLV 边界无截断、无溢出；
/// 2. 显式拒绝 `0x0001`（ZIP64）、`0x7075`（Info-ZIP UnicodePath）、`0x6375`（Info-ZIP UnicodeComment）
///    与 `0x9901`（AES 加密），杜绝 `zip` 库覆写元数据或触发异常回退；
/// 3. 对 `0x000A`（NTFS）与 `0x5455`（ExtendedTimestamp）执行完整结构合法性校验，
///    确保 `zip-8.6.0` 解析阶段不会因畸形 Extra 报错并触发回退扫描。
fn validate_central_extra_fields(extra: &[u8]) -> BackupResult<()> {
    const ZIP64_EXTRA_HEADER_ID: u16 = 0x0001;
    const NTFS_EXTRA_HEADER_ID: u16 = 0x000a;
    const EXTENDED_TIMESTAMP_EXTRA_HEADER_ID: u16 = 0x5455;
    const UNICODE_COMMENT_EXTRA_HEADER_ID: u16 = 0x6375;
    const UNICODE_PATH_EXTRA_HEADER_ID: u16 = 0x7075;
    const AES_EXTRA_HEADER_ID: u16 = 0x9901;

    let mut cursor = 0usize;
    while cursor < extra.len() {
        if extra.len() - cursor < 4 {
            return Err(BackupError::rejected(
                "ZIP central-directory extra field header is truncated",
            ));
        }
        let header_id = le_u16(extra, cursor);
        let data_size = usize::from(le_u16(extra, cursor + 2));
        let block_start = cursor + 4;
        let block_end = block_start.checked_add(data_size).ok_or_else(|| {
            BackupError::rejected("ZIP central-directory extra field size overflows")
        })?;
        if block_end > extra.len() {
            return Err(BackupError::rejected(
                "ZIP central-directory extra field extends past declared length",
            ));
        }
        match header_id {
            ZIP64_EXTRA_HEADER_ID => {
                return Err(BackupError::rejected(
                    "ZIP64 extra field (0x0001) is not supported by the .tqb backup format",
                ));
            }
            UNICODE_PATH_EXTRA_HEADER_ID => {
                return Err(BackupError::rejected(
                    "Info-ZIP UnicodePath extra field (0x7075) is not supported by the .tqb backup format",
                ));
            }
            UNICODE_COMMENT_EXTRA_HEADER_ID => {
                return Err(BackupError::rejected(
                    "Info-ZIP UnicodeComment extra field (0x6375) is not supported by the .tqb backup format",
                ));
            }
            AES_EXTRA_HEADER_ID => {
                return Err(BackupError::rejected(
                    "AES encryption extra field (0x9901) is not supported by the .tqb backup format",
                ));
            }
            NTFS_EXTRA_HEADER_ID => {
                if data_size != 32
                    || le_u16(extra, block_start + 4) != 0x0001
                    || le_u16(extra, block_start + 6) != 24
                {
                    return Err(BackupError::rejected(
                        "NTFS extra field (0x000A) has invalid structure",
                    ));
                }
            }
            EXTENDED_TIMESTAMP_EXTRA_HEADER_ID => {
                if data_size == 0 {
                    return Err(BackupError::rejected(
                        "ExtendedTimestamp extra field (0x5455) is empty",
                    ));
                }
                let flags = extra[block_start];
                let expected = 1usize + 4usize * (flags.count_ones() as usize);
                if data_size != 5 && data_size != expected {
                    return Err(BackupError::rejected(
                        "ExtendedTimestamp extra field (0x5455) flags and length disagree",
                    ));
                }
            }
            _ => {}
        }
        cursor = block_end;
    }
    Ok(())
}

/// Performs a bounded, ZIP32-only central-directory pass before `zip` is
/// allowed to allocate its internal index. This catches duplicate raw names,
/// ZIP64 sentinels, forbidden extra fields (`0x0001` / `0x7075`) and
/// overlapping/local-header ranges that `ZipArchive` would otherwise normalize
/// or inspect only after allocation.
fn preflight_standard_zip(
    file: &mut File,
    archive_size: u64,
    limits: &BackupLimits,
) -> BackupResult<PreflightCentralDirectory> {
    const EOCD_SIGNATURE: u32 = 0x0605_4b50;
    const CENTRAL_SIGNATURE: u32 = 0x0201_4b50;
    const LOCAL_SIGNATURE: u32 = 0x0403_4b50;
    const EOCD_MIN: usize = 22;
    const MAX_COMMENT: usize = u16::MAX as usize;

    if archive_size < EOCD_MIN as u64 {
        return Err(BackupError::rejected(
            "ZIP archive is shorter than an EOCD record",
        ));
    }
    let tail_len = usize::try_from(archive_size.min((EOCD_MIN + MAX_COMMENT) as u64))
        .map_err(|_| BackupError::rejected("ZIP tail length is not representable"))?;
    let tail_offset = archive_size - tail_len as u64;
    let tail = read_exact_at(file, tail_offset, tail_len, "ZIP end record")?;
    // `.tqb` 备份格式不允许携带 ZIP 归档注释或未声明尾随字节，因此唯一合法 EOCD 必位于文件最后 22 字节
    // 且 `comment_len == 0`（其后零字节，上游 zip-8.6.0 逆向扫描第 0 步即命中此处）；
    // 同时在 `0..eocd_index` 中拒绝恰好包裹至 EOF 的外层嵌套 EOCD（end == tail_len），
    // 既杜绝外层注释嵌套伪装，又避免压缩 SQLite/图片流偶然出现 `PK\x05\x06` 时误杀合法 `.tqb` 备份。
    let eocd_index = tail_len - EOCD_MIN;
    if le_u32(&tail, eocd_index) != EOCD_SIGNATURE || le_u16(&tail, eocd_index + 20) != 0 {
        let has_commented_eocd = (0..=tail_len - EOCD_MIN).rev().any(|index| {
            le_u32(&tail, index) == EOCD_SIGNATURE
                && le_u16(&tail, index + 20) != 0
                && index
                    .checked_add(EOCD_MIN)
                    .and_then(|value| value.checked_add(usize::from(le_u16(&tail, index + 20))))
                    == Some(tail_len)
        });
        if has_commented_eocd {
            return Err(BackupError::rejected(
                "ZIP archive comments are not supported by the .tqb backup format",
            ));
        }
        return Err(BackupError::rejected(
            "ZIP end-of-central-directory record is missing",
        ));
    }
    if (0..eocd_index).any(|cand| {
        le_u32(&tail, cand) == EOCD_SIGNATURE
            && cand
                .checked_add(EOCD_MIN)
                .and_then(|value| value.checked_add(usize::from(le_u16(&tail, cand + 20))))
                == Some(tail_len)
    }) {
        return Err(BackupError::rejected(
            "ZIP archive contains ambiguous nested EOCD signature",
        ));
    }
    let eocd_offset = tail_offset + eocd_index as u64;
    let disk_number = le_u16(&tail, eocd_index + 4);
    let central_disk = le_u16(&tail, eocd_index + 6);
    let entries_on_disk = le_u16(&tail, eocd_index + 8);
    let entry_count_u16 = le_u16(&tail, eocd_index + 10);
    let central_size_u32 = le_u32(&tail, eocd_index + 12);
    let central_offset_u32 = le_u32(&tail, eocd_index + 16);
    if disk_number != 0 || central_disk != 0 || entries_on_disk != entry_count_u16 {
        return Err(BackupError::rejected(
            "multi-disk ZIP archives are not supported",
        ));
    }
    if entry_count_u16 == u16::MAX || central_size_u32 == u32::MAX || central_offset_u32 == u32::MAX
    {
        return Err(BackupError::rejected(
            "ZIP64 archives are not supported by the W1 backup format",
        ));
    }
    let entry_count = usize::from(entry_count_u16);
    if entry_count == 0 {
        return Err(BackupError::rejected("backup ZIP contains no entries"));
    }
    if entry_count > limits.max_entries {
        return Err(BackupError::LimitExceeded {
            resource: "archive entries".to_owned(),
            limit: limits.max_entries as u64,
            actual: entry_count as u64,
        });
    }
    let central_size = u64::from(central_size_u32);
    let central_offset = u64::from(central_offset_u32);
    if central_size > limits.max_central_directory_bytes {
        return Err(BackupError::LimitExceeded {
            resource: "ZIP central directory".to_owned(),
            limit: limits.max_central_directory_bytes,
            actual: central_size,
        });
    }
    let central_end = central_offset
        .checked_add(central_size)
        .ok_or_else(|| BackupError::rejected("ZIP central-directory range overflows"))?;
    if central_end != eocd_offset {
        return Err(BackupError::rejected(
            "ZIP central directory is not contiguous with the end record",
        ));
    }
    let minimum_central = (entry_count as u64)
        .checked_mul(46)
        .ok_or_else(|| BackupError::rejected("ZIP entry count overflows"))?;
    if central_size < minimum_central {
        return Err(BackupError::rejected(
            "ZIP central directory is too small for its declared entry count",
        ));
    }

    file.seek(SeekFrom::Start(central_offset))
        .map_err(|error| BackupError::io("cannot seek to ZIP central directory", error))?;
    let mut central_cursor = central_offset;
    let mut raw_entries = Vec::with_capacity(entry_count);
    let mut decoded_names = Vec::with_capacity(entry_count);
    for _ in 0..entry_count {
        let mut fixed = [0u8; 46];
        file.read_exact(&mut fixed)
            .map_err(|error| BackupError::io("cannot read ZIP central-directory header", error))?;
        if le_u32(&fixed, 0) != CENTRAL_SIGNATURE {
            return Err(BackupError::rejected(
                "ZIP central-directory header signature is invalid",
            ));
        }
        let flags = le_u16(&fixed, 8);
        let compression_method = le_u16(&fixed, 10);
        let crc32 = le_u32(&fixed, 16);
        let compressed_u32 = le_u32(&fixed, 20);
        let uncompressed_u32 = le_u32(&fixed, 24);
        let name_len = usize::from(le_u16(&fixed, 28));
        let extra_len = usize::from(le_u16(&fixed, 30));
        let comment_len = usize::from(le_u16(&fixed, 32));
        let disk_start = le_u16(&fixed, 34);
        let local_offset_u32 = le_u32(&fixed, 42);
        // Version 1 archives are written by our seekable ZipWriter and only
        // use the UTF-8 filename bit. Reject every other general-purpose bit
        // before handing the archive to the ZIP library; this also covers
        // strong encryption, patched data and masked local headers.
        if flags & !0x0800 != 0 {
            return Err(BackupError::rejected(
                "ZIP entry uses unsupported encryption, descriptor or reserved flags",
            ));
        }
        if !matches!(compression_method, 0 | 8) {
            return Err(BackupError::rejected(format!(
                "unsupported ZIP compression method {compression_method}"
            )));
        }
        if disk_start != 0
            || compressed_u32 == u32::MAX
            || uncompressed_u32 == u32::MAX
            || local_offset_u32 == u32::MAX
        {
            return Err(BackupError::rejected(
                "ZIP64 or multi-disk entry metadata is not supported",
            ));
        }
        if name_len == 0 || name_len > limits.max_path_bytes {
            return Err(BackupError::rejected(
                "ZIP entry filename length exceeds the configured limit",
            ));
        }
        let variable_len = name_len
            .checked_add(extra_len)
            .and_then(|value| value.checked_add(comment_len))
            .ok_or_else(|| BackupError::rejected("ZIP central header length overflows"))?;
        let next_cursor = central_cursor
            .checked_add(46)
            .and_then(|value| value.checked_add(variable_len as u64))
            .ok_or_else(|| BackupError::rejected("ZIP central-directory cursor overflows"))?;
        if next_cursor > central_end {
            return Err(BackupError::rejected(
                "ZIP central-directory entry extends past its declared range",
            ));
        }
        let mut name_bytes = vec![0u8; name_len];
        file.read_exact(&mut name_bytes)
            .map_err(|error| BackupError::io("cannot read ZIP entry filename", error))?;
        let name = decode_strict_zip_name(&name_bytes, flags)?;
        validate_archive_name(&name, limits)?;
        if extra_len > 0 {
            let mut extra = vec![0u8; extra_len];
            file.read_exact(&mut extra)
                .map_err(|error| BackupError::io("cannot read ZIP central extra field", error))?;
            validate_central_extra_fields(&extra)?;
        }
        if comment_len > 0 {
            file.seek(SeekFrom::Current(i64::try_from(comment_len).map_err(
                |_| BackupError::rejected("ZIP central comment is too large"),
            )?))
            .map_err(|error| BackupError::io("cannot skip ZIP central comment", error))?;
        }
        decoded_names.push(name.clone());
        raw_entries.push(RawCentralEntry {
            name,
            name_bytes,
            flags,
            compression_method,
            crc32,
            compressed_size: u64::from(compressed_u32),
            uncompressed_size: u64::from(uncompressed_u32),
            local_header_offset: u64::from(local_offset_u32),
        });
        central_cursor = next_cursor;
    }
    if central_cursor != central_end {
        return Err(BackupError::rejected(
            "ZIP central directory contains unparsed trailing data",
        ));
    }
    validate_no_path_collisions(decoded_names.iter().map(String::as_str))?;

    let mut local_spans = Vec::with_capacity(raw_entries.len());
    for entry in &raw_entries {
        let fixed = read_exact_at(file, entry.local_header_offset, 30, "ZIP local-file header")?;
        if le_u32(&fixed, 0) != LOCAL_SIGNATURE {
            return Err(BackupError::rejected(format!(
                "ZIP local header for {:?} has an invalid signature",
                entry.name
            )));
        }
        let local_flags = le_u16(&fixed, 6);
        let local_method = le_u16(&fixed, 8);
        let local_crc = le_u32(&fixed, 14);
        let local_compressed = le_u32(&fixed, 18);
        let local_uncompressed = le_u32(&fixed, 22);
        let local_name_len = usize::from(le_u16(&fixed, 26));
        let local_extra_len = usize::from(le_u16(&fixed, 28));
        if local_flags != entry.flags
            || local_method != entry.compression_method
            || local_crc != entry.crc32
            || u64::from(local_compressed) != entry.compressed_size
            || u64::from(local_uncompressed) != entry.uncompressed_size
            || local_name_len != entry.name_bytes.len()
        {
            return Err(BackupError::rejected(format!(
                "ZIP local and central metadata disagree for {:?}",
                entry.name
            )));
        }
        let name_offset = entry
            .local_header_offset
            .checked_add(30)
            .ok_or_else(|| BackupError::rejected("ZIP local name offset overflows"))?;
        let local_name = read_exact_at(file, name_offset, local_name_len, "ZIP local filename")?;
        if local_name != entry.name_bytes {
            return Err(BackupError::rejected(format!(
                "ZIP local filename differs from central filename {:?}",
                entry.name
            )));
        }
        let data_start = name_offset
            .checked_add(local_name_len as u64)
            .and_then(|value| value.checked_add(local_extra_len as u64))
            .ok_or_else(|| BackupError::rejected("ZIP local data offset overflows"))?;
        let data_end = data_start
            .checked_add(entry.compressed_size)
            .ok_or_else(|| BackupError::rejected("ZIP compressed data range overflows"))?;
        if data_end > central_offset {
            return Err(BackupError::rejected(format!(
                "ZIP data for {:?} overlaps the central directory",
                entry.name
            )));
        }
        local_spans.push((entry.local_header_offset, data_end, entry.name.as_str()));
    }
    local_spans.sort_by_key(|span| span.0);
    let mut expected_start = 0u64;
    for (start, end, name) in local_spans {
        if start != expected_start || end < start {
            return Err(BackupError::rejected(format!(
                "ZIP local entry {:?} overlaps another entry or leaves hidden data",
                name
            )));
        }
        expected_start = end;
    }
    if expected_start != central_offset {
        return Err(BackupError::rejected(
            "ZIP contains hidden data between local entries and the central directory",
        ));
    }
    Ok(PreflightCentralDirectory {
        central_directory_offset: central_offset,
        entries: raw_entries,
    })
}

fn decode_strict_zip_name(bytes: &[u8], flags: u16) -> BackupResult<String> {
    if flags & 0x0800 == 0 && bytes.iter().any(|byte| !byte.is_ascii()) {
        return Err(BackupError::rejected(
            "non-ASCII ZIP filenames must use the UTF-8 flag",
        ));
    }
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| BackupError::rejected("ZIP entry filename is not valid UTF-8"))
}

fn hash_open_file(file: &mut File, limit: u64, context: &str) -> BackupResult<(u64, String)> {
    file.seek(SeekFrom::Start(0))
        .map_err(|error| BackupError::io(format!("cannot rewind {context}"), error))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|error| BackupError::io(format!("cannot hash {context}"), error))?;
        if count == 0 {
            break;
        }
        total = total.saturating_add(count as u64);
        if total > limit {
            return Err(BackupError::LimitExceeded {
                resource: context.to_owned(),
                limit,
                actual: total,
            });
        }
        hasher.update(&buffer[..count]);
    }
    Ok((total, lower_hex(&hasher.finalize())))
}

fn verify_archive_unchanged(
    mut file: File,
    expected_size: u64,
    expected_hash: &str,
    limits: &BackupLimits,
) -> BackupResult<()> {
    let (actual_size, actual_hash) =
        hash_open_file(&mut file, limits.max_archive_bytes, "backup archive")?;
    if actual_size != expected_size || actual_hash != expected_hash {
        return Err(BackupError::integrity(
            "backup archive",
            "archive bytes changed while validation or extraction was running",
        ));
    }
    Ok(())
}

fn cleanup_after_failed_extraction(staging_root: &Path, original: BackupError) -> BackupError {
    match cleanup_staging(staging_root) {
        Ok(()) => original,
        Err(cleanup) => BackupError::rejected(format!(
            "{original}; restore staging cleanup also failed and the directory must be treated as dirty: {cleanup}"
        )),
    }
}

fn read_exact_at(
    file: &mut File,
    offset: u64,
    length: usize,
    context: &str,
) -> BackupResult<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| BackupError::io(format!("cannot seek to {context}"), error))?;
    let mut bytes = vec![0u8; length];
    file.read_exact(&mut bytes)
        .map_err(|error| BackupError::io(format!("cannot read {context}"), error))?;
    Ok(bytes)
}

fn le_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn le_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn compression_method_matches_raw(method: zip::CompressionMethod, raw_code: u16) -> bool {
    matches!(
        (raw_code, method),
        (0, zip::CompressionMethod::Stored) | (8, zip::CompressionMethod::Deflated)
    )
}

fn validate_archive<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    archive_size: u64,
    archive_hash: String,
    preflight: &PreflightCentralDirectory,
    limits: &BackupLimits,
) -> BackupResult<ValidatedArchive> {
    let raw_entries = &preflight.entries;
    if archive.len() > limits.max_entries {
        return Err(BackupError::LimitExceeded {
            resource: "archive entries".to_owned(),
            limit: limits.max_entries as u64,
            actual: archive.len() as u64,
        });
    }
    if archive.offset() != 0 {
        return Err(BackupError::rejected("data appears before the ZIP archive"));
    }
    if archive.central_directory_start() != preflight.central_directory_offset {
        return Err(BackupError::rejected(
            "ZIP archive central directory start disagrees with preflight inspection",
        ));
    }
    if archive.len() != raw_entries.len() {
        return Err(BackupError::rejected(
            "ZIP archive entry count disagrees with preflight central directory",
        ));
    }
    let mut entries = BTreeMap::new();
    let mut names = Vec::with_capacity(archive.len());
    let mut total_uncompressed = 0u64;
    let mut payload_uncompressed = 0u64;
    for (index, raw) in raw_entries.iter().enumerate() {
        let file = archive.by_index_raw(index)?;
        // 核对 `zip` 解析出的每个条目元数据（含压缩方式）与 `preflight_standard_zip` 逐字节扫描结果完全一致，
        // 彻底杜绝任何由 extra 字段、次级 EOCD 或其他特性引发的 Parser Differential / 重叠 / 隐藏数据绕过。
        if file.name_raw() != raw.name_bytes.as_slice()
            || file.name() != raw.name
            || file.header_start() != raw.local_header_offset
            || file.compressed_size() != raw.compressed_size
            || file.size() != raw.uncompressed_size
            || file.crc32() != raw.crc32
            || !compression_method_matches_raw(file.compression(), raw.compression_method)
        {
            return Err(BackupError::rejected(format!(
                "ZIP archive entry metadata disagrees with preflight central directory for {:?}",
                raw.name
            )));
        }
        let name = file.name().to_owned();
        validate_archive_name(&name, limits)?;
        if file.is_dir() {
            return Err(BackupError::rejected(format!(
                "directory entries are not part of the .tqb format: {name:?}"
            )));
        }
        if file.encrypted() {
            return Err(BackupError::rejected(format!(
                "encrypted backup entries are not supported: {name:?}"
            )));
        }
        if file.is_symlink() {
            return Err(BackupError::rejected(format!(
                "symbolic links are not allowed in backups: {name:?}"
            )));
        }
        let size = file.size();
        let compressed_size = file.compressed_size();
        if size > limits.max_entry_bytes && name != MANIFEST_PATH {
            return Err(BackupError::LimitExceeded {
                resource: name,
                limit: limits.max_entry_bytes,
                actual: size,
            });
        }
        if name == MANIFEST_PATH && size > limits.max_manifest_bytes {
            return Err(BackupError::LimitExceeded {
                resource: MANIFEST_PATH.to_owned(),
                limit: limits.max_manifest_bytes,
                actual: size,
            });
        }
        if compressed_size > 0
            && size >= 1024 * 1024
            && size / compressed_size > limits.max_compression_ratio
        {
            return Err(BackupError::rejected(format!(
                "suspicious compression ratio for {name:?}"
            )));
        }
        total_uncompressed = total_uncompressed.saturating_add(size);
        if total_uncompressed
            > limits
                .max_total_uncompressed_bytes
                .saturating_add(limits.max_manifest_bytes)
        {
            return Err(BackupError::LimitExceeded {
                resource: "total uncompressed archive".to_owned(),
                limit: limits
                    .max_total_uncompressed_bytes
                    .saturating_add(limits.max_manifest_bytes),
                actual: total_uncompressed,
            });
        }
        if name != MANIFEST_PATH {
            payload_uncompressed = payload_uncompressed.saturating_add(size);
            if payload_uncompressed > limits.max_total_uncompressed_bytes {
                return Err(BackupError::LimitExceeded {
                    resource: "total backup payload".to_owned(),
                    limit: limits.max_total_uncompressed_bytes,
                    actual: payload_uncompressed,
                });
            }
        }
        drop(file);
        names.push(name.clone());
        if entries
            .insert(name.clone(), EntryMetadata { index, name, size })
            .is_some()
        {
            return Err(BackupError::rejected(
                "archive contains duplicate entry names",
            ));
        }
    }
    validate_no_path_collisions(names.iter().map(String::as_str))?;

    let manifest_entry = entries.get(MANIFEST_PATH).ok_or_else(|| {
        BackupError::rejected(format!("required entry {MANIFEST_PATH:?} is missing"))
    })?;
    let manifest_bytes = read_entry_bytes(
        archive,
        manifest_entry.index,
        limits.max_manifest_bytes,
        MANIFEST_PATH,
    )?;
    let manifest_hash = lower_hex(&Sha256::digest(&manifest_bytes));
    let manifest: BackupManifest = serde_json::from_slice(&manifest_bytes)?;
    validate_manifest(&manifest, &entries, limits)?;

    let manifest_by_path = manifest
        .files
        .iter()
        .map(|item| (item.path.as_str(), item))
        .collect::<BTreeMap<_, _>>();
    let mut payload_size = 0u64;
    for (name, entry) in &entries {
        if name == MANIFEST_PATH {
            continue;
        }
        let declared = manifest_by_path
            .get(name.as_str())
            .ok_or_else(|| BackupError::integrity(name, "entry is not declared by the manifest"))?;
        let (actual_size, actual_hash) =
            hash_entry(archive, entry.index, limits.max_entry_bytes, name)?;
        if actual_size != declared.size_bytes || actual_size != entry.size {
            return Err(BackupError::integrity(
                name,
                format!(
                    "size mismatch: manifest {}, ZIP {}, actual {}",
                    declared.size_bytes, entry.size, actual_size
                ),
            ));
        }
        if actual_hash != declared.sha256_hex {
            return Err(BackupError::integrity(name, "SHA-256 hash does not match"));
        }
        payload_size = payload_size.saturating_add(actual_size);
        if payload_size > limits.max_total_uncompressed_bytes {
            return Err(BackupError::LimitExceeded {
                resource: "total verified backup payload".to_owned(),
                limit: limits.max_total_uncompressed_bytes,
                actual: payload_size,
            });
        }
    }

    Ok(ValidatedArchive {
        inspection: BackupInspection {
            payload_file_count: manifest.files.len(),
            manifest,
            manifest_sha256_hex: manifest_hash,
            archive_sha256_hex: archive_hash,
            archive_size_bytes: archive_size,
            payload_size_bytes: payload_size,
        },
        entries,
    })
}

fn validate_manifest(
    manifest: &BackupManifest,
    entries: &BTreeMap<String, EntryMetadata>,
    limits: &BackupLimits,
) -> BackupResult<()> {
    if manifest.format != BACKUP_FORMAT {
        return Err(BackupError::rejected(format!(
            "manifest format is {:?}, expected {:?}",
            manifest.format, BACKUP_FORMAT
        )));
    }
    if manifest.version != BACKUP_FORMAT_VERSION {
        return Err(BackupError::UnsupportedVersion {
            found: manifest.version,
            supported: BACKUP_FORMAT_VERSION,
        });
    }
    if manifest.application_version.trim().is_empty() {
        return Err(BackupError::rejected(
            "manifest application version is empty",
        ));
    }
    Uuid::parse_str(&manifest.database_uuid)
        .map_err(|_| BackupError::rejected("manifest database UUID is invalid"))?;
    if manifest.files.len().saturating_add(1) != entries.len() {
        return Err(BackupError::rejected(
            "manifest file count does not match the ZIP payload",
        ));
    }
    let mut paths = BTreeSet::new();
    let mut database_count = 0usize;
    for item in &manifest.files {
        validate_archive_name(&item.path, limits)?;
        if item.path == MANIFEST_PATH {
            return Err(BackupError::rejected(
                "manifest cannot list itself as a payload file",
            ));
        }
        if !paths.insert(item.path.clone()) {
            return Err(BackupError::rejected(format!(
                "manifest declares duplicate path {:?}",
                item.path
            )));
        }
        let expected_role = classify_payload_path(&item.path)?;
        if expected_role != item.role {
            return Err(BackupError::rejected(format!(
                "manifest role does not match path {:?}",
                item.path
            )));
        }
        if item.role == BackupFileRole::Database {
            database_count += 1;
        }
        if item.size_bytes > limits.max_entry_bytes {
            return Err(BackupError::LimitExceeded {
                resource: item.path.clone(),
                limit: limits.max_entry_bytes,
                actual: item.size_bytes,
            });
        }
        validate_sha256_hex(&item.sha256_hex)
            .map_err(|reason| BackupError::integrity(&item.path, reason))?;
        let entry = entries.get(&item.path).ok_or_else(|| {
            BackupError::integrity(&item.path, "manifest entry is missing from ZIP archive")
        })?;
        if entry.size != item.size_bytes {
            return Err(BackupError::integrity(
                &item.path,
                "manifest size does not match ZIP metadata",
            ));
        }
    }
    if database_count != 1 || !paths.contains(DATABASE_ARCHIVE_PATH) {
        return Err(BackupError::rejected(format!(
            "manifest must contain exactly one database at {DATABASE_ARCHIVE_PATH:?}"
        )));
    }
    Ok(())
}

fn classify_payload_path(path: &str) -> BackupResult<BackupFileRole> {
    if path == DATABASE_ARCHIVE_PATH {
        Ok(BackupFileRole::Database)
    } else if path.starts_with("resources/") && path.len() > "resources/".len() {
        Ok(BackupFileRole::Resource)
    } else if path.starts_with("templates/") && path.len() > "templates/".len() {
        Ok(BackupFileRole::Template)
    } else {
        Err(BackupError::rejected(format!(
            "unknown backup payload path {path:?}"
        )))
    }
}

fn read_entry_bytes<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    limit: u64,
    name: &str,
) -> BackupResult<Vec<u8>> {
    let mut file = archive.by_index(index)?;
    let mut bytes = Vec::with_capacity(usize::try_from(file.size().min(limit)).unwrap_or(0));
    file.by_ref()
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| BackupError::io(format!("cannot read archive entry {name:?}"), error))?;
    if bytes.len() as u64 > limit {
        return Err(BackupError::LimitExceeded {
            resource: name.to_owned(),
            limit,
            actual: bytes.len() as u64,
        });
    }
    Ok(bytes)
}

fn hash_entry<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    limit: u64,
    name: &str,
) -> BackupResult<(u64, String)> {
    let mut file = archive.by_index(index)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        let count = file.read(&mut buffer).map_err(|error| {
            BackupError::io(format!("cannot verify archive entry {name:?}"), error)
        })?;
        if count == 0 {
            break;
        }
        total = total.saturating_add(count as u64);
        if total > limit {
            return Err(BackupError::LimitExceeded {
                resource: name.to_owned(),
                limit,
                actual: total,
            });
        }
        hasher.update(&buffer[..count]);
    }
    Ok((total, lower_hex(&hasher.finalize())))
}

fn extract_validated_archive<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    validated: &ValidatedArchive,
    root: &Path,
    limits: &BackupLimits,
) -> BackupResult<()> {
    let manifest_entry = validated
        .entries
        .get(MANIFEST_PATH)
        .ok_or_else(|| BackupError::rejected("validated archive unexpectedly lost its manifest"))?;
    extract_entry(
        archive,
        manifest_entry,
        root,
        limits.max_manifest_bytes,
        Some(&validated.inspection.manifest_sha256_hex),
    )?;

    let declared = validated
        .inspection
        .manifest
        .files
        .iter()
        .map(|item| (item.path.as_str(), item))
        .collect::<BTreeMap<_, _>>();
    for (path, item) in declared {
        let entry = validated
            .entries
            .get(path)
            .ok_or_else(|| BackupError::integrity(path, "validated payload entry disappeared"))?;
        extract_entry(
            archive,
            entry,
            root,
            limits.max_entry_bytes,
            Some(&item.sha256_hex),
        )?;
    }
    Ok(())
}

fn extract_entry<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    entry: &EntryMetadata,
    root: &Path,
    limit: u64,
    expected_hash: Option<&str>,
) -> BackupResult<()> {
    let destination = archive_name_to_path(root, &entry.name);
    ensure_safe_parent(root, &destination)?;
    if path_exists(&destination)? {
        return Err(BackupError::rejected(format!(
            "restore destination already exists: {}",
            destination.display()
        )));
    }
    let mut source = archive.by_index(entry.index)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&destination)
        .map_err(|error| {
            BackupError::io(
                format!("cannot create restored file {}", destination.display()),
                error,
            )
        })?;
    let canonical_destination = fs::canonicalize(&destination).map_err(|error| {
        BackupError::io(
            format!(
                "cannot verify newly created restored file {}",
                destination.display()
            ),
            error,
        )
    })?;
    let created_metadata = fs::symlink_metadata(&destination).map_err(|error| {
        BackupError::io(
            format!(
                "cannot inspect newly created restored file {}",
                destination.display()
            ),
            error,
        )
    })?;
    if !canonical_destination.starts_with(root)
        || is_symlink_or_reparse_point(&created_metadata)
        || !created_metadata.is_file()
    {
        return Err(BackupError::rejected(format!(
            "restored file resolved outside the staging directory: {}",
            destination.display()
        )));
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        let count = source
            .read(&mut buffer)
            .map_err(|error| BackupError::io(format!("cannot extract {:?}", entry.name), error))?;
        if count == 0 {
            break;
        }
        total = total.saturating_add(count as u64);
        if total > limit {
            return Err(BackupError::LimitExceeded {
                resource: entry.name.clone(),
                limit,
                actual: total,
            });
        }
        hasher.update(&buffer[..count]);
        output.write_all(&buffer[..count]).map_err(|error| {
            BackupError::io(
                format!("cannot write restored file {}", destination.display()),
                error,
            )
        })?;
    }
    if total != entry.size {
        return Err(BackupError::integrity(
            &entry.name,
            "extracted size changed after archive validation",
        ));
    }
    let actual_hash = lower_hex(&hasher.finalize());
    if expected_hash.is_some_and(|expected| expected != actual_hash) {
        return Err(BackupError::integrity(
            &entry.name,
            "extracted SHA-256 changed after archive validation",
        ));
    }
    output.flush().map_err(|error| {
        BackupError::io(
            format!("cannot flush restored file {}", destination.display()),
            error,
        )
    })?;
    output.sync_all().map_err(|error| {
        BackupError::io(
            format!("cannot sync restored file {}", destination.display()),
            error,
        )
    })?;
    Ok(())
}

fn validate_sha256_hex(value: &str) -> Result<(), &'static str> {
    if value.len() != 64 {
        return Err("SHA-256 must contain exactly 64 hexadecimal characters");
    }
    if value
        .bytes()
        .any(|byte| !byte.is_ascii_digit() && !(b'a'..=b'f').contains(&byte))
    {
        return Err("SHA-256 must be lowercase hexadecimal");
    }
    Ok(())
}

fn path_exists(path: &Path) -> BackupResult<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(BackupError::io(
            format!("cannot inspect path {}", path.display()),
            error,
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    struct TestWorkspace(PathBuf);

    impl TestWorkspace {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("zhitiku-backup-test-{}", Uuid::now_v7()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn path(&self, value: &str) -> PathBuf {
            self.0.join(value)
        }
    }

    impl Drop for TestWorkspace {
        fn drop(&mut self) {
            if self
                .0
                .file_name()
                .and_then(|value| value.to_str())
                .is_some_and(|value| value.starts_with("zhitiku-backup-test-"))
            {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }

    fn request(workspace: &TestWorkspace) -> CreateBackupRequest {
        let database = workspace.path("snapshot.sqlite3");
        let resources = workspace.path("source-resources");
        let templates = workspace.path("source-templates");
        fs::write(&database, b"sqlite snapshot").unwrap();
        fs::create_dir(&resources).unwrap();
        fs::create_dir(&templates).unwrap();
        fs::create_dir(resources.join("images")).unwrap();
        fs::create_dir(resources.join(".staging")).unwrap();
        fs::write(resources.join("images/a.png"), b"image bytes").unwrap();
        fs::write(resources.join(".staging/incomplete.bin"), b"temporary").unwrap();
        fs::write(templates.join("template.docx"), b"docx bytes").unwrap();
        fs::write(
            templates.join(".zt-import-018f4c1a-1234-7abc-8def-0123456789ab.partial"),
            b"temporary",
        )
        .unwrap();
        fs::write(
            templates.join(".zt-delete-018f4c1a-1234-7abc-8def-0123456789ab.tombstone"),
            b"temporary",
        )
        .unwrap();
        CreateBackupRequest {
            output_path: workspace.path("complete.tqb"),
            database_snapshot_path: database,
            resources_dir: Some(resources),
            templates_dir: Some(templates),
            metadata: super::super::BackupMetadata {
                application_version: "0.1.0".to_owned(),
                database_schema_version: 8,
                database_uuid: Uuid::now_v7().to_string(),
            },
        }
    }

    #[test]
    fn creates_inspects_and_extracts_a_complete_backup() {
        let workspace = TestWorkspace::new();
        let request = request(&workspace);
        let created = create_backup(&request, &BackupLimits::default()).unwrap();
        assert_eq!(created.inspection.payload_file_count, 3);

        let inspected = inspect_backup(&request.output_path, &BackupLimits::default()).unwrap();
        assert_eq!(inspected.manifest.database_schema_version, 8);
        assert_eq!(inspected.payload_file_count, 3);

        let staging = workspace.path("staging");
        fs::create_dir(&staging).unwrap();
        let extracted =
            extract_backup(&request.output_path, &staging, &BackupLimits::default()).unwrap();
        assert_eq!(
            fs::read(extracted.database_path).unwrap(),
            b"sqlite snapshot"
        );
        assert_eq!(
            fs::read(extracted.resources_dir.unwrap().join("images/a.png")).unwrap(),
            b"image bytes"
        );
        assert_eq!(
            fs::read(extracted.templates_dir.unwrap().join("template.docx")).unwrap(),
            b"docx bytes"
        );
    }

    #[test]
    fn rejects_path_traversal_and_duplicate_names() {
        let workspace = TestWorkspace::new();
        let traversal = workspace.path("traversal.tqb");
        write_raw_zip(&traversal, &["../escape", MANIFEST_PATH], b"{}");
        assert!(inspect_backup(&traversal, &BackupLimits::default()).is_err());

        let duplicate = workspace.path("duplicate.tqb");
        write_duplicate_name_zip(&duplicate);
        assert!(inspect_backup(&duplicate, &BackupLimits::default()).is_err());
    }

    #[test]
    fn rejects_a_manifest_with_a_tampered_hash() {
        let workspace = TestWorkspace::new();
        let path = workspace.path("tampered.tqb");
        let manifest = BackupManifest {
            format: BACKUP_FORMAT.to_owned(),
            version: BACKUP_FORMAT_VERSION,
            created_at_unix_ms: 1,
            application_version: "0.1.0".to_owned(),
            database_schema_version: 8,
            database_uuid: Uuid::now_v7().to_string(),
            files: vec![BackupManifestFile {
                path: DATABASE_ARCHIVE_PATH.to_owned(),
                role: BackupFileRole::Database,
                size_bytes: 4,
                sha256_hex: "0".repeat(64),
            }],
        };
        let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
        let file = File::create(&path).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        writer.start_file(DATABASE_ARCHIVE_PATH, options).unwrap();
        writer.write_all(b"data").unwrap();
        writer.start_file(MANIFEST_PATH, options).unwrap();
        writer.write_all(&manifest_bytes).unwrap();
        writer.finish().unwrap();

        assert!(matches!(
            inspect_backup(&path, &BackupLimits::default()),
            Err(BackupError::Integrity { .. })
        ));
    }

    #[test]
    fn rejects_unsupported_general_purpose_flags_before_zip_indexing() {
        let workspace = TestWorkspace::new();
        let request = request(&workspace);
        create_backup(&request, &BackupLimits::default()).unwrap();
        let mut bytes = fs::read(&request.output_path).unwrap();
        let local = bytes
            .windows(4)
            .position(|window| window == [0x50, 0x4b, 0x03, 0x04])
            .unwrap();
        let central = bytes
            .windows(4)
            .position(|window| window == [0x50, 0x4b, 0x01, 0x02])
            .unwrap();
        bytes[local + 6..local + 8].copy_from_slice(&0x0040u16.to_le_bytes());
        bytes[central + 8..central + 10].copy_from_slice(&0x0040u16.to_le_bytes());
        fs::write(&request.output_path, bytes).unwrap();

        assert!(matches!(
            inspect_backup(&request.output_path, &BackupLimits::default()),
            Err(BackupError::Rejected { .. })
        ));
    }

    #[test]
    fn enforces_per_entry_creation_limit_and_removes_partial_file() {
        let workspace = TestWorkspace::new();
        let request = request(&workspace);
        let limits = BackupLimits {
            max_entry_bytes: 4,
            ..BackupLimits::default()
        };
        assert!(matches!(
            create_backup(&request, &limits),
            Err(BackupError::LimitExceeded { .. })
        ));
        assert!(!request.output_path.exists());
        assert!(
            fs::read_dir(&workspace.0)
                .unwrap()
                .filter_map(Result::ok)
                .all(|entry| !entry.file_name().to_string_lossy().contains(".partial"))
        );
    }

    fn write_raw_zip(path: &Path, names: &[&str], manifest: &[u8]) {
        let cursor = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(cursor);
        let options = SimpleFileOptions::default();
        for name in names {
            writer.start_file(*name, options).unwrap();
            if *name == MANIFEST_PATH {
                writer.write_all(manifest).unwrap();
            } else {
                writer.write_all(b"data").unwrap();
            }
        }
        let bytes = writer.finish().unwrap().into_inner();
        fs::write(path, bytes).unwrap();
    }

    fn write_duplicate_name_zip(path: &Path) {
        const SECOND_NAME: &str = "database/zhitiku.sqlite4";
        debug_assert_eq!(SECOND_NAME.len(), DATABASE_ARCHIVE_PATH.len());
        let cursor = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(cursor);
        let options = SimpleFileOptions::default();
        for name in [DATABASE_ARCHIVE_PATH, SECOND_NAME, MANIFEST_PATH] {
            writer.start_file(name, options).unwrap();
            writer.write_all(b"data").unwrap();
        }
        let mut bytes = writer.finish().unwrap().into_inner();
        let needle = SECOND_NAME.as_bytes();
        let replacement = DATABASE_ARCHIVE_PATH.as_bytes();
        let offsets = bytes
            .windows(needle.len())
            .enumerate()
            .filter_map(|(index, window)| (window == needle).then_some(index))
            .collect::<Vec<_>>();
        assert_eq!(
            offsets.len(),
            2,
            "local and central names must both be patched"
        );
        for offset in offsets {
            bytes[offset..offset + replacement.len()].copy_from_slice(replacement);
        }
        fs::write(path, bytes).unwrap();
    }

    fn crc32_ieee(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    fn rewrite_tqb_central_directory<F>(bytes: &[u8], mut mutate_entry: F) -> Vec<u8>
    where
        F: FnMut(usize, &[u8], &mut [u8; 46], u64, u64, u64, &mut Vec<u8>),
    {
        let eocd_pos = (0..=bytes.len() - 22)
            .rev()
            .find(|&pos| {
                le_u32(bytes, pos) == 0x0605_4b50
                    && pos + 22 + usize::from(le_u16(bytes, pos + 20)) == bytes.len()
            })
            .expect("valid .tqb must contain EOCD");
        let entry_count = usize::from(le_u16(bytes, eocd_pos + 10));
        let orig_cd_size = usize::try_from(le_u32(bytes, eocd_pos + 12)).unwrap();
        let orig_cd_offset = usize::try_from(le_u32(bytes, eocd_pos + 16)).unwrap();

        let mut out = Vec::with_capacity(bytes.len() + 256);
        out.extend_from_slice(&bytes[..orig_cd_offset]);

        let new_cd_offset = out.len();
        let mut cursor = orig_cd_offset;
        for index in 0..entry_count {
            assert_eq!(le_u32(bytes, cursor), 0x0201_4b50);
            let mut fixed = [0u8; 46];
            fixed.copy_from_slice(&bytes[cursor..cursor + 46]);
            let comp = u64::from(le_u32(&fixed, 20));
            let uncomp = u64::from(le_u32(&fixed, 24));
            let name_len = usize::from(le_u16(&fixed, 28));
            let extra_len = usize::from(le_u16(&fixed, 30));
            let comment_len = usize::from(le_u16(&fixed, 32));
            let local_offset = u64::from(le_u32(&fixed, 42));

            let name_start = cursor + 46;
            let extra_start = name_start + name_len;
            let comment_start = extra_start + extra_len;
            let next_cursor = comment_start + comment_len;

            let name_bytes = &bytes[name_start..extra_start];
            let mut extra = bytes[extra_start..comment_start].to_vec();
            mutate_entry(
                index,
                name_bytes,
                &mut fixed,
                uncomp,
                comp,
                local_offset,
                &mut extra,
            );
            fixed[30..32].copy_from_slice(&u16::try_from(extra.len()).unwrap().to_le_bytes());

            out.extend_from_slice(&fixed);
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&extra);
            out.extend_from_slice(&bytes[comment_start..next_cursor]);
            cursor = next_cursor;
        }
        assert_eq!(cursor, orig_cd_offset + orig_cd_size);

        let new_cd_size = out.len() - new_cd_offset;
        let mut eocd = bytes[eocd_pos..].to_vec();
        eocd[12..16].copy_from_slice(&u32::try_from(new_cd_size).unwrap().to_le_bytes());
        eocd[16..20].copy_from_slice(&u32::try_from(new_cd_offset).unwrap().to_le_bytes());
        out.extend_from_slice(&eocd);
        out
    }

    #[test]
    fn rejects_tqb_central_extra_parser_differentials_and_verifies_valid_backup() {
        let workspace = TestWorkspace::new();
        let request = request(&workspace);
        create_backup(&request, &BackupLimits::default()).unwrap();
        let valid_bytes = fs::read(&request.output_path).unwrap();

        // 1. 合法 .tqb 正常通过 inspect_backup 与 extract_backup
        let inspected = inspect_backup(&request.output_path, &BackupLimits::default())
            .expect("合法 .tqb 必须通过 inspect_backup");
        assert_eq!(inspected.payload_file_count, 3);
        let valid_staging = workspace.path("valid-staging");
        fs::create_dir(&valid_staging).unwrap();
        let extracted = extract_backup(
            &request.output_path,
            &valid_staging,
            &BackupLimits::default(),
        )
        .expect("合法 .tqb 必须通过 extract_backup");
        assert_eq!(
            fs::read(&extracted.database_path).unwrap(),
            b"sqlite snapshot"
        );

        // 读取第 0 条目的真实偏移与压缩长度，用于构造 0x0001 重叠重定向样本
        let (entry0_offset, entry0_comp, entry0_uncomp) = {
            let mut archive = ZipArchive::new(Cursor::new(&valid_bytes)).unwrap();
            let file = archive.by_index_raw(0).unwrap();
            (file.header_start(), file.compressed_size(), file.size())
        };

        // 2. 中央目录附加 24B 0x0001（伪造 compressed_size / local_header_offset 重叠重定向）
        //    -> inspect_backup 与 extract_backup 均必须明确拒收
        let forged_zip64_bytes = rewrite_tqb_central_directory(
            &valid_bytes,
            |index, _name, _fixed, _uncomp, _comp, _offset, extra| {
                if index == 1 {
                    extra.extend_from_slice(&0x0001u16.to_le_bytes());
                    extra.extend_from_slice(&24u16.to_le_bytes());
                    extra.extend_from_slice(&entry0_uncomp.to_le_bytes());
                    extra.extend_from_slice(&entry0_comp.to_le_bytes());
                    extra.extend_from_slice(&entry0_offset.to_le_bytes());
                }
            },
        );
        // 实证该样本在 zip-8.6.0 下确实触发了重叠重定向 Parser Differential
        {
            let mut archive = ZipArchive::new(Cursor::new(&forged_zip64_bytes)).unwrap();
            let redirected = archive.by_index_raw(1).unwrap();
            assert_eq!(
                redirected.header_start(),
                entry0_offset,
                "zip-8.6.0 会采信 24B 0x0001 将条目 1 重定向到条目 0 的本地头"
            );
            assert_eq!(redirected.compressed_size(), entry0_comp);
        }
        let forged_zip64_path = workspace.path("forged-zip64-extra.tqb");
        fs::write(&forged_zip64_path, &forged_zip64_bytes).unwrap();
        let err = inspect_backup(&forged_zip64_path, &BackupLimits::default())
            .expect_err("带 0x0001 子块的 .tqb 必须被 inspect_backup 拒收");
        assert!(
            matches!(&err, BackupError::Rejected(reason) if reason.contains("0x0001")),
            "期望 Rejected(0x0001)，实际：{err:?}"
        );
        let zip64_staging = workspace.path("zip64-staging");
        fs::create_dir(&zip64_staging).unwrap();
        let err = extract_backup(&forged_zip64_path, &zip64_staging, &BackupLimits::default())
            .expect_err("带 0x0001 子块的 .tqb 必须被 extract_backup 拒收");
        assert!(
            matches!(&err, BackupError::Rejected(reason) if reason.contains("0x0001")),
            "期望 Rejected(0x0001)，实际：{err:?}"
        );

        // 3. 中央目录附加 0x7075（Info-ZIP UnicodePath 覆写文件名）
        //    -> inspect_backup 与 extract_backup 均必须明确拒收
        let overridden_name = b"resources/images/overridden.png";
        let forged_unicode_bytes = rewrite_tqb_central_directory(
            &valid_bytes,
            |index, name_bytes, _fixed, _uncomp, _comp, _offset, extra| {
                if index == 1 {
                    let crc = crc32_ieee(name_bytes);
                    let block_len = u16::try_from(1 + 4 + overridden_name.len()).unwrap();
                    extra.extend_from_slice(&0x7075u16.to_le_bytes());
                    extra.extend_from_slice(&block_len.to_le_bytes());
                    extra.push(1u8); // Info-ZIP UnicodePath version
                    extra.extend_from_slice(&crc.to_le_bytes());
                    extra.extend_from_slice(overridden_name);
                }
            },
        );
        // 实证该样本在 zip-8.6.0 下确实用 0x7075 覆写了文件名
        {
            let mut archive = ZipArchive::new(Cursor::new(&forged_unicode_bytes)).unwrap();
            let file = archive.by_index_raw(1).unwrap();
            assert_eq!(
                file.name(),
                "resources/images/overridden.png",
                "zip-8.6.0 会采信合法 CRC32 的 0x7075 覆写文件名"
            );
        }
        let forged_unicode_path = workspace.path("forged-unicode-path.tqb");
        fs::write(&forged_unicode_path, &forged_unicode_bytes).unwrap();
        let err = inspect_backup(&forged_unicode_path, &BackupLimits::default())
            .expect_err("带 0x7075 子块的 .tqb 必须被 inspect_backup 拒收");
        assert!(
            matches!(&err, BackupError::Rejected(reason) if reason.contains("0x7075")),
            "期望 Rejected(0x7075)，实际：{err:?}"
        );
        let unicode_staging = workspace.path("unicode-staging");
        fs::create_dir(&unicode_staging).unwrap();
        let err = extract_backup(
            &forged_unicode_path,
            &unicode_staging,
            &BackupLimits::default(),
        )
        .expect_err("带 0x7075 子块的 .tqb 必须被 extract_backup 拒收");
        assert!(
            matches!(&err, BackupError::Rejected(reason) if reason.contains("0x7075")),
            "期望 Rejected(0x7075)，实际：{err:?}"
        );

        // 4. 截断或越界的中央目录 extra TLV 子块也必须被明确拒收
        let truncated_extra_bytes = rewrite_tqb_central_directory(
            &valid_bytes,
            |index, _name, _fixed, _uncomp, _comp, _offset, extra| {
                if index == 0 {
                    // 声明 data_size = 16 但实际只写入 2 字节，触发边界越界校验
                    extra.extend_from_slice(&0x5555u16.to_le_bytes());
                    extra.extend_from_slice(&16u16.to_le_bytes());
                    extra.extend_from_slice(&[0xaa, 0xbb]);
                }
            },
        );
        let truncated_extra_path = workspace.path("truncated-extra.tqb");
        fs::write(&truncated_extra_path, &truncated_extra_bytes).unwrap();
        assert!(matches!(
            inspect_backup(&truncated_extra_path, &BackupLimits::default()),
            Err(BackupError::Rejected { .. })
        ));

        // 5. 纵深防御：验证 validate_archive 对 preflight（含中央目录偏移与压缩方式）的严格核对
        let (mut archive, archive_size, archive_hash, preflight) =
            open_backup_archive(&request.output_path, &BackupLimits::default()).unwrap();
        let mut tampered_cd_offset = preflight.clone();
        tampered_cd_offset.central_directory_offset += 1;
        assert!(matches!(
            validate_archive(
                &mut archive,
                archive_size,
                archive_hash.clone(),
                &tampered_cd_offset,
                &BackupLimits::default(),
            ),
            Err(BackupError::Rejected { .. })
        ));
        let mut tampered_method = preflight.clone();
        tampered_method.entries[0].compression_method = 0; // 实际为 Deflated(8)
        assert!(matches!(
            validate_archive(
                &mut archive,
                archive_size,
                archive_hash.clone(),
                &tampered_method,
                &BackupLimits::default(),
            ),
            Err(BackupError::Rejected { .. })
        ));
        let mut tampered_entries = preflight.clone();
        tampered_entries.entries[0].local_header_offset += 1;
        assert!(matches!(
            validate_archive(
                &mut archive,
                archive_size,
                archive_hash.clone(),
                &tampered_entries,
                &BackupLimits::default(),
            ),
            Err(BackupError::Rejected { .. })
        ));
        let mut tampered_name_entries = preflight.clone();
        tampered_name_entries.entries[0].name_bytes = b"tampered/path".to_vec();
        assert!(matches!(
            validate_archive(
                &mut archive,
                archive_size,
                archive_hash.clone(),
                &tampered_name_entries,
                &BackupLimits::default(),
            ),
            Err(BackupError::Rejected { .. })
        ));
        let mut truncated_entries = preflight;
        truncated_entries.entries.pop();
        assert!(matches!(
            validate_archive(
                &mut archive,
                archive_size,
                archive_hash,
                &truncated_entries,
                &BackupLimits::default(),
            ),
            Err(BackupError::Rejected { .. })
        ));
    }

    #[test]
    fn rejects_tqb_archive_comment_and_nested_secondary_eocd_with_padding() {
        let workspace = TestWorkspace::new();
        let request = request(&workspace);
        create_backup(&request, &BackupLimits::default()).unwrap();
        let valid_bytes = fs::read(&request.output_path).unwrap();

        // 1. 携带非空注释的 .tqb 必须被明确拒收
        let mut commented = valid_bytes.clone();
        let eocd_pos = commented.len() - 22;
        let comment = b"unexpected comment";
        commented[eocd_pos + 20..eocd_pos + 22]
            .copy_from_slice(&u16::try_from(comment.len()).unwrap().to_le_bytes());
        commented.extend_from_slice(comment);
        let commented_path = workspace.path("commented.tqb");
        fs::write(&commented_path, &commented).unwrap();
        let err = inspect_backup(&commented_path, &BackupLimits::default())
            .expect_err("带归档注释的 .tqb 必须被拒收");
        assert!(
            matches!(&err, BackupError::Rejected(reason) if reason.contains("comments are not supported")),
            "{err:?}"
        );

        // 2. 真 EOCD 注释内嵌次级 EOCD_fake（comment_len = 0）+ 1 字节 0x00 填充：
        //    实证 zip-8.6.0 宽松逆向扫描会率先命中 EOCD_fake（把备份看成 0 条目），
        //    而 inspect_backup 与 extract_backup 必须在进入 ZipArchive::new 前直接拒收。
        let mut nested_padded = valid_bytes.clone();
        let real_eocd_pos = nested_padded.len() - 22;
        let mut fake_eocd = [0u8; 22];
        fake_eocd[0..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        nested_padded[real_eocd_pos + 20..real_eocd_pos + 22].copy_from_slice(&23u16.to_le_bytes());
        nested_padded.extend_from_slice(&fake_eocd);
        nested_padded.push(0x00);
        {
            let archive = ZipArchive::new(Cursor::new(&nested_padded)).unwrap();
            assert_eq!(
                archive.len(),
                0,
                "实证 zip-8.6.0 会优先命中注释内带 1B 填充的 EOCD_fake"
            );
        }
        let nested_path = workspace.path("nested-eocd.tqb");
        fs::write(&nested_path, &nested_padded).unwrap();
        assert!(matches!(
            inspect_backup(&nested_path, &BackupLimits::default()),
            Err(BackupError::Rejected { .. })
        ));
        let staging = workspace.path("nested-staging");
        fs::create_dir(&staging).unwrap();
        assert!(matches!(
            extract_backup(&nested_path, &staging, &BackupLimits::default()),
            Err(BackupError::Rejected { .. })
        ));

        // 3. 尾窗内真 EOCD 之前存在恰好包裹至 EOF 的外层嵌套 EOCD（cand + 22 + cand_comment == tail_len）
        //    -> 必须被 preflight_standard_zip 直接拒收。
        let outer_wrapping = rewrite_tqb_central_directory(
            &valid_bytes,
            |index, _name, _fixed, _uncomp, _comp, _offset, extra| {
                if index == 0 {
                    let mut inner_eocd = [0u8; 22];
                    inner_eocd[0..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
                    extra.extend_from_slice(&0x5555u16.to_le_bytes());
                    extra.extend_from_slice(&22u16.to_le_bytes());
                    extra.extend_from_slice(&inner_eocd);
                }
            },
        );
        let mut outer_wrapping = outer_wrapping;
        let inner_sig_pos = outer_wrapping
            .windows(4)
            .position(|w| w == [0x50, 0x4b, 0x05, 0x06])
            .expect("should find embedded EOCD signature");
        let wrapping_comment_len =
            u16::try_from(outer_wrapping.len() - inner_sig_pos - 22).unwrap();
        outer_wrapping[inner_sig_pos + 20..inner_sig_pos + 22]
            .copy_from_slice(&wrapping_comment_len.to_le_bytes());
        let inner_path = workspace.path("outer-wrapping-eocd.tqb");
        fs::write(&inner_path, &outer_wrapping).unwrap();
        let inner_err = inspect_backup(&inner_path, &BackupLimits::default())
            .expect_err("尾窗内含外层嵌套包裹 EOCD 的 .tqb 必须被拒收");
        assert!(
            matches!(&inner_err, BackupError::Rejected(reason) if reason.contains("nested EOCD")),
            "{inner_err:?}"
        );

        // 4. 备份尾窗内（真 EOCD 之前）偶然包含未包裹至 EOF 的字面量 PK\x05\x06 时，
        //    zip-8.6.0 逆向扫描第 0 步即命中末尾真 EOCD，inspect_backup 必须正常放行不得误杀合法 `.tqb` 备份。
        let benign_with_sig = rewrite_tqb_central_directory(
            &valid_bytes,
            |index, _name, _fixed, _uncomp, _comp, _offset, extra| {
                if index == 0 {
                    let mut inner_sig = [0u8; 22];
                    inner_sig[0..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
                    extra.extend_from_slice(&0x5555u16.to_le_bytes());
                    extra.extend_from_slice(&22u16.to_le_bytes());
                    extra.extend_from_slice(&inner_sig);
                }
            },
        );
        let benign_sig_path = workspace.path("benign-inner-sig.tqb");
        fs::write(&benign_sig_path, &benign_with_sig).unwrap();
        assert!(
            inspect_backup(&benign_sig_path, &BackupLimits::default()).is_ok(),
            "真 EOCD 之前偶然含非包裹字面量 PK\\x05\\x06 时不得误杀合法备份"
        );
    }

    #[test]
    fn validates_non_core_central_extra_fields_in_tqb_backups() {
        let workspace = TestWorkspace::new();
        let request = request(&workspace);
        create_backup(&request, &BackupLimits::default()).unwrap();
        let valid_bytes = fs::read(&request.output_path).unwrap();

        // 1. 拒绝 0x6375 (UnicodeComment) 与 0x9901 (AES)
        let mut unicode_comment_extra = Vec::new();
        unicode_comment_extra.extend_from_slice(&0x6375u16.to_le_bytes());
        unicode_comment_extra.extend_from_slice(&5u16.to_le_bytes());
        unicode_comment_extra.extend_from_slice(&[1, 0, 0, 0, 0]);
        let bad_uc = rewrite_tqb_central_directory(
            &valid_bytes,
            |index, _name, _fixed, _u, _c, _o, extra| {
                if index == 0 {
                    extra.extend_from_slice(&unicode_comment_extra);
                }
            },
        );
        let bad_uc_path = workspace.path("bad-uc.tqb");
        fs::write(&bad_uc_path, &bad_uc).unwrap();
        let err = inspect_backup(&bad_uc_path, &BackupLimits::default())
            .expect_err("携带 0x6375 的 .tqb 必须被拒收");
        assert!(matches!(&err, BackupError::Rejected(msg) if msg.contains("0x6375")));

        let mut aes_extra = Vec::new();
        aes_extra.extend_from_slice(&0x9901u16.to_le_bytes());
        aes_extra.extend_from_slice(&7u16.to_le_bytes());
        aes_extra.extend_from_slice(&[2, 0, b'A', b'E', 3, 8, 0]);
        let bad_aes = rewrite_tqb_central_directory(
            &valid_bytes,
            |index, _name, _fixed, _u, _c, _o, extra| {
                if index == 0 {
                    extra.extend_from_slice(&aes_extra);
                }
            },
        );
        let bad_aes_path = workspace.path("bad-aes.tqb");
        fs::write(&bad_aes_path, &bad_aes).unwrap();
        let err = inspect_backup(&bad_aes_path, &BackupLimits::default())
            .expect_err("携带 0x9901 的 .tqb 必须被拒收");
        assert!(matches!(&err, BackupError::Rejected(msg) if msg.contains("0x9901")));

        // 2. 拒绝畸形 0x000A (NTFS) 与 0x5455 (ExtendedTimestamp)
        let bad_ntfs = rewrite_tqb_central_directory(
            &valid_bytes,
            |index, _name, _fixed, _u, _c, _o, extra| {
                if index == 0 {
                    extra.extend_from_slice(&0x000au16.to_le_bytes());
                    extra.extend_from_slice(&4u16.to_le_bytes());
                    extra.extend_from_slice(&[0; 4]);
                }
            },
        );
        let bad_ntfs_path = workspace.path("bad-ntfs.tqb");
        fs::write(&bad_ntfs_path, &bad_ntfs).unwrap();
        assert!(matches!(
            inspect_backup(&bad_ntfs_path, &BackupLimits::default()),
            Err(BackupError::Rejected(msg)) if msg.contains("0x000A")
        ));

        let bad_ts = rewrite_tqb_central_directory(
            &valid_bytes,
            |index, _name, _fixed, _u, _c, _o, extra| {
                if index == 0 {
                    extra.extend_from_slice(&0x5455u16.to_le_bytes());
                    extra.extend_from_slice(&2u16.to_le_bytes());
                    extra.extend_from_slice(&[0x01, 0x00]);
                }
            },
        );
        let bad_ts_path = workspace.path("bad-ts.tqb");
        fs::write(&bad_ts_path, &bad_ts).unwrap();
        assert!(matches!(
            inspect_backup(&bad_ts_path, &BackupLimits::default()),
            Err(BackupError::Rejected(msg)) if msg.contains("0x5455")
        ));

        // 3. 合法 0x5455 与 0x000A 必须正常放行
        let good_extra = rewrite_tqb_central_directory(
            &valid_bytes,
            |index, _name, _fixed, _u, _c, _o, extra| {
                if index == 0 {
                    extra.extend_from_slice(&0x5455u16.to_le_bytes());
                    extra.extend_from_slice(&5u16.to_le_bytes());
                    extra.push(0x01);
                    extra.extend_from_slice(&1_700_000_000u32.to_le_bytes());
                    extra.extend_from_slice(&0x000au16.to_le_bytes());
                    extra.extend_from_slice(&32u16.to_le_bytes());
                    extra.extend_from_slice(&0u32.to_le_bytes());
                    extra.extend_from_slice(&0x0001u16.to_le_bytes());
                    extra.extend_from_slice(&24u16.to_le_bytes());
                    extra.extend_from_slice(&[0u8; 24]);
                }
            },
        );
        let good_extra_path = workspace.path("good-extra.tqb");
        fs::write(&good_extra_path, &good_extra).unwrap();
        inspect_backup(&good_extra_path, &BackupLimits::default())
            .expect("携带合法 0x5455 与 0x000A 的 .tqb 必须正常放行");
    }
}
