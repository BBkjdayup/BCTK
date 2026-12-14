//! 软件内置默认 Word 试卷模板生成、首次启动初始化与按需恢复。
//!
//! 本模块提供两套开箱即用的受管 Word 模板：
//! 1. `standard_exam`（标准考试试卷）：B4（8K）横向双栏、带中缝线与左侧竖排装订密封线、动态页脚页码；
//! 2. `classroom_quiz`（课堂小测卷）：A4 竖向单栏紧凑版式、单行学生信息与得分栏、动态页脚页码。
//!
//! 初始化记录通过 `operation_logs` 的一次性事件 `template.seed_builtins_v1` 实现零迁移幂等：
//! - 全新安装：自动写入两套内置模板，并将「标准考试试卷」设为默认模板；
//! - 老用户升级：自动补齐缺失的内置模板，同名冲突自动加 `（内置）` 后缀避让，并严格保留原有默认模板；
//! - 用户删除内置模板后，重启不会强行复活；用户可在「模板管理」点击「恢复默认模板」随时补回缺失项。

use std::{
    collections::{BTreeMap, HashSet},
    io::{Cursor, Write},
    path::PathBuf,
};

use serde_json::{Value, json};
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::{
    db::Database,
    docx::{DiagnosticSeverity, DocxLimits, ParagraphStylePrototype, TemplateStyleProfile},
    infra::now_millis_i64 as now_millis,
};

use super::{
    AppState,
    models::{
        CommandError, CommandResult, RestoreBuiltinTemplatesResultApi, TemplateLayoutSummaryApi,
    },
    templates::{
        self, diagnostic_api, extract_layout_summary_from_package, managed_template_error,
        map_template_write_error, package_kind_name, template_anchor_api, template_name_exists,
        validated_name, write_log,
    },
    templates_core::{self, ManagedTemplateConfigurationResult},
};

pub(crate) const SEED_BUILTINS_ACTION: &str = "template.seed_builtins_v1";
pub(crate) const BUILTIN_STANDARD_EXAM_KEY: &str = "standard_exam";
pub(crate) const BUILTIN_CLASSROOM_QUIZ_KEY: &str = "classroom_quiz";

struct BuiltinTemplateSpec {
    key: &'static str,
    default_name: &'static str,
    original_file_name: &'static str,
    preferred_as_default: bool,
    build_docx: fn() -> Result<Vec<u8>, String>,
    build_style_profile: fn() -> TemplateStyleProfile,
}

const BUILTIN_SPECS: [BuiltinTemplateSpec; 2] = [
    BuiltinTemplateSpec {
        key: BUILTIN_STANDARD_EXAM_KEY,
        default_name: "标准考试试卷",
        original_file_name: "标准考试试卷.docx",
        preferred_as_default: true,
        build_docx: build_standard_exam_template_docx,
        build_style_profile: standard_exam_style_profile,
    },
    BuiltinTemplateSpec {
        key: BUILTIN_CLASSROOM_QUIZ_KEY,
        default_name: "课堂小测卷",
        original_file_name: "课堂小测卷.docx",
        preferred_as_default: false,
        build_docx: build_classroom_quiz_template_docx,
        build_style_profile: classroom_quiz_style_profile,
    },
];

struct PreparedBuiltinTemplate {
    spec: &'static BuiltinTemplateSpec,
    stored: ManagedTemplateConfigurationResult,
    layout_summary: Option<TemplateLayoutSummaryApi>,
    style_profile: TemplateStyleProfile,
}

const CONTENT_TYPES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
  <Override PartName="/word/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>
</Types>"#;

const ROOT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

const DOCUMENT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/>
</Relationships>"#;

const STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults>
    <w:rPrDefault>
      <w:rPr>
        <w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体" w:cs="Times New Roman"/>
        <w:sz w:val="21"/>
        <w:szCs w:val="21"/>
      </w:rPr>
    </w:rPrDefault>
    <w:pPrDefault>
      <w:pPr>
        <w:spacing w:before="0" w:after="60" w:line="280" w:lineRule="auto"/>
      </w:pPr>
    </w:pPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
    <w:qFormat/>
  </w:style>
</w:styles>"#;

const THEME_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="TKExamTheme">
  <a:themeElements>
    <a:clrScheme name="Office">
      <a:dk1><a:srgbClr val="000000"/></a:dk1>
      <a:lt1><a:srgbClr val="FFFFFF"/></a:lt1>
      <a:dk2><a:srgbClr val="1F2937"/></a:dk2>
      <a:lt2><a:srgbClr val="F3F4F6"/></a:lt2>
      <a:accent1><a:srgbClr val="2563EB"/></a:accent1>
      <a:accent2><a:srgbClr val="0F766E"/></a:accent2>
      <a:accent3><a:srgbClr val="D97706"/></a:accent3>
      <a:accent4><a:srgbClr val="7C3AED"/></a:accent4>
      <a:accent5><a:srgbClr val="DC2626"/></a:accent5>
      <a:accent6><a:srgbClr val="059669"/></a:accent6>
      <a:hlink><a:srgbClr val="2563EB"/></a:hlink>
      <a:folHlink><a:srgbClr val="6D28D9"/></a:folHlink>
    </a:clrScheme>
    <a:fontScheme name="TKExamFonts">
      <a:majorFont>
        <a:latin typeface="Times New Roman"/>
        <a:ea typeface="黑体"/>
        <a:cs typeface="Times New Roman"/>
        <a:font script="Hans" typeface="黑体"/>
      </a:majorFont>
      <a:minorFont>
        <a:latin typeface="Times New Roman"/>
        <a:ea typeface="宋体"/>
        <a:cs typeface="Times New Roman"/>
        <a:font script="Hans" typeface="宋体"/>
      </a:minorFont>
    </a:fontScheme>
    <a:fmtScheme name="Office">
      <a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst>
      <a:lnStyleLst><a:ln w="9525"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst>
      <a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>
      <a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst>
    </a:fmtScheme>
  </a:themeElements>
</a:theme>"#;

