/// Only the ordinary and fullwidth ASCII spellings represent option labels.
/// Compatibility normalization would turn mathematical symbols like ℂ into C.
pub(super) fn fold_width(text: &str) -> String {
    text.trim()
        .chars()
        .map(|ch| match ch {
            '！'..='～' => char::from((ch as u32 - 0xfee0) as u8),
            _ => ch,
        })
        .collect()
}

pub(super) fn word_literal(text: &str) -> bool {
    let folded = fold_width(text);
    folded.len() > 1
        && folded
            .split(|ch: char| ch.is_whitespace() || ch == '/')
            .all(|word| word.bytes().all(|b| b.is_ascii_alphabetic()))
}

pub(super) fn positions(text: &str, option_count: usize) -> Option<Vec<usize>> {
    let text = fold_width(text);
    let separator = |ch: char| ch.is_whitespace() || matches!(ch, ',' | ';' | '、' | '/');
    if text.starts_with(separator) || text.ends_with(separator) {
        return None;
    }
    let groups: Vec<_> = text.split(separator).filter(|s| !s.is_empty()).collect();
    if groups.is_empty()
        || !groups
            .iter()
            .all(|s| s.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        return None;
    }
    let explicit = groups.iter().all(|s| s.len() == 1)
        || (groups.len() > 1
            && groups
                .iter()
                .all(|s| s.bytes().all(|b| (b'A'..=b'H').contains(&b))))
        || (text.contains([',', ';', '、', '/'])
            && (groups.iter().any(|s| s.len() == 1)
                || groups
                    .iter()
                    .all(|s| s.bytes().all(|b| b.is_ascii_uppercase()))));
    let keys: Vec<_> = groups
        .iter()
        .flat_map(|s| s.bytes())
        .map(|b| usize::from(b.to_ascii_uppercase() - b'A'))
        .collect();
    let compact = groups.len() == 1
        || groups
            .iter()
            .all(|s| s.bytes().all(|b| b.is_ascii_uppercase()));
    (explicit || compact && keys.iter().all(|&i| i < option_count)).then_some(keys)
}
