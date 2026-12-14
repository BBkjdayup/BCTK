//! tex2word math engine — LaTeX math -> OMML (OfficeMath).
//!
//! A LaTeX-math parser builds a small AST, and an OMML renderer produces the
//! `m:` elements Word edits as native equations. The public entry point wraps
//! the rendered content in an `<m:oMath>` element (the `m` namespace is declared
//! on the document root by the back-end).

mod omml;
mod parser;
mod symbols;

/// Render inline LaTeX math to a complete `<m:oMath>…</m:oMath>` element.
pub fn to_omath(latex: &str) -> String {
    format!("<m:oMath>{}</m:oMath>", omml::render(&parser::parse(latex)))
}

/// Convert only when every input structure can be represented. Never return a
/// partial equation after an unsupported command or malformed argument.
pub fn try_to_omath(latex: &str) -> Result<String, String> {
    if latex.trim().is_empty() {
        return Err("公式为空".into());
    }
    if latex.len() > 64 * 1024 {
        return Err("公式超过 64 KB".into());
    }
    if latex.chars().any(|c| !matches!(c, '\t' | '\n' | '\r' | ' '..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')) {
        return Err("公式包含无法写入 Word 的控制字符".into());
    }
    let node = parser::parse_checked(latex)?;
    let content = omml::try_render(&node, omml::MAX_OMML_OUTPUT_BYTES)?;
    if content.is_empty() {
        return Err("公式没有可导出的内容".into());
    }
    Ok(format!("<m:oMath>{content}</m:oMath>"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_in_omath() {
        let x = to_omath("x^2");
        assert!(x.starts_with("<m:oMath>") && x.ends_with("</m:oMath>"));
        assert!(x.contains("<m:sSup>"));
    }

    #[test]
    fn full_expression() {
        // E = mc^2 -> a leading text run (E=m, adjacent runs merge) + sSup for c^2
        let x = to_omath("E = mc^2");
        assert!(x.contains("<m:sSup>"));
        assert!(x.contains('E') && x.contains("<m:t>c</m:t>"));
    }

    #[test]
    fn sparse_matrix_oom_bomb_is_rejected_without_allocation_explosion() {
        // 构造接近 64 KiB 的稀疏矩阵矩形填充载荷（1 行超宽 + 上万空行），必须瞬时返回 Err
        let mut payload = String::from(r"\begin{matrix}1");
        payload.push_str(&"&".repeat(20_000));
        payload.push('1');
        payload.push_str(&r"\\1".repeat(14_000));
        payload.push_str(r"\end{matrix}");
        assert!(
            payload.len() <= 64 * 1024,
            "payload len = {}",
            payload.len()
        );
        let err = try_to_omath(&payload).expect_err("超大稀疏矩阵必须在解析阶段被拦截");
        assert!(err.contains("上限"), "unexpected error: {err}");

        // 即使直接调用宽容的 to_omath 也不得 OOM
        let fallback = to_omath(&payload);
        assert!(fallback.len() < 1024, "fallback len = {}", fallback.len());

        // 嵌套多个合法尺寸矩阵累计超 2048 单元格也必须被拦截
        let block_row = "1&".repeat(15) + "1";
        let block = format!(
            r"\begin{{matrix}}{}\end{{matrix}}",
            [block_row.as_str(); 16].join(r"\\")
        ); // 16x16 = 256 格
        let nested_overflow = [block.as_str(); 9].join("+"); // 9 * 256 = 2304 > 2048
        assert!(
            try_to_omath(&nested_overflow).is_err(),
            "累计超 2048 格的多矩阵公式必须返回 Err"
        );
    }

    #[test]
    fn escaped_linebreak_before_end_and_xml_nonchars_are_handled_safely() {
        // `\\end{matrix}` 中的 `\\` 是换行，不能提前闭合矩阵环境
        let mat = try_to_omath(r"\begin{matrix}a\\end{matrix}\end{matrix}")
            .expect("带 \\\\end{matrix} 的矩阵必须正确匹配外层 \\end{matrix}");
        assert_eq!(mat.matches("<m:mr>").count(), 2, "{mat}");
        assert!(mat.contains("end"), "{mat}");

        // XML 1.0 非字符 U+FFFE / U+FFFF 在 to_omath 中必须被静默过滤，绝不写入输出
        let nonchar = to_omath("x\u{FFFE}y\u{FFFF}z");
        assert!(!nonchar.contains('\u{FFFE}'), "{nonchar}");
        assert!(!nonchar.contains('\u{FFFF}'), "{nonchar}");
        assert!(nonchar.contains("xyz"), "{nonchar}");

        let only_ffff = to_omath("\u{FFFF}");
        assert!(!only_ffff.contains('\u{FFFF}'), "{only_ffff}");
    }
}