const FOOTER_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p>
    <w:pPr>
      <w:jc w:val="center"/>
      <w:spacing w:before="0" w:after="0" w:line="240" w:lineRule="auto"/>
    </w:pPr>
    <w:r>
      <w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:color w:val="555555"/><w:sz w:val="18"/><w:szCs w:val="18"/></w:rPr>
      <w:t xml:space="preserve">第 </w:t>
    </w:r>
    <w:r><w:fldChar w:fldCharType="begin"/></w:r>
    <w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>
    <w:r><w:fldChar w:fldCharType="separate"/></w:r>
    <w:r>
      <w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:color w:val="555555"/><w:sz w:val="18"/><w:szCs w:val="18"/></w:rPr>
      <w:t>1</w:t>
    </w:r>
    <w:r><w:fldChar w:fldCharType="end"/></w:r>
    <w:r>
      <w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:color w:val="555555"/><w:sz w:val="18"/><w:szCs w:val="18"/></w:rPr>
      <w:t xml:space="preserve"> 页，共 </w:t>
    </w:r>
    <w:r><w:fldChar w:fldCharType="begin"/></w:r>
    <w:r><w:instrText xml:space="preserve"> NUMPAGES </w:instrText></w:r>
    <w:r><w:fldChar w:fldCharType="separate"/></w:r>
    <w:r>
      <w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:color w:val="555555"/><w:sz w:val="18"/><w:szCs w:val="18"/></w:rPr>
      <w:t>1</w:t>
    </w:r>
    <w:r><w:fldChar w:fldCharType="end"/></w:r>
    <w:r>
      <w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:color w:val="555555"/><w:sz w:val="18"/><w:szCs w:val="18"/></w:rPr>
      <w:t xml:space="preserve"> 页</w:t>
    </w:r>
  </w:p>
</w:ftr>"#;

/// 标准考试试卷（B4 8K 横向双栏 + 左侧竖排装订密封线）。
///
/// 几何对齐说明（1 mm = 36,000 EMU，1 twip = 635 EMU）：
/// - 页面尺寸：364 mm × 257 mm = 20,636 × 14,570 twips（13,104,000 × 9,252,000 EMU）
/// - 左页边距：40 mm = 2,268 twips = 1,440,180 EMU（专为左侧密封线预留装订区）
/// - 密封线容器：x = 180,000 EMU（5 mm），y = 450,000 EMU（12.5 mm），宽 950,000 EMU（26.4 mm），高 8,350,000 EMU（231.9 mm）
/// - 密封线虚线位于容器内 x = 860,000 EMU（页面绝对位置 28.9 mm），距正文左边界（40 mm）留有约 11.1 mm 安全留白。
const STANDARD_EXAM_DOCUMENT_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">
  <w:body>
    <w:p>
      <w:pPr>
        <w:spacing w:before="0" w:after="0" w:line="1" w:lineRule="exact"/>
      </w:pPr>
      <w:r>
        <w:drawing>
          <wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="251658240" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">
            <wp:simplePos x="0" y="0"/>
            <wp:positionH relativeFrom="page"><wp:posOffset>180000</wp:posOffset></wp:positionH>
            <wp:positionV relativeFrom="page"><wp:posOffset>450000</wp:posOffset></wp:positionV>
            <wp:extent cx="950000" cy="8350000"/>
            <wp:effectExtent l="0" t="0" r="0" b="0"/>
            <wp:wrapNone/>
            <wp:docPr id="1" name="装订密封线"/>
            <wp:cNvGraphicFramePr/>
            <a:graphic>
              <a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup">
                <wpg:wgp>
                  <wpg:cNvGrpSpPr/>
                  <wpg:grpSpPr>
                    <a:xfrm>
                      <a:off x="0" y="0"/>
                      <a:ext cx="950000" cy="8350000"/>
                      <a:chOff x="0" y="0"/>
                      <a:chExt cx="950000" cy="8350000"/>
                    </a:xfrm>
                  </wpg:grpSpPr>
                  <wps:wsp>
                    <wps:cNvSpPr txBox="1"/>
                    <wps:spPr>
                      <a:xfrm>
                        <a:off x="0" y="0"/>
                        <a:ext cx="820000" cy="8350000"/>
                      </a:xfrm>
                      <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
                      <a:noFill/>
                      <a:ln><a:noFill/></a:ln>
                    </wps:spPr>
                    <wps:txbx>
                      <w:txbxContent>
                        <w:p>
                          <w:pPr>
                            <w:jc w:val="center"/>
                            <w:spacing w:before="0" w:after="60" w:line="260" w:lineRule="auto"/>
                          </w:pPr>
                          <w:r><w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/></w:rPr><w:t>学校：</w:t></w:r>
                          <w:r><w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/><w:u w:val="single"/></w:rPr><w:t xml:space="preserve">            </w:t></w:r>
                          <w:r><w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/></w:rPr><w:t>　班级：</w:t></w:r>
                          <w:r><w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/><w:u w:val="single"/></w:rPr><w:t xml:space="preserve">          </w:t></w:r>
                          <w:r><w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/></w:rPr><w:t>　姓名：</w:t></w:r>
                          <w:r><w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/><w:u w:val="single"/></w:rPr><w:t xml:space="preserve">          </w:t></w:r>
                          <w:r><w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/></w:rPr><w:t>　考号：</w:t></w:r>
                          <w:r><w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/><w:u w:val="single"/></w:rPr><w:t xml:space="preserve">            </w:t></w:r>
                        </w:p>
                        <w:p>
                          <w:pPr>
                            <w:jc w:val="center"/>
                            <w:spacing w:before="40" w:after="0" w:line="240" w:lineRule="auto"/>
                          </w:pPr>
                          <w:r><w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="18"/><w:szCs w:val="18"/></w:rPr><w:t>密　　　封　　　线　　　内　　　不　　　准　　　答　　　题</w:t></w:r>
                        </w:p>
                      </w:txbxContent>
                    </wps:txbx>
                    <wps:bodyPr rot="0" vert="vert270" wrap="square" lIns="36000" tIns="36000" rIns="36000" bIns="36000" anchor="ctr"/>
                  </wps:wsp>
                  <wps:wsp>
                    <wps:cNvCnPr/>
                    <wps:spPr>
                      <a:xfrm>
                        <a:off x="860000" y="0"/>
                        <a:ext cx="0" cy="8350000"/>
                      </a:xfrm>
                      <a:prstGeom prst="line"><a:avLst/></a:prstGeom>
                      <a:ln w="19050">
                        <a:solidFill><a:srgbClr val="333333"/></a:solidFill>
                        <a:prstDash val="dash"/>
                      </a:ln>
                    </wps:spPr>
                    <wps:bodyPr/>
                  </wps:wsp>
                </wpg:wgp>
              </a:graphicData>
            </a:graphic>
          </wp:anchor>
        </w:drawing>
      </w:r>
    </w:p>
    <w:p>
      <w:pPr>
        <w:jc w:val="center"/>
        <w:spacing w:before="0" w:after="100" w:line="320" w:lineRule="auto"/>
      </w:pPr>
      <w:r>
        <w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="黑体"/><w:b/><w:sz w:val="40"/><w:szCs w:val="40"/></w:rPr>
        <w:t>{{ZT_TITLE}}</w:t>
      </w:r>
    </w:p>
    <w:p>
      <w:pPr>
        <w:jc w:val="center"/>
        <w:spacing w:before="0" w:after="100" w:line="260" w:lineRule="auto"/>
      </w:pPr>
      <w:r>
        <w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/></w:rPr>
        <w:t>考试时间：120 分钟　　满分：150 分</w:t>
      </w:r>
    </w:p>
    <w:p>
      <w:pPr>
        <w:pBdr><w:bottom w:val="single" w:sz="6" w:space="6" w:color="666666"/></w:pBdr>
        <w:spacing w:before="0" w:after="140" w:line="240" w:lineRule="auto"/>
      </w:pPr>
      <w:r>
        <w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="18"/><w:szCs w:val="18"/></w:rPr>
        <w:t>注意事项：1. 答题前请将左侧密封线内的个人信息填写清楚；2. 请用黑色签字笔规范作答，字迹工整，保持卷面整洁。</w:t>
      </w:r>
    </w:p>
    <w:p>
      <w:pPr>
        <w:spacing w:before="0" w:after="60" w:line="280" w:lineRule="auto"/>
      </w:pPr>
      <w:r>
        <w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/></w:rPr>
        <w:t>{{ZT_QUESTIONS}}</w:t>
      </w:r>
    </w:p>
    <w:sectPr>
      <w:footerReference w:type="default" r:id="rId2"/>
      <w:pgSz w:w="20636" w:h="14570" w:orient="landscape"/>
      <w:pgMar w:top="1134" w:right="1134" w:bottom="1134" w:left="2268" w:header="680" w:footer="680" w:gutter="0"/>
      <w:cols w:num="2" w:space="425" w:sep="1"/>
      <w:docGrid w:type="lines" w:linePitch="312"/>
    </w:sectPr>
  </w:body>
