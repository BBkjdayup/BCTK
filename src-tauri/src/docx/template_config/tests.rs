use std::{
    env, fs,
    io::{Cursor, Read},
};

use zip::ZipArchive;

use super::*;
use crate::docx::package::test_support::{
    CONTENT_TYPES, ROOT_RELS, minimal_docx, package_with_entries,
};

const DOCUMENT: &str = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:r><w:t>学校期末考试</w:t></w:r></w:p>
<w:p><w:r><w:t>姓名：________</w:t></w:r></w:p>
<w:sectPr/>
</w:body></w:document>"#;

const SAMPLE_PAPER: &str = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:b/><w:sz w:val="36"/></w:rPr><w:t>学校期末考试</w:t></w:r></w:p>
<w:p><w:pPr><w:pStyle w:val="SectionHeading"/></w:pPr><w:r><w:rPr><w:rFonts w:eastAsia="黑体"/><w:sz w:val="28"/></w:rPr><w:t>一、选择题</w:t></w:r></w:p>
<w:p><w:pPr><w:ind w:firstLine="420"/></w:pPr><w:r><w:rPr><w:rFonts w:eastAsia="宋体"/><w:sz w:val="28"/></w:rPr><w:t>1. 原来的题目</w:t></w:r></w:p>
<w:p><w:pPr><w:ind w:left="420"/></w:pPr><w:r><w:rPr><w:rFonts w:eastAsia="宋体"/><w:sz w:val="28"/></w:rPr><w:t>A. 原来的选项</w:t></w:r></w:p>
<w:p><w:r><w:t>命题人：张老师</w:t></w:r></w:p>
<w:sectPr/>
</w:body></w:document>"#;

const LAYOUT_TEMPLATE: &str = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:rFonts w:eastAsia="宋体"/><w:sz w:val="21"/></w:rPr><w:t>学校：第一中学</w:t></w:r></w:p>
<w:sdt><w:sdtPr><w:tag w:val="ZT_TITLE"/></w:sdtPr><w:sdtContent><w:p/></w:sdtContent></w:sdt>
<w:sdt><w:sdtPr><w:tag w:val="ZT_QUESTIONS"/></w:sdtPr><w:sdtContent><w:p/></w:sdtContent></w:sdt>
<w:sectPr><w:pgSz w:w="16838" w:h="11906"/><w:pgMar w:top="720" w:right="900" w:bottom="1080" w:left="1260" w:header="560" w:footer="680"/><w:cols w:num="2" w:space="425" w:sep="1"/><w:docGrid w:type="lines" w:linePitch="312"/></w:sectPr>
</w:body></w:document>"#;

const FLOATING_SEAL_TEMPLATE: &str = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>
<w:p><w:pPr><w:jc w:val="center"/><w:rPr><w:sz w:val="28"/></w:rPr></w:pPr><w:r><w:rPr><w:sz w:val="24"/></w:rPr><w:drawing><wp:anchor><wps:txbx><w:txbxContent><w:p><w:r><w:t>班级 姓名 考号 密封线内不准答题</w:t></w:r></w:p></w:txbxContent></wps:txbx></wp:anchor></w:drawing></w:r><w:r><w:rPr><w:rFonts w:eastAsia="宋体"/><w:b/><w:sz w:val="40"/></w:rPr><w:t>原试卷标题</w:t></w:r></w:p>
<w:p><w:r><w:t>考试时间：90分钟</w:t></w:r></w:p>
<w:sectPr/>
</w:body></w:document>"#;

const FLOATING_SEAL_GEOMETRY_PARAGRAPH: &str = r#"<w:p xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:r><w:drawing><wp:anchor><wp:positionH relativeFrom="column"><wp:posOffset>-907415</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>-862965</wp:posOffset></wp:positionV><wp:extent cx="961390" cy="11428095"/><a:graphic><a:graphicData><wpg:wgp><wpg:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="961390" cy="11428095"/><a:chOff x="441" y="42"/><a:chExt cx="1680" cy="16692"/></a:xfrm></wpg:grpSpPr><wps:wsp><wps:spPr><a:xfrm><a:off x="441" y="42"/><a:ext cx="1680" cy="16692"/></a:xfrm></wps:spPr><wps:txbx><w:txbxContent><w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:sz w:val="24"/></w:rPr><w:t>班级</w:t></w:r><w:r><w:rPr><w:sz w:val="24"/><w:u w:val="single"/></w:rPr><w:t xml:space="preserve">              </w:t></w:r><w:r><w:rPr><w:sz w:val="24"/></w:rPr><w:t>姓名 考号</w:t></w:r></w:p><w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:t>密              封              线              内              不              准              答              题</w:t></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr vert="vert270"/></wps:wsp><wps:wsp><wps:spPr><a:xfrm><a:off x="1510" y="42"/><a:ext cx="0" cy="16692"/></a:xfrm><a:prstGeom prst="line"/><a:ln w="19050"><a:prstDash val="dash"/></a:ln></wps:spPr></wps:wsp></wpg:wgp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p>"#;

const THEME: &str = r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:themeElements><a:fontScheme name="Office"><a:majorFont><a:latin typeface="Calibri Light"/><a:ea typeface=""/><a:font script="Hans" typeface="宋体"/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/><a:font script="Hans" typeface="仿宋"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#;

const FOOTER: &str = r#"<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>第 </w:t></w:r><w:r><w:instrText> PAGE </w:instrText></w:r><w:r><w:t> 页，共 </w:t></w:r><w:r><w:instrText> NUMPAGES </w:instrText></w:r><w:r><w:t> 页</w:t></w:r></w:p></w:ftr>"#;

fn document_xml(package: &[u8]) -> String {
    let mut archive = ZipArchive::new(Cursor::new(package)).unwrap();
    let mut xml = String::new();
    archive
        .by_name(DOCUMENT_PART)
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    xml
}

fn mathtype_limits() -> DocxLimits {
    DocxLimits {
        allow_mathtype_ole: true,
        ..DocxLimits::default()
    }
}

#[test]
fn previews_non_anchor_paragraphs_and_configures_after_a_selected_paragraph() {
    let source = minimal_docx(DOCUMENT);
    let preview = preview_template_configuration(&source, &DocxLimits::default()).unwrap();
    assert_eq!(preview.paragraphs.len(), 2);
    assert!(!preview.has_questions_anchor);

    let configured = configure_template_package(
        &source,
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::AfterParagraph(1),
            styles: TemplateStyleSelection::default(),
            title: Some(TemplateRegionPlacement::ReplaceParagraph(0)),
        },
        &DocxLimits::default(),
    )
    .unwrap();
    assert!(configured.analysis.is_acceptable());
    let xml = document_xml(&configured.bytes);
    assert!(xml.contains("{{ZT_TITLE}}"));
    assert!(xml.contains("姓名：________"));
    assert!(xml.find("姓名：________").unwrap() < xml.find("{{ZT_QUESTIONS}}").unwrap());
}

#[test]
fn document_end_inserts_before_section_properties() {
    let source = minimal_docx(DOCUMENT);
    let configured = configure_template_package(
        &source,
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::DocumentEnd,
            styles: TemplateStyleSelection::default(),
            title: None,
        },
        &DocxLimits::default(),
    )
    .unwrap();
    let xml = document_xml(&configured.bytes);
    assert!(xml.find("{{ZT_QUESTIONS}}").unwrap() < xml.find("<w:sectPr").unwrap());
}

