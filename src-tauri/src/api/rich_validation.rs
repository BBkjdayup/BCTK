use super::{
    content_identity,
    models::{CommandError, CommandResult, RichContentApi},
};

pub(super) const MAX_RICH_HTML_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_RICH_DOCUMENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_RICH_PLAIN_BYTES: usize = 512 * 1024;
const MAX_SOURCE_OOXML_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum RichContentPolicy {
    Question { allow_empty: bool },
    DraftField,
    // A full document batch is bounded by the caller's payload limit.
    DraftDocument,
}

pub(super) fn validate_rich_content(
    label: &str,
    content: &RichContentApi,
    policy: RichContentPolicy,
) -> CommandResult<()> {
    let question = matches!(policy, RichContentPolicy::Question { .. });
    let enforce_field_limits = !matches!(policy, RichContentPolicy::DraftDocument);
    validate_rich_document(label, content, enforce_field_limits, question)?;
    if contains_reserved_separator(&content.html)
        || contains_reserved_separator(&content.plain_text)
        || content
            .source_ooxml
            .as_ref()
            .is_some_and(|xml| contains_reserved_separator(xml))
    {
        return Err(CommandError::validation(format!(
            "{label}包含软件保留的控制字符，请删除后重试。"
        )));
    }
    if enforce_field_limits && content.html.len() > MAX_RICH_HTML_BYTES {
        return Err(CommandError::validation(format!(
            "{label}的富文本超过 {} MB 的安全上限。",
            MAX_RICH_HTML_BYTES / 1024 / 1024
        )));
    }
    if enforce_field_limits && content.plain_text.len() > MAX_RICH_PLAIN_BYTES {
        return Err(CommandError::validation(format!(
            "{label}的可搜索文字过长{}。",
            if question { "，请拆分内容" } else { "" }
        )));
    }
    if enforce_field_limits
        && content
            .source_ooxml
            .as_ref()
            .is_some_and(|xml| xml.len() > MAX_SOURCE_OOXML_BYTES)
    {
        return Err(CommandError::validation(format!(
            "{label}保留的 Word 原始内容超过安全上限。"
        )));
    }
    if contains_unsafe_rich_html(&content.html) {
        return Err(CommandError::new(
            "UNSAFE_RICH_CONTENT",
            format!(
                "{label}中包含不安全的网页代码，已停止{}保存。",
                if question { "" } else { "自动" }
            ),
        ));
    }
    if matches!(policy, RichContentPolicy::Question { allow_empty: false })
        && !content_identity::has_content(content)
    {
        return Err(CommandError::validation(format!("{label}不能为空。")));
    }
    Ok(())
}

pub(super) fn contains_reserved_separator(value: &str) -> bool {
    value
        .chars()
        .any(|character| matches!(character, '\u{1e}' | '\u{1f}'))
}

fn contains_disallowed_document_control_char(value: &str) -> bool {
    value.chars().any(|c| {
        matches!(
            c,
            '\u{00}'..='\u{08}'
                | '\u{0b}'
                | '\u{0c}'
                | '\u{0e}'..='\u{1f}'
                | '\u{fffe}'
                | '\u{ffff}'
        )
    })
}

fn json_value_contains_disallowed_control_char(value: &serde_json::Value) -> bool {
    let mut stack = vec![value];
    while let Some(current) = stack.pop() {
        match current {
            serde_json::Value::String(s) => {
                if contains_disallowed_document_control_char(s) {
                    return true;
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    stack.push(item);
                }
            }
            serde_json::Value::Object(map) => {
                for val in map.values() {
                    stack.push(val);
                }
            }
            _ => {}
        }
    }
    false
}