</w:document>"#;

/// 课堂小测卷（A4 竖向单栏紧凑版式，无密封线）。
const CLASSROOM_QUIZ_DOCUMENT_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p>
      <w:pPr>
        <w:jc w:val="center"/>
        <w:spacing w:before="0" w:after="100" w:line="300" w:lineRule="auto"/>
      </w:pPr>
      <w:r>
        <w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="黑体"/><w:b/><w:sz w:val="32"/><w:szCs w:val="32"/></w:rPr>
        <w:t>{{ZT_TITLE}}</w:t>
      </w:r>
    </w:p>
    <w:p>
      <w:pPr>
        <w:jc w:val="center"/>
        <w:pBdr><w:bottom w:val="single" w:sz="6" w:space="8" w:color="666666"/></w:pBdr>
        <w:spacing w:before="0" w:after="160" w:line="260" w:lineRule="auto"/>
      </w:pPr>
      <w:r>
        <w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/></w:rPr>
        <w:t>班级：____________　姓名：____________　日期：____________　得分：________</w:t>
      </w:r>
    </w:p>
    <w:p>
      <w:pPr>
        <w:spacing w:before="0" w:after="60" w:line="280" w:lineRule="auto"/>
      </w:pPr>
      <w:r>
        <w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/></w:rPr>
        <w:t>{{ZT_QUESTIONS}}</w:t>
      </w:r>
    </w:p>
    <w:sectPr>
      <w:footerReference w:type="default" r:id="rId2"/>
      <w:pgSz w:w="11906" w:h="16838"/>
      <w:pgMar w:top="1020" w:right="1134" w:bottom="1020" w:left="1134" w:header="624" w:footer="624" w:gutter="0"/>
      <w:cols w:space="720"/>
      <w:docGrid w:type="lines" w:linePitch="312"/>
    </w:sectPr>
  </w:body>
</w:document>"#;

fn build_docx_package(document_xml: &str) -> Result<Vec<u8>, String> {
    let cursor = Cursor::new(Vec::new());
    let mut writer = ZipWriter::new(cursor);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, content) in [
        ("[Content_Types].xml", CONTENT_TYPES_XML.as_bytes()),
        ("_rels/.rels", ROOT_RELS_XML.as_bytes()),
        ("word/_rels/document.xml.rels", DOCUMENT_RELS_XML.as_bytes()),
        ("word/document.xml", document_xml.as_bytes()),
        ("word/styles.xml", STYLES_XML.as_bytes()),
        ("word/footer1.xml", FOOTER_XML.as_bytes()),
        ("word/theme/theme1.xml", THEME_XML.as_bytes()),
    ] {
        writer
            .start_file(name, options)
            .map_err(|error| format!("写入内置模板条目 {name} 失败：{error}"))?;
        writer
            .write_all(content)
            .map_err(|error| format!("写入内置模板内容 {name} 失败：{error}"))?;
    }
    let cursor = writer
        .finish()
        .map_err(|error| format!("封包内置模板失败：{error}"))?;
    Ok(cursor.into_inner())
}

pub(crate) fn build_standard_exam_template_docx() -> Result<Vec<u8>, String> {
    build_docx_package(STANDARD_EXAM_DOCUMENT_XML)
}