#[test]
fn layout_preview_keeps_static_body_order_styles_and_page_setup() {
    let preview =
        preview_template_layout(&minimal_docx(LAYOUT_TEMPLATE), &DocxLimits::default()).unwrap();

    assert_eq!(preview.page.width_twips, 16_838);
    assert_eq!(preview.page.height_twips, 11_906);
    assert_eq!(preview.page.margin_left_twips, 1_260);
    assert_eq!(preview.page.header_twips, 560);
    assert_eq!(preview.page.footer_twips, 680);
    assert_eq!(preview.page.column_count, 2);
    assert_eq!(preview.page.column_gap_twips, 425);
    assert!(preview.page.column_separator);
    assert_eq!(preview.page.document_grid_type.as_deref(), Some("lines"));
    assert_eq!(preview.page.document_grid_line_pitch_twips, Some(312));
    assert_eq!(
        preview
            .blocks
            .iter()
            .map(|block| block.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["static", "title", "questions"]
    );
    let static_block = &preview.blocks[0];
    assert_eq!(static_block.text, "学校：第一中学");
    let style = static_block
        .style
        .as_ref()
        .expect("static style should be kept");
    assert!(
        String::from_utf8_lossy(&style.run_properties).contains(r#"w:rFonts w:eastAsia="宋体""#)
    );
}

const DEFAULT_FOOTER_REFERENCE: &str = r#"<w:footerReference w:type="default" r:id="rId1"/>"#;

fn layout_template_with_references(
    section: &str,
    footer: &str,
    page_settings: &str,
    paragraphs: &str,
) -> Vec<u8> {
    let document = LAYOUT_TEMPLATE
        .replace(
            "<w:document ",
            r#"<w:document xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" "#,
        )
        .replace("<w:sectPr>", &format!("{paragraphs}<w:sectPr>{section}"));
    let relationships = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
        <Relationship Id="plain" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer2.xml"/>
        <Relationship Id="heading" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="/word/header1.xml"/>
        <Relationship Id="settings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>
    </Relationships>"#;
    let types = CONTENT_TYPES.replace(
        "</Types>",
        r#"<Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
        <Override PartName="/word/footer2.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
        <Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
        <Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/></Types>"#,
    );
    let settings = format!(
        r#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{page_settings}</w:settings>"#
    );
    package_with_entries(&[
        ("[Content_Types].xml", types.as_bytes()),
        ("_rels/.rels", ROOT_RELS.as_bytes()),
        ("word/document.xml", document.as_bytes()),
        (DOCUMENT_RELS_PART, relationships),
        ("word/settings.xml", settings.as_bytes()),
        (
            "word/styles.xml",
            b"<w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"/>",
        ),
        ("word/theme/theme1.xml", THEME.as_bytes()),
        ("word/footer1.xml", footer.as_bytes()),
        (
            "word/footer2.xml",
            br#"<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>PAGE</w:t></w:r></w:p></w:ftr>"#,
        ),
        (
            "word/header1.xml",
            br#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:fldSimple w:instr="PAGE"/></w:p></w:hdr>"#,
        ),
    ])
}

fn layout_preview_with_references(
    section: &str,
    footer: &str,
    page_settings: &str,
) -> TemplateLayoutPreview {
    let package = layout_template_with_references(section, footer, page_settings, "");
    preview_template_layout(&package, &DocxLimits::default()).unwrap()
}

#[test]
fn preserved_header_fields_exclude_fields_in_the_replaced_footer() {
    let header = r#"<w:headerReference w:type="default" r:id="heading"/>"#;
    let count = r#"<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:fldSimple w:instr="NUMPAGES"/></w:p></w:ftr>"#;
    let limits = DocxLimits::default();
    let earlier = format!("<w:p><w:pPr><w:sectPr>{header}</w:sectPr></w:pPr></w:p>");
    for (reference, paragraphs, expected) in [
        (header, "", (true, false)),
        ("", "", (false, false)),
        ("", earlier.as_str(), (false, false)),
    ] {
        let section = format!("{reference}{DEFAULT_FOOTER_REFERENCE}");
        let package = layout_template_with_references(&section, count, "", paragraphs);
        let preview = preview_template_layout(&package, &limits).unwrap();
        let format = preview.page_number_format.unwrap();
        assert!(format.contains("{pageCount}"));
        assert_eq!(
            format.contains("{pageNo}"),
            expected.0 || !paragraphs.is_empty()
        );
        assert_eq!(
            retained_page_fields(
                &package,
                document_xml(&package).as_bytes(),
                "header",
                &limits
            )
            .unwrap()["default"],
            expected
        );
    }
}

#[test]
fn canvas_replacing_header_preserves_only_missing_page_fields() {
    use crate::docx::{
        canvas_needs_footer_part, parse_canvas_layout,
        render_canvas_paper_document_xml_with_package_context,
    };
    let limits = DocxLimits::default();
    let heading = r#"<w:headerReference w:type="default" r:id="heading"/>"#;
    let count = r#"<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:fldSimple w:instr="NUMPAGES"/></w:p></w:ftr>"#;
    for (reference, original, edit_footer, header_pages) in [
        ("", FOOTER, false, 1),
        (DEFAULT_FOOTER_REFERENCE, count, false, 1),
        (DEFAULT_FOOTER_REFERENCE, FOOTER, false, 0),
        (DEFAULT_FOOTER_REFERENCE, count, true, 0),
    ] {
        let package =
            layout_template_with_references(&format!("{heading}{reference}"), original, "", "");
        let preview = preview_template_layout(&package, &limits).unwrap();
        let layout = parse_canvas_layout(
            &serde_json::json!({
                "options":{"pageNumber":{"format":preview.page_number_format.unwrap()}},
                "data":{"header":[{"value":"新页眉"}],"main":[{"value":"题目"}],
                    "footer":[{"value":if edit_footer {"新页脚"} else {""}}]}
            })
            .to_string(),
        )
        .unwrap();
        let rendered = render_canvas_paper_document_xml_with_package_context(
            document_xml(&package).as_bytes(),
            &layout,
            &BTreeMap::new(),
            &BTreeMap::new(),
            true,
            Some("newHeader"),
            canvas_needs_footer_part(&layout, true).then_some("newFooter"),
            1,
            false,
            Some(&package),
            |_, _| unreachable!("no special pages"),
            &limits,
        )
        .unwrap();
        let body = String::from_utf8(rendered.document_xml).unwrap();
        let header = String::from_utf8(rendered.header_xml.unwrap()).unwrap();
        assert!(body.contains("newHeader") && header.contains("新页眉"));
        assert_eq!(header.matches(" PAGE ").count(), header_pages);
        assert!(!header.contains(" NUMPAGES "));
        if edit_footer {
            let footer = String::from_utf8(rendered.footer_xml.unwrap()).unwrap();
            assert!(body.contains("newFooter") && footer.contains("新页脚"));
            assert_eq!(footer.matches(" PAGE ").count(), 1);
            assert_eq!(footer.matches(" NUMPAGES ").count(), 1);
        } else {
            assert!(rendered.footer_xml.is_none());
            assert_eq!(body.contains("rId1"), !reference.is_empty());
        }
    }
}

#[test]
fn canvas_preserves_page_fields_per_active_variant_on_either_side() {
    use crate::docx::{parse_canvas_layout, render_canvas_paper_document_xml_with_package_context};
    let limits = DocxLimits::default();
    let page = r#"<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:fldSimple w:instr="PAGE"/></w:p></w:ftr>"#;
    for (edit_header, variant, enabled) in [
        (true, "first", true),
        (false, "first", true),
        (true, "even", true),
        (false, "even", true),
        (true, "first", false),
        (false, "even", false),
    ] {
        let (head, foot) = if edit_header {
            ("default", variant)
        } else {
            (variant, "default")
        };
        let title = if enabled && variant == "first" {
            "<w:titlePg/>"
        } else {
            r#"<w:titlePg w:val="0"/>"#
        };
        let even = enabled && variant == "even";
        let settings = if even { "<w:evenAndOddHeaders/>" } else { "" };
        let section = format!(
            r#"<w:headerReference w:type="{head}" r:id="heading"/><w:footerReference w:type="{foot}" r:id="rId1"/>{title}"#
        );
        let package = layout_template_with_references(&section, page, settings, "");
        let layout = parse_canvas_layout(
            &serde_json::json!({
                "options":{"pageNumber":{"format":"第 {pageNo} 页，共 {pageCount} 页"}},
                "data":{"header":[{"value":if edit_header {"新页眉"} else {""}}],
                    "main":[{"value":"题目1"},{"type":"pageBreak","value":""},{"value":"题目2"}],
                    "footer":[{"value":if edit_header {""} else {"新页脚"}}]}
            })
            .to_string(),
        )
        .unwrap();
        let mut extra = Vec::new();
        let rendered = render_canvas_paper_document_xml_with_package_context(
            document_xml(&package).as_bytes(),
            &layout,
            &BTreeMap::new(),
            &BTreeMap::new(),
            true,
            edit_header.then_some("new"),
            (!edit_header).then_some("new"),
            1,
            even,
            Some(&package),
            |xml, _| {
                extra.push(String::from_utf8(xml).unwrap());
                Ok("alternate".into())
            },
            &limits,
        )
        .unwrap();
        let body = String::from_utf8(rendered.document_xml).unwrap();
        assert!(body.contains(r#"ztw:type="default" ztr:id="new""#));
        assert!(body.contains(if edit_header { "rId1" } else { "heading" }));
        assert!(body.contains("题目2"));
        let normal =
            String::from_utf8(rendered.header_xml.or(rendered.footer_xml).unwrap()).unwrap();
        assert_eq!(normal.matches(" PAGE ").count(), 1);
        assert_eq!(normal.matches(" NUMPAGES ").count(), 1);
        assert_eq!(extra.len(), usize::from(enabled));
        if enabled {
            assert!(body.contains(&format!(r#"ztw:type="{variant}" ztr:id="alternate""#)));
            assert!(extra[0].contains(if edit_header {
                "新页眉"
            } else {
                "新页脚"
            }));
            assert_eq!(extra[0].matches(" PAGE ").count(), 0);
            assert_eq!(extra[0].matches(" NUMPAGES ").count(), 1);
        }
    }
}

#[test]
fn layout_preview_reads_complex_page_commands_across_runs_not_arguments() {
    let begin = r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r>"#;
    let separate = r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r>"#;
    let end = r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#;
    let run =
        |s: &str| format!(r#"<w:r><w:instrText xml:space="preserve">{s}</w:instrText></w:r>"#);
    let page = format!("{begin}{}{end}", run(" PA") + &run("GE "));
    let total = format!("{begin}{}{end}", run(" NUM") + &run("PAGES "));
    for (fields, expected) in [
        (
            format!("{page}{total}"),
            Some("第 {pageNo} 页，共 {pageCount} 页"),
        ),
        (format!("{begin}{}{end}", run(" REF PAGE ")), None),
        (
            format!("{begin}{}{end}", run(" DOCPROPERTY NUMPAGES ")),
            None,
        ),
        (
            format!("{begin}{}{page}{}{end}", run(" IF "), run(" = 1 2 3 ")),
            Some("第 {pageNo} 页"),
        ),
        (
            format!("{begin}{}{end}{begin}{}{end}", run("PA"), run("GE")),
            None,
        ),
        (
            format!(
                "{begin}{}{separate}{}{end}",
                run(" P&#65;<![CDATA[GE]]> "),
                run(" NUMPAGES ")
            ),
            Some("第 {pageNo} 页"),
        ),
        (
            r#"<x:instrText xmlns:x="urn:other">PAGE</x:instrText>"#.to_owned(),
            None,
        ),
    ] {
        let footer = format!(
            r#"<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p>{fields}</w:p></w:ftr>"#
        );
        let preview = layout_preview_with_references(DEFAULT_FOOTER_REFERENCE, &footer, "");
        assert_eq!(preview.page_number_format.as_deref(), expected, "{fields}");
    }
}

#[test]
fn layout_preview_ignores_archived_section_page_setup() {
    let limits = DocxLimits::default();
    let preview = |xml: &str| {
        preview_template_layout(&minimal_docx(xml), &limits)
            .unwrap()
            .page
    };
    let archived = r#"<w:sectPrChange w:author="Teacher" w:id="1"><w:sectPr>
        <w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1440" w:footer="670"/>
        <w:cols w:num="3" w:space="430" w:sep="0"><w:col w:space="500"/></w:cols>
        <w:docGrid w:type="default" w:linePitch="380"/></w:sectPr></w:sectPrChange>"#;
    let current = preview(LAYOUT_TEMPLATE);
    let revised = LAYOUT_TEMPLATE.replace("</w:sectPr>", &format!("{archived}</w:sectPr>"));
    assert_eq!(preview(&revised), current);
    let section = r#"<w:p><w:pPr><w:sectPr><w:cols w:num="2"><w:col w:space="350"/><w:col/></w:cols></w:sectPr></w:pPr></w:p>"#;
    let paragraph_section = DOCUMENT.replace("<w:sectPr/>", section);
    let page = preview(&paragraph_section);
    assert_eq!((page.column_count, page.column_gap_twips), (2, 350));
}

#[test]
fn layout_preview_reads_theme_fonts_and_dynamic_page_numbers() {
    let preview = layout_preview_with_references(DEFAULT_FOOTER_REFERENCE, FOOTER, "");

    assert_eq!(
        preview.font_theme.major_latin.as_deref(),
        Some("Calibri Light")
    );
    assert_eq!(preview.font_theme.major_east_asia.as_deref(), Some("宋体"));
    assert_eq!(preview.font_theme.minor_east_asia.as_deref(), Some("仿宋"));
    assert_eq!(
        preview.page_number_format.as_deref(),
        Some("第 {pageNo} 页，共 {pageCount} 页")
    );
}

#[test]
fn layout_preview_reads_simple_page_fields_from_word_footer() {
    let page = r#"<wp:fldSimple wp:instr=" page \* MERGEFORMAT "><wp:r><wp:t>1</wp:t></wp:r></wp:fldSimple>"#;
    let count = r#"<wp:fldSimple wp:instr="&#32;NUMPAGES" />"#;
    let section_count = r#"<wp:fldSimple wp:instr=" SECTIONPAGES "/>"#;
    let unrelated = concat!(
        r#"<wp:fldSimple wp:instr=" PAGEREF PAGE "/>"#,
        r#"<wp:fldSimple foreign:instr=" PAGE "/>"#,
        r#"<foreign:fldSimple wp:instr=" PAGE "/>"#,
    );
    for (fields, expected) in [
        (page.to_owned(), Some("第 {pageNo} 页")),
        (count.to_owned(), Some("共 {pageCount} 页")),
        (section_count.to_owned(), Some("共 {pageCount} 页")),
        (
            r#"<wp:r><wp:fldChar wp:fldCharType="begin"/></wp:r><wp:r><wp:instrText> NUMPAGES </wp:instrText></wp:r><wp:r><wp:fldChar wp:fldCharType="end"/></wp:r>"#.to_owned(),
            Some("共 {pageCount} 页"),
        ),
        (
            format!("{page}{count}"),
            Some("第 {pageNo} 页，共 {pageCount} 页"),
        ),
        (
            format!("{page}{section_count}"),
            Some("第 {pageNo} 页，共 {pageCount} 页"),
        ),
        (unrelated.to_owned(), None),
    ] {
        let footer = format!(
            r#"<wp:ftr xmlns:wp="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:foreign="urn:other"><wp:p>{fields}</wp:p></wp:ftr>"#
        );
        let preview = layout_preview_with_references(DEFAULT_FOOTER_REFERENCE, &footer, "");
        assert_eq!(preview.page_number_format.as_deref(), expected, "{fields}");
    }
}

#[test]
fn layout_preview_ignores_unreferenced_replaced_and_inactive_header_footer_parts() {
    let first = r#"<w:footerReference w:type="first" r:id="rId1"/>"#;
    let even = r#"<w:footerReference w:type="even" r:id="rId1"/>"#;
    let both = Some("第 {pageNo} 页，共 {pageCount} 页");
    let simple = r#"<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:fldSimple w:instr="PAGE"/><w:fldSimple w:instr="NUMPAGES"/></w:p></w:ftr>"#;
    for (section, settings, expected) in [
        ("", "", None),
        (
            r#"<w:footerReference w:type="default" r:id="plain"/>"#,
            "",
            None,
        ),
        (
            r#"<w:footerReference w:type="default" r:id="missing"/>"#,
            "",
            None,
        ),
        (
            r#"<w:footerReference w:type="default" r:id="heading"/>"#,
            "",
            None,
        ),
        (
            r#"<w:headerReference w:type="default" r:id="heading"/>"#,
            "",
            Some("第 {pageNo} 页"),
        ),
        (
            r#"<w:sectPrChange><w:sectPr><w:footerReference w:type="default" r:id="rId1"/></w:sectPr></w:sectPrChange>"#,
            "",
            None,
        ),
        (first, "", None),
        (&format!(r#"{first}<w:titlePg w:val="0"/>"#), "", None),
        (&format!("{first}<w:titlePg/>"), "", both),
        (even, "", None),
        (even, r#"<w:evenAndOddHeaders w:val="off"/>"#, None),
        (even, "<w:evenAndOddHeaders/>", both),
    ] {
        for footer in [simple, FOOTER] {
            let preview = layout_preview_with_references(section, footer, settings);
            assert_eq!(
                preview.page_number_format.as_deref(),
                expected,
                "{section} {settings}"
            );
        }
    }
}

#[test]
fn replacing_title_keeps_floating_side_seal_and_uses_visible_title_style() {
    let configured = configure_template_package(
        &minimal_docx(FLOATING_SEAL_TEMPLATE),
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::DocumentEnd,
            styles: TemplateStyleSelection::default(),
            title: Some(TemplateRegionPlacement::ReplaceParagraph(0)),
        },
        &DocxLimits::default(),
    )
    .unwrap();

    let xml = document_xml(&configured.bytes);
    assert!(xml.contains("<wp:anchor>"));
    assert!(xml.contains("班级 姓名 考号 密封线内不准答题"));
    assert!(!xml.contains("原试卷标题"));
    assert!(xml.contains(r#"ztw:line="1" ztw:lineRule="exact""#));
    assert!(xml.find("<wp:anchor>").unwrap() < xml.find("{{ZT_TITLE}}").unwrap());

    let title = configured
        .style_profile
        .as_ref()
        .and_then(|profile| profile.roles.get("title"))
        .expect("title style should be saved");
    let title_run = String::from_utf8_lossy(&title.run_properties);
    assert!(title_run.contains(r#"w:rFonts w:eastAsia="宋体""#));
    assert!(title_run.contains(r#"w:sz w:val="40""#));
    assert!(!title_run.contains(r#"w:sz w:val="24""#));

    let preview = preview_template_layout(&configured.bytes, &DocxLimits::default()).unwrap();
    assert_eq!(
        preview
            .blocks
            .iter()
            .map(|block| block.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["sideSeal", "title", "static", "questions"]
    );
}

#[test]
fn reads_side_seal_anchor_geometry_direction_text_and_line() {
    let page = TemplatePageSetup {
        margin_left_twips: 1_417,
        margin_top_twips: 1_417,
        ..TemplatePageSetup::default()
    };
    // The real template's separate dashed-line shape also contains a
    // bodyPr without a vert attribute. It must not clear the text box's
    // earlier vert270 direction.
    let paragraph = FLOATING_SEAL_GEOMETRY_PARAGRAPH.replace(
        "</wps:spPr></wps:wsp></wpg:wgp>",
        "</wps:spPr><wps:bodyPr upright=\"1\"/></wps:wsp></wpg:wgp>",
    );
    let layout = extract_side_seal_layout(paragraph.as_bytes(), 0, &page, &DocxLimits::default())
        .unwrap()
        .expect("side seal geometry should be available");

    assert_eq!(layout.horizontal_relative_from.as_deref(), Some("column"));
    assert_eq!(layout.vertical_relative_from.as_deref(), Some("paragraph"));
    assert_eq!(layout.page_x_emu, Some(-7_620));
    assert_eq!(layout.page_y_emu, Some(36_830));
    assert_eq!(layout.width_emu, 961_390);
    assert_eq!(layout.height_emu, 11_428_095);
    assert_eq!(layout.text_direction.as_deref(), Some("vert270"));
    assert_eq!(layout.line_x_emu, Some(611_741));
    assert_eq!(layout.line_width_emu, Some(19_050));
    assert_eq!(layout.line_dash.as_deref(), Some("dash"));
    assert_eq!(layout.lines.len(), 2);
    assert_eq!(layout.lines[0].alignment.as_deref(), Some("center"));
    assert_eq!(layout.lines[0].runs[0].text, "班级");
    assert!(layout.lines[0].runs[1].underline);
    assert_eq!(layout.lines[0].runs[1].size_half_points, Some(24));
}

#[test]
fn layout_preview_reads_side_seal_namespaces_inherited_from_document_root() {
    let paragraph = FLOATING_SEAL_GEOMETRY_PARAGRAPH
        .replace(
            r#" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#,
            "",
        )
        .replace(
            r#" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing""#,
            "",
        )
        .replace(
            r#" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main""#,
            "",
        )
        .replace(
            r#" xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup""#,
            "",
        )
        .replace(
            r#" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape""#,
            "",
        );
    let document = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>{paragraph}<w:sectPr><w:pgSz w:w="23811" w:h="16838"/><w:pgMar w:top="1417" w:right="1417" w:bottom="1417" w:left="1417"/></w:sectPr></w:body></w:document>"#
    );
    let preview =
        preview_template_layout(&minimal_docx(&document), &DocxLimits::default()).unwrap();
    let seal = preview
        .blocks
        .iter()
        .find(|block| block.kind == "sideSeal")
        .and_then(|block| block.side_seal.as_ref())
        .expect("side-seal geometry should survive paragraph slicing");

    assert_eq!(seal.text_direction.as_deref(), Some("vert270"));
    assert_eq!(seal.line_dash.as_deref(), Some("dash"));
    assert_eq!(seal.lines.len(), 2);
}

#[test]
fn rejects_title_and_questions_at_the_same_insertion_point() {
    let source = minimal_docx(DOCUMENT);
    let error = configure_template_package(
        &source,
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::AfterParagraph(0),
            styles: TemplateStyleSelection::default(),
            title: Some(TemplateRegionPlacement::AfterParagraph(0)),
        },
        &DocxLimits::default(),
    )
    .unwrap_err();
    let DocxError::Rejected { diagnostics } = error else {
        panic!("overlapping positions must be rejected");
    };
    assert!(
        diagnostics
            .iter()
            .any(|item| item.code == "TEMPLATE_CONFIGURATION_REGIONS_OVERLAP")
    );
}

#[test]
fn replaces_a_question_range_and_preserves_role_style_prototypes() {
    let source = minimal_docx(SAMPLE_PAPER);
    let configured = configure_template_package(
        &source,
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::ReplaceRange {
                start_paragraph: 1,
                end_paragraph: 3,
            },
            styles: TemplateStyleSelection {
                section_heading: Some(1),
                question: Some(2),
                option: Some(3),
                answer: None,
                explanation: None,
            },
            title: Some(TemplateRegionPlacement::ReplaceParagraph(0)),
        },
        &DocxLimits::default(),
    )
    .unwrap();

    let xml = document_xml(&configured.bytes);
    assert!(xml.contains(r#"w:tag w:val="ZT_QUESTIONS""#));
    assert!(xml.contains("<w:sdtContent><w:p/></w:sdtContent>"));
    assert!(!xml.contains("原来的题目"));
    assert!(!xml.contains("原来的选项"));
    assert!(xml.contains("命题人：张老师"));

    let profile = configured.style_profile.expect("range must save styles");
    assert_eq!(
        profile.source_range,
        Some(TemplateSourceRange {
            start_paragraph_index: 1,
            end_paragraph_index: 3,
        })
    );
    let heading = profile.roles.get("sectionHeading").unwrap();
    assert!(
        String::from_utf8_lossy(&heading.run_properties).contains(r#"w:rFonts w:eastAsia="黑体""#)
    );
    let question = profile.roles.get("question").unwrap();
    assert!(
        String::from_utf8_lossy(&question.run_properties).contains(r#"w:rFonts w:eastAsia="宋体""#)
    );
    assert!(String::from_utf8_lossy(&question.run_properties).contains(r#"w:sz w:val="28""#));
    let encoded = serde_json::to_value(&profile).unwrap();
    let decoded: TemplateStyleProfile = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, profile);
}

#[test]
fn supplied_math_exam_becomes_a_strictly_ole_free_template_when_available() {
    let Ok(path) = env::var("ZHITIKU_MATHTYPE_DOCX") else {
        return;
    };
    let source = fs::read(path).expect("supplied MathType fixture should be readable");
    let configured = configure_template_package(
        &source,
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::ReplaceRange {
                start_paragraph: 6,
                end_paragraph: 95,
            },
            styles: TemplateStyleSelection::default(),
            title: None,
        },
        &mathtype_limits(),
    )
    .expect("the complete question region should remove every MathType object");

    let strict = analyze_template_package(Cursor::new(&configured.bytes), &DocxLimits::default())
        .expect("configured template should pass strict package inspection");
    assert!(
        strict.is_acceptable(),
        "configured template should pass the zero-OLE template policy"
    );

    let archive = ZipArchive::new(Cursor::new(&configured.bytes)).unwrap();
    assert!(
        archive
            .file_names()
            .all(|name| !name.starts_with("word/embeddings/")),
        "configured template must not retain embedded OLE parts"
    );
    let xml = document_xml(&configured.bytes);
    assert!(!xml.contains("OLEObject"));
    assert!(xml.contains(r#"w:tag w:val="ZT_QUESTIONS""#));
}

#[test]
fn supplied_math_exam_rejects_an_incomplete_question_range_when_available() {
    let Ok(path) = env::var("ZHITIKU_MATHTYPE_DOCX") else {
        return;
    };
    let source = fs::read(path).expect("supplied MathType fixture should be readable");
    let error = configure_template_package(
        &source,
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::ReplaceRange {
                start_paragraph: 6,
                end_paragraph: 94,
            },
            styles: TemplateStyleSelection::default(),
            title: None,
        },
        &mathtype_limits(),
    )
    .expect_err("an incomplete range must not leave MathType OLE in a template");
    let DocxError::Rejected { diagnostics } = error else {
        panic!("an incomplete range must be rejected with a diagnostic");
    };
    assert!(
        diagnostics
            .iter()
            .any(|item| item.code == "TEMPLATE_CONFIGURATION_MATHTYPE_REMAINS")
    );
}

fn minimal_mathtype_ole_bytes() -> Vec<u8> {
    use std::io::Write;
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut comp = cfb::CompoundFile::create(&mut cursor).unwrap();
        let mut stream = comp.create_stream("/Equation Native").unwrap();
        let mut payload = vec![0u8; 28];
        payload[0] = 28;
        payload.extend_from_slice(&[
            5, 1, 0, 7, 0, b'T', 0, 1, // MTEF 5 header
            1, 0, // line
            2, 0, 0x81, b'x', 0, // x
            0, 0, // end
        ]);
        stream.write_all(&payload).unwrap();
    }
    cursor.into_inner()
}

#[test]
fn handles_pict_wrapped_and_standalone_mathtype_ole_and_preserves_shared_image_rels() {
    use crate::docx::package::test_support::{CONTENT_TYPES, ROOT_RELS, package_with_entries};

    let ole_bytes = minimal_mathtype_ole_bytes();

    // 1) 正文内 <w:pict> 包裹的 MathType 必须被识别为 body_has_ole = true，绝不能绕过检测
    let body_pict_doc = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
<w:p><w:r><w:pict><o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rBodyEq"/></w:pict></w:r></w:p>
<w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p>
  </w:body>
</w:document>"#;
    let body_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rBodyEq" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
</Relationships>"#;
    let body_pkg = package_with_entries(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("_rels/.rels", ROOT_RELS.as_bytes()),
        ("word/document.xml", body_pict_doc.as_bytes()),
        ("word/_rels/document.xml.rels", body_rels),
        ("word/embeddings/oleObject1.bin", &ole_bytes),
    ]);
    let (_, body_has_ole) =
        sanitize_non_body_mathtype_if_body_clean(body_pkg, &mathtype_limits()).unwrap();
    assert!(
        body_has_ole,
        "<w:pict> 内的正文 MathType OLE 必须触发正文告警，不得误判正文干净"
    );

    // 2) 页眉中 <w:pict> MathType + 裸 MathType + 与非 MathType <w:object> 共享图片关系 rSharedImg
    let clean_doc = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p></w:body>
</w:document>"#;
    let header_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:v="urn:schemas-microsoft-com:vml"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:p>
<w:r>
  <w:pict>
    <v:shape id="s1"><v:imagedata r:id="rSharedImg"/></v:shape>
    <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rHdrEq1"/>
  </w:pict>
</w:r>
<w:r>
  <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rHdrEq2"/>
</w:r>
<w:r>
  <w:object>
    <v:shape id="s2"><v:imagedata r:id="rSharedImg"/></v:shape>
  </w:object>
</w:r>
  </w:p>
</w:hdr>"#;
    let header_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rHdrEq1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
  <Relationship Id="rHdrEq2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject2.bin"/>
  <Relationship Id="rSharedImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/logo.png"/>
</Relationships>"#;
    let header_pkg = package_with_entries(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("_rels/.rels", ROOT_RELS.as_bytes()),
        ("word/document.xml", clean_doc.as_bytes()),
        ("word/header1.xml", header_xml.as_bytes()),
        ("word/_rels/header1.xml.rels", header_rels),
        ("word/embeddings/oleObject1.bin", &ole_bytes),
        ("word/embeddings/oleObject2.bin", &ole_bytes),
        ("word/media/logo.png", b"\x89PNG\r\n\x1a\n"),
    ]);
    let (sanitized, body_has_ole) =
        sanitize_non_body_mathtype_if_body_clean(header_pkg, &mathtype_limits()).unwrap();
    assert!(!body_has_ole);
    // 严格无 OLE 门禁必须通过
    let strict = inspect_docx(Cursor::new(&sanitized), &DocxLimits::default()).unwrap();
    assert!(strict.is_acceptable(), "{:?}", strict.diagnostics);

    let mut archive = ZipArchive::new(Cursor::new(&sanitized)).unwrap();
    let mut clean_header = String::new();
    archive
        .by_name("word/header1.xml")
        .unwrap()
        .read_to_string(&mut clean_header)
        .unwrap();
    assert!(!clean_header.contains("OLEObject"));
    assert!(clean_header.contains("rSharedImg"));

    let mut clean_header_rels = String::new();
    archive
        .by_name("word/_rels/header1.xml.rels")
        .unwrap()
        .read_to_string(&mut clean_header_rels)
        .unwrap();
    assert!(!clean_header_rels.contains("rHdrEq1"));
    assert!(!clean_header_rels.contains("rHdrEq2"));
    assert!(
        clean_header_rels.contains("rSharedImg"),
        "被非 MathType <w:object> 共享的图片关系 rSharedImg 不得被误删"
    );
}

#[test]
fn strip_mathtype_preserves_outer_pict_textbox_mixed_shapes_and_collects_standalone_subtree_rids() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:v="urn:schemas-microsoft-com:vml"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:p>
<w:r>
  <w:pict>
    <v:shape id="tb1">
      <v:imagedata r:id="rTextBoxBg"/>
      <v:textbox>
        <w:txbxContent>
          <w:p>
            <w:r><w:t>绝密★启用前</w:t></w:r>
            <w:r>
              <w:object>
                <v:shape id="eqShape1"><v:imagedata r:id="rEqPreview1"/></v:shape>
                <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rEq1"/>
              </w:object>
            </w:r>
          </w:p>
        </w:txbxContent>
      </v:textbox>
    </v:shape>
  </w:pict>
</w:r>
<w:r>
  <w:pict>
    <v:shape id="logoShape"><v:imagedata r:id="rBanner"/></v:shape>
    <v:shape id="eqShape2"><v:imagedata r:id="rEqPreview2"/></v:shape>
    <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rEq2"/>
  </w:pict>
</w:r>
<w:r>
  <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rEq3">
    <o:Nested r:embed="rSub3"/>
  </o:OLEObject>
</w:r>
  </w:p>
</w:hdr>"#
        .as_bytes();

    let (clean_bytes, removed) =
        strip_mathtype_objects_from_xml(xml, "word/header1.xml", &DocxLimits::default()).unwrap();
    let clean = String::from_utf8(clean_bytes).unwrap();
    assert!(!clean.contains("OLEObject"), "{clean}");
    assert!(
        clean.contains("绝密★启用前"),
        "外层文本框文字必须保留：{clean}"
    );
    assert!(
        clean.contains("rTextBoxBg"),
        "外层文本框图片关系必须保留：{clean}"
    );
    assert!(
        !clean.contains("rEqPreview1"),
        "内层 MathType <w:object> 预览图应被剥离：{clean}"
    );
    assert!(
        clean.contains("rBanner"),
        "混合 <w:pict> 中的非公式图形必须保留：{clean}"
    );
    assert!(removed.contains("rEq1"));
    assert!(removed.contains("rEqPreview1"));
    assert!(removed.contains("rEq2"));
    assert!(removed.contains("rEq3"));
    assert!(
        removed.contains("rSub3"),
        "独立 <o:OLEObject> 子树内的关系 ID 必须同步收集"
    );
    assert!(!removed.contains("rTextBoxBg"));
    assert!(!removed.contains("rBanner"));
}

#[test]
fn extract_side_seal_layout_resets_depths_after_empty_ppr_and_run_elements() {
    let paragraph_xml = r#"<w:p>
  <w:r>
<w:drawing>
  <wp:anchor>
    <wp:positionH relativeFrom="page"><wp:posOffset>360000</wp:posOffset></wp:positionH>
    <wp:positionV relativeFrom="page"><wp:posOffset>720000</wp:posOffset></wp:positionV>
    <wp:extent cx="900000" cy="7200000"/>
    <a:graphic>
      <a:graphicData>
        <wpg:wgp>
          <wpg:grpSpPr/>
          <wps:wsp>
            <wps:spPr><a:prstGeom prst="rect"/></wps:spPr>
            <wps:txbx>
              <w:txbxContent>
                <w:p>
                  <w:pPr/>
                  <w:r/>
                  <w:r><w:rPr><w:sz w:val="21"/></w:rPr><w:t>密封线内不要答题</w:t></w:r>
                </w:p>
              </w:txbxContent>
            </wps:txbx>
            <wps:bodyPr vert="vert270"/>
          </wps:wsp>
        </wpg:wgp>
      </a:graphicData>
    </a:graphic>
  </wp:anchor>
</w:drawing>
  </w:r>
</w:p>"#
        .as_bytes();
    let page = TemplatePageSetup::default();
    let layout = extract_side_seal_layout(paragraph_xml, 0, &page, &DocxLimits::default())
        .unwrap()
        .expect("含自闭合 <w:pPr/> 与 <w:r/> 的装订线布局必须正常提取");
    assert_eq!(layout.lines.len(), 1);
    assert_eq!(layout.lines[0].runs.len(), 1);
    assert_eq!(layout.lines[0].runs[0].text, "密封线内不要答题");
}

#[test]
fn strip_mixed_pict_handles_custom_namespace_prefixes_without_leaking_ole() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<wml:hdr xmlns:wml="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:vml="urn:schemas-microsoft-com:vml"
  xmlns:off="urn:schemas-microsoft-com:office:office"
  xmlns:rel="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <wml:p>
<wml:r>
  <wml:pict>
    <vml:shape id="logo"><vml:imagedata rel:id="rBanner"/></vml:shape>
    <vml:shape id="eqPreview"><vml:imagedata rel:id="rEqPreview"/></vml:shape>
    <off:OLEObject Type="Embed" ProgID="Equation.DSMT4" rel:id="rCustomEq"/>
  </wml:pict>
</wml:r>
  </wml:p>
</wml:hdr>"#
        .as_bytes();

    let (clean_bytes, removed) =
        strip_mathtype_objects_from_xml(xml, "word/header1.xml", &DocxLimits::default()).unwrap();
    let clean = String::from_utf8(clean_bytes).unwrap();
    assert!(
        !clean.contains("OLEObject"),
        "自定义前缀 off:OLEObject 必须被剥离：{clean}"
    );
    assert!(clean.contains("rBanner"), "非公式图形关系必须保留：{clean}");
    assert!(
        removed.contains("rCustomEq"),
        "自定义前缀 rel:id 必须被收集到待删关系集：{removed:?}"
    );
    assert!(!removed.contains("rBanner"));
}

#[test]
fn strip_object_collects_embed_link_and_nested_plain_pict_relationships() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
  xmlns:v="urn:schemas-microsoft-com:vml"
  xmlns:o="urn:schemas-microsoft-com:office:office"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:p>
<w:r>
  <w:object>
    <w:drawing><a:blip r:embed="rEmbedImg"/></w:drawing>
    <a:extRef r:link="rLinkRes"/>
    <w:pict>
      <v:shape id="nestedPreview"><v:imagedata r:id="rNestedPictImg"/></v:shape>
    </w:pict>
    <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" r:id="rOuterEq"/>
  </w:object>
</w:r>
<w:r>
  <w:drawing><a:blip r:embed="rSharedKeep"/></w:drawing>
</w:r>
  </w:p>
</w:hdr>"#
        .as_bytes();

    let (clean_bytes, removed) =
        strip_mathtype_objects_from_xml(xml, "word/header1.xml", &DocxLimits::default()).unwrap();
    let clean = String::from_utf8(clean_bytes).unwrap();
    assert!(!clean.contains("OLEObject"), "{clean}");
    assert!(!clean.contains("rNestedPictImg"), "{clean}");
    assert!(!clean.contains("rEmbedImg"), "{clean}");
    assert!(!clean.contains("rLinkRes"), "{clean}");
    assert!(clean.contains("rSharedKeep"), "{clean}");
    for expected in ["rOuterEq", "rEmbedImg", "rLinkRes", "rNestedPictImg"] {
        assert!(
            removed.contains(expected),
            "剥离外层 <w:object> 时必须同步收集 {expected}，实际：{removed:?}"
        );
    }
    assert!(!removed.contains("rSharedKeep"));

    let refs = collect_mathtype_object_relationships_in_part(
        xml,
        "word/header1.xml",
        &DocxLimits::default(),
    )
    .unwrap();
    assert!(refs.ole_ids.contains("rOuterEq"));
    for expected in ["rOuterEq", "rEmbedImg", "rLinkRes", "rNestedPictImg"] {
        assert!(
            refs.resource_ids.contains(expected),
            "正文/非正文扫描同样必须收集 {expected}"
        );
    }
}

#[test]
fn extract_side_seal_layout_skips_mc_fallback_decodes_entities_and_isolates_nested_wsp() {
    let paragraph_xml = r#"<w:p>
  <w:r>
<mc:AlternateContent>
  <mc:Choice Requires="wps">
    <w:drawing>
      <wp:anchor>
        <wp:positionH relativeFrom="page"><wp:posOffset>36&#x30;000</wp:posOffset></wp:positionH>
        <wp:positionV relativeFrom="page"><wp:posOffset>72&#x30;000</wp:posOffset></wp:positionV>
        <wp:extent cx="900000" cy="7200000"/>
        <a:graphic>
          <a:graphicData>
            <wpg:wgp>
              <wpg:grpSpPr><a:xfrm><a:chOff x="0" y="0"/><a:chExt cx="900000" cy="7200000"/></a:xfrm></wpg:grpSpPr>
              <wps:wsp>
                <wps:spPr><a:prstGeom prst="rect"/></wps:spPr>
                <wps:txbx>
                  <w:txbxContent>
                    <w:p>
                      <w:r><w:t>班级&#x3000;&amp;&#x3000;姓名</w:t></w:r>
                    </w:p>
                    <wps:wsp>
                      <wps:spPr><a:prstGeom prst="line"/><a:xfrm><a:off x="999" y="0"/><a:ext cx="0" cy="100"/></a:xfrm></wps:spPr>
                      <wps:bodyPr vert="horz"/>
                    </wps:wsp>
                  </w:txbxContent>
                </wps:txbx>
                <wps:bodyPr vert="vert270"/>
              </wps:wsp>
            </wpg:wgp>
          </a:graphicData>
        </a:graphic>
      </wp:anchor>
    </w:drawing>
  </mc:Choice>
  <mc:Fallback>
    <w:pict>
      <wp:anchor>
        <wp:positionH relativeFrom="page"><wp:posOffset>9999999</wp:posOffset></wp:positionH>
        <wp:extent cx="1" cy="1"/>
      </wp:anchor>
      <w:txbxContent>
        <w:p><w:r><w:t>FALLBACK重复文本</w:t></w:r></w:p>
      </w:txbxContent>
    </w:pict>
  </mc:Fallback>
</mc:AlternateContent>
  </w:r>
</w:p>"#
        .as_bytes();

    let page = TemplatePageSetup::default();
    let layout = extract_side_seal_layout(paragraph_xml, 0, &page, &DocxLimits::default())
        .unwrap()
        .expect("含 mc:AlternateContent、实体引用和嵌套 wps:wsp 的装订线必须准确提取");
    assert_eq!(layout.horizontal_offset_emu, Some(360_000));
    assert_eq!(layout.vertical_offset_emu, Some(720_000));
    assert_eq!(layout.width_emu, 900_000);
    assert_eq!(layout.height_emu, 7_200_000);
    assert_eq!(
        layout.text_direction.as_deref(),
        Some("vert270"),
        "嵌套 wps:wsp 的 bodyPr 不得破坏外层 vert270 状态"
    );
    assert_eq!(
        layout.lines.len(),
        1,
        "mc:Fallback 内的文本绝不得重复进入 lines"
    );
    assert_eq!(layout.lines[0].runs.len(), 1);
    assert_eq!(layout.lines[0].runs[0].text, "班级\u{3000}&\u{3000}姓名");
}

#[test]
fn side_seal_coordinate_arithmetic_handles_extreme_i64_values_without_panic() {
    assert_eq!(
        resolved_side_seal_axis(Some("margin"), Some(i64::MAX), u32::MAX, 0, true),
        None
    );
    assert_eq!(
        resolved_side_seal_axis(Some("column"), Some(i64::MAX), 1_440, 0, true),
        None
    );
    assert_eq!(
        resolved_side_seal_axis(Some("paragraph"), Some(i64::MAX), 1_440, 0, false),
        None
    );
    assert_eq!(
        resolved_side_seal_axis(Some("margin"), Some(i64::MIN), 0, 0, true),
        Some(i64::MIN)
    );

    let extreme_xml = format!(
        r#"<w:p>
  <w:r>
<w:drawing>
  <wp:anchor>
    <wp:positionH relativeFrom="margin"><wp:posOffset>{max_i64}</wp:posOffset></wp:positionH>
    <wp:positionV relativeFrom="paragraph"><wp:posOffset>{max_i64}</wp:posOffset></wp:positionV>
    <wp:extent cx="{max_u64}" cy="7200000"/>
    <a:graphic>
      <a:graphicData>
        <wpg:wgp>
          <wpg:grpSpPr><a:xfrm><a:chOff x="{min_i64}" y="0"/><a:chExt cx="1" cy="7200000"/></a:xfrm></wpg:grpSpPr>
          <wps:wsp>
            <wps:spPr>
              <a:prstGeom prst="line"/>
              <a:xfrm><a:off x="{max_i64}" y="0"/><a:ext cx="0" cy="7200000"/></a:xfrm>
            </wps:spPr>
          </wps:wsp>
        </wpg:wgp>
      </a:graphicData>
    </a:graphic>
  </wp:anchor>
</w:drawing>
  </w:r>
</w:p>"#,
        max_i64 = i64::MAX,
        min_i64 = i64::MIN,
        max_u64 = u64::MAX,
    );
    let page = TemplatePageSetup::default();
    let layout = extract_side_seal_layout(extreme_xml.as_bytes(), 0, &page, &DocxLimits::default())
        .unwrap()
        .expect("极端坐标属性不得触发溢出 panic");
    assert_eq!(layout.page_x_emu, None);
    assert_eq!(layout.page_y_emu, None);
    assert_eq!(layout.line_x_emu, None);
}

#[test]
fn extract_paragraph_style_properties_ignores_omml_and_textbox_properties() {
    // 样本段落同时包含：
    // 1. 文本框内嵌套 <w:p><w:pPr><w:jc w:val="right"/></w:pPr> 与 <w:r><w:rPr><w:sz w:val="18"/></w:rPr>
    // 2. OMML 公式内 <m:oMath><m:r><m:rPr><m:nor/></m:rPr><w:rPr><w:sz w:val="16"/></w:rPr>
    // 3. 段落直接子级无 <w:pPr> 时绝不能错抓文本框内 <w:pPr>，且必须捕获后面真实正文 <w:r> 的 <w:rPr>
    let paragraph_without_ppr = r#"<w:p>
  <w:r>
<w:drawing>
  <wp:anchor>
    <wps:txbx>
      <w:txbxContent>
        <w:p>
          <w:pPr><w:jc w:val="right"/></w:pPr>
          <w:r><w:rPr><w:sz w:val="18"/></w:rPr><w:t>文本框内容</w:t></w:r>
        </w:p>
      </w:txbxContent>
    </wps:txbx>
  </wp:anchor>
</w:drawing>
  </w:r>
  <m:oMath>
<m:r><m:rPr><m:nor/></m:rPr><m:t>x</m:t></m:r>
  </m:oMath>
  <w:r><w:rPr><w:rFonts w:eastAsia="黑体"/><w:sz w:val="30"/></w:rPr><w:t>真实正文</w:t></w:r>
</w:p>"#
        .as_bytes();
    let (p_pr, r_pr) =
        extract_paragraph_style_properties(paragraph_without_ppr, &DocxLimits::default()).unwrap();
    assert!(
        p_pr.is_empty(),
        "文本框内部的 <w:pPr> 不得被误抓为外层段落样式：{}",
        String::from_utf8_lossy(&p_pr)
    );
    let r_pr_text = String::from_utf8_lossy(&r_pr);
    assert!(
        r_pr_text.contains(r#"w:sz w:val="30""#),
        "应提取真实正文 run 样式：{r_pr_text}"
    );
    assert!(
        !r_pr_text.contains("m:nor") && !r_pr_text.contains(r#"w:sz w:val="18""#),
        "不得误抓 OMML <m:rPr> 或文本框 run 样式：{r_pr_text}"
    );

    // 即使公式未包在 <m:oMath> 中，直接出现的 <m:r><m:rPr> 也必须因异构前缀被忽略
    let stray_math_run = r#"<w:p>
  <w:pPr><w:jc w:val="center"/></w:pPr>
  <m:r><m:rPr><m:nor/></m:rPr><m:t>y</m:t></m:r>
  <w:r><w:rPr><w:b/></w:rPr><w:t>正文</w:t></w:r>
</w:p>"#
        .as_bytes();
    let (p_pr, r_pr) =
        extract_paragraph_style_properties(stray_math_run, &DocxLimits::default()).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&p_pr),
        r#"<w:pPr><w:jc w:val="center"/></w:pPr>"#
    );
    assert_eq!(String::from_utf8_lossy(&r_pr), "<w:rPr><w:b/></w:rPr>");
}

#[test]
fn preview_template_configuration_filters_floating_side_seal_blank_anchor_in_standard_exam() {
    let standard_exam = crate::api::builtin_templates::build_standard_exam_template_docx()
        .expect("内置标准考试试卷模板应可构建");
    let preview = preview_template_configuration(&standard_exam, &DocxLimits::default()).unwrap();

    assert!(preview.has_title_anchor);
    assert!(preview.has_questions_anchor);
    // 密封线锚点段位于 index=0 且无正文文字，必须被过滤，不以空白段落暴露给用户
    assert!(
        preview.paragraphs.iter().all(|p| p.index != 0),
        "密封线空白锚点段不得出现在配置预览列表中：{:?}",
        preview.paragraphs
    );
    assert!(
        preview.paragraphs.iter().all(|p| !p.text.trim().is_empty()),
        "标准考试试卷配置预览不应出现密封线空白段落：{:?}",
        preview.paragraphs
    );
    assert_eq!(preview.paragraphs.len(), 2);
    assert!(preview.paragraphs[0].text.contains("考试时间"));
    assert!(preview.paragraphs[1].text.contains("注意事项"));
}

#[test]
fn replace_paragraph_for_questions_and_replace_range_preserve_floating_seal_but_drop_inline_images()
{
    // 1. ReplaceParagraph 用于 ZT_QUESTIONS 且段落含浮动密封线：必须保留浮动密封线
    let configured_single = configure_template_package(
        &minimal_docx(FLOATING_SEAL_TEMPLATE),
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::ReplaceParagraph(0),
            styles: TemplateStyleSelection::default(),
            title: None,
        },
        &DocxLimits::default(),
    )
    .unwrap();
    let single_xml = document_xml(&configured_single.bytes);
    assert!(single_xml.contains("<wp:anchor>"), "{single_xml}");
    assert!(
        single_xml.contains("班级 姓名 考号 密封线内不准答题"),
        "{single_xml}"
    );
    assert!(!single_xml.contains("原试卷标题"), "{single_xml}");
    assert!(single_xml.contains("{{ZT_QUESTIONS}}"), "{single_xml}");

    // 2. ReplaceRange 覆盖含浮动密封线段落 + 含行内图片样题段落：必须保留浮动密封线且清除行内插图与样题文字
    let range_doc = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>
<w:p><w:r><w:drawing><wp:anchor><wps:txbx><w:txbxContent><w:p><w:r><w:t>班级 姓名 考号 密封线内不准答题</w:t></w:r></w:p></w:txbxContent></wps:txbx></wp:anchor></w:drawing></w:r><w:r><w:t>一、选择题</w:t></w:r></w:p>
<w:p><w:r><w:t>1. 带行内图的样题</w:t></w:r><w:r><w:drawing><wp:inline><wp:docPr id="9" name="样题行内插图"/></wp:inline></w:drawing></w:r></w:p>
<w:p><w:r><w:t>卷尾保留信息</w:t></w:r></w:p>
<w:sectPr/>
</w:body></w:document>"#;
    let configured_range = configure_template_package(
        &minimal_docx(range_doc),
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::ReplaceRange {
                start_paragraph: 0,
                end_paragraph: 1,
            },
            styles: TemplateStyleSelection::default(),
            title: None,
        },
        &DocxLimits::default(),
    )
    .unwrap();
    let range_xml = document_xml(&configured_range.bytes);
    assert!(range_xml.contains("<wp:anchor>"), "{range_xml}");
    assert!(
        range_xml.contains("班级 姓名 考号 密封线内不准答题"),
        "{range_xml}"
    );
    assert!(!range_xml.contains("一、选择题"), "{range_xml}");
    assert!(!range_xml.contains("带行内图的样题"), "{range_xml}");
    assert!(
        !range_xml.contains("样题行内插图"),
        "ReplaceRange 必须清除样题行内插图，仅保留浮动对象：{range_xml}"
    );
    assert!(
        range_xml.contains(r#"w:tag w:val="ZT_QUESTIONS""#),
        "{range_xml}"
    );
    assert!(range_xml.contains("卷尾保留信息"), "{range_xml}");
}

#[test]
fn reconfigure_replace_range_across_hidden_old_questions_anchor_succeeds_and_guards_retained_title()
{
    let initial_doc = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:r><w:t>{{ZT_TITLE}}</w:t></w:r></w:p>
<w:p><w:r><w:t>一、旧版前置样题导语</w:t></w:r></w:p>
<w:sdt><w:sdtPr><w:tag w:val="ZT_QUESTIONS"/></w:sdtPr><w:sdtContent><w:p/></w:sdtContent></w:sdt>
<w:p><w:r><w:t>二、旧版后置补充样题</w:t></w:r></w:p>
<w:p><w:r><w:t>命题审核组</w:t></w:r></w:p>
<w:sectPr/>
</w:body></w:document>"#;
    let source = minimal_docx(initial_doc);

    let preview = preview_template_configuration(&source, &DocxLimits::default()).unwrap();
    assert!(preview.has_title_anchor);
    assert!(preview.has_questions_anchor);
    // 预览列表中隐藏了两个旧锚点段落，可见段落下标分别为 1（前置导语）、3（后置样题）、4（命题审核组）
    assert_eq!(
        preview
            .paragraphs
            .iter()
            .map(|p| p.index)
            .collect::<Vec<_>>(),
        vec![1, 3, 4]
    );

    // 1. 二次配置：使用跨越隐藏旧 ZT_QUESTIONS 物理位置的 ReplaceRange(1..=3)，保留旧 ZT_TITLE
    let reconfigured = configure_template_package(
        &source,
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::ReplaceRange {
                start_paragraph: 1,
                end_paragraph: 3,
            },
            styles: TemplateStyleSelection::default(),
            title: None,
        },
        &DocxLimits::default(),
    )
    .expect("跨越待移除旧 ZT_QUESTIONS 的 ReplaceRange 必须重配成功");

    assert_eq!(
        reconfigured.analysis.anchors_named("ZT_QUESTIONS").count(),
        1,
        "重配后 ZT_QUESTIONS 锚点必须唯一"
    );
    assert_eq!(
        reconfigured.analysis.anchors_named("ZT_TITLE").count(),
        1,
        "未重设标题时原有 ZT_TITLE 锚点必须保留"
    );
    let reconfigured_xml = document_xml(&reconfigured.bytes);
    assert!(
        !reconfigured_xml.contains("旧版前置样题导语"),
        "{reconfigured_xml}"
    );
    assert!(
        !reconfigured_xml.contains("旧版后置补充样题"),
        "{reconfigured_xml}"
    );
    assert!(
        reconfigured_xml.contains("命题审核组"),
        "{reconfigured_xml}"
    );

    // 2. 未传 title（保留现有 ZT_TITLE）时，若 ReplaceRange 跨越了保留的旧 ZT_TITLE，必须返回清晰中文错误
    let doc_with_leading_static = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:r><w:t>绝密★启用前</w:t></w:r></w:p>
<w:sdt><w:sdtPr><w:tag w:val="ZT_TITLE"/></w:sdtPr><w:sdtContent><w:p/></w:sdtContent></w:sdt>
<w:p><w:r><w:t>一、选择题</w:t></w:r></w:p>
<w:sdt><w:sdtPr><w:tag w:val="ZT_QUESTIONS"/></w:sdtPr><w:sdtContent><w:p/></w:sdtContent></w:sdt>
<w:sectPr/>
</w:body></w:document>"#;
    let source_with_title = minimal_docx(doc_with_leading_static);
    let err = configure_template_package(
        &source_with_title,
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::ReplaceRange {
                start_paragraph: 0,
                end_paragraph: 2,
            },
            styles: TemplateStyleSelection::default(),
            title: None,
        },
        &DocxLimits::default(),
    )
    .expect_err("未重设 title 时跨越保留 ZT_TITLE 的替换范围必须报错");
    let DocxError::Rejected { diagnostics } = err else {
        panic!("预期返回 Rejected 诊断错误");
    };
    assert_eq!(
        diagnostics[0].code,
        "TEMPLATE_CONFIGURATION_RANGE_CONTAINS_ANCHOR"
    );
    assert!(
        diagnostics[0]
            .message
            .contains("所选试题替换范围包含了现有的试卷标题区域"),
        "应返回清晰的中文提示：{}",
        diagnostics[0].message
    );
}

#[test]
fn rejects_semantic_paragraph_overlap_between_title_and_questions_while_allowing_adjacent_regions()
{
    let sample_source = minimal_docx(SAMPLE_PAPER);

    // 1. ReplaceRange(1..=2) + AfterParagraph(2) 必须拒绝为 TEMPLATE_CONFIGURATION_REGIONS_OVERLAP
    let err_range_after = configure_template_package(
        &sample_source,
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::ReplaceRange {
                start_paragraph: 1,
                end_paragraph: 2,
            },
            styles: TemplateStyleSelection::default(),
            title: Some(TemplateRegionPlacement::AfterParagraph(2)),
        },
        &DocxLimits::default(),
    )
    .expect_err("删除范围末段后紧接 AfterParagraph 标题属于语义冲突，必须拒绝");
    let DocxError::Rejected { diagnostics } = err_range_after else {
        panic!("预期返回 Rejected 诊断错误");
    };
    assert_eq!(
        diagnostics[0].code,
        "TEMPLATE_CONFIGURATION_REGIONS_OVERLAP"
    );
    assert_eq!(
        diagnostics[0].message,
        "试卷标题与试题内容区域位置冲突，不能绑定在同一段落或已删除的样题范围内。"
    );

    // 2. 单段落 ReplaceParagraph(0) + AfterParagraph(0) 双向组合均必须拒绝为 TEMPLATE_CONFIGURATION_REGIONS_OVERLAP
    let doc_source = minimal_docx(DOCUMENT);
    for (questions, title) in [
        (
            TemplateRegionPlacement::ReplaceParagraph(0),
            TemplateRegionPlacement::AfterParagraph(0),
        ),
        (
            TemplateRegionPlacement::AfterParagraph(0),
            TemplateRegionPlacement::ReplaceParagraph(0),
        ),
    ] {
        let err_same_para = configure_template_package(
            &doc_source,
            &TemplateRegionConfiguration {
                questions,
                styles: TemplateStyleSelection::default(),
                title: Some(title),
            },
            &DocxLimits::default(),
        )
        .expect_err("同一段落同时执行替换与后置插入必须拒绝");
        let DocxError::Rejected { diagnostics } = err_same_para else {
            panic!("预期返回 Rejected 诊断错误");
        };
        assert_eq!(
            diagnostics[0].code,
            "TEMPLATE_CONFIGURATION_REGIONS_OVERLAP"
        );
    }

    // 3. 合法相邻不冲突组合：title=ReplaceParagraph(0) + questions=ReplaceRange(1..=2) 正常成功
    let configured_adjacent_range = configure_template_package(
        &sample_source,
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::ReplaceRange {
                start_paragraph: 1,
                end_paragraph: 2,
            },
            styles: TemplateStyleSelection::default(),
            title: Some(TemplateRegionPlacement::ReplaceParagraph(0)),
        },
        &DocxLimits::default(),
    )
    .expect("相邻不重叠的标题替换与试题区间替换应成功");
    let range_xml = document_xml(&configured_adjacent_range.bytes);
    assert!(
        range_xml.find("{{ZT_TITLE}}").unwrap()
            < range_xml.find(r#"w:tag w:val="ZT_QUESTIONS""#).unwrap(),
        "{range_xml}"
    );
    assert!(range_xml.contains("A. 原来的选项"), "{range_xml}");

    // 合法相邻不冲突组合：title=ReplaceParagraph(0) + questions=AfterParagraph(1) 正常成功
    let configured_adjacent_after = configure_template_package(
        &doc_source,
        &TemplateRegionConfiguration {
            questions: TemplateRegionPlacement::AfterParagraph(1),
            styles: TemplateStyleSelection::default(),
            title: Some(TemplateRegionPlacement::ReplaceParagraph(0)),
        },
        &DocxLimits::default(),
    )
    .expect("不同段落的标题替换与试题后置插入应成功");
    let after_xml = document_xml(&configured_adjacent_after.bytes);
    assert!(
        after_xml.find("{{ZT_TITLE}}").unwrap() < after_xml.find("{{ZT_QUESTIONS}}").unwrap(),
        "{after_xml}"
    );
    assert!(after_xml.contains("姓名：________"), "{after_xml}");
}
