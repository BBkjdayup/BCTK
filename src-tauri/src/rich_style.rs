pub(crate) fn list_marker<'a>(style: Option<&str>, html_type: Option<&'a str>) -> Option<&'a str> {
    let mut result = html_type;
    let mut important = false;
    for declaration in style.unwrap_or("").split(';') {
        let Some((name, value)) = declaration.split_once(':') else {
            continue;
        };
        let shorthand = name.trim().eq_ignore_ascii_case("list-style");
        if !shorthand && !name.trim().eq_ignore_ascii_case("list-style-type") {
            continue;
        }
        let lower = value.trim().to_ascii_lowercase();
        let (value, priority) = match lower.split_once('!') {
            Some((name, p)) if p.trim() == "important" => (name.trim(), true),
            Some(_) => continue,
            None => (lower.as_str(), false),
        };
        // 按 CSS 语法忽略空声明值（例如 `list-style:` 或 `list-style-type:`），避免误退化为 `"disc"`。
        if value.is_empty() {
            continue;
        }
        let mut tokens = value
            .split_ascii_whitespace()
            .filter(|s| !shorthand || !matches!(*s, "inside" | "outside"));
        let first = tokens.next().unwrap_or("disc");
        let first = match (first, tokens.next(), tokens.next()) {
            (kind, None, None) => kind,
            ("none", Some(kind), None) | (kind, Some("none"), None) if shorthand => kind,
            _ => "unsupported",
        };
        let kind = match first {
            "upper-alpha" | "upper-latin" => "A",
            "lower-alpha" | "lower-latin" => "a",
            "upper-roman" => "I",
            "lower-roman" => "i",
            "decimal" => "1",
            "decimal-leading-zero" => "01",
            "none" => "none",
            "disc" => "disc",
            "circle" => "circle",
            "square" => "square",
            _ => "unsupported",
        };
        if !important || priority {
            result = Some(kind);
            important = priority;
        }
    }
    result
}

/// Resolve supported inline longhands in source order, with CSS declaration priority.
#[derive(Default)]
pub(crate) struct TextDecoration {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub strike: bool,
    pub strike_explicit: Option<bool>,
    pub underline: Option<&'static str>,
    pub underline_explicit: bool,
}

fn is_css_length_or_keyword(token: &str) -> bool {
    if matches!(token, "auto" | "from-font") {
        return true;
    }
    if token == "0" {
        return true;
    }
    for suffix in [
        "px", "em", "rem", "pt", "pc", "mm", "cm", "in", "ex", "ch", "%",
    ] {
        if let Some(num) = token.strip_suffix(suffix) {
            if num.is_empty()
                || num.starts_with('+')
                || num.starts_with('-')
                || num == "."
                || num.ends_with('.')
                || !num.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                || num.bytes().filter(|&b| b == b'.').count() > 1
            {
                return false;
            }
            return num
                .parse::<f32>()
                .ok()
                .is_some_and(|v| v.is_finite() && v >= 0.0);
        }
    }
    false
}

fn is_valid_css_angle(token: &str) -> bool {
    for suffix in ["deg", "rad", "grad", "turn"] {
        if let Some(num) = token.strip_suffix(suffix) {
            let unsigned = num
                .strip_prefix('+')
                .or_else(|| num.strip_prefix('-'))
                .unwrap_or(num);
            if unsigned.is_empty()
                || unsigned == "."
                || unsigned.ends_with('.')
                || !unsigned.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                || unsigned.bytes().filter(|&b| b == b'.').count() > 1
            {
                return false;
            }
            return num.parse::<f32>().ok().is_some_and(f32::is_finite);
        }
    }
    false
}

fn is_plausible_css_color(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    if let Some(hex) = token.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if let Some(inner) = token
        .strip_prefix("rgb(")
        .or_else(|| token.strip_prefix("rgba("))
        .or_else(|| token.strip_prefix("hsl("))
        .or_else(|| token.strip_prefix("hsla("))
        .and_then(|s| s.strip_suffix(')'))
    {
        return !inner.contains('(') && !inner.contains(')');
    }
    matches!(
        token,
        "currentcolor"
            | "transparent"
            | "black"
            | "white"
            | "red"
            | "green"
            | "blue"
            | "yellow"
            | "orange"
            | "purple"
            | "pink"
            | "gray"
            | "grey"
            | "silver"
            | "maroon"
            | "olive"
            | "lime"
            | "aqua"
            | "teal"
            | "navy"
            | "fuchsia"
            | "brown"
            | "cyan"
            | "magenta"
            | "inherit"
            | "initial"
            | "unset"
            | "revert"
    )
}

/// 将 CSS 声明值按空白拆分，保留括号函数（如 `rgb(0, 0, 0)`）作为单个 token。
fn split_css_tokens(value: &str) -> Vec<&str> {
    let bytes = value.as_bytes();
    let mut tokens = Vec::new();
    let mut start = None;
    let mut paren_depth = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        match b {
            b'(' => {
                if start.is_none() {
                    start = Some(idx);
                }
                paren_depth += 1;
            }
            b')' => {
                if start.is_none() {
                    start = Some(idx);
                }
                paren_depth = paren_depth.saturating_sub(1);
            }
            b' ' | b'\t' | b'\n' | b'\r' | 0x0C if paren_depth == 0 => {
                if let Some(s) = start.take() {
                    tokens.push(&value[s..idx]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(idx);
                }
            }
        }
    }
    if let Some(s) = start {
        tokens.push(&value[s..]);
    }
    tokens
}

