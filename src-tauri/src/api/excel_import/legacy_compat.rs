//! 历代无损导出（`lossless-1` / `lossless-2`）截断摘要、旧版合并选项与标签解析兼容层。

use std::{
    collections::{BTreeMap, HashSet},
    io::{BufRead, BufReader, Cursor, Read},
};

use unicode_normalization::UnicodeNormalization;
use zip::ZipArchive;

use super::{LOSSLESS_EXPORT_APP, MAX_COLUMNS, MAX_IMPORT_ITEMS, reader::positioned_options};

pub(crate) const LITERAL_DIGESTS: &str = "xl/tkup-literal-digests.txt";

pub(super) const TRUNCATED: &str = "…（内容已截断）";

pub(crate) fn truncation_literal_digest(
    sheet: &str,
    row: usize,
    column: usize,
    id: &str,
    header: &str,
    value: &str,
) -> Option<String> {
    use sha2::{Digest, Sha256};
    if id.is_empty() || !value.contains(TRUNCATED) {
        return None;
    }
    let mut hash = Sha256::new();
    for field in [
        sheet,
        &row.to_string(),
        &column.to_string(),
        id,
        header,
        value,
    ] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field.as_bytes());
    }
    Some(format!("v2:{:x}", hash.finalize()))
}

fn open_zip_part_case_insensitive<'a, 'b>(
    archive: &'a mut ZipArchive<Cursor<&'b [u8]>>,
    expected_lower: &str,
) -> Option<zip::read::ZipFile<'a, Cursor<&'b [u8]>>> {
    let matched_index = (0..archive.len()).find(|&index| {
        archive
            .by_index_raw(index)
            .ok()
            .and_then(|part| {
                part.enclosed_name().map(|p| {
                    p.to_string_lossy()
                        .replace('\\', "/")
                        .eq_ignore_ascii_case(expected_lower)
                })
            })
            .unwrap_or(false)
    })?;
    archive.by_index(matched_index).ok()
}

/// 单条字面量摘要允许的最大原始行字节数（合法 `v2:` + 64 位 hex + `\r\n` 仅 69 字节），
/// 用于防止无换行超长单行引发大内存分配。
const MAX_LITERAL_DIGEST_LINE_BYTES: usize = 128;