/// 剥离 CSS `/*...*/` 注释并解码 CSS 反斜杠转义（如 `\75rl(`），用于防止样式安全校验被转义绕过。
fn normalize_css_for_security(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut decoded = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        if chars[i] == '\\' && i + 1 < chars.len() {
            let mut hex_end = i + 1;
            while hex_end < chars.len()
                && hex_end - (i + 1) < 6
                && chars[hex_end].is_ascii_hexdigit()
            {
                hex_end += 1;
            }
            if hex_end > i + 1 {
                let hex_str: String = chars[i + 1..hex_end].iter().collect();
                if let Ok(code) = u32::from_str_radix(&hex_str, 16)
                    && let Some(ch) = char::from_u32(code)
                {
                    decoded.push(ch);
                }
                i = hex_end;
                if i < chars.len() && chars[i].is_ascii_whitespace() {
                    i += 1;
                }
            } else {
                decoded.push(chars[i + 1]);
                i += 2;
            }
            continue;
        }
        decoded.push(chars[i]);
        i += 1;
    }
    decoded
        .chars()
        .filter(|ch| !ch.is_ascii_control() && !ch.is_ascii_whitespace())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn is_unsafe_url_value(raw_value: &str, allow_data_image: bool) -> bool {
    let compact: String = raw_value
        .chars()
        .filter(|ch| !ch.is_ascii_control() && !ch.is_ascii_whitespace())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    if compact.is_empty() || compact.starts_with('#') {
        return false;
    }
    if compact.starts_with("//") || compact.starts_with('\\') || compact.starts_with("/\\") {
        return true;
    }
    if compact.starts_with("https://")
        || compact.starts_with("http://")
        || compact.starts_with("mailto:")
    {
        return false;
    }
    if allow_data_image
        && [
            "data:image/png;base64,",
            "data:image/jpeg;base64,",
            "data:image/jpg;base64,",
            "data:image/gif;base64,",
            "data:image/webp;base64,",
            "data:image/bmp;base64,",
        ]
        .iter()
        .any(|prefix| compact.starts_with(prefix))
    {
        return false;
    }
    // 严格协议白名单：仅允许无冒号的相对路径，或首个路径/查询/锚点分隔符位于冒号之前的相对路径。
    match compact.find(':') {
        None => false,
        Some(colon) => match compact.find(['/', '\\', '?', '#']) {
            Some(sep) => sep >= colon,
            None => true,
        },
    }
}

fn is_unsafe_css_value(raw_value: &str) -> bool {
    let compact = normalize_css_for_security(raw_value);
    compact.contains("expression(")
        || compact.contains("javascript:")
        || compact.contains("vbscript:")
        || compact.contains("url(")
        || compact.contains("image(")
        || compact.contains("image-set(")
        || compact.contains("-webkit-image-set(")
        || compact.contains("cross-fade(")
        || compact.contains("element(")
        || compact.contains("-moz-element(")
        || compact.contains("src(")
        || compact.contains("@import")
        || compact.contains("-moz-binding")
        || compact.contains("behavior:")
}

fn contains_unsafe_rich_html(html: &str) -> bool {
    // 完全通过 HTML5 解析器遍历真实元素与实体解码后的属性，既封堵 <img/onerror=...>、
    // CSS 注释/转义（ur/**/l(、\75rl(）、HTML 实体编码 javascript: 绕过，
    // 又避免原始子串黑名单误杀正文里讨论 `javascript:`/`srcdoc=` 的正常编程题文本。
    let fragment = scraper::Html::parse_fragment(html);
    for node in fragment.tree.nodes() {
        let Some(element) = node.value().as_element() else {
            continue;
        };
        let tag = element.name();
        if matches!(
            tag,
            "script"
                | "iframe"
                | "object"
                | "embed"
                | "link"
                | "meta"
                | "base"
                | "style"
                | "svg"
                | "math"
                | "form"
                | "input"
                | "button"
                | "textarea"
                | "select"
                | "option"
                | "frame"
                | "frameset"
                | "applet"
                | "audio"
                | "video"
                | "source"
                | "track"
                | "marquee"
                | "template"
                | "noscript"
                | "noembed"
                | "noframes"
                | "xmp"
                | "title"
                | "head"
                | "canvas"
                | "portal"
        ) {
            return true;
        }
        for (raw_name, raw_value) in element.attrs() {
            let name = raw_name.to_ascii_lowercase();
            if (name.starts_with("on") && name.len() > 2)
                || matches!(name.as_str(), "srcdoc" | "formaction" | "ping")
            {
                return true;
            }
            if matches!(
                name.as_str(),
                "href"
                    | "src"
                    | "action"
                    | "xlink:href"
                    | "poster"
                    | "data"
                    | "background"
                    | "lowsrc"
            ) && is_unsafe_url_value(raw_value, tag == "img" && name == "src")
            {
                return true;
            }
            if name == "srcset"
                && raw_value.split(',').any(|candidate| {
                    let url = candidate.split_whitespace().next().unwrap_or("");
                    is_unsafe_url_value(url, tag == "img")
                })
            {
                return true;
            }
            if name == "style" && is_unsafe_css_value(raw_value) {
                return true;
            }
        }
    }
    false
}

