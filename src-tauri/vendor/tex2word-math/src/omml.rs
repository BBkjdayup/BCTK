//! Math AST -> OMML (OfficeMath) XML — the `m:` namespace elements Word edits
//! natively. A subset of the Python `mathml/omml.py`.

use crate::parser::Node;

/// OMML 单公式最大输出字节上限（2 MiB），防止异常结构展开触发内存耗尽。
pub(crate) const MAX_OMML_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

/// Is `c` a character that is legal in XML 1.0 text? Control characters other
/// than tab/newline/carriage-return and XML 1.0 non-characters (`U+FFFE`/`U+FFFF`)
/// are forbidden and would make the document part unparseable, so they are dropped.
fn is_xml_char(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\r'
            | ' '..='\u{d7ff}'
            | '\u{e000}'..='\u{fffd}'
            | '\u{10000}'..='\u{10ffff}'
    )
}

/// 带累计字节预算上限的 OMML 顺序写入器，实时拦截超大展开避免 OOM。
struct OmmlWriter {
    out: String,
    max_bytes: usize,
}

impl OmmlWriter {
    fn new(max_bytes: usize) -> Self {
        Self {
            out: String::new(),
            max_bytes,
        }
    }

    fn push_str(&mut self, s: &str) -> Result<(), String> {
        if self.out.len().saturating_add(s.len()) > self.max_bytes {
            return Err("公式转换后的 OMML 体积超过安全上限".into());
        }
        self.out.push_str(s);
        Ok(())
    }

    fn push_char(&mut self, c: char) -> Result<(), String> {
        if self.out.len().saturating_add(c.len_utf8()) > self.max_bytes {
            return Err("公式转换后的 OMML 体积超过安全上限".into());
        }
        self.out.push(c);
        Ok(())
    }

