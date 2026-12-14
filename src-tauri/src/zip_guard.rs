//! 与上层业务格式无关的底层二进制 ZIP 预检与安全打开原语。
//!
//! 统一为 `docx`、`backup`、`excel_import`、`paper_export`、`question_bank_export`
//! 提供防二次方 EOCD 回退扫描、ZIP32/ZIP64 中央目录严格边界与 Extra 子块一致性校验、
//! 跨解析器（`zip-8.6.0` vs APPNOTE / `zip-9.8.2`）分歧封堵，以及无溢出条目区间与重叠检测，
//! 彻底消除备份与表格导入等模块对 `docx` 子系统的反向依赖。

use std::{
    collections::HashSet,
    io::{self, Read, Seek, SeekFrom},
};

use zip::ZipArchive;

pub(crate) const ZIP_END_OF_CENTRAL_DIRECTORY_BYTES: usize = 22;
pub(crate) const ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
pub(crate) const ZIP64_EOCD_LOCATOR_BYTES: usize = 20;
pub(crate) const ZIP64_EOCD_LOCATOR_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x06, 0x07];
pub(crate) const ZIP64_EOCD_RECORD_MIN_BYTES: usize = 56;
pub(crate) const ZIP64_EOCD_RECORD_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x06, 0x06];
pub(crate) const ZIP_CENTRAL_DIRECTORY_HEADER_BYTES: usize = 46;
pub(crate) const ZIP_CENTRAL_DIRECTORY_HEADER_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
pub(crate) const ZIP_LOCAL_FILE_HEADER_BYTES: usize = 30;
pub(crate) const ZIP_LOCAL_FILE_HEADER_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
pub(crate) const ZIP64_EXTRA_FIELD_HEADER_ID: u16 = 0x0001;
pub(crate) const NTFS_EXTRA_FIELD_HEADER_ID: u16 = 0x000a;
pub(crate) const EXTENDED_TIMESTAMP_EXTRA_FIELD_HEADER_ID: u16 = 0x5455;
pub(crate) const UNICODE_COMMENT_EXTRA_FIELD_HEADER_ID: u16 = 0x6375;
pub(crate) const UNICODE_PATH_EXTRA_FIELD_HEADER_ID: u16 = 0x7075;
pub(crate) const AES_EXTRA_FIELD_HEADER_ID: u16 = 0x9901;
pub(crate) const ZIP_COMPRESSION_METHOD_AES: u16 = 99;
pub(crate) const ZIP_FLAG_UTF8_ENCODING: u16 = 0x0800;

/// 使用固定 `ArchiveOffset::Known(0)` 打开 `ZipArchive`，禁止 `zip-8.6.0`
/// 在异常中央目录场景下回退执行全文前导偏移扫描，彻底封堵二次方 EOCD 扫描 DoS。
pub(crate) fn open_zip_archive_known_zero<R: Read + Seek>(
    reader: R,
) -> zip::result::ZipResult<ZipArchive<R>> {
    ZipArchive::with_config(
        zip::read::Config {
            archive_offset: zip::read::ArchiveOffset::Known(0),
        },
        reader,
    )
}

/// 底层 ZIP 中央目录核验结果（支持标准 ZIP32 与合法 ZIP64）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ZipCentralDirectoryInspection {
    pub declared_entry_count: u64,
    pub total_entries: usize,
    pub exceeds_max_entries: bool,
    pub prepended_bytes: u64,
    pub central_directory_offset: u64,
    pub duplicate_raw_names: Vec<String>,
    /// 是否存在 `flags & 0x0800 == 0` 且无 `0x7075` 覆盖的非 ASCII 原始文件名条目，
    /// 或 `flags & 0x0800 != 0` 但包含非法 UTF-8 字节的条目
    /// （会导致 `zip-8.6.0` 的 CP437 / lossy 解码与 `zip-9.8.2` 的 UTF-8 优先解码出现分叉）。
    pub has_ambiguous_legacy_encoding: bool,
}

impl ZipCentralDirectoryInspection {
    pub(crate) fn has_duplicate_raw_names(&self) -> bool {
        !self.duplicate_raw_names.is_empty()
    }
}

#[derive(Clone, Copy, Debug)]
struct ResolvedCentralDirectory {
    total_entries: u64,
    cd_size: u64,
    cd_offset: u64,
    eocd_block_start: u64,
    prepended_bytes: u64,
}

fn invalid_zip_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(crate) fn read_le_u16(buf: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([buf[offset], buf[offset + 1]])
}

pub(crate) fn read_le_u32(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn read_le_u64(buf: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
        buf[offset + 4],
        buf[offset + 5],
        buf[offset + 6],
        buf[offset + 7],
    ])
}