/// 递归校验 Tiptap JSON 文档节点及 mark 中的全部属性（事件、链接协议、图片源、样式声明），
/// 防止绕过 HTML 校验夹带危险属性或协议。
fn validate_tiptap_document_safety(label: &str, root: &serde_json::Value) -> CommandResult<()> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let Some(object) = node.as_object() else {
            continue;
        };
        if object
            .get("text")
            .and_then(serde_json::Value::as_str)
            .is_some_and(contains_disallowed_document_control_char)
        {
            return Err(CommandError::validation(format!(
                "{label}包含软件保留或不支持的控制字符，请删除后重试。"
            )));
        }
        let is_image_node = object
            .get("type")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|kind| kind.eq_ignore_ascii_case("image"));
        if let Some(attrs) = object.get("attrs").and_then(serde_json::Value::as_object) {
            for (raw_key, raw_value) in attrs {
                if json_value_contains_disallowed_control_char(raw_value) {
                    return Err(CommandError::validation(format!(
                        "{label}包含软件保留或不支持的控制字符，请删除后重试。"
                    )));
                }
                let key = raw_key.to_ascii_lowercase();
                if (key.starts_with("on") && key.len() > 2)
                    || matches!(key.as_str(), "srcdoc" | "formaction" | "ping")
                {
                    return Err(CommandError::new(
                        "UNSAFE_RICH_CONTENT",
                        format!("{label}的文档 JSON 中包含不安全的交互属性，已停止保存。"),
                    ));
                }
                let is_url_attr = matches!(
                    key.as_str(),
                    "href"
                        | "src"
                        | "action"
                        | "xlink:href"
                        | "poster"
                        | "data"
                        | "background"
                        | "lowsrc"
                );
                if is_url_attr {
                    match raw_value {
                        serde_json::Value::Null => {}
                        serde_json::Value::String(value) => {
                            if is_unsafe_url_value(value, is_image_node && key == "src") {
                                return Err(CommandError::new(
                                    "UNSAFE_RICH_CONTENT",
                                    format!(
                                        "{label}的文档 JSON 中包含不安全的链接协议，已停止保存。"
                                    ),
                                ));
                            }
                        }
                        _ => {
                            return Err(CommandError::new(
                                "UNSAFE_RICH_CONTENT",
                                format!(
                                    "{label}的文档 JSON 中包含非字符串的链接属性，已停止保存。"
                                ),
                            ));
                        }
                    }
                } else if key == "srcset" {
                    match raw_value {
                        serde_json::Value::Null => {}
                        serde_json::Value::String(value) => {
                            if value.split(',').any(|candidate| {
                                let url = candidate.split_whitespace().next().unwrap_or("");
                                is_unsafe_url_value(url, is_image_node)
                            }) {
                                return Err(CommandError::new(
                                    "UNSAFE_RICH_CONTENT",
                                    format!(
                                        "{label}的文档 JSON 中包含不安全的图片源地址，已停止保存。"
                                    ),
                                ));
                            }
                        }
                        _ => {
                            return Err(CommandError::new(
                                "UNSAFE_RICH_CONTENT",
                                format!(
                                    "{label}的文档 JSON 中包含非字符串的 srcset 属性，已停止保存。"
                                ),
                            ));
                        }
                    }
                } else if key == "style" {
                    match raw_value {
                        serde_json::Value::Null => {}
                        serde_json::Value::String(value) => {
                            if is_unsafe_css_value(value) {
                                return Err(CommandError::new(
                                    "UNSAFE_RICH_CONTENT",
                                    format!(
                                        "{label}的文档 JSON 中包含不安全的样式声明，已停止保存。"
                                    ),
                                ));
                            }
                        }
                        _ => {
                            return Err(CommandError::new(
                                "UNSAFE_RICH_CONTENT",
                                format!(
                                    "{label}的文档 JSON 中包含非字符串的样式属性，已停止保存。"
                                ),
                            ));
                        }
                    }
                }
            }
        }
        if let Some(marks) = object.get("marks").and_then(serde_json::Value::as_array) {
            for mark in marks {
                stack.push(mark);
            }
        }
        if let Some(children) = object.get("content").and_then(serde_json::Value::as_array) {
            for child in children {
                stack.push(child);
            }
        }
    }
    Ok(())
}