pub(crate) fn text_decoration(tag: &str, css: Option<&str>) -> TextDecoration {
    let mut line = (false, (tag == "u", matches!(tag, "s" | "strike" | "del")));
    let mut line_explicit = false;
    let mut kind = (false, "solid");
    let mut weight = (false, matches!(tag, "strong" | "b").then_some(true));
    let mut italic = (false, matches!(tag, "em" | "i").then_some(true));
    let mut thickness = (false, false);
    for rule in css.unwrap_or_default().split(';') {
        let Some((key, raw)) = rule.split_once(':') else {
            continue;
        };
        let raw = raw.trim().to_ascii_lowercase();
        let (value, priority) = match raw.split_once('!') {
            Some((v, suffix)) if suffix.trim() == "important" => (v.trim(), true),
            Some(_) => continue,
            None => (raw.as_str(), false),
        };
        if value.is_empty() {
            continue;
        }
        let words = split_css_tokens(value);
        if words.is_empty() {
            continue;
        }
        let prop = key.trim().to_ascii_lowercase();
        match prop.as_str() {
            "font-weight" if priority || !weight.0 => {
                let parsed = match value {
                    "bold" | "bolder" => Some(true),
                    "normal" | "lighter" => Some(false),
                    other
                        if !other.is_empty()
                            && !other.starts_with('0')
                            && other.bytes().all(|b| b.is_ascii_digit()) =>
                    {
                        other
                            .parse::<u16>()
                            .ok()
                            .filter(|v| (1..=1000).contains(v))
                            .map(|v| v >= 600)
                    }
                    _ => None,
                };
                if parsed.is_some() {
                    weight = (priority, parsed);
                }
            }
            "font-style" if priority || !italic.0 => {
                let parsed = match words.as_slice() {
                    ["italic"] | ["oblique"] => Some(true),
                    ["oblique", angle] if is_valid_css_angle(angle) => Some(true),
                    ["normal"] => Some(false),
                    _ => None,
                };
                if parsed.is_some() {
                    italic = (priority, parsed);
                }
            }
            "text-decoration-line" if priority || !line.0 => {
                let valid = if words.len() == 1 && words[0] == "none" {
                    true
                } else {
                    let mut seen = Vec::with_capacity(words.len());
                    words.iter().all(|&w| {
                        matches!(w, "underline" | "line-through" | "overline" | "blink")
                            && !seen.contains(&w)
                            && {
                                seen.push(w);
                                true
                            }
                    })
                };
                if valid {
                    line = (
                        priority,
                        (
                            words.contains(&"underline"),
                            words.contains(&"line-through"),
                        ),
                    );
                    line_explicit = true;
                }
            }
            "text-decoration-style" if priority || !kind.0 => {
                if words.len() == 1
                    && let Some(&matched) = ["solid", "double", "dotted", "dashed", "wavy"]
                        .iter()
                        .find(|&&v| v == words[0])
                {
                    kind = (priority, matched);
                }
            }
            "text-decoration-thickness" if priority || !thickness.0 => {
                if words.len() == 1 && is_css_length_or_keyword(words[0]) {
                    thickness = (priority, words[0] == "3px");
                }
            }
            "text-decoration" => {
                // 严格解析简写：含任意非法或冲突 token 时丢弃整条声明，避免污染已有值或 priority
                let mut seen_none = false;
                let mut seen_lines = Vec::new();
                let mut parsed_style: Option<&'static str> = None;
                let mut parsed_thickness: Option<bool> = None;
                let mut seen_color = false;
                let mut valid = true;
                for &w in &words {
                    if w == "none" {
                        if seen_none || !seen_lines.is_empty() {
                            valid = false;
                            break;
                        }
                        seen_none = true;
                    } else if matches!(w, "underline" | "line-through" | "overline" | "blink") {
                        if seen_none || seen_lines.contains(&w) {
                            valid = false;
                            break;
                        }
                        seen_lines.push(w);
                    } else if let Some(&s) = ["solid", "double", "dotted", "dashed", "wavy"]
                        .iter()
                        .find(|&&v| v == w)
                    {
                        if parsed_style.is_some() {
                            valid = false;
                            break;
                        }
                        parsed_style = Some(s);
                    } else if is_css_length_or_keyword(w) {
                        if parsed_thickness.is_some() {
                            valid = false;
                            break;
                        }
                        parsed_thickness = Some(w == "3px");
                    } else if !seen_color && is_plausible_css_color(w) {
                        seen_color = true;
                    } else {
                        valid = false;
                        break;
                    }
                }
                if !valid {
                    continue;
                }
                if priority || !line.0 {
                    line = (
                        priority,
                        (
                            seen_lines.contains(&"underline"),
                            seen_lines.contains(&"line-through"),
                        ),
                    );
                    line_explicit = true;
                }
                if priority || !kind.0 {
                    kind = (priority, parsed_style.unwrap_or("solid"));
                }
                if priority || !thickness.0 {
                    thickness = (priority, parsed_thickness.unwrap_or(false));
                }
            }
            _ => {}
        }
    }
    let underline = line.1.0.then_some(match (kind.1, thickness.1) {
        ("dotted", true) => "dotted-heavy",
        ("dashed", true) => "dashed-heavy",
        ("wavy", true) => "wavy-heavy",
        ("solid", true) => "solid-heavy",
        (value, _) => value,
    });
    let strike_explicit = if line_explicit {
        Some(line.1.1)
    } else if matches!(tag, "s" | "strike" | "del") {
        Some(true)
    } else {
        None
    };
    TextDecoration {
        bold: weight.1,
        italic: italic.1,
        strike: line.1.1,
        strike_explicit,
        underline,
        underline_explicit: line_explicit,
    }
}