pub(crate) fn crc32_ieee(bytes: &[u8]) -> u32 {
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

#[derive(Clone, Copy, Debug)]
struct StandardEocdFields {
    disk_number: u16,
    cd_start_disk: u16,
    entries_on_disk_16: u16,
    total_entries_16: u16,
    cd_size_32: u32,
    cd_offset_32: u32,
}

impl StandardEocdFields {
    fn from_bytes(eocd_bytes: &[u8]) -> Self {
        Self {
            disk_number: read_le_u16(eocd_bytes, 4),
            cd_start_disk: read_le_u16(eocd_bytes, 6),
            entries_on_disk_16: read_le_u16(eocd_bytes, 8),
            total_entries_16: read_le_u16(eocd_bytes, 10),
            cd_size_32: read_le_u32(eocd_bytes, 12),
            cd_offset_32: read_le_u32(eocd_bytes, 16),
        }
    }

    /// 任一标准 EOCD 计数字段/盘号/偏移出现全 1 哨兵值。
    fn has_zip64_sentinel(self) -> bool {
        self.disk_number == u16::MAX
            || self.cd_start_disk == u16::MAX
            || self.entries_on_disk_16 == u16::MAX
            || self.total_entries_16 == u16::MAX
            || self.cd_size_32 == u32::MAX
            || self.cd_offset_32 == u32::MAX
    }

    /// 与 `zip-8.6.0` / `zip-9.8.2` 的 `Zip32CentralDirectoryEnd::may_be_zip64()` 精确对齐：
    /// 只有这 3 个字段出现全 1 哨兵时，上游 `zip` 才会尝试读取 ZIP64 EOCD Locator。
    fn zip_crate_may_be_zip64(self) -> bool {
        self.total_entries_16 == u16::MAX
            || self.cd_size_32 == u32::MAX
            || self.cd_offset_32 == u32::MAX
    }
}

/// 检查 `[start, end)` 区间内是否存在其他可到达 `zip64_locator_pos` 的 `PK\x06\x06` 候选记录，
/// 防止 `zip-8.6.0` / `zip-9.8.2` 正向扫描 ZIP64 EOCD 时优先命中伪造记录造成中央目录分裂。
fn has_earlier_zip64_record_ending_at<R: Read + Seek>(
    source: &mut R,
    start: u64,
    end: u64,
    zip64_locator_pos: u64,
) -> io::Result<bool> {
    if start >= end {
        return Ok(false);
    }
    const CHUNK_SIZE: usize = 64 * 1024;
    let mut cursor = start;
    let mut buf = vec![0u8; CHUNK_SIZE + 3];
    while cursor < end {
        let remain = (end - cursor) as usize;
        let step = remain.min(CHUNK_SIZE);
        // 向后多读最多 3 字节，确保跨块边界的 4 字节签名不会被漏扫。
        let read_len = ((end + 3).min(zip64_locator_pos) - cursor).min((step + 3) as u64) as usize;
        if read_len < 4 {
            break;
        }
        source.seek(SeekFrom::Start(cursor))?;
        source.read_exact(&mut buf[..read_len])?;
        let max_rel = step.min(read_len - 3);
        for rel in 0..max_rel {
            if buf[rel..rel + 4] != ZIP64_EOCD_RECORD_SIGNATURE {
                continue;
            }
            let cand_pos = cursor + rel as u64;
            let Some(size_end) = cand_pos.checked_add(12) else {
                continue;
            };
            if size_end > zip64_locator_pos {
                continue;
            }
            let mut size_buf = [0u8; 8];
            source.seek(SeekFrom::Start(cand_pos + 4))?;
            source.read_exact(&mut size_buf)?;
            let record_size = u64::from_le_bytes(size_buf);
            // 与 zip-8.6.0 的下限（40 字节）保持一致，拦截任意可被上游采信的早先 ZIP64 记录。
            if record_size >= 40
                && size_end
                    .checked_add(record_size)
                    .is_some_and(|declared_end| declared_end == zip64_locator_pos)
            {
                return Ok(true);
            }
        }
        cursor = cursor.saturating_add(step as u64);
    }
    Ok(false)
}

fn parse_zip64_from_locator<R: Read + Seek>(
    source: &mut R,
    locator_bytes: &[u8; ZIP64_EOCD_LOCATOR_BYTES],
    zip64_locator_pos: u64,
    standard: StandardEocdFields,
) -> io::Result<ResolvedCentralDirectory> {
    let zip64_eocd_disk = read_le_u32(locator_bytes, 4);
    let zip64_eocd_offset = read_le_u64(locator_bytes, 8);
    let total_disks = read_le_u32(locator_bytes, 16);
    if zip64_eocd_disk != 0 || total_disks > 1 {
        return Err(invalid_zip_data(
            "multi-disk ZIP64 archives are not supported",
        ));
    }
    let read_zip64_record = |source: &mut R,
                             pos: u64|
     -> io::Result<Option<([u8; ZIP64_EOCD_RECORD_MIN_BYTES], u64)>> {
        let Some(min_end) = pos.checked_add(ZIP64_EOCD_RECORD_MIN_BYTES as u64) else {
            return Ok(None);
        };
        if min_end > zip64_locator_pos {
            return Ok(None);
        }
        let mut record_bytes = [0u8; ZIP64_EOCD_RECORD_MIN_BYTES];
        source.seek(SeekFrom::Start(pos))?;
        source.read_exact(&mut record_bytes)?;
        if record_bytes[0..4] != ZIP64_EOCD_RECORD_SIGNATURE {
            return Ok(None);
        }
        let record_size = read_le_u64(&record_bytes, 4);
        if record_size < 44 {
            return Ok(None);
        }
        let Some(record_end) = pos.checked_add(12).and_then(|v| v.checked_add(record_size)) else {
            return Ok(None);
        };
        if record_end != zip64_locator_pos {
            return Ok(None);
        }
        Ok(Some((record_bytes, pos)))
    };

    let (record_bytes, actual_record_pos, prepended_bytes) = if let Some((bytes, pos)) =
        read_zip64_record(source, zip64_eocd_offset)?
    {
        (bytes, pos, 0u64)
    } else if zip64_locator_pos >= ZIP64_EOCD_RECORD_MIN_BYTES as u64
        && let Some((bytes, pos)) = read_zip64_record(
            source,
            zip64_locator_pos - ZIP64_EOCD_RECORD_MIN_BYTES as u64,
        )?
        && let Some(prepended) = pos.checked_sub(zip64_eocd_offset)
        && prepended > 0
    {
        if has_earlier_zip64_record_ending_at(source, zip64_eocd_offset, pos, zip64_locator_pos)? {
            return Err(invalid_zip_data(
                "ZIP64 archive contains ambiguous ZIP64 EOCD records",
            ));
        }
        (bytes, pos, prepended)
    } else {
        return Err(invalid_zip_data(
            "ZIP64 EOCD record is missing, invalid, or not contiguous with ZIP64 locator",
        ));
    };

    let z64_disk = read_le_u32(&record_bytes, 16);
    let z64_cd_disk = read_le_u32(&record_bytes, 20);
    let z64_entries_on_disk = read_le_u64(&record_bytes, 24);
    let z64_total_entries = read_le_u64(&record_bytes, 32);
    let z64_cd_size = read_le_u64(&record_bytes, 40);
    let z64_cd_offset = read_le_u64(&record_bytes, 48);
    if z64_disk != 0 || z64_cd_disk != 0 {
        return Err(invalid_zip_data(
            "multi-disk ZIP64 archives are not supported",
        ));
    }
    if z64_entries_on_disk != z64_total_entries {
        return Err(invalid_zip_data(
            "ZIP64 EOCD entries-on-disk does not match total entries",
        ));
    }
    // 标准 EOCD 中非哨兵字段必须与 ZIP64 记录严格一致，防止双义篡改。
    if (standard.disk_number != u16::MAX && u32::from(standard.disk_number) != z64_disk)
        || (standard.cd_start_disk != u16::MAX && u32::from(standard.cd_start_disk) != z64_cd_disk)
        || (standard.entries_on_disk_16 != u16::MAX
            && u64::from(standard.entries_on_disk_16) != z64_entries_on_disk)
        || (standard.total_entries_16 != u16::MAX
            && u64::from(standard.total_entries_16) != z64_total_entries)
        || (standard.cd_size_32 != u32::MAX && u64::from(standard.cd_size_32) != z64_cd_size)
        || (standard.cd_offset_32 != u32::MAX && u64::from(standard.cd_offset_32) != z64_cd_offset)
    {
        return Err(invalid_zip_data(
            "standard EOCD fields disagree with ZIP64 EOCD record",
        ));
    }
    let adjusted_cd_offset = if prepended_bytes > 0 {
        let shifted = z64_cd_offset
            .checked_add(prepended_bytes)
            .ok_or_else(|| invalid_zip_data("ZIP64 central directory offset overflow"))?;
        let shifted_end = shifted
            .checked_add(z64_cd_size)
            .ok_or_else(|| invalid_zip_data("ZIP64 central directory range overflow"))?;
        if shifted_end != actual_record_pos
            || z64_total_entries == 0
            || z64_cd_size < ZIP_CENTRAL_DIRECTORY_HEADER_BYTES as u64
        {
            return Err(invalid_zip_data(
                "ZIP64 central directory does not match prepended archive bounds",
            ));
        }
        let mut sig = [0u8; 4];
        source.seek(SeekFrom::Start(shifted))?;
        source.read_exact(&mut sig)?;
        if sig != ZIP_CENTRAL_DIRECTORY_HEADER_SIGNATURE {
            return Err(invalid_zip_data(
                "ZIP64 central directory does not start with a valid header signature",
            ));
        }
        shifted
    } else {
        z64_cd_offset
    };
    Ok(ResolvedCentralDirectory {
        total_entries: z64_total_entries,
        cd_size: z64_cd_size,
        cd_offset: adjusted_cd_offset,
        eocd_block_start: actual_record_pos,
        prepended_bytes,
    })
}

fn resolve_eocd_candidate<R: Read + Seek>(
    source: &mut R,
    eocd_bytes: &[u8],
    eocd_pos: u64,
) -> io::Result<ResolvedCentralDirectory> {
    let standard = StandardEocdFields::from_bytes(eocd_bytes);
    // 若仅盘号或 entries_on_disk 置为 0xFFFF 而 total_entries/cd_size/cd_offset 未置哨兵，
    // 上游 zip-8.6.0 / zip-9.8.2 会将其按 ZIP32 解析而非 ZIP64，属于双义哨兵，必须直接拒收。
    if standard.has_zip64_sentinel() && !standard.zip_crate_may_be_zip64() {
        return Err(invalid_zip_data(
            "ambiguous ZIP64 sentinel in standard EOCD",
        ));
    }
    let may_be_zip64 = standard.zip_crate_may_be_zip64();

    let mut locator_bytes = [0u8; ZIP64_EOCD_LOCATOR_BYTES];
    let saw_locator_sig = if eocd_pos >= ZIP64_EOCD_LOCATOR_BYTES as u64 {
        source.seek(SeekFrom::Start(eocd_pos - ZIP64_EOCD_LOCATOR_BYTES as u64))?;
        source.read_exact(&mut locator_bytes)?;
        locator_bytes[0..4] == ZIP64_EOCD_LOCATOR_SIGNATURE
    } else {
        false
    };

    let mut resolved = if may_be_zip64 {
        if !saw_locator_sig {
            return Err(invalid_zip_data(
                "ZIP64 sentinel present without a valid ZIP64 EOCD locator",
            ));
        }
        let zip64_locator_pos = eocd_pos - ZIP64_EOCD_LOCATOR_BYTES as u64;
        parse_zip64_from_locator(source, &locator_bytes, zip64_locator_pos, standard)?
    } else {
        // 标准 EOCD 未声明 ZIP64 哨兵时，上游 zip-8.6.0 / zip-9.8.2 必走 ZIP32 路径；
        // 若紧邻 EOCD 却存在可成功解析的合法 ZIP64 Locator + Record，说明归档在 ZIP32/ZIP64 间存在双义歧义，必须拒收。
        if saw_locator_sig {
            let zip64_locator_pos = eocd_pos - ZIP64_EOCD_LOCATOR_BYTES as u64;
            if parse_zip64_from_locator(source, &locator_bytes, zip64_locator_pos, standard).is_ok()
            {
                return Err(invalid_zip_data(
                    "ZIP64 EOCD locator present without standard EOCD ZIP64 sentinel",
                ));
            }
        }
        if standard.disk_number != 0 || standard.cd_start_disk != 0 {
            return Err(invalid_zip_data(
                "multi-disk ZIP archives are not supported",
            ));
        }
        if standard.entries_on_disk_16 != standard.total_entries_16 {
            return Err(invalid_zip_data(
                "ZIP EOCD entries-on-disk does not match total entries",
            ));
        }
        ResolvedCentralDirectory {
            total_entries: u64::from(standard.total_entries_16),
            cd_size: u64::from(standard.cd_size_32),
            cd_offset: u64::from(standard.cd_offset_32),
            eocd_block_start: eocd_pos,
            prepended_bytes: 0,
        }
    };

    let cd_end = resolved
        .cd_offset
        .checked_add(resolved.cd_size)
        .ok_or_else(|| invalid_zip_data("ZIP central directory range overflow"))?;
    if cd_end != resolved.eocd_block_start {
        // 若 cd_end < eocd_block_start 且平移前导偏移后恰可读到 PK\x01\x02 中央目录头，
        // 识别为含前导数据的归档并向上透传 prepended_bytes，由调用方明确拒收。
        if cd_end < resolved.eocd_block_start
            && resolved.total_entries > 0
            && resolved.cd_size >= ZIP_CENTRAL_DIRECTORY_HEADER_BYTES as u64
        {
            let prepended = resolved.eocd_block_start - cd_end;
            let actual_cd_offset = resolved
                .cd_offset
                .checked_add(prepended)
                .ok_or_else(|| invalid_zip_data("ZIP central directory offset overflow"))?;
            let mut sig = [0u8; 4];
            source.seek(SeekFrom::Start(actual_cd_offset))?;
            source.read_exact(&mut sig)?;
            if sig == ZIP_CENTRAL_DIRECTORY_HEADER_SIGNATURE {
                resolved.cd_offset = actual_cd_offset;
                resolved.prepended_bytes = resolved
                    .prepended_bytes
                    .checked_add(prepended)
                    .ok_or_else(|| invalid_zip_data("ZIP prepended offset overflow"))?;
            } else {
                return Err(invalid_zip_data(
                    "ZIP central directory does not end directly at the EOCD block",
                ));
            }
        } else {
            return Err(invalid_zip_data(
                "ZIP central directory does not end directly at the EOCD block",
            ));
        }
    }
    if resolved.total_entries == 0 && resolved.cd_size != 0 {
        return Err(invalid_zip_data(
            "empty ZIP central directory must have zero size",
        ));
    }
    Ok(resolved)
}

#[derive(Clone, Debug)]
struct CentralDirectoryEntryExtraMetadata {
    compressed_size: u64,
    local_header_offset: u64,
    effective_name: Option<Vec<u8>>,
}

/// 校验 `0x000A`（NTFS）Extra 子块，与 `zip-8.6.0::extra_fields::Ntfs::try_from_reader` 对齐。
fn validate_ntfs_extra_block(block: &[u8]) -> io::Result<()> {
    if block.len() != 32 {
        return Err(invalid_zip_data(
            "NTFS extra field (0x000A) has invalid length",
        ));
    }
    let tag = read_le_u16(block, 4);
    if tag != 0x0001 {
        return Err(invalid_zip_data(
            "NTFS extra field (0x000A) has unsupported attribute tag",
        ));
    }
    let attr_size = read_le_u16(block, 6);
    if attr_size != 24 {
        return Err(invalid_zip_data(
            "NTFS extra field (0x000A) has unsupported attribute size",
        ));
    }
    Ok(())
}

/// 校验 `0x5455`（ExtendedTimestamp）Extra 子块，与 `zip-8.6.0::extra_fields::ExtendedTimestamp::try_from_reader` 对齐。
fn validate_extended_timestamp_extra_block(block: &[u8]) -> io::Result<()> {
    if block.is_empty() {
        return Err(invalid_zip_data(
            "ExtendedTimestamp extra field (0x5455) is empty",
        ));
    }
    let flags = block[0];
    let expected_by_flags = 1usize + 4usize * (flags.count_ones() as usize);
    if block.len() != 5 && block.len() != expected_by_flags {
        return Err(invalid_zip_data(
            "ExtendedTimestamp extra field (0x5455) flags and length disagree",
        ));
    }
    Ok(())
}

/// 校验 `0x9901`（AE-x AES）Extra 子块，与 `zip-8.6.0::extra_fields::AexEncryption::parse` 对齐。
fn validate_aes_extra_block(block: &[u8]) -> io::Result<()> {
    if block.len() != 7 {
        return Err(invalid_zip_data(
            "AES extra field (0x9901) has unsupported length",
        ));
    }
    let vendor_version = read_le_u16(block, 0);
    if !matches!(vendor_version, 0x0001 | 0x0002) {
        return Err(invalid_zip_data(
            "AES extra field (0x9901) has invalid vendor version",
        ));
    }
    let vendor_id = read_le_u16(block, 2);
    if vendor_id != 0x4541 {
        return Err(invalid_zip_data(
            "AES extra field (0x9901) has invalid vendor ID",
        ));
    }
    let aes_mode = block[4];
    if !matches!(aes_mode, 0x01..=0x03) {
        return Err(invalid_zip_data(
            "AES extra field (0x9901) has invalid encryption strength",
        ));
    }
    Ok(())
}

/// 严格校验中央目录条目的完整 `extra` 字节流，并消除 `zip-8.6.0` 与 APPNOTE 4.5.3 / `zip-9.8.2`
/// （`calamine`）在 `0x0001`（ZIP64）、`0x7075`（Info-ZIP UnicodePath）及非核心 Extra
/// （`0x000A`、`0x5455`、`0x6375`、`0x9901`）与 AES(99) 上的全部解析分歧与回退 DoS：
/// 1. 严格逐块校验所有 extra TLV 子块边界无截断、无溢出；
/// 2. 禁止同一条目出现多个 `0x0001`、`0x7075` 或 `0x6375` 子块，杜绝链式覆盖与首/尾块分歧；
/// 3. 对唯一 `0x0001` 子块并行计算 `zip-8.6.0` 语义（`len >= 24` 无条件覆写前 3 项）与
///    APPNOTE 4.5.3 / `zip-9.8.2` 语义（仅对应 32 位字段为 `u32::MAX` 时消费 64 位字段）两套
///    `(uncompressed_size, compressed_size, local_header_offset)` 结果；任一路径失败、两套结果有
///    任意字段不一致或块长度畸形/截断一律拒收，仅在两套完全等值（含良性冗余 24B/28B 块）时放行；
/// 4. 对唯一 `0x7075` / `0x6375` 子块严格校验长度 `>= 5`、版本 `== 1`、CRC32 与原始字段精确匹配、
///    且负载为合法 UTF-8，确保双解析器视图一致且 `zip-8.6.0` 绝不会因校验失败回退扫描旧 EOCD；
/// 5. 对 `0x000A`（NTFS）、`0x5455`（ExtendedTimestamp）、`0x9901`（AES）及孤立 `compression_method == 99`
///    逐项对齐 `zip-8.6.0` 报错条件，前置拦截畸形扩展块。
#[allow(clippy::too_many_arguments)]
fn inspect_central_directory_extra(
    extra: &[u8],
    raw_name: &[u8],
    raw_comment: &[u8],
    flags: u16,
    compression_method: u16,
    uncompressed_size_32: u32,
    compressed_size_32: u32,
    local_header_offset_32: u32,
    disk_start_16: u16,
) -> io::Result<CentralDirectoryEntryExtraMetadata> {
    if disk_start_16 != 0 && disk_start_16 != u16::MAX {
        return Err(invalid_zip_data(
            "multi-disk ZIP central directory entries are not supported",
        ));
    }

    let mut pos = 0usize;
    let mut zip64_block: Option<&[u8]> = None;
    let mut unicode_path_block: Option<&[u8]> = None;
    let mut unicode_comment_block: Option<&[u8]> = None;
    let mut saw_valid_aes_extra = false;
    while pos < extra.len() {
        if extra.len() - pos < 4 {
            return Err(invalid_zip_data(
                "ZIP central directory extra field header is truncated",
            ));
        }
        let header_id = read_le_u16(extra, pos);
        let data_size = usize::from(read_le_u16(extra, pos + 2));
        let block_start = pos + 4;
        let block_end = block_start
            .checked_add(data_size)
            .ok_or_else(|| invalid_zip_data("ZIP central directory extra field size overflow"))?;
        if block_end > extra.len() {
            return Err(invalid_zip_data(
                "ZIP central directory extra field exceeds declared length",
            ));
        }
        let block = &extra[block_start..block_end];
        match header_id {
            ZIP64_EXTRA_FIELD_HEADER_ID => {
                if zip64_block.is_some() {
                    return Err(invalid_zip_data(
                        "duplicate ZIP64 extra field in central directory entry",
                    ));
                }
                zip64_block = Some(block);
            }
            UNICODE_PATH_EXTRA_FIELD_HEADER_ID => {
                if unicode_path_block.is_some() {
                    return Err(invalid_zip_data(
                        "duplicate UnicodePath extra field (0x7075) in central directory entry",
                    ));
                }
                unicode_path_block = Some(block);
            }
            UNICODE_COMMENT_EXTRA_FIELD_HEADER_ID => {
                if unicode_comment_block.is_some() {
                    return Err(invalid_zip_data(
                        "duplicate UnicodeComment extra field (0x6375) in central directory entry",
                    ));
                }
                unicode_comment_block = Some(block);
            }
            NTFS_EXTRA_FIELD_HEADER_ID => {
                validate_ntfs_extra_block(block)?;
            }
            EXTENDED_TIMESTAMP_EXTRA_FIELD_HEADER_ID => {
                validate_extended_timestamp_extra_block(block)?;
            }
            AES_EXTRA_FIELD_HEADER_ID => {
                validate_aes_extra_block(block)?;
                saw_valid_aes_extra = true;
            }
            _ => {}
        }
        pos = block_end;
    }

    if compression_method == ZIP_COMPRESSION_METHOD_AES && !saw_valid_aes_extra {
        return Err(invalid_zip_data(
            "AES compression method (99) requires a valid AES extra field (0x9901)",
        ));
    }

    if let Some(block) = unicode_comment_block {
        if block.len() < 5 {
            return Err(invalid_zip_data(
                "UnicodeComment extra field (0x6375) is truncated",
            ));
        }
        if block[0] != 1 {
            return Err(invalid_zip_data(
                "unsupported UnicodeComment extra field (0x6375) version",
            ));
        }
        // `zip-8.6.0` 先按 UTF-8(lossy)/CP437 解码注释再对解码后的 UTF-8 字节算 CRC32；
        // 若原始注释与解码后字节不同会导致 `zip-8.6.0` CRC 失败并触发回退扫描，因此直接拒收。
        let comment_utf8_flag = (flags & ZIP_FLAG_UTF8_ENCODING) != 0;
        if (!comment_utf8_flag && raw_comment.iter().any(|&b| b >= 0x80))
            || (comment_utf8_flag && std::str::from_utf8(raw_comment).is_err())
        {
            return Err(invalid_zip_data(
                "UnicodeComment extra field (0x6375) base comment has ambiguous encoding",
            ));
        }
        let declared_crc = read_le_u32(block, 1);
        if declared_crc != crc32_ieee(raw_comment) {
            return Err(invalid_zip_data(
                "UnicodeComment extra field (0x6375) CRC32 does not match header comment",
            ));
        }
        if std::str::from_utf8(&block[5..]).is_err() {
            return Err(invalid_zip_data(
                "UnicodeComment extra field (0x6375) payload is not valid UTF-8",
            ));
        }
    }

    let (compressed_size, local_header_offset) = match zip64_block {
        None => {
            if uncompressed_size_32 == u32::MAX {
                return Err(invalid_zip_data(
                    "ZIP64 uncompressed size sentinel is missing ZIP64 extra field",
                ));
            }
            if compressed_size_32 == u32::MAX {
                return Err(invalid_zip_data(
                    "ZIP64 compressed size sentinel is missing ZIP64 extra field",
                ));
            }
            if local_header_offset_32 == u32::MAX {
                return Err(invalid_zip_data(
                    "ZIP64 local header offset sentinel is missing ZIP64 extra field",
                ));
            }
            if disk_start_16 == u16::MAX {
                return Err(invalid_zip_data(
                    "ZIP64 disk start sentinel is missing ZIP64 extra field",
                ));
            }
            (
                u64::from(compressed_size_32),
                u64::from(local_header_offset_32),
            )
        }
        Some(block) => {
            // 路径 A：精确模拟 zip-8.6.0::Zip64ExtendedInformation::parse 语义。
            let zip8_values = (|| -> io::Result<(u64, u64, u64)> {
                let mut field_pos = 0usize;
                let force_all = block.len() >= 24;
                let uncompressed = if force_all || uncompressed_size_32 == u32::MAX {
                    if field_pos + 8 > block.len() {
                        return Err(invalid_zip_data(
                            "ZIP64 extra field is too short for uncompressed size",
                        ));
                    }
                    let value = read_le_u64(block, field_pos);
                    field_pos += 8;
                    value
                } else {
                    u64::from(uncompressed_size_32)
                };
                let compressed = if force_all || compressed_size_32 == u32::MAX {
                    if field_pos + 8 > block.len() {
                        return Err(invalid_zip_data(
                            "ZIP64 extra field is too short for compressed size",
                        ));
                    }
                    let value = read_le_u64(block, field_pos);
                    field_pos += 8;
                    value
                } else {
                    u64::from(compressed_size_32)
                };
                let local_offset = if force_all || local_header_offset_32 == u32::MAX {
                    if field_pos + 8 > block.len() {
                        return Err(invalid_zip_data(
                            "ZIP64 extra field is too short for local header offset",
                        ));
                    }
                    read_le_u64(block, field_pos)
                } else {
                    u64::from(local_header_offset_32)
                };
                Ok((uncompressed, compressed, local_offset))
            })()?;

            // 路径 B：精确模拟 APPNOTE 4.5.3 / zip-9.8.2 (calamine) 语义。
            let (appnote_values, appnote_consumed) =
                (|| -> io::Result<((u64, u64, u64), usize)> {
                    let mut field_pos = 0usize;
                    let uncompressed = if uncompressed_size_32 == u32::MAX {
                        if field_pos + 8 > block.len() {
                            return Err(invalid_zip_data(
                                "ZIP64 extra field is too short for uncompressed size",
                            ));
                        }
                        let value = read_le_u64(block, field_pos);
                        field_pos += 8;
                        value
                    } else {
                        u64::from(uncompressed_size_32)
                    };
                    let compressed = if compressed_size_32 == u32::MAX {
                        if field_pos + 8 > block.len() {
                            return Err(invalid_zip_data(
                                "ZIP64 extra field is too short for compressed size",
                            ));
                        }
                        let value = read_le_u64(block, field_pos);
                        field_pos += 8;
                        value
                    } else {
                        u64::from(compressed_size_32)
                    };
                    let local_offset = if local_header_offset_32 == u32::MAX {
                        if field_pos + 8 > block.len() {
                            return Err(invalid_zip_data(
                                "ZIP64 extra field is too short for local header offset",
                            ));
                        }
                        let value = read_le_u64(block, field_pos);
                        field_pos += 8;
                        value
                    } else {
                        u64::from(local_header_offset_32)
                    };
                    if disk_start_16 == u16::MAX {
                        if field_pos + 4 > block.len() {
                            return Err(invalid_zip_data(
                                "ZIP64 extra field is too short for disk start number",
                            ));
                        }
                        if read_le_u32(block, field_pos) != 0 {
                            return Err(invalid_zip_data(
                                "multi-disk ZIP64 central directory entries are not supported",
                            ));
                        }
                        field_pos += 4;
                    }
                    Ok(((uncompressed, compressed, local_offset), field_pos))
                })()?;

            if zip8_values != appnote_values {
                return Err(invalid_zip_data(
                    "ZIP64 extra field diverges between zip-8 and APPNOTE/zip-9 semantics",
                ));
            }

            // 仅允许严格 APPNOTE 长度，或全字段等值的良性冗余块（16B / 24B / 28B 且盘号为 0），
            // 拒绝含未声明尾随字节或截断尺寸的畸形 0x0001 块。
            let length_is_valid = if block.len() == appnote_consumed {
                true
            } else if block.len() == 24 {
                // 前方已验证 zip8_values == appnote_values，此时 24B 三个 64 位字段必与 32 位/APPNOTE 完全等值。
                true
            } else if block.len() == 28 {
                read_le_u32(block, 24) == 0
            } else if block.len() == 16 && appnote_consumed == 0 {
                read_le_u64(block, 0) == appnote_values.0
                    && read_le_u64(block, 8) == appnote_values.1
            } else {
                false
            };
            if !length_is_valid {
                return Err(invalid_zip_data(
                    "ZIP64 extra field has unexpected or malformed length",
                ));
            }
            (appnote_values.1, appnote_values.2)
        }
    };

    let effective_name = if let Some(block) = unicode_path_block {
        if block.len() < 5 {
            return Err(invalid_zip_data(
                "UnicodePath extra field (0x7075) is truncated",
            ));
        }
        if block[0] != 1 {
            return Err(invalid_zip_data(
                "unsupported UnicodePath extra field (0x7075) version",
            ));
        }
        let declared_crc = read_le_u32(block, 1);
        if declared_crc != crc32_ieee(raw_name) {
            return Err(invalid_zip_data(
                "UnicodePath extra field (0x7075) CRC32 does not match header filename",
            ));
        }
        let payload = &block[5..];
        if payload.is_empty() || std::str::from_utf8(payload).is_err() {
            return Err(invalid_zip_data(
                "UnicodePath extra field (0x7075) payload is empty or not valid UTF-8",
            ));
        }
        Some(payload.to_vec())
    } else {
        None
    };

    Ok(CentralDirectoryEntryExtraMetadata {
        compressed_size,
        local_header_offset,
        effective_name,
    })
}

fn zip_error_to_io(error: zip::result::ZipError) -> io::Error {
    match error {
        zip::result::ZipError::Io(io_err) => io_err,
        other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
    }
}

/// 独立、完全无溢出的 ZIP 条目区间越界与重叠检测器（取代 `zip-8.6.0::ZipArchive::has_overlapping_files`）：
/// - 返回 `Ok(true)` 表示检测到任意两个条目的本地头或压缩数据区间存在重叠（含共享同一 LFH）；
/// - 返回 `Err(InvalidData)` 表示条目本地头偏移、数据起止偏移或压缩长度出现算术溢出或越界；
/// - 返回 `Ok(false)` 表示所有条目区间合法且两两互不重叠。
pub(crate) fn check_archive_entry_ranges_and_overlap<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    central_directory_offset: u64,
    archive_bytes: u64,
) -> io::Result<bool> {
    if central_directory_offset > archive_bytes {
        return Err(invalid_zip_data(
            "ZIP central directory offset exceeds archive bounds",
        ));
    }

    let mut spans = Vec::<(u64, u64)>::with_capacity(archive.len());
    for index in 0..archive.len() {
        let file = archive.by_index_raw(index).map_err(zip_error_to_io)?;
        let header_start = file.header_start();
        let compressed_size = file.compressed_size();
        let data_start = file
            .data_start()
            .ok_or_else(|| invalid_zip_data("ZIP entry local data start offset is unavailable"))?;

        if header_start >= central_directory_offset || compressed_size > archive_bytes {
            return Err(invalid_zip_data(
                "ZIP entry header or compressed size exceeds archive bounds",
            ));
        }
        if !header_start
            .checked_add(ZIP_LOCAL_FILE_HEADER_BYTES as u64)
            .is_some_and(|min_data| min_data <= data_start)
        {
            return Err(invalid_zip_data(
                "ZIP entry local header range overflows or precedes header end",
            ));
        }
        let data_end = data_start
            .checked_add(compressed_size)
            .ok_or_else(|| invalid_zip_data("ZIP entry compressed data range overflows"))?;
        if data_end > central_directory_offset || data_end > archive_bytes {
            return Err(invalid_zip_data(
                "ZIP entry compressed data range exceeds archive bounds",
            ));
        }
        // 每个条目至少包含 30 字节本地文件头，因此半开区间 [header_start, data_end) 天然非空。
        spans.push((header_start, data_end));
    }

    spans.sort_unstable_by_key(|&(start, end)| (start, end));
    for window in spans.windows(2) {
        let (_, prev_end) = window[0];
        let (next_start, _) = window[1];
        if prev_end > next_start {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 独立底层 ZIP 中央目录验证器：
/// 1. 严格从文件尾定位 EOCD，禁止未声明的尾随字节与注释尾伪造 EOCD；
/// 2. 完整解析并验证标准 ZIP32 与合法 ZIP64（Locator + Record）；
/// 3. 强制 `entries_on_disk == total_entries` 及中央目录边界与 EOCD 紧邻；
/// 4. 超过 `max_entries` 立即返回超限，避免扫描海量条目；
/// 5. 逐条扫描全部 `PK\x01\x02` 中央目录头，提取原始字节名检测精确重名、核验 `cd_size`，
///    并结合 ZIP32/ZIP64 条目 `local_header_offset` 与偏移 `0` 签名封堵 `zip -A` 偏移重算型 Polyglot。
pub(crate) fn inspect_zip_central_directory<R: Read + Seek>(
    source: &mut R,
    archive_bytes: u64,
    max_entries: usize,
) -> io::Result<ZipCentralDirectoryInspection> {
    let search_bytes = archive_bytes
        .min((ZIP_END_OF_CENTRAL_DIRECTORY_BYTES + usize::from(u16::MAX)) as u64)
        as usize;
    if search_bytes < ZIP_END_OF_CENTRAL_DIRECTORY_BYTES {
        return Err(invalid_zip_data(
            "ZIP archive is shorter than an EOCD record",
        ));
    }

    let tail_offset = archive_bytes - search_bytes as u64;
    source.seek(SeekFrom::Start(tail_offset))?;
    let mut tail = vec![0u8; search_bytes];
    source.read_exact(&mut tail)?;

    // 1. 逆向定位最靠后的严格抵达 EOF 的 EOCD（offset + 22 + comment_len == tail.len()），
    //    无则说明缺失 EOCD 或存在未声明尾随字节；
    // 2. 在所选 EOCD 之后（注释区间）禁止任意满足上游 zip-8.6.0 / zip-9.8.2 宽松逆向扫描
    //    条件（cand + 22 + cand_comment <= tail.len()）的次级 PK\x05\x06，彻底封堵注释内嵌
    //    次级 EOCD（含后置填充字节）触发上游预分配 OOM 或中央目录分裂；
    // 3. 在所选 EOCD 之前仅拦截恰好包裹至 EOF 的外层嵌套 EOCD（end == tail.len()），
    //    既封堵双层嵌套伪装，又避免压缩图片/文本数据在尾窗内随机出现 PK\x05\x06 时误杀合法文件。
    let max_eocd_offset = tail.len() - ZIP_END_OF_CENTRAL_DIRECTORY_BYTES;
    let mut exact_eocd_offset: Option<usize> = None;
    let mut has_outer_wrapping_eocd = false;
    for offset in (0..=max_eocd_offset).rev() {
        if tail[offset..offset + 4] != ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE {
            continue;
        }
        let comment_bytes = usize::from(read_le_u16(&tail, offset + 20));
        let Some(end) = offset
            .checked_add(ZIP_END_OF_CENTRAL_DIRECTORY_BYTES)
            .and_then(|v| v.checked_add(comment_bytes))
        else {
            continue;
        };
        if end == tail.len() {
            if exact_eocd_offset.is_none() {
                exact_eocd_offset = Some(offset);
            } else {
                has_outer_wrapping_eocd = true;
            }
        }
    }

    let Some(eocd_offset_in_tail) = exact_eocd_offset else {
        return Err(invalid_zip_data(
            "ZIP end-of-central-directory record is missing or followed by trailing bytes",
        ));
    };
    let has_trailing_secondary_eocd = ((eocd_offset_in_tail + 1)..=max_eocd_offset).any(|offset| {
        tail[offset..offset + 4] == ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE
            && offset
                .checked_add(ZIP_END_OF_CENTRAL_DIRECTORY_BYTES)
                .and_then(|v| v.checked_add(usize::from(read_le_u16(&tail, offset + 20))))
                .is_some_and(|end| end <= tail.len())
    });
    if has_outer_wrapping_eocd || has_trailing_secondary_eocd {
        return Err(invalid_zip_data(
            "ZIP archive contains ambiguous nested or secondary EOCD records",
        ));
    }

    let eocd_pos = tail_offset + eocd_offset_in_tail as u64;
    let resolved = resolve_eocd_candidate(
        source,
        &tail[eocd_offset_in_tail..eocd_offset_in_tail + ZIP_END_OF_CENTRAL_DIRECTORY_BYTES],
        eocd_pos,
    )?;

    if resolved.total_entries > max_entries as u64 {
        if resolved.total_entries > 0 {
            if resolved.cd_size < ZIP_CENTRAL_DIRECTORY_HEADER_BYTES as u64 {
                return Err(invalid_zip_data(
                    "ZIP central directory is too small for its first header",
                ));
            }
            let mut sig = [0u8; 4];
            source.seek(SeekFrom::Start(resolved.cd_offset))?;
            source.read_exact(&mut sig)?;
            if sig != ZIP_CENTRAL_DIRECTORY_HEADER_SIGNATURE {
                return Err(invalid_zip_data(
                    "ZIP central directory does not start with a valid header signature",
                ));
            }
        }
        return Ok(ZipCentralDirectoryInspection {
            declared_entry_count: resolved.total_entries,
            total_entries: 0,
            exceeds_max_entries: true,
            prepended_bytes: resolved.prepended_bytes,
            central_directory_offset: resolved.cd_offset,
            duplicate_raw_names: Vec::new(),
            has_ambiguous_legacy_encoding: false,
        });
    }

    let entry_count = usize::try_from(resolved.total_entries)
        .map_err(|_| invalid_zip_data("ZIP entry count exceeds addressable memory"))?;
    let min_cd_bytes = (entry_count as u64)
        .checked_mul(ZIP_CENTRAL_DIRECTORY_HEADER_BYTES as u64)
        .ok_or_else(|| invalid_zip_data("ZIP central directory minimum size overflow"))?;
    if resolved.cd_size < min_cd_bytes {
        return Err(invalid_zip_data(
            "ZIP central directory is smaller than required for declared entries",
        ));
    }

    let cd_end = resolved.cd_offset + resolved.cd_size;
    source.seek(SeekFrom::Start(resolved.cd_offset))?;
    let mut cursor = resolved.cd_offset;
    let mut seen_names = HashSet::<Vec<u8>>::with_capacity(entry_count);
    let mut duplicate_raw_names = Vec::new();
    let mut has_ambiguous_legacy_encoding = false;
    let mut fixed = [0u8; ZIP_CENTRAL_DIRECTORY_HEADER_BYTES];
    let mut min_local_header_offset: Option<u64> = None;

    for _ in 0..entry_count {
        source.read_exact(&mut fixed)?;
        if fixed[0..4] != ZIP_CENTRAL_DIRECTORY_HEADER_SIGNATURE {
            return Err(invalid_zip_data(
                "ZIP central directory entry signature is invalid",
            ));
        }
        let flags = read_le_u16(&fixed, 8);
        let compression_method = read_le_u16(&fixed, 10);
        let compressed_size_32 = read_le_u32(&fixed, 20);
        let uncompressed_size_32 = read_le_u32(&fixed, 24);
        let name_len = usize::from(read_le_u16(&fixed, 28));
        let extra_len = usize::from(read_le_u16(&fixed, 30));
        let comment_len = usize::from(read_le_u16(&fixed, 32));
        let disk_start_16 = read_le_u16(&fixed, 34);
        let local_header_offset_32 = read_le_u32(&fixed, 42);
        let entry_total_len = (ZIP_CENTRAL_DIRECTORY_HEADER_BYTES as u64)
            .checked_add(name_len as u64)
            .and_then(|v| v.checked_add(extra_len as u64))
            .and_then(|v| v.checked_add(comment_len as u64))
            .ok_or_else(|| invalid_zip_data("ZIP central directory entry length overflow"))?;
        let next_cursor = cursor
            .checked_add(entry_total_len)
            .ok_or_else(|| invalid_zip_data("ZIP central directory cursor overflow"))?;
        if next_cursor > cd_end {
            return Err(invalid_zip_data(
                "ZIP central directory entry exceeds declared central directory bounds",
            ));
        }
        let mut raw_name = vec![0u8; name_len];
        source.read_exact(&mut raw_name)?;
        let extra = if extra_len > 0 {
            let mut buf = vec![0u8; extra_len];
            source.read_exact(&mut buf)?;
            buf
        } else {
            Vec::new()
        };
        let raw_comment = if comment_len > 0 {
            let mut buf = vec![0u8; comment_len];
            source.read_exact(&mut buf)?;
            buf
        } else {
            Vec::new()
        };
        let entry_meta = inspect_central_directory_extra(
            &extra,
            &raw_name,
            &raw_comment,
            flags,
            compression_method,
            uncompressed_size_32,
            compressed_size_32,
            local_header_offset_32,
            disk_start_16,
        )?;
        // 未带 0x7075 Unicode 路径块时，非 UTF-8 标志下的非 ASCII 字节或 UTF-8 标志下的非法 UTF-8 字节
        // 均会导致 zip-8.6.0（\u{FFFD} / CP437）与 zip-9.8.2（UTF-8 / CP437）产生跨解析器路径解码分叉。
        if entry_meta.effective_name.is_none()
            && (((flags & ZIP_FLAG_UTF8_ENCODING) == 0 && raw_name.iter().any(|&b| b >= 0x80))
                || ((flags & ZIP_FLAG_UTF8_ENCODING) != 0
                    && std::str::from_utf8(&raw_name).is_err()))
        {
            has_ambiguous_legacy_encoding = true;
        }
        let effective_name = entry_meta.effective_name.unwrap_or(raw_name);
        if !seen_names.insert(effective_name.clone()) {
            duplicate_raw_names.push(String::from_utf8_lossy(&effective_name).into_owned());
        }
        let effective_compressed_size = entry_meta.compressed_size;
        let local_header_offset = entry_meta.local_header_offset;
        let physical_local_header_offset = resolved
            .prepended_bytes
            .checked_add(local_header_offset)
            .ok_or_else(|| invalid_zip_data("ZIP central directory entry offset overflows"))?;
        if effective_compressed_size > archive_bytes
            || physical_local_header_offset
                .checked_add(effective_compressed_size)
                .is_none_or(|end| end > resolved.cd_offset)
        {
            return Err(invalid_zip_data(
                "ZIP central directory entry compressed range overflows or exceeds archive bounds",
            ));
        }
        min_local_header_offset = Some(
            min_local_header_offset.map_or(physical_local_header_offset, |min| {
                min.min(physical_local_header_offset)
            }),
        );
        cursor = next_cursor;
    }

    if cursor != cd_end {
        return Err(invalid_zip_data(
            "ZIP central directory contains unreferenced trailing bytes",
        ));
    }

    let mut prepended_bytes = resolved.prepended_bytes;
    if entry_count > 0 {
        let first_local_header_offset = min_local_header_offset.unwrap_or(prepended_bytes);
        prepended_bytes = prepended_bytes.max(first_local_header_offset);
        if first_local_header_offset
            .checked_add(ZIP_LOCAL_FILE_HEADER_BYTES as u64)
            .is_none_or(|end| end > resolved.cd_offset)
        {
            return Err(invalid_zip_data(
                "ZIP first local file header exceeds central directory bounds",
            ));
        }
        // 无论是否检测到前导偏移，首个条目的物理偏移处均必须真实存在 PK\x03\x04 本地文件头，
        // 避免篡改 cd_offset 的损坏归档被误判为带前导数据的合法 ZIP 容器。
        let mut first_sig = [0u8; 4];
        source.seek(SeekFrom::Start(first_local_header_offset))?;
        source.read_exact(&mut first_sig)?;
        if first_sig != ZIP_LOCAL_FILE_HEADER_SIGNATURE {
            return Err(invalid_zip_data(
                "ZIP archive does not start with a valid local file header signature",
            ));
        }
    } else if resolved.cd_offset > 0 {
        prepended_bytes = prepended_bytes.max(resolved.cd_offset);
    }

    Ok(ZipCentralDirectoryInspection {
        declared_entry_count: resolved.total_entries,
        total_entries: entry_count,
        exceeds_max_entries: false,
        prepended_bytes,
        central_directory_offset: resolved.cd_offset,
        duplicate_raw_names,
        has_ambiguous_legacy_encoding,
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::{ZipWriter, write::SimpleFileOptions};

    use super::*;

    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, payload) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(payload).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn find_eocd(bytes: &[u8]) -> usize {
        (0..=bytes.len() - ZIP_END_OF_CENTRAL_DIRECTORY_BYTES)
            .rev()
            .find(|&offset| {
                bytes[offset..offset + 4] == ZIP_END_OF_CENTRAL_DIRECTORY_SIGNATURE
                    && offset
                        + ZIP_END_OF_CENTRAL_DIRECTORY_BYTES
                        + usize::from(read_le_u16(bytes, offset + 20))
                        == bytes.len()
            })
            .expect("测试 ZIP 必须包含标准 EOCD")
    }

    #[test]
    fn accepts_clean_zip_and_detects_max_entries_limit() {
        let bytes = build_zip(&[("a.txt", b"alpha"), ("b.txt", b"beta")]);
        let inspection =
            inspect_zip_central_directory(&mut Cursor::new(&bytes), bytes.len() as u64, 16)
                .unwrap();
        assert!(!inspection.exceeds_max_entries);
        assert_eq!(inspection.total_entries, 2);
        assert_eq!(inspection.prepended_bytes, 0);
        assert!(!inspection.has_duplicate_raw_names());
        assert!(!inspection.has_ambiguous_legacy_encoding);

        let mut archive = open_zip_archive_known_zero(Cursor::new(&bytes)).unwrap();
        assert_eq!(archive.len(), 2);
        assert!(
            !check_archive_entry_ranges_and_overlap(
                &mut archive,
                inspection.central_directory_offset,
                bytes.len() as u64,
            )
            .unwrap()
        );

        let limited =
            inspect_zip_central_directory(&mut Cursor::new(&bytes), bytes.len() as u64, 1).unwrap();
        assert!(limited.exceeds_max_entries);
        assert_eq!(limited.declared_entry_count, 2);
    }

    #[test]
    fn detects_prepended_bytes_and_rejects_trailing_garbage() {
        let base = build_zip(&[("item.txt", b"payload")]);
        let mut with_prefix = b"PREFIX-123".to_vec();
        with_prefix.extend_from_slice(&base);
        let prefixed = inspect_zip_central_directory(
            &mut Cursor::new(&with_prefix),
            with_prefix.len() as u64,
            16,
        )
        .unwrap();
        assert_eq!(prefixed.prepended_bytes, 10);

        let mut with_trailing = base;
        with_trailing.push(0x42);
        let err = inspect_zip_central_directory(
            &mut Cursor::new(&with_trailing),
            with_trailing.len() as u64,
            16,
        )
        .expect_err("存在未声明尾随字节必须拒收");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn detects_shared_local_header_overlap_without_docx_dependency() {
        let payload = b"repeated-entry-payload".repeat(8);
        let mut bytes = build_zip(&[("first.txt", &payload), ("second.txt", &payload)]);
        let (h0, crc0, comp0, uncomp0) = {
            let mut archive = open_zip_archive_known_zero(Cursor::new(&bytes)).unwrap();
            let first = archive.by_index_raw(0).unwrap();
            (
                first.header_start(),
                first.crc32(),
                first.compressed_size(),
                first.size(),
            )
        };
        let eocd_pos = find_eocd(&bytes);
        let cd_offset = usize::try_from(read_le_u32(&bytes, eocd_pos + 16)).unwrap();
        let first_name_len = usize::from(read_le_u16(&bytes, cd_offset + 28));
        let first_extra_len = usize::from(read_le_u16(&bytes, cd_offset + 30));
        let first_comment_len = usize::from(read_le_u16(&bytes, cd_offset + 32));
        let second_cd = cd_offset
            + ZIP_CENTRAL_DIRECTORY_HEADER_BYTES
            + first_name_len
            + first_extra_len
            + first_comment_len;
        bytes[second_cd + 16..second_cd + 20].copy_from_slice(&crc0.to_le_bytes());
        bytes[second_cd + 20..second_cd + 24]
            .copy_from_slice(&u32::try_from(comp0).unwrap().to_le_bytes());
        bytes[second_cd + 24..second_cd + 28]
            .copy_from_slice(&u32::try_from(uncomp0).unwrap().to_le_bytes());
        bytes[second_cd + 42..second_cd + 46]
            .copy_from_slice(&u32::try_from(h0).unwrap().to_le_bytes());

        let cd = inspect_zip_central_directory(&mut Cursor::new(&bytes), bytes.len() as u64, 16)
            .unwrap();
        let mut archive = open_zip_archive_known_zero(Cursor::new(&bytes)).unwrap();
        assert!(
            check_archive_entry_ranges_and_overlap(
                &mut archive,
                cd.central_directory_offset,
                bytes.len() as u64,
            )
            .unwrap()
        );
    }
}