fn tiptap_document_has_non_empty_content(root: &serde_json::Value) -> bool {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let Some(object) = node.as_object() else {
            continue;
        };
        if let Some(kind) = object.get("type").and_then(serde_json::Value::as_str) {
            if kind == "text"
                && object
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|text| !text.trim().is_empty())
            {
                return true;
            }
            if matches!(
                kind,
                "image"
                    | "mathNode"
                    | "table"
                    | "bulletList"
                    | "orderedList"
                    | "codeBlock"
                    | "blockquote"
                    | "heading"
                    | "hardBreak"
                    | "horizontalRule"
            ) {
                return true;
            }
        }
        if let Some(children) = object.get("content").and_then(serde_json::Value::as_array) {
            for child in children {
                stack.push(child);
            }
        }
    }
    false
}

fn validate_rich_document(
    label: &str,
    content: &RichContentApi,
    enforce_document_limit: bool,
    question: bool,
) -> CommandResult<()> {
    match content.schema_version {
        1 => {
            if content.editor.is_some()
                || content.editor_version.is_some()
                || content.document.is_some()
            {
                return Err(CommandError::validation(format!(
                    "{label}的旧内容版本不能携带编辑器 JSON。"
                )));
            }
        }
        2 => {
            if content.editor.as_deref() != Some("tiptap") {
                return Err(CommandError::validation(format!(
                    "{label}的编辑器类型不受支持。"
                )));
            }
            let version = content.editor_version.as_deref().unwrap_or_default().trim();
            if version.is_empty() || version.chars().count() > 64 {
                return Err(CommandError::validation(format!(
                    "{label}的编辑器版本无效。"
                )));
            }
            let document = content.document.as_ref().ok_or_else(|| {
                CommandError::validation(format!("{label}缺少 Tiptap 文档 JSON。"))
            })?;
            if document.get("type").and_then(serde_json::Value::as_str) != Some("doc") {
                return Err(CommandError::validation(format!(
                    "{label}的 Tiptap 文档根节点无效。"
                )));
            }
            if enforce_document_limit
                && serde_json::to_vec(document)
                    .map_err(CommandError::database)?
                    .len()
                    > MAX_RICH_DOCUMENT_BYTES
            {
                return Err(CommandError::validation(format!(
                    "{label}的 Tiptap 文档 JSON 超过安全上限。"
                )));
            }
            validate_tiptap_document_safety(label, document)?;
            if content.html.trim().is_empty() && tiptap_document_has_non_empty_content(document) {
                return Err(CommandError::validation(format!(
                    "{label}缺少与文档 JSON 同步的富文本 HTML，请重新打开编辑后再保存。"
                )));
            }
        }
        _ => {
            return Err(CommandError::validation(format!(
                "{label}使用了{}软件{}支持的内容版本。",
                if question { "" } else { "当前" },
                if question { "暂不" } else { "不" }
            )));
        }
    }
    Ok(())
}