/// 校验单行文本是否为合法截断字面量摘要：64 位小写十六进制，或 `v2:` 前缀加 64 位小写十六进制。
fn is_valid_literal_digest(line: &str) -> bool {
    let hex = line.strip_prefix("v2:").unwrap_or(line);
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 将单行缓冲校验并写入摘要集合；超过条目上限 `max_entries` 时返回 `false` 通知上层立即中止。
pub(super) fn push_literal_digest_line(
    buf: &mut Vec<u8>,
    overflow: &mut bool,
    digests: &mut HashSet<String>,
    max_entries: usize,
) -> bool {
    let was_overflow = *overflow;
    *overflow = false;
    if was_overflow {
        buf.clear();
        return true;
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    if let Ok(line) = std::str::from_utf8(buf)
        && is_valid_literal_digest(line)
        && !digests.contains(line)
    {
        if digests.len() >= max_entries {
            buf.clear();
            return false;
        }
        digests.insert(line.to_owned());
    }
    buf.clear();
    true
}

/// 以有界流式方式从工作簿中读取 `xl/tkup-literal-digests.txt`，
/// 仅接受合法 SHA-256 摘要格式并强制限制单行长度、总字节数与条目上限，防止短行洪水放大内存。
pub(super) fn literal_digests(bytes: &[u8]) -> HashSet<String> {
    let max_entries = MAX_IMPORT_ITEMS * MAX_COLUMNS;
    let max_bytes = 68 * max_entries as u64;
    let Ok(mut archive) = crate::zip_guard::open_zip_archive_known_zero(Cursor::new(bytes)) else {
        return HashSet::new();
    };
    let Some(part) = open_zip_part_case_insensitive(&mut archive, LITERAL_DIGESTS) else {
        return HashSet::new();
    };
    if part.size() > max_bytes {
        return HashSet::new();
    }
    let mut reader = BufReader::new(part.take(max_bytes.saturating_add(1)));
    let mut digests = HashSet::new();
    let mut total_read = 0u64;
    let mut line_buf = Vec::<u8>::with_capacity(MAX_LITERAL_DIGEST_LINE_BYTES);
    let mut line_overflow = false;
    loop {
        let chunk = match reader.fill_buf() {
            Ok([]) => break,
            Ok(buf) => buf,
            Err(_) => return HashSet::new(),
        };
        let chunk_len = chunk.len();
        total_read = total_read.saturating_add(chunk_len as u64);
        if total_read > max_bytes {
            return HashSet::new();
        }
        let mut start = 0usize;
        while start < chunk_len {
            let rest = &chunk[start..];
            match rest.iter().position(|&b| b == b'\n') {
                Some(nl_offset) => {
                    let segment = &rest[..nl_offset];
                    if !line_overflow {
                        if line_buf.len().saturating_add(segment.len())
                            > MAX_LITERAL_DIGEST_LINE_BYTES
                        {
                            line_overflow = true;
                            line_buf.clear();
                        } else {
                            line_buf.extend_from_slice(segment);
                        }
                    }
                    if !push_literal_digest_line(
                        &mut line_buf,
                        &mut line_overflow,
                        &mut digests,
                        max_entries,
                    ) {
                        return HashSet::new();
                    }
                    start += nl_offset + 1;
                }
                None => {
                    if !line_overflow {
                        if line_buf.len().saturating_add(rest.len()) > MAX_LITERAL_DIGEST_LINE_BYTES
                        {
                            line_overflow = true;
                            line_buf.clear();
                        } else {
                            line_buf.extend_from_slice(rest);
                        }
                    }
                    start = chunk_len;
                }
            }
        }
        reader.consume(chunk_len);
    }
    if (!line_buf.is_empty() || line_overflow)
        && !push_literal_digest_line(&mut line_buf, &mut line_overflow, &mut digests, max_entries)
    {
        return HashSet::new();
    }
    digests
}

pub(super) fn export_format(bytes: &[u8]) -> Option<u8> {
    let Ok(mut archive) = crate::zip_guard::open_zip_archive_known_zero(Cursor::new(bytes)) else {
        return None;
    };
    let part = open_zip_part_case_insensitive(&mut archive, "docprops/app.xml")?;
    let mut xml = String::new();
    if part.size() > 8192 || part.take(8193).read_to_string(&mut xml).is_err() {
        return None;
    }
    if xml.contains(&format!("<Application>{LOSSLESS_EXPORT_APP}</Application>")) {
        Some(2)
    } else if xml.contains("<Application>TK试题题库 (lossless-1)</Application>") {
        Some(1)
    } else if xml.contains("<Application>TK试题题库</Application>") {
        Some(0)
    } else {
        None
    }
}

pub(super) fn first_distinct_cell(values: impl Iterator<Item = String>) -> (String, bool) {
    let mut populated = values.filter(|value| !value.trim().is_empty());
    let first = populated.next().unwrap_or_default();
    let conflict = populated.any(|other| other != first);
    (first, conflict)
}

// Decode only the label and its delimiter. Compatibility normalization of the
// remaining text would change ordinary content such as superscripts.
fn option_marker(line: &str) -> Option<(char, char, &str)> {
    let mut chars = line.trim_start().chars();
    let label = match chars.next()? {
        ch @ ('a'..='z' | 'A'..='Z') => ch.to_ascii_uppercase(),
        ch @ 'Ａ'..='Ｚ' => char::from(b'A' + (ch as u32 - 'Ａ' as u32) as u8),
        ch @ 'ａ'..='ｚ' => char::from(b'A' + (ch as u32 - 'ａ' as u32) as u8),
        _ => return None,
    };
    let delimiter = chars.next()?;
    let bare = matches!(delimiter, ' ' | '\t' | '　');
    if !bare && !matches!(delimiter, '.' | '．' | '、' | ':' | '：' | ')' | '）') {
        return None;
    }
    let rest = chars.as_str();
    Some((
        label,
        match delimiter {
            '．' => '.',
            '：' => ':',
            '）' => ')',
            _ if bare => ' ',
            other => other,
        },
        if bare {
            rest
        } else {
            rest.strip_prefix(' ').unwrap_or(rest)
        },
    ))
}

pub(super) fn parse_combined_options(value: &str) -> (Vec<String>, bool) {
    let mut options = BTreeMap::<char, String>::new();
    let mut last_label: Option<char> = None;
    let mut first_delimiter = None;
    let mut remaining = [0_usize; 26];
    let mut has_explicit_labels = false;
    for (label, delimiter, _) in value.lines().filter_map(option_marker) {
        remaining[label as usize - 'A' as usize] += 1;
        has_explicit_labels |= !delimiter.is_whitespace();
    }
    let mut review = false;
    for line in value.lines() {
        if let Some((label, delimiter, body)) = option_marker(line) {
            let index = label as usize - 'A' as usize;
            remaining[index] -= 1;
            let expected = last_label.map_or(0, |last| last as usize - 'A' as usize + 1);
            review |= index != expected;
            if !delimiter.is_whitespace() {
                review |= *first_delimiter.get_or_insert(delimiter) != delimiter;
            }
            // The old writer used identical punctuation for labels and prose.
            // Offer a grouping for review and keep the verbatim cell alongside it.
            let mut prefix = body.trim_start().chars();
            let starts_word = prefix
                .next()
                .is_some_and(|ch| ch.is_lowercase() || ch.is_uppercase())
                && prefix.next().is_some_and(|ch| {
                    ch.is_alphabetic() || ch.is_whitespace() || matches!(ch, '.' | '．')
                });
            let marked =
                last_label.is_some() && (!delimiter.is_whitespace() || !has_explicit_labels);
            // After two choices even an ordinary numbered or Chinese line can be
            // either the next choice or a quotation inside the preceding one.
            review |= marked && (starts_word || options.len() >= 2);
            let sentence = starts_word
                && body.split_whitespace().nth(1).is_some()
                && body.trim_end().ends_with(['.', '!', '?', '。', '！', '？']);
            let terminal = index == expected
                && options.len() >= 2
                && !remaining[index + 1..].iter().any(|&n| n > 0);
            let follows_intro = last_label
                .and_then(|key| options.get(&key))
                .is_some_and(|text| {
                    let end = text.trim_end();
                    end.ends_with([':', '：'])
                        || end.ends_with("如下")
                        || sentence
                            && end.split_whitespace().count() > 1
                            && end.split_whitespace().next_back().is_some_and(|word| {
                                ["by", "from", "with", "of", "to"]
                                    .iter()
                                    .any(|prep| word.eq_ignore_ascii_case(prep))
                            })
                });
            review |= marked && follows_intro;
            let continuation = marked
                && (starts_word && remaining[index] > 0
                    || index > expected && sentence
                    || terminal && follows_intro);
            if !(continuation || delimiter.is_whitespace() && has_explicit_labels)
                && let std::collections::btree_map::Entry::Vacant(slot) = options.entry(label)
            {
                slot.insert(body.to_owned());
                last_label = Some(label);
                continue;
            }
            review = true;
        }
        if last_label.is_none() && !line.trim().is_empty() {
            review = true;
            last_label = Some('A');
        }
        if let Some(label) = last_label {
            let body = options.entry(label).or_default();
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(line);
        }
    }
    (positioned_options(options), review)
}

pub(super) fn split_tags(value: &str) -> Vec<String> {
    distinct_tags(value.split(['、', ',', '，', ';', '；', '\n', '\r']))
}

pub(super) fn distinct_tags<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .filter_map(|value| {
            let key = value.nfkc().collect::<String>().to_lowercase();
            seen.insert(key).then(|| value.to_owned())
        })
        .collect()
}

pub(super) fn without_empty_placeholder(value: &str) -> String {
    let normalized = value.nfkc().collect::<String>();
    if matches!(
        normalized.trim(),
        "(未填写)" | "（未填写）" | "(未填写)。" | "（未填写）。"
    ) {
        String::new()
    } else {
        value.to_owned()
    }
}

pub(super) fn truncate_chars(value: &str, maximum: usize) -> String {
    if value.chars().count() <= maximum {
        value.to_owned()
    } else {
        value.chars().take(maximum).collect()
    }
}