pub(crate) fn build_classroom_quiz_template_docx() -> Result<Vec<u8>, String> {
    build_docx_package(CLASSROOM_QUIZ_DOCUMENT_XML)
}

fn prototype(index: usize, p_pr: &str, r_pr: &str) -> ParagraphStylePrototype {
    ParagraphStylePrototype {
        source_paragraph_index: index,
        paragraph_properties: p_pr.as_bytes().to_vec(),
        run_properties: r_pr.as_bytes().to_vec(),
    }
}

fn build_exam_roles(title_size_half_points: u32) -> TemplateStyleProfile {
    let mut roles = BTreeMap::new();
    let title_rpr = format!(
        r#"<w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="黑体"/><w:b/><w:sz w:val="{title_size_half_points}"/><w:szCs w:val="{title_size_half_points}"/></w:rPr>"#
    );
    roles.insert(
        "title".to_owned(),
        prototype(
            1,
            r#"<w:pPr><w:jc w:val="center"/><w:spacing w:before="0" w:after="100" w:line="320" w:lineRule="auto"/></w:pPr>"#,
            &title_rpr,
        ),
    );
    roles.insert(
        "sectionHeading".to_owned(),
        prototype(
            2,
            r#"<w:pPr><w:keepNext/><w:spacing w:before="140" w:after="80" w:line="280" w:lineRule="auto"/></w:pPr>"#,
            r#"<w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="黑体"/><w:b/><w:sz w:val="22"/><w:szCs w:val="22"/></w:rPr>"#,
        ),
    );
    roles.insert(
        "question".to_owned(),
        prototype(
            3,
            r#"<w:pPr><w:spacing w:before="60" w:after="40" w:line="280" w:lineRule="auto"/></w:pPr>"#,
            r#"<w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/></w:rPr>"#,
        ),
    );
    roles.insert(
        "option".to_owned(),
        prototype(
            4,
            r#"<w:pPr><w:ind w:left="360"/><w:spacing w:before="20" w:after="20" w:line="260" w:lineRule="auto"/></w:pPr>"#,
            r#"<w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="21"/><w:szCs w:val="21"/></w:rPr>"#,
        ),
    );
    roles.insert(
        "answer".to_owned(),
        prototype(
            5,
            r#"<w:pPr><w:spacing w:before="40" w:after="40" w:line="260" w:lineRule="auto"/></w:pPr>"#,
            r#"<w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="20"/><w:szCs w:val="20"/></w:rPr>"#,
        ),
    );
    roles.insert(
        "explanation".to_owned(),
        prototype(
            6,
            r#"<w:pPr><w:spacing w:before="20" w:after="80" w:line="260" w:lineRule="auto"/></w:pPr>"#,
            r#"<w:rPr><w:rFonts w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="宋体"/><w:sz w:val="20"/><w:szCs w:val="20"/></w:rPr>"#,
        ),
    );
    TemplateStyleProfile {
        schema_version: 1,
        source_range: None,
        roles,
    }
}

pub(crate) fn standard_exam_style_profile() -> TemplateStyleProfile {
    build_exam_roles(40)
}

pub(crate) fn classroom_quiz_style_profile() -> TemplateStyleProfile {
    build_exam_roles(32)
}

/// 在真实应用启动或重新初始化成功时调用：获取模板写锁并确保内置默认模板完成首次初始化。
/// 失败仅记录诊断告警，绝不阻断题库启动。
pub(crate) async fn ensure_builtin_templates_seeded_for_state(state: &AppState) {
    let Ok(database) = state.template_write_database().await else {
        return;
    };
    if let Err(error) = ensure_builtin_templates_seeded(&database, state.app_version()).await {
        eprintln!("警告：初始化内置默认 Word 模板失败：{}", error.message);
    }
}

/// 首次启动（新安装或老用户升级）幂等写入两套内置默认 Word 模板。
/// 返回本次实际新增的模板数量。
pub(crate) async fn ensure_builtin_templates_seeded(
    database: &Database,
    app_version: &str,
) -> CommandResult<u32> {
    if has_seed_marker(database.pool()).await? {
        return Ok(0);
    }
    let existing_keys = existing_builtin_keys(database.pool()).await?;
    let missing_specs = BUILTIN_SPECS
        .iter()
        .filter(|spec| !existing_keys.contains(spec.key))
        .collect::<Vec<_>>();
    let prepared = prepare_builtin_files(
        database.paths().templates_dir().to_path_buf(),
        missing_specs,
    )
    .await?;
    let created_files = prepared
        .iter()
        .map(|item| item.stored.file.managed_file_name.clone())
        .collect::<Vec<_>>();
    let commit_result = commit_builtins(database, prepared, app_version, true).await;
    match commit_result {
        Ok((added, skipped_due_to_marker)) => {
            if skipped_due_to_marker && !created_files.is_empty() {
                cleanup_managed_files(
                    database.paths().templates_dir().to_path_buf(),
                    created_files,
                )
                .await;
            }
            Ok(added)
        }
        Err(error) => {
            if !created_files.is_empty() {
                cleanup_managed_files(
                    database.paths().templates_dir().to_path_buf(),
                    created_files,
                )
                .await;
            }
            Err(error)
        }
    }
}

/// 用户主动在「模板管理」触发恢复默认模板：补回所有当前缺失的内置模板，不改动已有模板；
/// 仅当当前未设置默认模板时，将「标准考试试卷」设为默认。
pub(crate) async fn restore_builtin_templates(
    database: &Database,
    app_version: &str,
) -> CommandResult<RestoreBuiltinTemplatesResultApi> {
    let existing_keys = existing_builtin_keys(database.pool()).await?;
    let missing_specs = BUILTIN_SPECS
        .iter()
        .filter(|spec| !existing_keys.contains(spec.key))
        .collect::<Vec<_>>();
    let added_count = if missing_specs.is_empty() {
        0
    } else {
        let prepared = prepare_builtin_files(
            database.paths().templates_dir().to_path_buf(),
            missing_specs,
        )
        .await?;
        let created_files = prepared
            .iter()
            .map(|item| item.stored.file.managed_file_name.clone())
            .collect::<Vec<_>>();
        match commit_builtins(database, prepared, app_version, false).await {
            Ok((added, _)) => added,
            Err(error) => {
                if !created_files.is_empty() {
                    cleanup_managed_files(
                        database.paths().templates_dir().to_path_buf(),
                        created_files,
                    )
                    .await;
                }
                return Err(error);
            }
        }
    };
    let templates = templates::list_verified_templates(database).await?;
    Ok(RestoreBuiltinTemplatesResultApi {
        added_count,
        templates,
    })
}