pub(super) fn rich_content_bytes(content: &RichContentApi) -> usize {
    content
        .html
        .len()
        .saturating_add(content.plain_text.len())
        .saturating_add(
            content
                .source_ooxml
                .as_ref()
                .map_or(0, std::string::String::len),
        )
        .saturating_add(
            content
                .document
                .as_ref()
                .and_then(|document| serde_json::to_vec(document).ok())
                .map_or(0, |document| document.len()),
        )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{contains_unsafe_rich_html, validate_tiptap_document_safety};
    #[test]
    fn unsafe_rich_html_detection_blocks_xss_and_allows_safe_markup() {
        assert!(contains_unsafe_rich_html("<img src=x onerror =alert(1)>"));
        assert!(contains_unsafe_rich_html("<img/onerror=alert(1) src=x>"));
        assert!(contains_unsafe_rich_html("<svg onload=alert(1)></svg>"));
        assert!(contains_unsafe_rich_html(
            r#"<a href="java&#x73;cript:alert(1)">click</a>"#
        ));
        assert!(contains_unsafe_rich_html(
            r#"<span style="background:url(javascript:alert(1))">x</span>"#
        ));
        assert!(contains_unsafe_rich_html(
            r#"<span style="background:\75rl(https://evil.test/x)">x</span>"#
        ));
        assert!(contains_unsafe_rich_html(
            r#"<span style="background:ur/**/l(https://evil.test/x)">x</span>"#
        ));
        assert!(!contains_unsafe_rich_html("<strong>on call</strong>"));
        assert!(!contains_unsafe_rich_html(
            "<p>前端题：解释 <code>javascript:void(0)</code> 与 <code>srcdoc=</code> 的含义。</p>"
        ));
        assert!(!contains_unsafe_rich_html(
            r#"<p><u style="text-decoration:underline double">重点</u></p>"#
        ));
        let bad_doc = json!({
            "type": "doc",
            "content": [{
                "type": "paragraph",
                "content": [{
                    "type": "text",
                    "text": "click",
                    "marks": [{ "type": "link", "attrs": { "href": "javascript:alert(1)" } }]
                }]
            }]
        });
        assert!(validate_tiptap_document_safety("题干", &bad_doc).is_err());
        // 严格协议白名单与 CSS image-set 拦截
        assert!(contains_unsafe_rich_html(
            r#"<a href="blob:https://evil.test/id">click</a>"#
        ));
        assert!(contains_unsafe_rich_html(
            r#"<a href="data:text/plain;base64,QQ==">click</a>"#
        ));
        assert!(contains_unsafe_rich_html(
            r#"<span style="background:image-set(url(a.png) 1x)">x</span>"#
        ));
        assert!(contains_unsafe_rich_html(
            r#"<span style="background:-webkit-image-set('a.png' 1x)">x</span>"#
        ));
        assert!(!contains_unsafe_rich_html(
            r#"<img src="data:image/png;base64,iVBORw0KGgo=" alt="ok">"#
        ));
        assert!(contains_unsafe_rich_html(
            r#"<img src="data:image/svg+xml;base64,PHN2Zz4=" alt="bad">"#
        ));
        let bad_event_doc = json!({
            "type": "doc",
            "content": [{
                "type": "image",
                "attrs": { "src": "https://example.com/a.png", "onError": "alert(1)" }
            }]
        });
        assert!(validate_tiptap_document_safety("题干", &bad_event_doc).is_err());
        let bad_css_doc = json!({
            "type": "doc",
            "content": [{
                "type": "paragraph",
                "attrs": { "STYLE": "background:image-set('x.png' 1x)" }
            }]
        });
        assert!(validate_tiptap_document_safety("题干", &bad_css_doc).is_err());
        // 拦截反斜杠 / 混合斜杠协议相对 URL 与保留分隔符
        assert!(contains_unsafe_rich_html(
            r#"<a href="\\evil.test/x">click</a>"#
        ));
        assert!(contains_unsafe_rich_html(
            r#"<a href="/\evil.test/x">click</a>"#
        ));
        assert!(contains_unsafe_rich_html(
            r#"<a href="\/evil.test/x">click</a>"#
        ));
        assert!(contains_unsafe_rich_html(
            r#"<a href="//evil.test:8080/x">click</a>"#
        ));
        assert!(contains_unsafe_rich_html(
            r#"<a href="\evil.test/x">click</a>"#
        ));
        let reserved_html = super::RichContentApi {
            schema_version: 1,
            editor: None,
            editor_version: None,
            html: "<p>a\u{1e}b</p>".into(),
            plain_text: "ab".into(),
            document: None,
            source_ooxml: None,
        };
        assert!(
            super::validate_rich_content(
                "题干",
                &reserved_html,
                super::RichContentPolicy::Question { allow_empty: false },
            )
            .is_err()
        );
        let empty_html_with_doc = super::RichContentApi {
            schema_version: 2,
            editor: Some("tiptap".into()),
            editor_version: Some("3.0".into()),
            html: String::new(),
            plain_text: "x".into(),
            document: Some(json!({
                "type": "doc",
                "content": [{ "type": "paragraph", "content": [{ "type": "mathNode", "attrs": { "latex": "x" } }] }]
            })),
            source_ooxml: None,
        };
        assert!(
            super::validate_rich_content(
                "题干",
                &empty_html_with_doc,
                super::RichContentPolicy::Question { allow_empty: false },
            )
            .is_err()
        );
        // 拦截 <noscript> mXSS 及同类原始文本/嵌入式危险标签
        for payload in [
            r#"<noscript><p title="</noscript><img src=x onerror=alert(1)>"></noscript>"#,
            "<NOEMBED><img src=x onerror=alert(1)></NOEMBED>",
            "<noframes>fallback</noframes>",
            "<xmp><script>alert(1)</script></xmp>",
            "<title></title><img src=x onerror=alert(1)>",
            "<head><base href=\"https://evil.test/\"></head>",
            "<canvas width=\"10\" height=\"10\"></canvas>",
            "<portal src=\"https://evil.test/\"></portal>",
        ] {
            assert!(
                contains_unsafe_rich_html(payload),
                "危险标签载荷必须被拦截：{payload}"
            );
        }

        // 拦截 CSS image() / element() / -moz-element() 及其注释与反斜杠转义变形
        for css_payload in [
            r#"<span style="background:image('https://evil.test/x.png')">x</span>"#,
            r#"<span style="background:im/**/age('https://evil.test/x.png')">x</span>"#,
            r#"<span style="background:\69mage('https://evil.test/x.png')">x</span>"#,
            r#"<span style="background:element(#target)">x</span>"#,
            r#"<span style="background:\65lement(#target)">x</span>"#,
            r#"<span style="background:-moz-element(#target)">x</span>"#,
            r#"<span style="background:-\6doz-element(#target)">x</span>"#,
        ] {
            assert!(
                contains_unsafe_rich_html(css_payload),
                "危险 CSS 函数必须被拦截：{css_payload}"
            );
        }

        // Tiptap JSON 中 URL 类属性、srcset 与 style 为非字符串/非 null 类型必须返回 UNSAFE_RICH_CONTENT
        for bad_doc in [
            json!({
                "type": "doc",
                "content": [{
                    "type": "paragraph",
                    "content": [{
                        "type": "text",
                        "text": "link",
                        "marks": [{ "type": "link", "attrs": { "href": ["javascript:alert(1)"] } }]
                    }]
                }]
            }),
            json!({
                "type": "doc",
                "content": [{ "type": "image", "attrs": { "src": 123 } }]
            }),
            json!({
                "type": "doc",
                "content": [{ "type": "image", "attrs": { "src": null, "srcset": ["https://evil.test/a.png 1x"] } }]
            }),
            json!({
                "type": "doc",
                "content": [{ "type": "paragraph", "attrs": { "style": { "background": "url(https://evil.test/a.png)" } } }]
            }),
            json!({
                "type": "doc",
                "content": [{ "type": "paragraph", "attrs": { "style": true } }]
            }),
            json!({
                "type": "doc",
                "content": [{ "type": "paragraph", "attrs": { "style": "background:image('a.png')" } }]
            }),
            json!({
                "type": "doc",
                "content": [{ "type": "paragraph", "attrs": { "style": "background:-moz-element(#x)" } }]
            }),
        ] {
            let err = validate_tiptap_document_safety("题干", &bad_doc)
                .expect_err("非字符串链接/样式属性或危险 CSS 函数必须被拒收");
            assert_eq!(err.code, "UNSAFE_RICH_CONTENT", "{bad_doc}");
        }

        // 合法 null 占位属性（如 Tiptap 默认 src: null / href: null / style: null）必须正常放行
        let valid_null_attrs_doc = json!({
            "type": "doc",
            "content": [
                { "type": "image", "attrs": { "resourceId": "018f4b00-0000-7000-8000-000000000001", "src": null, "style": null } },
                { "type": "paragraph", "attrs": { "style": null }, "content": [{ "type": "text", "text": "ok", "marks": [{ "type": "link", "attrs": { "href": null } }] }] }
            ]
        });
        assert!(validate_tiptap_document_safety("题干", &valid_null_attrs_doc).is_ok());
    }
}