    /// 转义 XML 文本与属性值并写入缓冲区；丢弃 XML 1.0 非法字符。
    fn push_escaped(&mut self, s: &str) -> Result<(), String> {
        for c in s.chars() {
            match c {
                '&' => self.push_str("&amp;")?,
                '<' => self.push_str("&lt;")?,
                '>' => self.push_str("&gt;")?,
                '"' => self.push_str("&quot;")?,
                c if is_xml_char(c) => self.push_char(c)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn write_run(&mut self, s: &str) -> Result<(), String> {
        if s.is_empty() {
            return Ok(());
        }
        if s.starts_with(char::is_whitespace) || s.ends_with(char::is_whitespace) {
            self.push_str("<m:r><m:t xml:space=\"preserve\">")?;
        } else {
            self.push_str("<m:r><m:t>")?;
        }
        self.push_escaped(s)?;
        self.push_str("</m:t></m:r>")
    }

    fn write_upright(&mut self, s: &str) -> Result<(), String> {
        if s.is_empty() {
            return Ok(());
        }
        self.push_str("<m:r><m:rPr><m:nor/></m:rPr><m:t xml:space=\"preserve\">")?;
        self.push_escaped(s)?;
        self.push_str("</m:t></m:r>")
    }

    /// 将节点渲染到容器（`m:e`/`m:num` 等）中，若为空则补齐空 `<m:r><m:t></m:t></m:r>`。
    fn write_cell(&mut self, node: &Node) -> Result<(), String> {
        let before = self.out.len();
        self.write_node(node)?;
        if self.out.len() == before {
            self.push_str("<m:r><m:t></m:t></m:r>")?;
        }
        Ok(())
    }

    fn write_node(&mut self, node: &Node) -> Result<(), String> {
        match node {
            Node::Run(s) => self.write_run(s),
            Node::Upright(s) => self.write_upright(s),
            Node::Row(items) => {
                for item in items {
                    self.write_node(item)?;
                }
                Ok(())
            }
            Node::Frac(num, den) => {
                self.push_str("<m:f><m:fPr><m:type m:val=\"bar\"/></m:fPr><m:num>")?;
                self.write_cell(num)?;
                self.push_str("</m:num><m:den>")?;
                self.write_cell(den)?;
                self.push_str("</m:den></m:f>")
            }
            Node::NoBarFrac(num, den) => {
                self.push_str("<m:f><m:fPr><m:type m:val=\"noBar\"/></m:fPr><m:num>")?;
                self.write_cell(num)?;
                self.push_str("</m:num><m:den>")?;
                self.write_cell(den)?;
                self.push_str("</m:den></m:f>")
            }
            Node::Sup(base, sup) => {
                self.push_str("<m:sSup><m:e>")?;
                self.write_cell(base)?;
                self.push_str("</m:e><m:sup>")?;
                self.write_cell(sup)?;
                self.push_str("</m:sup></m:sSup>")
            }
            Node::Sub(base, sub) => {
                self.push_str("<m:sSub><m:e>")?;
                self.write_cell(base)?;
                self.push_str("</m:e><m:sub>")?;
                self.write_cell(sub)?;
                self.push_str("</m:sub></m:sSub>")
            }
            Node::SubSup(base, sub, sup) => {
                self.push_str("<m:sSubSup><m:e>")?;
                self.write_cell(base)?;
                self.push_str("</m:e><m:sub>")?;
                self.write_cell(sub)?;
                self.push_str("</m:sub><m:sup>")?;
                self.write_cell(sup)?;
                self.push_str("</m:sup></m:sSubSup>")
            }
            Node::Sqrt(rad) => {
                self.push_str("<m:rad><m:radPr><m:degHide m:val=\"1\"/></m:radPr><m:deg/><m:e>")?;
                self.write_cell(rad)?;
                self.push_str("</m:e></m:rad>")
            }
            Node::Root(index, rad) => {
                self.push_str("<m:rad><m:radPr><m:degHide m:val=\"0\"/></m:radPr><m:deg>")?;
                self.write_cell(index)?;
                self.push_str("</m:deg><m:e>")?;
                self.write_cell(rad)?;
                self.push_str("</m:e></m:rad>")
            }
            Node::Nary {
                op,
                sub,
                sup,
                body,
                over_under,
            } => {
                let limloc = if *over_under { "undOvr" } else { "subSup" };
                let sub_hide = if sub.is_some() { "0" } else { "1" };
                let sup_hide = if sup.is_some() { "0" } else { "1" };
                self.push_str("<m:nary><m:naryPr><m:chr m:val=\"")?;
                self.push_escaped(op)?;
                self.push_str("\"/><m:limLoc m:val=\"")?;
                self.push_str(limloc)?;
                self.push_str("\"/><m:subHide m:val=\"")?;
                self.push_str(sub_hide)?;
                self.push_str("\"/><m:supHide m:val=\"")?;
                self.push_str(sup_hide)?;
                self.push_str("\"/></m:naryPr><m:sub>")?;
                if let Some(n) = sub {
                    self.write_node(n)?;
                }
                self.push_str("</m:sub><m:sup>")?;
                if let Some(n) = sup {
                    self.write_node(n)?;
                }
                self.push_str("</m:sup><m:e>")?;
                self.write_cell(body)?;
                self.push_str("</m:e></m:nary>")
            }
            Node::Delim { open, close, body } => {
                self.push_str("<m:d><m:dPr><m:begChr m:val=\"")?;
                self.push_escaped(open)?;
                self.push_str("\"/><m:endChr m:val=\"")?;
                self.push_escaped(close)?;
                self.push_str("\"/></m:dPr><m:e>")?;
                self.write_cell(body)?;
                self.push_str("</m:e></m:d>")
            }
            Node::Accent { chr, base } => {
                let mut buf = [0u8; 4];
                let chr_str = chr.encode_utf8(&mut buf);
                self.push_str("<m:acc><m:accPr><m:chr m:val=\"")?;
                self.push_escaped(chr_str)?;
                self.push_str("\"/></m:accPr><m:e>")?;
                self.write_cell(base)?;
                self.push_str("</m:e></m:acc>")
            }
            Node::Bar { top, base } => {
                self.push_str("<m:bar><m:barPr><m:pos m:val=\"")?;
                self.push_str(if *top { "top" } else { "bot" })?;
                self.push_str("\"/></m:barPr><m:e>")?;
                self.write_cell(base)?;
                self.push_str("</m:e></m:bar>")
            }
            Node::Styled { sty, text } => {
                if text.is_empty() {
                    Ok(())
                } else {
                    self.push_str("<m:r><m:rPr><m:sty m:val=\"")?;
                    self.push_str(sty)?;
                    self.push_str("\"/></m:rPr><m:t xml:space=\"preserve\">")?;
                    self.push_escaped(text)?;
                    self.push_str("</m:t></m:r>")
                }
            }
            Node::Binom(num, den) => {
                self.push_str(
                    "<m:d><m:dPr><m:begChr m:val=\"(\"/><m:endChr m:val=\")\"/></m:dPr><m:e>\
                     <m:f><m:fPr><m:type m:val=\"noBar\"/></m:fPr><m:num>",
                )?;
                self.write_cell(num)?;
                self.push_str("</m:num><m:den>")?;
                self.write_cell(den)?;
                self.push_str("</m:den></m:f></m:e></m:d>")
            }
            Node::GroupChr { chr, pos, base } => {
                let mut buf = [0u8; 4];
                let chr_str = chr.encode_utf8(&mut buf);
                self.push_str("<m:groupChr><m:groupChrPr><m:chr m:val=\"")?;
                self.push_escaped(chr_str)?;
                self.push_str("\"/><m:pos m:val=\"")?;
                self.push_str(pos)?;
                self.push_str("\"/></m:groupChrPr><m:e>")?;
                self.write_cell(base)?;
                self.push_str("</m:e></m:groupChr>")
            }
            Node::Limit { upper, base, limit } => {
                if *upper {
                    self.push_str("<m:limUpp><m:e>")?;
                    self.write_cell(base)?;
                    self.push_str("</m:e><m:lim>")?;
                    self.write_cell(limit)?;
                    self.push_str("</m:lim></m:limUpp>")
                } else {
                    self.push_str("<m:limLow><m:e>")?;
                    self.write_cell(base)?;
                    self.push_str("</m:e><m:lim>")?;
                    self.write_cell(limit)?;
                    self.push_str("</m:lim></m:limLow>")
                }
            }
            Node::Boxed(base) => {
                self.push_str("<m:box><m:e>")?;
                self.write_cell(base)?;
                self.push_str("</m:e></m:box>")
            }
            Node::Matrix { rows, delim } => {
                if let Some((open, close)) = delim {
                    self.push_str("<m:d><m:dPr><m:begChr m:val=\"")?;
                    self.push_escaped(open)?;
                    self.push_str("\"/><m:endChr m:val=\"")?;
                    self.push_escaped(close)?;
                    self.push_str("\"/></m:dPr><m:e>")?;
                }
                let ncols = rows.iter().map(Vec::len).max().unwrap_or(0);
                self.push_str("<m:m>")?;
                for row in rows {
                    self.push_str("<m:mr>")?;
                    for c in 0..ncols {
                        self.push_str("<m:e>")?;
                        match row.get(c) {
                            Some(node) => self.write_cell(node)?,
                            None => self.push_str("<m:r><m:t></m:t></m:r>")?,
                        }
                        self.push_str("</m:e>")?;
                    }
                    self.push_str("</m:mr>")?;
                }
                self.push_str("</m:m>")?;
                if delim.is_some() {
                    self.push_str("</m:e></m:d>")?;
                }
                Ok(())
            }
        }
    }
}

/// 在指定输出字节上限内将数学 AST 渲染为 OMML，超限时立即返回错误。
pub fn try_render(node: &Node, max_bytes: usize) -> Result<String, String> {
    let mut writer = OmmlWriter::new(max_bytes);
    writer.write_node(node)?;
    Ok(writer.out)
}

/// Render a math node to OMML.
pub fn render(node: &Node) -> String {
    try_render(node, MAX_OMML_OUTPUT_BYTES).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    #[test]
    fn fraction_scripts_root() {
        let f = render(&parse(r"\frac{1}{2}"));
        assert!(f.contains("<m:f>") && f.contains("<m:num>") && f.contains("<m:den>"));
        assert!(render(&parse("x^2")).contains("<m:sSup>"));
        assert!(render(&parse("x_i^n")).contains("<m:sSubSup>"));
        assert!(render(&parse(r"\sqrt{2}")).contains("<m:rad>"));
    }

    #[test]
    fn function_is_upright() {
        assert!(render(&parse(r"\sin")).contains("<m:nor/>"));
    }

    #[test]
    fn font_alphabets_binom_and_mod() {
        // blackboard-bold with a "hole" letter (ℝ from Letterlike Symbols)
        assert!(render(&parse(r"\mathbb{R}")).contains("ℝ"));
        assert!(render(&parse(r"\mathbb{Z}")).contains("ℤ"));
        assert!(render(&parse(r"\mathcal{L}")).contains("ℒ"));
        assert!(render(&parse(r"\mathfrak{g}")).contains("𝔤"));
        // \mathbf -> bold styled run
        let bf = render(&parse(r"\mathbf{v}"));
        assert!(bf.contains("m:sty m:val=\"b\"") && bf.contains(">v</m:t>"));
        // \binom -> parens + no-bar fraction
        let b = render(&parse(r"\binom{n}{k}"));
        assert!(b.contains("m:type m:val=\"noBar\"") && b.contains("m:begChr m:val=\"(\""));
        // \pmod
        assert!(render(&parse(r"\pmod{n}")).contains("mod"));
    }

    #[test]
    fn amp_is_escaped() {
        assert!(render(&Node::Run("a&b".into())).contains("a&amp;b"));
    }

    #[test]
    fn nary_sum_and_int() {
        let sum = render(&parse(r"\sum_{i=1}^{n} a_i"));
        assert!(sum.contains("<m:nary>"));
        assert!(sum.contains("m:chr m:val=\"∑\""));
        assert!(sum.contains("m:limLoc m:val=\"undOvr\"")); // sums: limits above/below
        assert!(sum.contains("m:subHide m:val=\"0\"") && sum.contains("m:supHide m:val=\"0\""));
        // integral: limits as scripts, only a lower limit here
        let int = render(&parse(r"\int_0 f"));
        assert!(int.contains("m:limLoc m:val=\"subSup\""));
        assert!(int.contains("m:supHide m:val=\"1\"")); // no upper limit
    }

    #[test]
    fn matrices() {
        let p = render(&parse(r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}"));
        assert!(p.contains("<m:m>"));
        assert!(p.matches("<m:mr>").count() == 2); // two rows
        assert!(p.matches("<m:e>").count() >= 4); // 2x2 cells (+ the delim m:e)
        assert!(p.contains("m:begChr m:val=\"(\"") && p.contains("m:endChr m:val=\")\""));
        // cases: left brace only, ragged rows padded
        let c = render(&parse(r"\begin{cases} 1 & x>0 \\ 0 \end{cases}"));
        assert!(c.contains("m:begChr m:val=\"{\"") && c.contains("m:endChr m:val=\"\""));
        // bare matrix: no delimiter wrapper
        assert!(!render(&parse(r"\begin{matrix} a \\ b \end{matrix}")).contains("<m:d>"));
    }

    #[test]
    fn accents_and_bars() {
        let hat = render(&parse(r"\hat{x}"));
        assert!(hat.contains("<m:acc>") && hat.contains("m:chr m:val=\"\u{0302}\""));
        assert!(render(&parse(r"\vec{v}")).contains("m:chr m:val=\"\u{20D7}\""));
        assert!(render(&parse(r"\bar{y}")).contains("m:chr m:val=\"\u{0304}\""));
        let over = render(&parse(r"\overline{AB}"));
        assert!(over.contains("<m:bar>") && over.contains("m:pos m:val=\"top\""));
        assert!(render(&parse(r"\underline{z}")).contains("m:pos m:val=\"bot\""));
    }

    #[test]
    fn delimiters() {
        let d = render(&parse(r"\left( \frac{a}{b} \right)"));
        assert!(d.contains("<m:d>"));
        assert!(d.contains("m:begChr m:val=\"(\"") && d.contains("m:endChr m:val=\")\""));
        assert!(d.contains("<m:f>")); // the fraction inside
                                      // \left. … \right| (one-sided; . = no left delim, | = single bar)
        let one = render(&parse(r"\left. x \right|"));
        assert!(one.contains("m:begChr m:val=\"\"") && one.contains("m:endChr m:val=\"|\""));
        // \right\| gives a double bar ‖
        assert!(render(&parse(r"\left. x \right\|")).contains("m:endChr m:val=\"‖\""));
        assert!(
            render(&parse(r"\left(\left[x\right]\right)"))
                .matches("<m:d>")
                .count()
                == 2
        );
    }

    #[test]
    fn cr_is_matrix_row_separator() {
        // plain-TeX `\cr` ends a row exactly like `\\`; cells must not be empty
        let p = render(&parse(r"\begin{pmatrix}a&b\cr b&d\cr\end{pmatrix}"));
        assert_eq!(p.matches("<m:mr>").count(), 2);
        for ch in ["a", "b", "d"] {
            assert!(p.contains(&format!(">{ch}<")), "cell {ch} missing from {p}");
        }
    }

    #[test]
    fn math_class_wrappers_are_transparent() {
        // \mathbin/\mathop/… affect spacing only -> content rendered through
        assert!(render(&parse(r"a \mathbin{\land} b")).contains("∧"));
        // \mathop{…} T renders its content through (\rm is dropped; runs merge)
        let im = render(&parse(r"\mathop{\rm im} T"));
        assert!(im.contains(">im<") && im.contains(">T<"), "{im}");
    }

    #[test]
    fn normal_subgroup_and_restriction_symbols() {
        assert!(render(&parse(r"A \trianglelefteq B")).contains("⊴"));
        assert!(render(&parse(r"a \nmid b")).contains("∤"));
        assert!(render(&parse(r"T{\restriction} U")).contains("↾"));
    }

    #[test]
    fn delimiter_attribute_escapes_quote() {
        // A `"` delimiter must be escaped in the m:begChr/m:endChr attribute,
        // never emitted as a bare `m:val="""`.
        let out = render(&parse(r#"\left" x \right""#));
        assert!(!out.contains(r#"m:val="""#), "{out}");
        assert!(out.contains("&quot;"), "{out}");
    }

    #[test]
    fn control_chars_are_dropped_from_output() {
        // XML-illegal control characters must not reach the output verbatim.
        let out = render(&parse("a\u{0C}b\u{08}"));
        assert!(!out.contains('\u{0C}') && !out.contains('\u{08}'), "{out}");
    }

    #[test]
    fn extended_commands_and_escaped_linebreak_before_right() {
        assert!(crate::try_to_omath(r"\overbrace{a+b}")
            .unwrap()
            .contains("<m:groupChr>"));
        assert!(crate::try_to_omath(r"\underbrace{a+b}")
            .unwrap()
            .contains("<m:groupChr>"));
        assert!(crate::try_to_omath(r"\overset{a}{=}")
            .unwrap()
            .contains("<m:limUpp>"));
        assert!(crate::try_to_omath(r"\underset{x\to 0}{=}")
            .unwrap()
            .contains("<m:limLow>"));
        assert!(crate::try_to_omath(r"\boxed{x=1}")
            .unwrap()
            .contains("<m:box>"));
        assert!(crate::try_to_omath(r"\overleftrightarrow{AB}")
            .unwrap()
            .contains("\u{20E1}"));
        assert!(crate::try_to_omath(r"\sum\limits_{i=1}^{n} i")
            .unwrap()
            .contains("<m:nary>"));
        assert!(crate::try_to_omath(r"\biguplus_{i} A_i")
            .unwrap()
            .contains("⨄"));
        assert!(crate::try_to_omath(r"\bigsqcap_{i} A_i")
            .unwrap()
            .contains("⨅"));
        assert!(crate::try_to_omath(r"\left( a \middle| b \right)")
            .unwrap()
            .contains("<m:d>"));
        // `\\right` in matrix inside `\left(...\right)` must not terminate `\left` early.
        let mat = crate::try_to_omath(r"\left(\begin{matrix}a \\right\end{matrix}\right)").unwrap();
        assert!(mat.contains("<m:m>") && mat.contains("right"), "{mat}");
    }

    #[test]
    fn try_render_enforces_byte_budget_and_drops_xml_nonchars() {
        // 构造超过较小预算的 AST，确认 try_render 实时返回 Err 而不持续分配
        let big = Node::Matrix {
            rows: vec![vec![Node::Run("x".into()); 16]; 16],
            delim: None,
        };
        assert!(try_render(&big, 128).is_err());
        assert!(try_render(&big, 64 * 1024).is_ok());

        // XML 1.0 禁止的非字符 U+FFFE 与 U+FFFF 必须被过滤
        let clean = render(&Node::Run("a\u{FFFE}\u{FFFF}b".into()));
        assert!(
            !clean.contains('\u{FFFE}') && !clean.contains('\u{FFFF}'),
            "{clean}"
        );
        assert!(clean.contains(">ab<"), "{clean}");
    }
}