async fn has_seed_marker(pool: &sqlx::SqlitePool) -> CommandResult<bool> {
    let exists: i64 = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM operation_logs WHERE action = ? AND outcome = 'success')",
    )
    .bind(SEED_BUILTINS_ACTION)
    .fetch_one(pool)
    .await
    .map_err(CommandError::database)?;
    Ok(exists == 1)
}

async fn has_seed_marker_in_tx(transaction: &mut Transaction<'_, Sqlite>) -> CommandResult<bool> {
    let exists: i64 = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM operation_logs WHERE action = ? AND outcome = 'success')",
    )
    .bind(SEED_BUILTINS_ACTION)
    .fetch_one(&mut **transaction)
    .await
    .map_err(CommandError::database)?;
    Ok(exists == 1)
}

async fn existing_builtin_keys(pool: &sqlx::SqlitePool) -> CommandResult<HashSet<String>> {
    let rows: Vec<String> = sqlx::query_scalar("SELECT analysis_json FROM word_templates")
        .fetch_all(pool)
        .await
        .map_err(CommandError::database)?;
    Ok(rows
        .into_iter()
        .filter_map(|raw| extract_builtin_key(&raw))
        .collect())
}

fn extract_builtin_key(analysis_json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(analysis_json).ok()?;
    value
        .get("builtinKey")
        .or_else(|| value.get("builtin_key"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
}

async fn prepare_builtin_files(
    templates_dir: PathBuf,
    specs: Vec<&'static BuiltinTemplateSpec>,
) -> CommandResult<Vec<PreparedBuiltinTemplate>> {
    if specs.is_empty() {
        return Ok(Vec::new());
    }
    tokio::task::spawn_blocking(move || {
        let limits = DocxLimits::default();
        let mut prepared = Vec::with_capacity(specs.len());
        let mut created_files: Vec<String> = Vec::new();
        for spec in specs {
            let bytes = match (spec.build_docx)() {
                Ok(bytes) => bytes,
                Err(message) => {
                    for name in &created_files {
                        let _ = templates_core::delete_managed_template_file(&templates_dir, name);
                    }
                    return Err(CommandError::new("BUILTIN_TEMPLATE_BUILD_FAILED", message));
                }
            };
            let layout_summary = extract_layout_summary_from_package(&bytes, &limits);
            let stored = match templates_core::store_configured_managed_template(
                &bytes,
                &templates_dir,
                &limits,
            ) {
                Ok(stored) => stored,
                Err(error) => {
                    for name in &created_files {
                        let _ = templates_core::delete_managed_template_file(&templates_dir, name);
                    }
                    return Err(managed_template_error(error));
                }
            };
            created_files.push(stored.file.managed_file_name.clone());
            prepared.push(PreparedBuiltinTemplate {
                spec,
                stored,
                layout_summary,
                style_profile: (spec.build_style_profile)(),
            });
        }
        Ok(prepared)
    })
    .await
    .map_err(|error| {
        CommandError::new(
            "BUILTIN_TEMPLATE_TASK_FAILED",
            format!("内置模板准备任务未能正常完成：{error}"),
        )
    })?
}

async fn cleanup_managed_files(templates_dir: PathBuf, file_names: Vec<String>) {
    let _ = tokio::task::spawn_blocking(move || {
        for name in file_names {
            let _ = templates_core::delete_managed_template_file(&templates_dir, &name);
        }
    })
    .await;
}

async fn commit_builtins(
    database: &Database,
    prepared: Vec<PreparedBuiltinTemplate>,
    app_version: &str,
    is_initial_seed: bool,
) -> CommandResult<(u32, bool)> {
    let effective_version = if app_version.trim().is_empty() {
        "0.0.0"
    } else {
        app_version.trim()
    };
    let now = now_millis();
    let mut transaction = database
        .pool()
        .begin()
        .await
        .map_err(CommandError::database)?;
    if is_initial_seed && has_seed_marker_in_tx(&mut transaction).await? {
        return Ok((0, true));
    }

    // 事务内重新检查已有 builtinKey，避免极端并发场景下重复插入。
    let existing_rows: Vec<(String, String)> =
        sqlx::query_as("SELECT id, analysis_json FROM word_templates")
            .fetch_all(&mut *transaction)
            .await
            .map_err(CommandError::database)?;
    let mut existing_by_key = BTreeMap::<String, String>::new();
    for (id, raw_analysis) in existing_rows {
        if let Some(key) = extract_builtin_key(&raw_analysis) {
            existing_by_key.entry(key).or_insert(id);
        }
    }

    let mut inserted_ids = Vec::new();
    let mut preferred_default_id = existing_by_key.get(BUILTIN_STANDARD_EXAM_KEY).cloned();

    for (offset, item) in prepared.into_iter().enumerate() {
        if existing_by_key.contains_key(item.spec.key) {
            continue;
        }
        let (display_name, name_key) =
            unique_template_name_in_tx(&mut transaction, item.spec.default_name).await?;
        let anchors = item
            .stored
            .anchors
            .iter()
            .map(template_anchor_api)
            .collect::<CommandResult<Vec<_>>>()?;
        let diagnostics = item
            .stored
            .diagnostics
            .iter()
            .map(diagnostic_api)
            .collect::<Vec<_>>();
        let stored_status = if item
            .stored
            .diagnostics
            .iter()
            .any(|diag| diag.severity == DiagnosticSeverity::Warning)
        {
            "warning"
        } else {
            "ready"
        };
        let mut analysis = json!({
            "originalFileName": item.spec.original_file_name,
            "packageKind": package_kind_name(item.stored.package_kind),
            "archiveBytes": item.stored.archive_bytes,
            "partCount": item.stored.part_count,
            "totalUncompressedBytes": item.stored.total_uncompressed_bytes,
            "anchors": anchors,
            "diagnostics": diagnostics,
            "needsConfiguration": false,
            "builtinKey": item.spec.key,
            "styleProfile": item.style_profile,
        });
        if let Some(summary) = item.layout_summary
            && let Some(object) = analysis.as_object_mut()
        {
            object.insert(
                "layoutSummary".to_owned(),
                serde_json::to_value(summary).unwrap_or(Value::Null),
            );
        }
        let analysis_json = serde_json::to_string(&analysis).map_err(|error| {
            CommandError::new(
                "BUILTIN_TEMPLATE_ANALYSIS_INVALID",
                format!("内置模板元数据序列化失败：{error}"),
            )
        })?;
        let file_byte_size = i64::try_from(item.stored.file.file_byte_size)
            .map_err(|_| CommandError::validation("内置模板文件大小超出支持范围。"))?;
        let id = Uuid::now_v7().to_string();
        let timestamp = now.saturating_sub((BUILTIN_SPECS.len() - offset) as i64);

        sqlx::query(
            "INSERT INTO word_templates (id, name, name_key, file_rel_path, file_sha256, \
             file_byte_size, analysis_status, analysis_schema_version, analysis_json, \
             parser_version, row_version, created_at_ms, updated_at_ms, last_verified_at_ms) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&display_name)
        .bind(&name_key)
        .bind(&item.stored.file.file_rel_path)
        .bind(item.stored.file.file_sha256.as_slice())
        .bind(file_byte_size)
        .bind(stored_status)
        .bind(i64::from(item.stored.analysis_schema_version))
        .bind(&analysis_json)
        .bind(item.stored.parser_version)
        .bind(timestamp)
        .bind(timestamp)
        .bind(timestamp)
        .execute(&mut *transaction)
        .await
        .map_err(map_template_write_error)?;

        if item.spec.preferred_as_default {
            preferred_default_id = Some(id.clone());
        }
        inserted_ids.push((item.spec.key, id, display_name));
    }

    // 仅当当前尚未指定默认模板时，自动将「标准考试试卷」设为默认模板，严格保留老用户自定义选择。
    let mut assigned_default_id: Option<String> = None;
    let current_default: Option<String> =
        sqlx::query_scalar("SELECT default_template_id FROM app_settings WHERE singleton_id = 1")
            .fetch_one(&mut *transaction)
            .await
            .map_err(CommandError::database)?;
    if current_default.is_none()
        && let Some(default_id) = preferred_default_id
    {
        sqlx::query(
            "UPDATE app_settings SET default_template_id = ?, updated_at_ms = ? \
             WHERE singleton_id = 1 AND default_template_id IS NULL",
        )
        .bind(&default_id)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .map_err(CommandError::database)?;
        assigned_default_id = Some(default_id);
    }

    let action = if is_initial_seed {
        SEED_BUILTINS_ACTION
    } else {
        "template.restore_builtins"
    };
    let summary = if is_initial_seed {
        "初始化内置默认 Word 模板"
    } else {
        "恢复缺失的内置默认 Word 模板"
    };
    write_log(
        &mut transaction,
        now,
        action,
        assigned_default_id.as_deref(),
        summary,
        json!({
            "addedCount": inserted_ids.len(),
            "added": inserted_ids.iter().map(|(key, id, name)| json!({
                "builtinKey": key,
                "id": id,
                "name": name,
            })).collect::<Vec<_>>(),
            "assignedDefaultTemplateId": assigned_default_id,
        }),
        effective_version,
    )
    .await?;

    transaction.commit().await.map_err(CommandError::database)?;
    Ok((inserted_ids.len() as u32, false))
}

async fn unique_template_name_in_tx(
    transaction: &mut Transaction<'_, Sqlite>,
    base_name: &str,
) -> CommandResult<(String, String)> {
    let (candidate, key) = validated_name(base_name)?;
    if !template_name_exists(transaction, &key, None).await? {
        return Ok((candidate, key));
    }
    let builtin_candidate = format!("{base_name}(内置)");
    let (candidate, key) = validated_name(&builtin_candidate)?;
    if !template_name_exists(transaction, &key, None).await? {
        return Ok((candidate, key));
    }
    for index in 2..=99 {
        let numbered = format!("{base_name}(内置 {index})");
        let (candidate, key) = validated_name(&numbered)?;
        if !template_name_exists(transaction, &key, None).await? {
            return Ok((candidate, key));
        }
    }
    Err(CommandError::new(
        "BUILTIN_TEMPLATE_NAME_EXHAUSTED",
        format!("无法为内置模板“{base_name}”分配不冲突的名称。"),
    ))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::{
        api::{
            models::{
                ExportPaperDocxRequestApi, PaperApi, PaperItemApi, RichContentApi,
                TemplateLayoutSummaryApi,
            },
            open_database, paper_export, papers, questions, templates,
        },
        docx::{
            DocxLimits, analyze_template_package_with_requirements, inspect_docx,
            preview_template_layout,
        },
    };

    struct TestDb {
        root: PathBuf,
        database: Database,
    }

    impl TestDb {
        async fn new(prefix: &str) -> Self {
            let root = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::now_v7().simple()));
            let database = open_database(&root, "0.1.110-test").await.unwrap();
            Self { root, database }
        }

        async fn cleanup(self) {
            self.database.close().await;
            crate::db::remove_test_root(&self.root).await;
        }
    }

    #[test]
    fn standard_exam_docx_passes_opc_inspection_and_preview_with_b4_landscape_dual_column_and_side_seal()
     {
        let bytes = build_standard_exam_template_docx().unwrap();
        let limits = DocxLimits::default();
        let inspection = inspect_docx(Cursor::new(&bytes), &limits).unwrap();
        assert!(
            inspection.is_acceptable(),
            "standard exam inspection diagnostics: {:?}",
            inspection.diagnostics
        );
        let analysis = analyze_template_package_with_requirements(
            Cursor::new(&bytes),
            &["ZT_QUESTIONS"],
            &limits,
        )
        .unwrap();
        assert!(
            analysis.is_acceptable(),
            "standard exam analysis diagnostics: {:?}",
            analysis.diagnostics
        );
        assert!(analysis.anchors_named("ZT_TITLE").count() == 1);
        assert!(analysis.anchors_named("ZT_QUESTIONS").count() == 1);

        let preview = preview_template_layout(&bytes, &limits).unwrap();
        assert_eq!(preview.page.width_twips, 20_636);
        assert_eq!(preview.page.height_twips, 14_570);
        assert_eq!(preview.page.margin_left_twips, 2_268);
        assert_eq!(preview.page.column_count, 2);
        assert!(preview.page.column_separator);
        assert_eq!(
            preview.page_number_format.as_deref(),
            Some("第 {pageNo} 页，共 {pageCount} 页")
        );
        assert_eq!(preview.font_theme.major_east_asia.as_deref(), Some("黑体"));
        assert_eq!(preview.font_theme.minor_east_asia.as_deref(), Some("宋体"));

        let seal_block = preview
            .blocks
            .iter()
            .find(|block| block.kind == "sideSeal")
            .expect("standard exam template must contain sideSeal block");
        let seal = seal_block
            .side_seal
            .as_ref()
            .expect("sideSeal block must carry full DrawingML geometry");
        assert_eq!(seal.page_x_emu, Some(180_000));
        assert_eq!(seal.page_y_emu, Some(450_000));
        assert_eq!(seal.width_emu, 950_000);
        assert_eq!(seal.height_emu, 8_350_000);
        assert_eq!(seal.text_direction.as_deref(), Some("vert270"));
        assert_eq!(seal.line_x_emu, Some(860_000));
        assert_eq!(seal.line_dash.as_deref(), Some("dash"));
        assert_eq!(seal.lines.len(), 2);

        let summary = templates::layout_summary_from_preview(&preview);
        assert_eq!(
            summary,
            TemplateLayoutSummaryApi {
                paper_label: "B4(8K)".to_owned(),
                orientation: "landscape".to_owned(),
                column_count: 2,
                has_side_seal: true,
            }
        );
    }

    #[test]
    fn classroom_quiz_docx_passes_opc_inspection_and_preview_with_a4_portrait_single_column() {
        let bytes = build_classroom_quiz_template_docx().unwrap();
        let limits = DocxLimits::default();
        let inspection = inspect_docx(Cursor::new(&bytes), &limits).unwrap();
        assert!(
            inspection.is_acceptable(),
            "classroom quiz inspection diagnostics: {:?}",
            inspection.diagnostics
        );
        let analysis = analyze_template_package_with_requirements(
            Cursor::new(&bytes),
            &["ZT_QUESTIONS"],
            &limits,
        )
        .unwrap();
        assert!(analysis.is_acceptable());
        assert_eq!(analysis.anchors_named("ZT_TITLE").count(), 1);
        assert_eq!(analysis.anchors_named("ZT_QUESTIONS").count(), 1);

        let preview = preview_template_layout(&bytes, &limits).unwrap();
        assert_eq!(preview.page.width_twips, 11_906);
        assert_eq!(preview.page.height_twips, 16_838);
        assert_eq!(preview.page.column_count, 1);
        assert!(!preview.page.column_separator);
        assert!(!preview.blocks.iter().any(|block| block.kind == "sideSeal"));
        assert_eq!(
            preview.page_number_format.as_deref(),
            Some("第 {pageNo} 页，共 {pageCount} 页")
        );

        let summary = templates::layout_summary_from_preview(&preview);
        assert_eq!(
            summary,
            TemplateLayoutSummaryApi {
                paper_label: "A4".to_owned(),
                orientation: "portrait".to_owned(),
                column_count: 1,
                has_side_seal: false,
            }
        );
    }

    #[tokio::test]
    async fn fresh_seed_creates_both_builtins_sets_standard_exam_default_and_never_resurrects_deleted()
     {
        let test_db = TestDb::new("zhitiku-builtin-fresh").await;
        let added = ensure_builtin_templates_seeded(&test_db.database, "0.1.110-test")
            .await
            .unwrap();
        assert_eq!(added, 2);

        let listed = templates::list_verified_templates(&test_db.database)
            .await
            .unwrap();
        assert_eq!(listed.len(), 2);
        let exam = listed
            .iter()
            .find(|item| item.builtin_key.as_deref() == Some(BUILTIN_STANDARD_EXAM_KEY))
            .expect("standard exam template should exist");
        let quiz = listed
            .iter()
            .find(|item| item.builtin_key.as_deref() == Some(BUILTIN_CLASSROOM_QUIZ_KEY))
            .expect("classroom quiz template should exist");
        assert!(exam.is_default);
        assert!(!quiz.is_default);
        assert!(exam.file_available);
        assert!(quiz.file_available);
        assert_eq!(exam.name, "标准考试试卷");
        assert_eq!(quiz.name, "课堂小测卷");
        assert_eq!(
            exam.layout_summary.as_ref().map(|item| (
                item.paper_label.as_str(),
                item.orientation.as_str(),
                item.column_count,
                item.has_side_seal
            )),
            Some(("B4(8K)", "landscape", 2, true))
        );
        assert_eq!(
            quiz.layout_summary.as_ref().map(|item| (
                item.paper_label.as_str(),
                item.orientation.as_str(),
                item.column_count,
                item.has_side_seal
            )),
            Some(("A4", "portrait", 1, false))
        );

        // 再次启动保持幂等
        let second_seed = ensure_builtin_templates_seeded(&test_db.database, "0.1.110-test")
            .await
            .unwrap();
        assert_eq!(second_seed, 0);

        // 删除课堂小测卷后再次启动，不应复活
        templates::delete_template_with_cleanup(
            &test_db.database,
            &quiz.id,
            quiz.row_version,
            "0.1.110-test",
        )
        .await
        .unwrap();
        assert_eq!(
            ensure_builtin_templates_seeded(&test_db.database, "0.1.110-test")
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            templates::list_verified_templates(&test_db.database)
                .await
                .unwrap()
                .len(),
            1
        );

        // 手动点击「恢复默认模板」仅补回缺失的课堂小测卷，且不动已有默认模板
        let restored = restore_builtin_templates(&test_db.database, "0.1.110-test")
            .await
            .unwrap();
        assert_eq!(restored.added_count, 1);
        assert_eq!(restored.templates.len(), 2);
        assert!(
            restored
                .templates
                .iter()
                .any(|item| item.id == exam.id && item.is_default)
        );
        assert!(
            restored
                .templates
                .iter()
                .any(|item| item.builtin_key.as_deref() == Some(BUILTIN_CLASSROOM_QUIZ_KEY))
        );

        // 全部齐全时再次恢复返回 0
        let noop = restore_builtin_templates(&test_db.database, "0.1.110-test")
            .await
            .unwrap();
        assert_eq!(noop.added_count, 0);

        test_db.cleanup().await;
    }

    #[tokio::test]
    async fn upgrade_preserves_existing_default_template_and_disambiguates_name_conflict() {
        let test_db = TestDb::new("zhitiku-builtin-upgrade").await;
        // 模拟老用户已导入一个同名「标准考试试卷」并设为默认
        let source_path = test_db.root.join("custom.docx");
        std::fs::write(&source_path, build_classroom_quiz_template_docx().unwrap()).unwrap();
        let imported = templates::import_template(
            &test_db.database,
            source_path,
            Some("标准考试试卷".to_owned()),
            "0.1.109",
        )
        .await
        .unwrap()
        .template
        .expect("custom template imported");
        templates::set_default_template(
            test_db.database.pool(),
            &imported.id,
            imported.row_version,
            "0.1.109",
        )
        .await
        .unwrap();

        let added = ensure_builtin_templates_seeded(&test_db.database, "0.1.110-test")
            .await
            .unwrap();
        assert_eq!(added, 2);

        let listed = templates::list_verified_templates(&test_db.database)
            .await
            .unwrap();
        assert_eq!(listed.len(), 3);
        let original = listed.iter().find(|item| item.id == imported.id).unwrap();
        assert!(
            original.is_default,
            "升级补齐内置模板绝不能覆盖老用户原有默认模板"
        );
        let builtin_exam = listed
            .iter()
            .find(|item| item.builtin_key.as_deref() == Some(BUILTIN_STANDARD_EXAM_KEY))
            .unwrap();
        assert_eq!(builtin_exam.name, "标准考试试卷(内置)");
        assert!(!builtin_exam.is_default);

        test_db.cleanup().await;
    }

    #[tokio::test]
    async fn both_builtin_templates_export_valid_paper_docx_end_to_end() {
        let test_db = TestDb::new("zhitiku-builtin-export").await;
        ensure_builtin_templates_seeded(&test_db.database, "0.1.110-test")
            .await
            .unwrap();
        let listed = templates::list_verified_templates(&test_db.database)
            .await
            .unwrap();

        // 创建一个科目、章节、题目与试卷
        let subject_id =
            crate::api::taxonomy::create_subject(test_db.database.pool(), "数学", "0.1.110-test")
                .await
                .unwrap();
        let chapter_id = crate::api::taxonomy::create_chapter(
            test_db.database.pool(),
            &subject_id,
            "第一章",
            "0.1.110-test",
        )
        .await
        .unwrap();
        let rich = |text: &str| RichContentApi {
            schema_version: 1,
            editor: None,
            editor_version: None,
            document: None,
            html: format!("<p>{text}</p>"),
            plain_text: text.to_owned(),
            source_ooxml: None,
        };
        let saved_question = questions::save_question(
            test_db.database.pool(),
            &crate::api::models::QuestionDraftApi {
                id: None,
                question_id: None,
                base_content_version: None,
                answer_review_required: false,
                question_type: "short_answer".to_owned(),
                stem: rich("已知一次函数 y = 2x + 1，求当 x = 3 时 y 的值。"),
                options: Vec::new(),
                answer: rich("7"),
                explanation: rich("将 x = 3 代入得 y = 2×3 + 1 = 7。"),
                subject_id: subject_id.clone(),
                chapter_id: chapter_id.clone(),
                unit_id: None,
                tag_ids: Vec::new(),
                resource_refs: Vec::new(),
            },
            "0.1.110-test",
        )
        .await
        .unwrap();
        let paper = papers::save_paper(
            test_db.database.pool(),
            &PaperApi {
                id: Uuid::now_v7().to_string(),
                title: "2026年秋季学期期中测试卷".to_owned(),
                composition_mode: "manual".to_owned(),
                generation_config: None,
                status: "saved".to_owned(),
                items: vec![PaperItemApi {
                    id: Uuid::now_v7().to_string(),
                    source_question_id: Some(saved_question.id.clone()),
                    position: 0,
                    snapshot: saved_question,
                }],
                export_content_mode: "paper_only".to_owned(),
                preferred_template_id: None,
                layout: None,
                layout_updated_at: None,
                subject_summary_text: "数学".to_owned(),
                row_version: 0,
                created_at: 0,
                updated_at: 0,
                saved_at: None,
                last_saved_at: None,
            },
            "0.1.110-test",
        )
        .await
        .unwrap();

        for template in listed {
            let output_path = test_db.root.join(format!(
                "export-{}.docx",
                template.builtin_key.as_deref().unwrap_or("x")
            ));
            let result = paper_export::export_paper_docx(
                &test_db.database,
                ExportPaperDocxRequestApi {
                    paper_id: paper.id.clone(),
                    expected_paper_row_version: paper.row_version,
                    template_id: template.id.clone(),
                    output_path: output_path.to_string_lossy().into_owned(),
                    title: None,
                    content_mode: Some("paper_answers_explanations".to_owned()),
                },
                "0.1.110-test",
            )
            .await
            .unwrap();
            assert!(result.output_bytes.unwrap_or(0) > 0);
            let exported_bytes = std::fs::read(&output_path).unwrap();
            let inspection =
                inspect_docx(Cursor::new(&exported_bytes), &DocxLimits::default()).unwrap();
            assert!(
                inspection.is_acceptable(),
                "exported docx for {} should pass strict inspection: {:?}",
                template.name,
                inspection.diagnostics
            );
        }

        test_db.cleanup().await;
    }
}
