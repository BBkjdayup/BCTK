//! 将「试卷排版与打印」页面（`@hufe921/canvas-editor`）的排版快照高保真编译为标准 OOXML（DOCX）。
//!
//! 覆盖能力：
//! - 页面设置：纸张宽高、横向/纵向、页边距（含横向模式旋转还原）、分栏（栏数/栏间距/分隔线）；
//! - 段落格式：左/中/右/两端对齐、精确行距与零多余段间距、空行保留、分页符、分割线、标题大纲、有序/无序列表；
//! - 字符格式：字体、字号、加粗、斜体、多样式下划线、删除线、上下标、24 位文字颜色、24 位高亮底色；
//! - 复合内容：Word 原生可编辑 OMML 公式（`tex2word_math`）、受管无损原图与画布内插 PNG/JPEG 图片（按画布缩放尺寸）、
//!   原生表格（精确列宽/行高、`colspan`、`rowspan` 跨行合并、单元格垂直对齐、背景色、边框样式）；
//! - 页眉页脚：保留模板原生页眉/页脚与浮动密封线；若用户在画布中编辑了页眉或页脚，同步生成对应部件并关联。

use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use quick_xml::{
    events::Event,
    name::{Namespace, ResolveResult},
    reader::NsReader,
};
use serde::Deserialize;
use serde_json::Value;

use super::{
    Diagnostic, DiagnosticSeverity, DocxError, DocxLimits, DocxResult, PaperImageRelationship,
    PaperPageSetupOverride, ValidatedPackage,
    images::inspect_raster_image,
    override_document_page_setup, parse_document_xml,
    template_config::{is_side_seal_paragraph, preserve_floating_object_paragraph},
    xml::{
        NamespaceKind, WML_STRICT, WordDocumentNamespace, classify_namespace,
        detect_document_word_namespace, next_available_drawing_id,
    },
};

const DOCUMENT_PART: &str = "word/document.xml";
const SETTINGS_PART: &str = "word/settings.xml";
const MAX_CANVAS_ELEMENTS: usize = 100_000;
const MAX_CANVAS_DEPTH: usize = 24;
const MAX_CANVAS_TABLES: usize = 500;
const MAX_CANVAS_TABLE_ROWS: usize = 500;
const MAX_CANVAS_TABLE_COLS: usize = 64;
const MAX_CANVAS_IMAGES: usize = 256;
const MAX_CANVAS_INLINE_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const MAX_CANVAS_TOTAL_INLINE_IMAGE_BYTES: usize = 64 * 1024 * 1024;

const DEFAULT_WIDTH_PX: f64 = 794.0;
const DEFAULT_HEIGHT_PX: f64 = 1123.0;
const DEFAULT_MARGIN_PX: f64 = 72.0;
const DEFAULT_FONT_NAME: &str = "Microsoft YaHei";
const DEFAULT_FONT_SIZE_PX: f64 = 16.0;
const DEFAULT_ROW_MARGIN: f64 = 1.0;
const DEFAULT_BASIC_ROW_MARGIN_PX: f64 = 8.0;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasPaperLayout {
    #[serde(default)]
    pub data: CanvasData,
    #[serde(default)]
    pub options: CanvasOptions,
    #[serde(default)]
    pub page_setup: Option<CanvasPageSetup>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasData {
    #[serde(default)]
    pub header: Vec<CanvasElement>,
    #[serde(default)]
    pub main: Vec<CanvasElement>,
    #[serde(default)]
    pub footer: Vec<CanvasElement>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasOptions {
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub height: Option<f64>,
    #[serde(default)]
    pub paper_direction: Option<String>,
    #[serde(default)]
    pub margins: Option<Vec<f64>>,
    #[serde(default)]
    pub default_font: Option<String>,
    #[serde(default)]
    pub default_size: Option<f64>,
    #[serde(default)]
    pub default_color: Option<String>,
    #[serde(default)]
    pub default_row_margin: Option<f64>,
    #[serde(default)]
    pub default_basic_row_margin_height: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_column_field")]
    pub column: Option<Option<Value>>,
    #[serde(default)]
    pub header: Option<CanvasHeaderFooterOption>,
    #[serde(default)]
    pub footer: Option<CanvasHeaderFooterOption>,
    #[serde(default)]
    page_number: Option<CanvasPageNumber>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CanvasPageNumber {
    disabled: bool,
    format: String,
    bottom: Option<f64>,
    row_flex: Option<String>,
    font: Option<String>,
    size: Option<f64>,
    color: Option<String>,
}

impl CanvasPageNumber {
    fn missing_format(&self, (has_page, has_count): (bool, bool)) -> Option<&str> {
        if !has_page && !has_count {
            return Some(&self.format);
        }
        if !has_page && self.format.contains("{pageNo}") {
            return Some("第 {pageNo} 页");
        }
        if !has_count && self.format.contains("{pageCount}") {
            return Some("共 {pageCount} 页");
        }
        None
    }
}

impl CanvasOptions {
    fn active_page_number(&self) -> Option<&CanvasPageNumber> {
        self.page_number.as_ref().filter(|number| {
            !number.disabled
                && number.format.len() <= 256
                && (number.format.contains("{pageNo}") || number.format.contains("{pageCount}"))
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasHeaderFooterOption {
    #[serde(default)]
    pub top: Option<f64>,
    #[serde(default)]
    pub bottom: Option<f64>,
    #[serde(default)]
    pub disabled: Option<bool>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasPageSetup {
    pub width_mm: f64,
    pub height_mm: f64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasElement {
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub size: Option<f64>,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub height: Option<f64>,
    #[serde(default)]
    pub bold: Option<bool>,
    #[serde(default)]
    pub italic: Option<bool>,
    #[serde(default)]
    pub underline: Option<bool>,
    #[serde(default)]
    pub strikeout: Option<bool>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub highlight: Option<String>,
    #[serde(default)]
    pub row_flex: Option<String>,
    #[serde(default)]
    pub row_margin: Option<f64>,
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub list_type: Option<String>,
    #[serde(default)]
    pub list_style: Option<String>,
    #[serde(default)]
    pub list_wrap: Option<bool>,
    #[serde(default)]
    pub value_list: Option<Vec<CanvasElement>>,
    #[serde(default)]
    pub colgroup: Option<Vec<CanvasCol>>,
    #[serde(default)]
    pub tr_list: Option<Vec<CanvasTableRow>>,
    #[serde(default)]
    pub border_type: Option<String>,
    #[serde(default)]
    pub border_color: Option<String>,
    #[serde(default)]
    pub img_display: Option<String>,
    #[serde(default)]
    pub text_decoration: Option<CanvasTextDecoration>,
    #[serde(default)]
    pub extension: Option<Value>,
    #[serde(default)]
    pub hide: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasTextDecoration {
    #[serde(default)]
    pub style: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasCol {
    #[serde(default)]
    pub width: Option<f64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasTableRow {
    #[serde(default)]
    pub height: Option<f64>,
    #[serde(default)]
    pub min_height: Option<f64>,
    #[serde(default)]
    pub td_list: Vec<CanvasTableCell>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasTableCell {
    #[serde(default = "default_span")]
    pub colspan: u32,
    #[serde(default = "default_span")]
    pub rowspan: u32,
    #[serde(default)]
    pub value: Vec<CanvasElement>,
    #[serde(default)]
    pub vertical_align: Option<String>,
    #[serde(default)]
    pub background_color: Option<String>,
}

fn default_span() -> u32 {
    1
}

/// 反序列化画布 `options.column` 三态字段：
/// - JSON 中缺少 `column` 字段：由 `#[serde(default)]` 保持为 `None`（沿用模板原有分栏设置）；
/// - JSON 中显式传入 `"column": null`：返回 `Some(None)`（显式切回单栏）；
/// - JSON 中传入对象或其他非空值：返回 `Some(Some(value))`。
fn deserialize_column_field<'de, D>(deserializer: D) -> Result<Option<Option<Value>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<Value>::deserialize(deserializer).map(Some)
}

/// 分栏覆写配置（`count == 1` 表示显式设为单栏）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaperColumnOverride {
    pub count: u32,
    pub gap_twips: u32,
    pub separator: bool,
}

/// 从画布选项解析出的页面几何参数（单位：twips）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedCanvasPageMetrics {
    pub width_twips: u32,
    pub height_twips: u32,
    pub landscape: bool,
    pub margin_top_twips: u32,
    pub margin_right_twips: u32,
    pub margin_bottom_twips: u32,
    pub margin_left_twips: u32,
    pub header_twips: u32,
    pub footer_twips: u32,
    pub column_override: Option<PaperColumnOverride>,
}

/// 画布中引用的内联（非受管）PNG/JPEG 图片（例如用户通过工具栏插入或粘贴的本地图片）。
#[derive(Clone, Debug)]
pub struct CanvasInlineImage {
    pub key: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
}

/// 从画布收集到的全部图片引用（受管资源 ID 集合 + 内联解码图片列表 + data URL 到键映射）。
#[derive(Clone, Debug, Default)]
pub struct CanvasCollectedImages {
    pub managed_resource_ids: BTreeSet<String>,
    pub inline_images: Vec<CanvasInlineImage>,
    pub inline_image_keys_by_data_url: BTreeMap<String, String>,
}

/// 画布编译产出的 XML 片段集合。
#[derive(Clone, Debug)]
pub struct RenderedCanvasDocxParts {
    pub document_xml: Vec<u8>,
    pub header_xml: Option<Vec<u8>>,
    pub footer_xml: Option<Vec<u8>>,
    pub header_image_keys: BTreeSet<String>,
    pub footer_image_keys: BTreeSet<String>,
    pub diagnostics: Vec<Diagnostic>,
}

/// 从原始 `layout_json` 解析 `CanvasPaperLayout`。
pub fn parse_canvas_layout(raw_layout: &str) -> DocxResult<CanvasPaperLayout> {
    serde_json::from_str::<CanvasPaperLayout>(raw_layout).map_err(|error| {
        DocxError::rejected(vec![Diagnostic::error(
            "PAPER_LAYOUT_CORRUPTED",
            Some(DOCUMENT_PART),
            format!("试卷排版数据无法解析：{error}"),
        )])
    })
}

/// 提取画布中显式配置的分栏覆写（`options.column` 字段存在时返回 `Some`）。
pub fn extract_canvas_column_override(raw_layout: &str) -> Option<PaperColumnOverride> {
    let value: Value = serde_json::from_str(raw_layout).ok()?;
    let options = value.get("options")?.as_object()?;
    let column_val = options.get("column")?;
    parse_column_value(column_val)
}

fn parse_column_value(value: &Value) -> Option<PaperColumnOverride> {
    if value.is_null() {
        return Some(PaperColumnOverride {
            count: 1,
            gap_twips: 720,
            separator: false,
        });
    }
    let obj = value.as_object()?;
    let count = obj
        .get("count")
        .and_then(Value::as_u64)
        .map(|n| n.clamp(1, 8) as u32)
        .unwrap_or(1);
    let gap_px = obj
        .get("gap")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(24.0);
    let gap_twips = ((gap_px * 15.0).round() as u32).clamp(0, 7_200);
    let separator = obj
        .get("separator")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(PaperColumnOverride {
        count,
        gap_twips,
        separator,
    })
}

/// 解析画布页面尺寸、方向、页边距与分栏设置。
pub fn resolve_canvas_page_metrics(layout: &CanvasPaperLayout) -> ResolvedCanvasPageMetrics {
    let landscape_flag = layout
        .options
        .paper_direction
        .as_deref()
        .is_some_and(|dir| dir.eq_ignore_ascii_case("horizontal"));

    let (width_twips, height_twips, landscape) = if let Some(page) = layout.page_setup
        && page.width_mm.is_finite()
        && page.height_mm.is_finite()
        && (90.0..=600.0).contains(&page.width_mm)
        && (90.0..=600.0).contains(&page.height_mm)
    {
        let w = (page.width_mm / 25.4 * 1_440.0).round() as u32;
        let h = (page.height_mm / 25.4 * 1_440.0).round() as u32;
        (w.clamp(1_000, 100_000), h.clamp(1_000, 100_000), w > h)
    } else {
        let raw_w = layout
            .options
            .width
            .filter(|v| v.is_finite() && (300.0..=3000.0).contains(v))
            .unwrap_or(DEFAULT_WIDTH_PX);
        let raw_h = layout
            .options
            .height
            .filter(|v| v.is_finite() && (300.0..=3000.0).contains(v))
            .unwrap_or(DEFAULT_HEIGHT_PX);
        let short_px = raw_w.min(raw_h);
        let long_px = raw_w.max(raw_h);
        let (actual_w_px, actual_h_px) = if landscape_flag {
            (long_px, short_px)
        } else {
            (short_px, long_px)
        };
        (
            px_to_twips(actual_w_px).clamp(1_000, 100_000),
            px_to_twips(actual_h_px).clamp(1_000, 100_000),
            landscape_flag || actual_w_px > actual_h_px,
        )
    };

    // canvas-editor 在横向模式下会将 [top, right, bottom, left] 顺时针旋转存为 [left, top, right, bottom]；
    // 导出 Word 时按原顺序逆旋还原。
    let raw_margins = layout.options.margins.as_deref().unwrap_or(&[]);
    let m0 = raw_margins
        .first()
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(DEFAULT_MARGIN_PX);
    let m1 = raw_margins
        .get(1)
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(DEFAULT_MARGIN_PX);
    let m2 = raw_margins
        .get(2)
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(DEFAULT_MARGIN_PX);
    let m3 = raw_margins
        .get(3)
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(DEFAULT_MARGIN_PX);

    let (top_px, right_px, bottom_px, left_px) = if landscape_flag {
        (m1, m2, m3, m0)
    } else {
        (m0, m1, m2, m3)
    };

    let max_v = (height_twips * 2) / 5;
    let max_h = (width_twips * 2) / 5;
    let margin_top_twips = px_to_twips(top_px).min(max_v);
    let margin_bottom_twips = px_to_twips(bottom_px).min(max_v);
    let margin_right_twips = px_to_twips(right_px).min(max_h);
    let margin_left_twips = px_to_twips(left_px).min(max_h);

    let header_px = layout
        .options
        .header
        .as_ref()
        .and_then(|h| h.top)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(30.0);
    let footer_px = layout
        .options
        .active_page_number()
        .and_then(|number| number.bottom)
        .or_else(|| layout.options.footer.as_ref().and_then(|f| f.bottom))
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(30.0);

    let column_override = match layout.options.column.as_ref() {
        None => None,
        Some(None) => Some(PaperColumnOverride {
            count: 1,
            gap_twips: 720,
            separator: false,
        }),
        Some(Some(value)) => parse_column_value(value),
    };

    ResolvedCanvasPageMetrics {
        width_twips,
        height_twips,
        landscape,
        margin_top_twips,
        margin_right_twips,
        margin_bottom_twips,
        margin_left_twips,
        header_twips: px_to_twips(header_px).min(max_v),
        footer_twips: px_to_twips(footer_px).min(max_v),
        column_override,
    }
}

/// 判断画布页眉是否启用且包含可见内容。
pub fn canvas_has_active_header(layout: &CanvasPaperLayout) -> bool {
    !layout
        .options
        .header
        .as_ref()
        .and_then(|h| h.disabled)
        .unwrap_or(false)
        && has_meaningful_canvas_elements(&layout.data.header)
}

/// 判断画布页脚是否启用且包含可见内容。
fn canvas_has_active_footer(layout: &CanvasPaperLayout) -> bool {
    !layout
        .options
        .footer
        .as_ref()
        .and_then(|f| f.disabled)
        .unwrap_or(false)
        && has_meaningful_canvas_elements(&layout.data.footer)
}

/// 没有手工页脚时保留模板的原生域。直接导出的空白骨架没有可继承的页码。
pub(crate) fn canvas_needs_footer_part(layout: &CanvasPaperLayout, uses_template: bool) -> bool {
    canvas_has_active_footer(layout)
        || (!uses_template && layout.options.active_page_number().is_some())
}

/// 扫描画布 `header` / `main` / `footer` 中的全部有效图片，区分受管资源 ID 与内联 data URL 图片。
pub fn collect_canvas_images(layout: &CanvasPaperLayout) -> DocxResult<CanvasCollectedImages> {
    let mut collected = CanvasCollectedImages::default();
    let mut inline_seen = BTreeMap::<String, String>::new();
    let mut total_inline_bytes = 0usize;
    let mut total_elements = 0usize;

    let header_disabled = layout
        .options
        .header
        .as_ref()
        .and_then(|h| h.disabled)
        .unwrap_or(false);
    let footer_disabled = layout
        .options
        .footer
        .as_ref()
        .and_then(|f| f.disabled)
        .unwrap_or(false);

    if !header_disabled {
        scan_images_in_slice(
            &layout.data.header,
            0,
            &mut total_elements,
            &mut collected,
            &mut inline_seen,
            &mut total_inline_bytes,
        )?;
    }
    scan_images_in_slice(
        &layout.data.main,
        0,
        &mut total_elements,
        &mut collected,
        &mut inline_seen,
        &mut total_inline_bytes,
    )?;
    if !footer_disabled {
        scan_images_in_slice(
            &layout.data.footer,
            0,
            &mut total_elements,
            &mut collected,
            &mut inline_seen,
            &mut total_inline_bytes,
        )?;
    }

    collected.inline_image_keys_by_data_url = inline_seen;
    Ok(collected)
}

fn scan_images_in_slice(
    elements: &[CanvasElement],
    depth: usize,
    total_elements: &mut usize,
    collected: &mut CanvasCollectedImages,
    inline_seen: &mut BTreeMap<String, String>,
    total_inline_bytes: &mut usize,
) -> DocxResult<()> {
    if depth > MAX_CANVAS_DEPTH {
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "PAPER_LAYOUT_NESTING_TOO_DEEP",
            Some(DOCUMENT_PART),
            "排版画布内容嵌套层级过深，已拒绝导出。",
        )]));
    }
    for element in elements {
        *total_elements += 1;
        if *total_elements > MAX_CANVAS_ELEMENTS {
            return Err(DocxError::rejected(vec![Diagnostic::error(
                "PAPER_LAYOUT_TOO_LARGE",
                Some(DOCUMENT_PART),
                "排版画布元素数量超过安全上限，已拒绝导出。",
            )]));
        }
        if element.hide == Some(true) {
            continue;
        }
        if element.kind.as_deref() == Some("image") {
            if is_template_side_seal_element(element) {
                continue;
            }
            if let Some(resource_id) = managed_image_resource_id(element) {
                collected.managed_resource_ids.insert(resource_id);
            } else if !element.value.trim().is_empty() {
                if collected.inline_images.len() >= MAX_CANVAS_IMAGES {
                    return Err(DocxError::rejected(vec![Diagnostic::error(
                        "PAPER_EXPORT_TOO_MANY_IMAGES",
                        Some(DOCUMENT_PART),
                        "排版画布中包含的图片数量超过单份试卷安全上限。",
                    )]));
                }
                if let Some(existing_key) = inline_seen.get(&element.value) {
                    let _ = existing_key;
                } else {
                    let (mime_type, bytes, width_px, height_px) =
                        decode_and_validate_data_url_image(&element.value)?;
                    *total_inline_bytes = total_inline_bytes.saturating_add(bytes.len());
                    if *total_inline_bytes > MAX_CANVAS_TOTAL_INLINE_IMAGE_BYTES {
                        return Err(DocxError::rejected(vec![Diagnostic::error(
                            "PAPER_EXPORT_IMAGES_TOO_LARGE",
                            Some(DOCUMENT_PART),
                            "排版画布中嵌入图片总大小超过 64 MB 的安全上限。",
                        )]));
                    }
                    let key = format!("canvas-inline-{}", collected.inline_images.len() + 1);
                    inline_seen.insert(element.value.clone(), key.clone());
                    collected.inline_images.push(CanvasInlineImage {
                        key,
                        mime_type: mime_type.to_owned(),
                        bytes,
                        width_px,
                        height_px,
                    });
                }
            }
        }
        if let Some(children) = &element.value_list {
            scan_images_in_slice(
                children,
                depth + 1,
                total_elements,
                collected,
                inline_seen,
                total_inline_bytes,
            )?;
        }
        if let Some(rows) = &element.tr_list {
            for row in rows {
                for cell in &row.td_list {
                    scan_images_in_slice(
                        &cell.value,
                        depth + 1,
                        total_elements,
                        collected,
                        inline_seen,
                        total_inline_bytes,
                    )?;
                }
            }
        }
    }
    Ok(())
}

/// 为“不使用模板（按当前排版直接导出）”构建纯净的标准 DOCX 骨架包。
pub fn build_standalone_canvas_template_docx(layout: &CanvasPaperLayout) -> DocxResult<Vec<u8>> {
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    let metrics = resolve_canvas_page_metrics(layout);
    let default_font = normalized_font_name(
        layout
            .options
            .default_font
            .as_deref()
            .unwrap_or(DEFAULT_FONT_NAME),
    );
    let default_size_hp = px_to_half_points(
        layout
            .options
            .default_size
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(DEFAULT_FONT_SIZE_PX),
    );
    let mut invalid = 0usize;
    let escaped_font = escape_xml_attribute(&default_font, &mut invalid);

    let orient_attr = if metrics.landscape {
        r#" w:orient="landscape""#
    } else {
        ""
    };
    let cols_xml = render_cols_tag("w", metrics.column_override);

    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/><w:sectPr><w:pgSz w:w="{}" w:h="{}"{orient_attr}/><w:pgMar w:top="{}" w:right="{}" w:bottom="{}" w:left="{}" w:header="{}" w:footer="{}" w:gutter="0"/>{cols_xml}</w:sectPr></w:body></w:document>"#,
        metrics.width_twips,
        metrics.height_twips,
        metrics.margin_top_twips,
        metrics.margin_right_twips,
        metrics.margin_bottom_twips,
        metrics.margin_left_twips,
        metrics.header_twips,
        metrics.footer_twips,
    );

    let styles_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="{escaped_font}" w:eastAsia="{escaped_font}" w:hAnsi="{escaped_font}" w:cs="{escaped_font}"/><w:sz w:val="{default_size_hp}"/><w:szCs w:val="{default_size_hp}"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:before="0" w:after="0"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#,
    );

    const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>"#;
    const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    const DOCUMENT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;

    let cursor = Cursor::new(Vec::new());
    let mut writer = ZipWriter::new(cursor);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in [
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("_rels/.rels", ROOT_RELS.as_bytes()),
        ("word/document.xml", document_xml.as_bytes()),
        ("word/_rels/document.xml.rels", DOCUMENT_RELS.as_bytes()),
        ("word/styles.xml", styles_xml.as_bytes()),
    ] {
        writer
            .start_file(name, options)
            .map_err(|error| DocxError::xml(name, 0, error.to_string()))?;
        writer
            .write_all(bytes)
            .map_err(|error| DocxError::xml(name, 0, error.to_string()))?;
    }
    writer
        .finish()
        .map(|cursor| cursor.into_inner())
        .map_err(|error| DocxError::xml(DOCUMENT_PART, 0, error.to_string()))
}

/// 将画布排版快照渲染到给定基础文档（既可为受管 Word 模板，也可为无模板独立骨架），
/// 同时保留原模板的浮动密封线段落，并同步页面尺寸/方向、分栏与可选页眉/页脚。
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn render_canvas_paper_document_xml(
    base_document_xml: &[u8],
    layout: &CanvasPaperLayout,
    image_relationships: &BTreeMap<String, PaperImageRelationship>,
    inline_image_keys_by_data_url: &BTreeMap<String, String>,
    preserve_template_side_seals: bool,
    header_rel_id: Option<&str>,
    footer_rel_id: Option<&str>,
    limits: &DocxLimits,
) -> DocxResult<RenderedCanvasDocxParts> {
    render_canvas_paper_document_xml_with_package_context(
        base_document_xml,
        layout,
        image_relationships,
        inline_image_keys_by_data_url,
        preserve_template_side_seals,
        header_rel_id,
        footer_rel_id,
        1,
        false,
        None,
        |_, _| unreachable!("standalone export needs no page variants"),
        limits,
    )
}

/// 结合模板包上下文（包级最小起始图形 ID 与奇偶页不同页眉/页脚开关）渲染画布排版文档。
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_canvas_paper_document_xml_with_package_context(
    base_document_xml: &[u8],
    layout: &CanvasPaperLayout,
    image_relationships: &BTreeMap<String, PaperImageRelationship>,
    inline_image_keys_by_data_url: &BTreeMap<String, String>,
    preserve_template_side_seals: bool,
    header_rel_id: Option<&str>,
    footer_rel_id: Option<&str>,
    base_min_drawing_id: u32,
    even_and_odd_headers: bool,
    template_package: Option<&[u8]>,
    mut write_variant: impl FnMut(Vec<u8>, &BTreeSet<String>) -> DocxResult<String>,
    limits: &DocxLimits,
) -> DocxResult<RenderedCanvasDocxParts> {
    let namespace = detect_word_namespace(base_document_xml, limits)?;
    let metrics = resolve_canvas_page_metrics(layout);
    let initial_drawing_id = next_available_drawing_id(base_document_xml)
        .max(base_min_drawing_id)
        .max(1);
    let mut ctx = RenderContext::new(
        namespace,
        &layout.options,
        &metrics,
        image_relationships,
        inline_image_keys_by_data_url,
        initial_drawing_id,
    );

    let mut body_fragment = Vec::new();
    if preserve_template_side_seals {
        let preserved =
            extract_template_side_seal_paragraphs(base_document_xml, namespace, limits)?;
        body_fragment.extend_from_slice(&preserved);
    }

    let main_xml = ctx.render_zone_elements(&layout.data.main)?;
    body_fragment.extend_from_slice(main_xml.as_bytes());

    // 单侧替换时只补另一侧没有的页码域。两侧同时编辑时，统一在页脚生成。
    let mut page_fields = String::new();
    let mut variant_ids = BTreeMap::new();
    if (header_rel_id.is_some() || footer_rel_id.is_some())
        && let Some(number) = layout.options.active_page_number()
    {
        let retained = match (header_rel_id, footer_rel_id) {
            (None, Some(_)) => Some("header"),
            (Some(_), None) => Some("footer"),
            _ => None,
        };
        let existing = match (template_package, retained) {
            (Some(bytes), Some(kind)) => super::template_config::retained_page_fields(
                bytes,
                base_document_xml,
                kind,
                limits,
            )?,
            _ => BTreeMap::new(),
        };
        let default_format =
            number.missing_format(existing.get("default").copied().unwrap_or_default());
        if let Some(format) = default_format {
            page_fields = ctx.render_page_number(number, format);
        }
        // 仅在保留侧缺少的域不同于默认页时分配单独部件。重绘图片以分配独立 drawing ID。
        for (variant, fields) in existing {
            let format = number.missing_format(fields);
            if format == default_format {
                continue;
            }
            ctx.used_image_keys.clear();
            let (root, elements) = if header_rel_id.is_some() {
                ("hdr", &layout.data.header)
            } else {
                ("ftr", &layout.data.footer)
            };
            let mut inner = ctx.render_zone_elements(elements)?;
            if let Some(format) = format {
                inner.push_str(&ctx.render_page_number(number, format));
            }
            let xml = wrap_header_footer_xml(namespace, root, &inner).into_bytes();
            let id = write_variant(xml, &ctx.used_image_keys)?;
            variant_ids.insert(variant, id);
        }
    }

    let (header_xml, header_image_keys) = if canvas_has_active_header(layout) {
        ctx.used_image_keys.clear();
        let mut inner = ctx.render_zone_elements(&layout.data.header)?;
        if footer_rel_id.is_none() {
            inner.push_str(&page_fields);
        }
        let keys = std::mem::take(&mut ctx.used_image_keys);
        (
            Some(wrap_header_footer_xml(namespace, "hdr", &inner).into_bytes()),
            keys,
        )
    } else {
        (None, BTreeSet::new())
    };

    let (footer_xml, footer_image_keys) = if footer_rel_id.is_some() {
        ctx.used_image_keys.clear();
        let mut inner = String::new();
        if canvas_has_active_footer(layout) {
            inner = ctx.render_zone_elements(&layout.data.footer)?;
        }
        inner.push_str(&page_fields);
        let keys = std::mem::take(&mut ctx.used_image_keys);
        (
            Some(wrap_header_footer_xml(namespace, "ftr", &inner).into_bytes()),
            keys,
        )
    } else {
        (None, BTreeSet::new())
    };

    let (body_inner_start, sect_pr_start) = locate_body_content_span(base_document_xml, limits)?;
    let mut output = Vec::with_capacity(base_document_xml.len() + body_fragment.len());
    output.extend_from_slice(&base_document_xml[..body_inner_start]);
    output.extend_from_slice(&body_fragment);
    output.extend_from_slice(&base_document_xml[sect_pr_start..]);

    if output.len() as u64 > limits.max_xml_part_bytes {
        return Err(DocxError::LimitExceeded {
            resource: "generated word/document.xml".to_owned(),
            limit: limits.max_xml_part_bytes,
            actual: output.len() as u64,
        });
    }

    // 同步纸张尺寸与方向（仅在无模板或画布明确调整了 pageSetup / 横纵向时重写，保留原模板精确 twips）
    if !preserve_template_side_seals || layout.page_setup.is_some() {
        let page_override = PaperPageSetupOverride {
            width_twips: metrics.width_twips,
            height_twips: metrics.height_twips,
        };
        output = override_document_page_setup(&output, page_override, limits)?;
    }

    // 同步分栏设置（一栏 / 两栏 / 三栏）
    if let Some(column_override) = metrics.column_override {
        output = override_document_columns(&output, column_override, limits)?;
    }

    // 若画布编辑了页眉或页脚，同步 `<w:sectPr>` 中的引用关系
    if header_xml.is_some() || footer_xml.is_some() {
        output = update_sect_pr_header_footer_refs(
            &output,
            header_xml.as_ref().and(header_rel_id),
            footer_xml.as_ref().and(footer_rel_id),
            &variant_ids,
            even_and_odd_headers,
            namespace,
            limits,
        )?;
    }

    // 最终强制 XML 完整性校验
    parse_document_xml(&output, limits)?;

    let mut diagnostics = vec![Diagnostic::new(
        DiagnosticSeverity::Info,
        "PAPER_EXPORT_CANVAS_LAYOUT_APPLIED",
        Some(DOCUMENT_PART),
        "已严格按照「试卷排版与打印」页面的纸张、分栏、字体、颜色、表格、图片、公式与排版格式生成 Word 文件。",
        None::<String>,
    )];
    if ctx.invalid_chars > 0 {
        diagnostics.push(Diagnostic::warning(
            "PAPER_EXPORT_INVALID_XML_CHAR_REPLACED",
            Some(DOCUMENT_PART),
            format!(
                "排版正文中有 {} 个 XML 1.0 不允许的控制字符，已替换为可见占位符。",
                ctx.invalid_chars
            ),
        ));
    }

    Ok(RenderedCanvasDocxParts {
        document_xml: output,
        header_xml,
        footer_xml,
        header_image_keys,
        footer_image_keys,
        diagnostics,
    })
}

/// 检查基础模板包是否启用了奇偶页不同页眉/页脚（`word/settings.xml` 中的 `<w:evenAndOddHeaders/>`）。
pub(crate) fn package_has_even_and_odd_headers(
    package_bytes: &[u8],
    limits: &DocxLimits,
) -> DocxResult<bool> {
    let mut package = ValidatedPackage::open(package_bytes, limits)?;
    let Some(part_name) = package
        .inspection()
        .parts
        .iter()
        .find(|part| !part.is_directory && part.name.eq_ignore_ascii_case(SETTINGS_PART))
        .map(|part| part.name.clone())
    else {
        return Ok(false);
    };
    let settings_xml = package.read_part(&part_name, limits.max_xml_part_bytes)?;
    settings_xml_has_even_and_odd_headers(&settings_xml, limits)
}

/// 解析 `word/settings.xml` 判断 `<w:evenAndOddHeaders>` 是否处于启用状态：
/// 无 `val` 属性或非假值视为启用，`0` / `false` / `off` 视为禁用。
fn settings_xml_has_even_and_odd_headers(
    settings_xml: &[u8],
    limits: &DocxLimits,
) -> DocxResult<bool> {
    let mut reader = NsReader::from_reader(settings_xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut enabled = false;
    loop {
        let event_start = reader.buffer_position();
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(SETTINGS_PART, reader.error_position(), error))?;
        match event {
            Event::Start(ref start) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML depth in {SETTINGS_PART}"),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                if classify_namespace(namespace) == NamespaceKind::Word
                    && start.local_name().as_ref() == b"evenAndOddHeaders"
                {
                    enabled = wml_on_off_enabled(start);
                }
            }
            Event::Empty(ref start) => {
                if depth + 1 > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML depth in {SETTINGS_PART}"),
                        limit: limits.max_xml_depth as u64,
                        actual: (depth + 1) as u64,
                    });
                }
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                if classify_namespace(namespace) == NamespaceKind::Word
                    && start.local_name().as_ref() == b"evenAndOddHeaders"
                {
                    enabled = wml_on_off_enabled(start);
                }
            }
            Event::End(_) => depth = depth.saturating_sub(1),
            Event::DocType(_) => {
                return Err(DocxError::xml(
                    SETTINGS_PART,
                    event_start,
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Ok(enabled)
}

/// 判断画布页眉/页脚元素列表是否包含实际可见内容（排除空占位换行）。
pub fn has_meaningful_canvas_elements(elements: &[CanvasElement]) -> bool {
    elements.iter().any(|el| {
        if el.hide == Some(true) {
            return false;
        }
        match el.kind.as_deref() {
            Some("image" | "table" | "latex" | "separator" | "pageBreak") => true,
            Some("title" | "list") => el
                .value_list
                .as_deref()
                .is_some_and(has_meaningful_canvas_elements),
            Some("hyperlink") => {
                el.value_list
                    .as_deref()
                    .is_some_and(has_meaningful_canvas_elements)
                    || !el
                        .value
                        .replace(['\u{200b}', '\n', '\r'], "")
                        .trim()
                        .is_empty()
            }
            _ => !el
                .value
                .replace(['\u{200b}', '\n', '\r'], "")
                .trim()
                .is_empty(),
        }
    })
}

/// 在 `word/document.xml` 中精准同步/写入 `<w:cols>` 分栏配置，兼容所有命名空间前缀与 Strict OOXML。
pub fn override_document_columns(
    document_xml: &[u8],
    columns: PaperColumnOverride,
    limits: &DocxLimits,
) -> DocxResult<Vec<u8>> {
    let mut reader = NsReader::from_reader(document_xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut body_depth = None;
    let mut sect_depth = None;
    let mut sect_prefix: Option<Vec<u8>> = None;
    let mut sect_word_ns: &'static str =
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let mut cols_span: Option<(usize, usize)> = None;
    let mut open_cols_depth: Option<usize> = None;
    let mut cols_before_offset: Option<usize> = None;
    let mut sect_insert_offset: Option<usize> = None;
    let mut sect_empty_span: Option<(usize, usize)> = None;

    loop {
        let event_start = reader.buffer_position() as usize;
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(DOCUMENT_PART, reader.error_position(), error))?;
        let event_end = reader.buffer_position() as usize;
        match event {
            Event::Start(ref start) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML depth in {DOCUMENT_PART}"),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                if classify_namespace(namespace.clone()) == NamespaceKind::Word {
                    let local = start.local_name();
                    if local.as_ref() == b"body" && body_depth.is_none() {
                        body_depth = Some(depth);
                    } else if local.as_ref() == b"sectPr"
                        && body_depth.is_some_and(|bd| depth == bd + 1)
                    {
                        sect_depth = Some(depth);
                        sect_prefix = element_prefix_bytes(start.name().as_ref());
                        sect_word_ns = resolve_word_ns_str(&namespace);
                        cols_span = None;
                        open_cols_depth = None;
                        cols_before_offset = None;
                        sect_insert_offset = None;
                        sect_empty_span = None;
                    } else if sect_depth.is_some_and(|sd| depth == sd + 1) {
                        if local.as_ref() == b"cols" {
                            cols_span = Some((event_start, event_end));
                            open_cols_depth = Some(depth);
                        } else if cols_before_offset.is_none()
                            && is_sect_pr_child_after_cols(local.as_ref())
                        {
                            cols_before_offset = Some(event_start);
                        }
                    }
                }
            }
            Event::Empty(ref start) => {
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                if classify_namespace(namespace.clone()) == NamespaceKind::Word {
                    let local = start.local_name();
                    if local.as_ref() == b"sectPr" && body_depth == Some(depth) {
                        sect_prefix = element_prefix_bytes(start.name().as_ref());
                        sect_word_ns = resolve_word_ns_str(&namespace);
                        sect_empty_span = Some((event_start, event_end));
                        cols_span = None;
                        open_cols_depth = None;
                        cols_before_offset = None;
                    } else if sect_depth == Some(depth) {
                        if local.as_ref() == b"cols" {
                            cols_span = Some((event_start, event_end));
                            open_cols_depth = None;
                        } else if cols_before_offset.is_none()
                            && is_sect_pr_child_after_cols(local.as_ref())
                        {
                            cols_before_offset = Some(event_start);
                        }
                    }
                }
            }
            Event::End(ref end) => {
                // 仅在 Word 命名空间成对 `<w:cols>` 自身闭合时扩展右边界，防止异构命名空间 `<ext:cols>` 篡改自闭合 `<w:cols/>`
                if open_cols_depth == Some(depth) && end.local_name().as_ref() == b"cols" {
                    if let Some((start_pos, _)) = cols_span {
                        cols_span = Some((start_pos, event_end));
                    }
                    open_cols_depth = None;
                }
                if sect_depth == Some(depth) && end.local_name().as_ref() == b"sectPr" {
                    sect_insert_offset = Some(event_start);
                    sect_depth = None;
                    open_cols_depth = None;
                }
                if body_depth == Some(depth) && end.local_name().as_ref() == b"body" {
                    body_depth = None;
                }
                depth = depth.saturating_sub(1);
            }
            Event::DocType(_) => {
                return Err(DocxError::xml(
                    DOCUMENT_PART,
                    event_start as u64,
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }

    let prefix_str = sect_prefix
        .as_deref()
        .and_then(|bytes| std::str::from_utf8(bytes).ok());
    let cols_tag = match prefix_str {
        Some(prefix) => render_cols_tag(prefix, Some(columns)),
        None => render_cols_tag_with_ns(sect_word_ns, columns),
    };

    let mut output = document_xml.to_vec();
    if let Some((start, end)) = cols_span {
        output.splice(start..end, cols_tag.into_bytes());
    } else if let Some(insert_pos) = cols_before_offset.or(sect_insert_offset) {
        output.splice(insert_pos..insert_pos, cols_tag.into_bytes());
    } else if let Some((start, end)) = sect_empty_span {
        let slice = &document_xml[start..end];
        if slice.ends_with(b"/>") {
            let tag_name = extract_start_tag_name(slice).unwrap_or("w:sectPr");
            let mut replacement = Vec::new();
            replacement.push(b'>');
            replacement.extend_from_slice(cols_tag.as_bytes());
            replacement.extend_from_slice(b"</");
            replacement.extend_from_slice(tag_name.as_bytes());
            replacement.push(b'>');
            output.splice((end - 2)..end, replacement);
        }
    }

    if output.len() as u64 > limits.max_xml_part_bytes {
        return Err(DocxError::LimitExceeded {
            resource: "generated word/document.xml".to_owned(),
            limit: limits.max_xml_part_bytes,
            actual: output.len() as u64,
        });
    }
    Ok(output)
}

fn is_sect_pr_child_after_cols(local_name: &[u8]) -> bool {
    matches!(
        local_name,
        b"formProt"
            | b"vAlign"
            | b"noEndnote"
            | b"titlePg"
            | b"textDirection"
            | b"bidi"
            | b"rtlGutter"
            | b"docGrid"
            | b"printerSettings"
            | b"sectPrChange"
    )
}

fn render_cols_tag(prefix: &str, columns: Option<PaperColumnOverride>) -> String {
    match columns {
        Some(col) if col.count > 1 => {
            let sep = if col.separator {
                format!(r#" {prefix}:sep="1""#)
            } else {
                String::new()
            };
            format!(
                r#"<{prefix}:cols {prefix}:num="{}" {prefix}:space="{}"{sep}/>"#,
                col.count.clamp(1, 8),
                col.gap_twips
            )
        }
        Some(col) => format!(r#"<{prefix}:cols {prefix}:space="{}"/>"#, col.gap_twips),
        None => format!(r#"<{prefix}:cols {prefix}:space="720"/>"#),
    }
}

fn render_cols_tag_with_ns(word_ns: &str, col: PaperColumnOverride) -> String {
    if col.count > 1 {
        let sep = if col.separator { r#" ztw:sep="1""# } else { "" };
        format!(
            r#"<ztw:cols xmlns:ztw="{word_ns}" ztw:num="{}" ztw:space="{}"{sep}/>"#,
            col.count.clamp(1, 8),
            col.gap_twips
        )
    } else {
        format!(
            r#"<ztw:cols xmlns:ztw="{word_ns}" ztw:space="{}"/>"#,
            col.gap_twips
        )
    }
}

fn update_sect_pr_header_footer_refs(
    document_xml: &[u8],
    header_rel_id: Option<&str>,
    footer_rel_id: Option<&str>,
    variant_ids: &BTreeMap<&str, String>,
    settings_even_and_odd: bool,
    word_ns: &str,
    limits: &DocxLimits,
) -> DocxResult<Vec<u8>> {
    let rel_ns = if is_strict_word_namespace(word_ns) {
        "http://purl.oclc.org/ooxml/officeDocument/relationships"
    } else {
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
    };
    let mut reader = NsReader::from_reader(document_xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut body_depth = None;
    let mut sect_depth = None;
    let mut sect_open_end: Option<usize> = None;
    let mut sect_empty_span: Option<(usize, usize)> = None;
    let mut remove_spans: Vec<(usize, usize)> = Vec::new();
    let mut open_remove_span_depth: Option<usize> = None;
    let mut has_title_pg = false;
    let mut has_even_hf_ref = false;

    loop {
        let event_start = reader.buffer_position() as usize;
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(DOCUMENT_PART, reader.error_position(), error))?;
        let event_end = reader.buffer_position() as usize;
        match event {
            Event::Start(ref start) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML depth in {DOCUMENT_PART}"),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                if classify_namespace(namespace) == NamespaceKind::Word {
                    let local = start.local_name();
                    if local.as_ref() == b"body" && body_depth.is_none() {
                        body_depth = Some(depth);
                    } else if local.as_ref() == b"sectPr"
                        && body_depth.is_some_and(|bd| depth == bd + 1)
                    {
                        sect_depth = Some(depth);
                        sect_open_end = Some(event_end);
                        sect_empty_span = None;
                        remove_spans.clear();
                        open_remove_span_depth = None;
                        has_title_pg = false;
                        has_even_hf_ref = false;
                    } else if sect_depth.is_some_and(|sd| depth == sd + 1) {
                        if matches!(local.as_ref(), b"headerReference" | b"footerReference")
                            && sect_hf_ref_is_even(start)
                        {
                            has_even_hf_ref = true;
                        }
                        if (header_rel_id.is_some() && local.as_ref() == b"headerReference")
                            || (footer_rel_id.is_some() && local.as_ref() == b"footerReference")
                        {
                            remove_spans.push((event_start, event_end));
                            open_remove_span_depth = Some(depth);
                        } else if local.as_ref() == b"titlePg" {
                            has_title_pg = wml_on_off_enabled(start);
                        }
                    }
                }
            }
            Event::Empty(ref start) => {
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                if classify_namespace(namespace) == NamespaceKind::Word {
                    let local = start.local_name();
                    if local.as_ref() == b"sectPr" && body_depth == Some(depth) {
                        sect_empty_span = Some((event_start, event_end));
                        sect_open_end = None;
                        remove_spans.clear();
                        open_remove_span_depth = None;
                        has_title_pg = false;
                        has_even_hf_ref = false;
                    } else if sect_depth == Some(depth) {
                        if matches!(local.as_ref(), b"headerReference" | b"footerReference")
                            && sect_hf_ref_is_even(start)
                        {
                            has_even_hf_ref = true;
                        }
                        if (header_rel_id.is_some() && local.as_ref() == b"headerReference")
                            || (footer_rel_id.is_some() && local.as_ref() == b"footerReference")
                        {
                            remove_spans.push((event_start, event_end));
                            open_remove_span_depth = None;
                        } else if local.as_ref() == b"titlePg" {
                            has_title_pg = wml_on_off_enabled(start);
                        }
                    }
                }
            }
            Event::End(ref end) => {
                // 仅在 Word 命名空间成对 `headerReference`/`footerReference` 自身闭合时更新右边界，防止 `<ext:headerReference>` 误删中间 `<w:pgSz>`/`<w:pgMar>`
                if open_remove_span_depth == Some(depth)
                    && ((header_rel_id.is_some()
                        && end.local_name().as_ref() == b"headerReference")
                        || (footer_rel_id.is_some()
                            && end.local_name().as_ref() == b"footerReference"))
                {
                    if let Some(last) = remove_spans.last_mut() {
                        last.1 = event_end;
                    }
                    open_remove_span_depth = None;
                }
                if sect_depth == Some(depth) && end.local_name().as_ref() == b"sectPr" {
                    sect_depth = None;
                    open_remove_span_depth = None;
                }
                if body_depth == Some(depth) && end.local_name().as_ref() == b"body" {
                    body_depth = None;
                }
                depth = depth.saturating_sub(1);
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }

    let emit_even = settings_even_and_odd || has_even_hf_ref;
    let mut refs_xml = String::new();
    let mut invalid = 0usize;
    for (kind, default_id) in [("header", header_rel_id), ("footer", footer_rel_id)] {
        let Some(default_id) = default_id else {
            continue;
        };
        for (variant, enabled) in [
            ("default", true),
            ("first", has_title_pg),
            ("even", emit_even),
        ] {
            if enabled {
                let rid = variant_ids
                    .get(variant)
                    .map(String::as_str)
                    .unwrap_or(default_id);
                let escaped = escape_xml_attribute(rid, &mut invalid);
                refs_xml.push_str(&format!(
                    r#"<ztw:{kind}Reference xmlns:ztw="{word_ns}" xmlns:ztr="{rel_ns}" ztw:type="{variant}" ztr:id="{escaped}"/>"#
                ));
            }
        }
    }

    let mut output = document_xml.to_vec();
    if let Some(insert_pos) = sect_open_end {
        // 先从后向前删除被替换的旧引用，再在 `<w:sectPr>` 开头插入新引用（符合 ECMA-376 子元素顺序）
        remove_spans.sort_by_key(|(s, _)| *s);
        for (start, end) in remove_spans.into_iter().rev() {
            output.splice(start..end, std::iter::empty());
        }
        output.splice(insert_pos..insert_pos, refs_xml.into_bytes());
    } else if let Some((start, end)) = sect_empty_span {
        let slice = &document_xml[start..end];
        if slice.ends_with(b"/>") {
            let tag_name = extract_start_tag_name(slice).unwrap_or("w:sectPr");
            let mut replacement = Vec::new();
            replacement.push(b'>');
            replacement.extend_from_slice(refs_xml.as_bytes());
            replacement.extend_from_slice(b"</");
            replacement.extend_from_slice(tag_name.as_bytes());
            replacement.push(b'>');
            output.splice((end - 2)..end, replacement);
        }
    }
    Ok(output)
}

fn locate_body_content_span(
    document_xml: &[u8],
    limits: &DocxLimits,
) -> DocxResult<(usize, usize)> {
    let mut reader = NsReader::from_reader(document_xml);
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut body_depth = None;
    let mut body_inner_start = None;
    let mut sect_pr_start = None;
    let mut body_end = None;

    loop {
        let event_start = reader.buffer_position() as usize;
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|error| DocxError::xml(DOCUMENT_PART, reader.error_position(), error))?;
        let event_end = reader.buffer_position() as usize;
        match event {
            Event::Start(ref start) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    return Err(DocxError::LimitExceeded {
                        resource: format!("XML depth in {DOCUMENT_PART}"),
                        limit: limits.max_xml_depth as u64,
                        actual: depth as u64,
                    });
                }
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                if classify_namespace(namespace) == NamespaceKind::Word {
                    let local = start.local_name();
                    if local.as_ref() == b"body" && body_depth.is_none() {
                        body_depth = Some(depth);
                        body_inner_start = Some(event_end);
                    } else if local.as_ref() == b"sectPr"
                        && body_depth.is_some_and(|bd| depth == bd + 1)
                    {
                        sect_pr_start = Some(event_start);
                    }
                }
            }
            Event::Empty(ref start) => {
                let (namespace, _) = reader.resolver().resolve_element(start.name());
                if classify_namespace(namespace) == NamespaceKind::Word
                    && start.local_name().as_ref() == b"sectPr"
                    && body_depth == Some(depth)
                {
                    sect_pr_start = Some(event_start);
                }
            }
            Event::End(ref end) => {
                if body_depth == Some(depth) && end.local_name().as_ref() == b"body" {
                    body_end = Some(event_start);
                    break;
                }
                depth = depth.saturating_sub(1);
            }
            Event::DocType(_) => {
                return Err(DocxError::xml(
                    DOCUMENT_PART,
                    event_start as u64,
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }

    let start = body_inner_start.ok_or_else(|| {
        DocxError::rejected(vec![Diagnostic::error(
            "PAPER_EXPORT_BODY_MISSING",
            Some(DOCUMENT_PART),
            "文档缺少可写入的正文容器 <w:body>。",
        )])
    })?;
    let end = sect_pr_start.or(body_end).ok_or_else(|| {
        DocxError::rejected(vec![Diagnostic::error(
            "PAPER_EXPORT_BODY_MISSING",
            Some(DOCUMENT_PART),
            "文档缺少闭合的 <w:body>。",
        )])
    })?;
    if start > end {
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "PAPER_EXPORT_BODY_SPAN_INVALID",
            Some(DOCUMENT_PART),
            "文档正文边界无效。",
        )]));
    }
    Ok((start, end))
}

fn extract_template_side_seal_paragraphs(
    template_document_xml: &[u8],
    namespace: &str,
    limits: &DocxLimits,
) -> DocxResult<Vec<u8>> {
    let parsed = parse_document_xml(template_document_xml, limits)?;
    let mut output = Vec::new();
    for paragraph in parsed.paragraphs {
        let slice = &template_document_xml[paragraph.source_span.as_range()];
        if !is_side_seal_paragraph(slice) {
            continue;
        }
        if let Some(preserved) = preserve_floating_object_paragraph(slice, namespace, limits)? {
            output.extend_from_slice(&preserved);
        } else {
            output.extend_from_slice(slice);
        }
    }
    Ok(output)
}

fn wrap_header_footer_xml(namespace: &str, root_local: &str, inner: &str) -> String {
    let content = if inner.trim().is_empty() {
        format!(r#"<ztw:p xmlns:ztw="{namespace}"/>"#)
    } else {
        inner.to_owned()
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><ztw:{root_local} xmlns:ztw="{namespace}">{content}</ztw:{root_local}>"#
    )
}

#[derive(Clone, Debug, Default)]
struct InheritedStyle {
    font: Option<String>,
    size: Option<f64>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    underline_style: Option<String>,
    strikeout: Option<bool>,
    color: Option<String>,
    highlight: Option<String>,
    row_flex: Option<String>,
    row_margin: Option<f64>,
    outline_level: Option<u8>,
}

struct ParagraphBuilder {
    runs: Vec<String>,
    row_flex: Option<String>,
    row_margin: Option<f64>,
    max_font_px: f64,
    outline_level: Option<u8>,
    list_hanging: bool,
    has_content: bool,
}

impl ParagraphBuilder {
    fn new(default_row_flex: Option<String>, default_row_margin: Option<f64>) -> Self {
        Self {
            runs: Vec::new(),
            row_flex: default_row_flex,
            row_margin: default_row_margin,
            max_font_px: 0.0,
            outline_level: None,
            list_hanging: false,
            has_content: false,
        }
    }

    fn note_paragraph_props(
        &mut self,
        row_flex: Option<&str>,
        row_margin: Option<f64>,
        size_px: f64,
    ) {
        if self.row_flex.is_none()
            && let Some(flex) = row_flex
        {
            self.row_flex = Some(flex.to_owned());
        }
        if self.row_margin.is_none()
            && let Some(margin) = row_margin.filter(|v| v.is_finite() && *v >= 0.0)
        {
            self.row_margin = Some(margin);
        }
        if size_px > self.max_font_px {
            self.max_font_px = size_px;
        }
    }

    fn push_run(&mut self, xml: String) {
        self.runs.push(xml);
        self.has_content = true;
    }

    fn finish(self, ctx: &RenderContext<'_>) -> String {
        let mut xml = String::new();
        xml.push_str("<ztw:p xmlns:ztw=\"");
        xml.push_str(ctx.namespace);
        xml.push_str("\"><ztw:pPr>");
        if let Some(level) = self.outline_level {
            xml.push_str(&format!(r#"<ztw:outlineLvl ztw:val="{level}"/>"#));
        }
        if let Some(jc) = self.row_flex.as_deref().and_then(map_row_flex_to_jc) {
            xml.push_str(&format!(r#"<ztw:jc ztw:val="{jc}"/>"#));
        }
        if self.list_hanging {
            xml.push_str(r#"<ztw:ind ztw:left="420" ztw:hanging="240"/>"#);
        }
        let font_px = if self.max_font_px > 0.0 {
            self.max_font_px
        } else {
            ctx.default_size_px
        };
        let row_margin = self.row_margin.unwrap_or(ctx.default_row_margin);
        let line_px = (font_px + row_margin * 2.0 * ctx.basic_row_margin_px).max(font_px);
        let line_twips = px_to_twips(line_px).clamp(180, 4_800);
        xml.push_str(&format!(
            r#"<ztw:spacing ztw:before="0" ztw:after="0" ztw:line="{line_twips}" ztw:lineRule="atLeast"/>"#
        ));
        xml.push_str("</ztw:pPr>");
        for run in self.runs {
            xml.push_str(&run);
        }
        xml.push_str("</ztw:p>");
        xml
    }
}

struct RenderContext<'a> {
    namespace: &'a str,
    default_font: String,
    default_size_px: f64,
    default_color: Option<String>,
    default_row_margin: f64,
    basic_row_margin_px: f64,
    content_width_twips: u32,
    image_relationships: &'a BTreeMap<String, PaperImageRelationship>,
    inline_image_keys_by_data_url: &'a BTreeMap<String, String>,
    drawing_id: u32,
    invalid_chars: usize,
    element_count: usize,
    table_count: usize,
    used_image_keys: BTreeSet<String>,
}

impl<'a> RenderContext<'a> {
    fn new(
        namespace: &'a str,
        options: &CanvasOptions,
        metrics: &ResolvedCanvasPageMetrics,
        image_relationships: &'a BTreeMap<String, PaperImageRelationship>,
        inline_image_keys_by_data_url: &'a BTreeMap<String, String>,
        initial_drawing_id: u32,
    ) -> Self {
        let default_font =
            normalized_font_name(options.default_font.as_deref().unwrap_or(DEFAULT_FONT_NAME));
        let default_size_px = options
            .default_size
            .filter(|v| v.is_finite() && (6.0..=144.0).contains(v))
            .unwrap_or(DEFAULT_FONT_SIZE_PX);
        let default_color = options
            .default_color
            .as_deref()
            .and_then(parse_css_color_hex);
        let default_row_margin = options
            .default_row_margin
            .filter(|v| v.is_finite() && (0.0..=10.0).contains(v))
            .unwrap_or(DEFAULT_ROW_MARGIN);
        let basic_row_margin_px = options
            .default_basic_row_margin_height
            .filter(|v| v.is_finite() && (1.0..=40.0).contains(v))
            .unwrap_or(DEFAULT_BASIC_ROW_MARGIN_PX);

        let usable_width = metrics
            .width_twips
            .saturating_sub(metrics.margin_left_twips + metrics.margin_right_twips)
            .max(1_800);
        let content_width_twips = match metrics.column_override {
            Some(col) if col.count > 1 => {
                let total_gap = col.gap_twips.saturating_mul(col.count - 1);
                usable_width
                    .saturating_sub(total_gap)
                    .checked_div(col.count)
                    .unwrap_or(usable_width)
                    .max(1_440)
            }
            _ => usable_width,
        };

        Self {
            namespace,
            default_font,
            default_size_px,
            default_color,
            default_row_margin,
            basic_row_margin_px,
            content_width_twips,
            image_relationships,
            inline_image_keys_by_data_url,
            drawing_id: initial_drawing_id.max(1),
            invalid_chars: 0,
            element_count: 0,
            table_count: 0,
            used_image_keys: BTreeSet::new(),
        }
    }

    fn render_page_number(&mut self, number: &CanvasPageNumber, format: &str) -> String {
        let style = InheritedStyle {
            font: number.font.clone(),
            size: Some(number.size.unwrap_or(12.0)),
            color: number.color.clone(),
            ..Default::default()
        };
        let mut paragraph = ParagraphBuilder::new(number.row_flex.clone(), Some(0.0));
        paragraph.note_paragraph_props(Some("center"), None, number.size.unwrap_or(12.0));
        // 只将画布的两个占位符转换为 Word 域，其他文本按普通文字转义。
        for segment in format.split_inclusive('}') {
            let (prefix, field) = if let Some(prefix) = segment.strip_suffix("{pageNo}") {
                (prefix, "PAGE")
            } else if let Some(prefix) = segment.strip_suffix("{pageCount}") {
                (prefix, "NUMPAGES")
            } else {
                paragraph.push_run(self.render_text_run(segment, &style, None));
                continue;
            };
            if !prefix.is_empty() {
                paragraph.push_run(self.render_text_run(prefix, &style, None));
            }
            let result = self.render_text_run("1", &style, None);
            paragraph.push_run(format!(
                r#"<ztw:fldSimple ztw:instr=" {field} " ztw:dirty="true">{result}</ztw:fldSimple>"#
            ));
        }
        paragraph.finish(self)
    }

    fn render_zone_elements(&mut self, elements: &[CanvasElement]) -> DocxResult<String> {
        self.render_blocks(
            elements,
            &InheritedStyle::default(),
            0,
            self.content_width_twips,
        )
    }

    fn render_blocks(
        &mut self,
        elements: &[CanvasElement],
        inherited: &InheritedStyle,
        depth: usize,
        max_width_twips: u32,
    ) -> DocxResult<String> {
        if depth > MAX_CANVAS_DEPTH {
            return Err(DocxError::rejected(vec![Diagnostic::error(
                "PAPER_LAYOUT_NESTING_TOO_DEEP",
                Some(DOCUMENT_PART),
                "排版画布内容嵌套层级过深，已拒绝导出。",
            )]));
        }

        let mut output = String::new();
        let mut current = ParagraphBuilder::new(inherited.row_flex.clone(), inherited.row_margin);
        current.outline_level = inherited.outline_level;
        let mut pending_empty_line = false;
        let mut skip_side_seal_anchor_newline = false;
        let mut emitted_any_block = false;

        for element in elements {
            self.element_count += 1;
            if self.element_count > MAX_CANVAS_ELEMENTS {
                return Err(DocxError::rejected(vec![Diagnostic::error(
                    "PAPER_LAYOUT_TOO_LARGE",
                    Some(DOCUMENT_PART),
                    "排版画布元素数量超过安全上限，已拒绝导出。",
                )]));
            }
            if element.hide == Some(true) {
                continue;
            }

            // 模板密封线预览浮动 SVG 及其紧随的 1px 占位换行：有模板时保留模板原生矢量密封线，无模板时忽略预览占位图
            if is_template_side_seal_element(element) {
                skip_side_seal_anchor_newline = true;
                continue;
            }
            if skip_side_seal_anchor_newline {
                skip_side_seal_anchor_newline = false;
                if is_plain_text_element(element)
                    && element.value == "\n"
                    && element.size.is_some_and(|s| s <= 2.0)
                {
                    continue;
                }
            }

            let kind = element.kind.as_deref().unwrap_or("text");
            match kind {
                "table" => {
                    if current.has_content {
                        output.push_str(&current.finish(self));
                        current =
                            ParagraphBuilder::new(inherited.row_flex.clone(), inherited.row_margin);
                    }
                    pending_empty_line = false;
                    output.push_str(&self.render_table(element, depth + 1, max_width_twips)?);
                    emitted_any_block = true;
                }
                "pageBreak" => {
                    if current.has_content {
                        output.push_str(&current.finish(self));
                        current =
                            ParagraphBuilder::new(inherited.row_flex.clone(), inherited.row_margin);
                    }
                    pending_empty_line = false;
                    output.push_str("<ztw:p xmlns:ztw=\"");
                    output.push_str(self.namespace);
                    output.push_str("\"><ztw:pPr><ztw:spacing ztw:before=\"0\" ztw:after=\"0\"/></ztw:pPr><ztw:r><ztw:br ztw:type=\"page\"/></ztw:r></ztw:p>");
                    emitted_any_block = true;
                }
                "separator" => {
                    if current.has_content {
                        output.push_str(&current.finish(self));
                        current =
                            ParagraphBuilder::new(inherited.row_flex.clone(), inherited.row_margin);
                    }
                    pending_empty_line = false;
                    output.push_str("<ztw:p xmlns:ztw=\"");
                    output.push_str(self.namespace);
                    output.push_str("\"><ztw:pPr><ztw:pBdr><ztw:bottom ztw:val=\"single\" ztw:sz=\"6\" ztw:space=\"1\" ztw:color=\"auto\"/></ztw:pBdr><ztw:spacing ztw:before=\"0\" ztw:after=\"0\"/></ztw:pPr></ztw:p>");
                    emitted_any_block = true;
                }
                "title" => {
                    if current.has_content {
                        output.push_str(&current.finish(self));
                        emitted_any_block = true;
                        current =
                            ParagraphBuilder::new(inherited.row_flex.clone(), inherited.row_margin);
                    }
                    pending_empty_line = false;
                    let (title_size, outline_level) =
                        title_level_defaults(element.level.as_deref());
                    let title_style = InheritedStyle {
                        font: element.font.clone().or_else(|| inherited.font.clone()),
                        size: element.size.or(Some(title_size)),
                        bold: element.bold.or(Some(true)),
                        italic: element.italic.or(inherited.italic),
                        underline: element.underline.or(inherited.underline),
                        underline_style: element
                            .text_decoration
                            .as_ref()
                            .and_then(|d| d.style.clone())
                            .or_else(|| inherited.underline_style.clone()),
                        strikeout: element.strikeout.or(inherited.strikeout),
                        color: element.color.clone().or_else(|| inherited.color.clone()),
                        highlight: element
                            .highlight
                            .clone()
                            .or_else(|| inherited.highlight.clone()),
                        row_flex: element
                            .row_flex
                            .clone()
                            .or_else(|| inherited.row_flex.clone()),
                        row_margin: element.row_margin.or(inherited.row_margin),
                        outline_level: Some(outline_level),
                    };
                    if let Some(children) = &element.value_list {
                        let rendered =
                            self.render_blocks(children, &title_style, depth + 1, max_width_twips)?;
                        if !rendered.is_empty() {
                            output.push_str(&rendered);
                            emitted_any_block = true;
                        }
                    }
                }
                "list" => {
                    if current.has_content {
                        output.push_str(&current.finish(self));
                        emitted_any_block = true;
                        current =
                            ParagraphBuilder::new(inherited.row_flex.clone(), inherited.row_margin);
                    }
                    pending_empty_line = false;
                    let rendered =
                        self.render_list(element, inherited, depth + 1, max_width_twips)?;
                    if !rendered.is_empty() {
                        output.push_str(&rendered);
                        emitted_any_block = true;
                    }
                }
                "latex" => {
                    let latex = extract_canvas_latex(element);
                    if !latex.is_empty() {
                        pending_empty_line = false;
                        let style = merge_style(inherited, element);
                        current.note_paragraph_props(
                            style.row_flex.as_deref(),
                            style.row_margin,
                            style.size.unwrap_or(self.default_size_px),
                        );
                        current.push_run(self.render_formula_omml(&latex)?);
                    }
                }
                "image" => {
                    if let Some(run_xml) = self.render_image_run(element, max_width_twips)? {
                        pending_empty_line = false;
                        let style = merge_style(inherited, element);
                        current.note_paragraph_props(
                            style.row_flex.as_deref(),
                            style.row_margin,
                            style.size.unwrap_or(self.default_size_px),
                        );
                        current.push_run(run_xml);
                    }
                }
                "tab" => {
                    pending_empty_line = false;
                    let style = merge_style(inherited, element);
                    self.push_tab_run(&mut current, &style);
                }
                "hyperlink" => {
                    self.render_hyperlink_in_blocks(
                        element,
                        inherited,
                        depth + 1,
                        max_width_twips,
                        &mut output,
                        &mut current,
                        &mut pending_empty_line,
                        &mut emitted_any_block,
                        inherited,
                    )?;
                }
                "superscript" | "subscript" => {
                    let vert = Some(kind);
                    let style = merge_style(inherited, element);
                    let cleaned = element.value.replace(['\u{200b}', '\r'], "");
                    if !cleaned.is_empty() {
                        pending_empty_line = false;
                        current.note_paragraph_props(
                            style.row_flex.as_deref(),
                            style.row_margin,
                            style.size.unwrap_or(self.default_size_px),
                        );
                        current.push_run(self.render_text_run(&cleaned, &style, vert));
                    }
                }
                _ => {
                    self.append_inline_text_element(
                        element,
                        inherited,
                        &mut output,
                        &mut current,
                        &mut pending_empty_line,
                        &mut emitted_any_block,
                        inherited,
                    );
                }
            }
        }

        if current.has_content {
            output.push_str(&current.finish(self));
            emitted_any_block = true;
        }
        if !emitted_any_block {
            output.push_str(
                &ParagraphBuilder::new(inherited.row_flex.clone(), inherited.row_margin)
                    .finish(self),
            );
        }

        Ok(output)
    }

    #[allow(clippy::too_many_arguments)]
    fn append_inline_text_element(
        &mut self,
        element: &CanvasElement,
        style_base: &InheritedStyle,
        output: &mut String,
        current: &mut ParagraphBuilder,
        pending_empty_line: &mut bool,
        emitted_any_block: &mut bool,
        paragraph_default: &InheritedStyle,
    ) {
        let style = merge_style(style_base, element);
        let normalized = element
            .value
            .replace("\r\n", "\n")
            .replace(['\r', '\u{200b}'], "\n");
        if normalized.is_empty() {
            return;
        }
        let mut segments = normalized.split('\n').peekable();
        while let Some(segment) = segments.next() {
            let has_following_newline = segments.peek().is_some();
            if !segment.is_empty() {
                *pending_empty_line = false;
                current.note_paragraph_props(
                    style.row_flex.as_deref(),
                    style.row_margin,
                    style.size.unwrap_or(self.default_size_px),
                );
                current.push_run(self.render_text_run(segment, &style, None));
            }
            if has_following_newline {
                if current.has_content {
                    output.push_str(
                        &std::mem::replace(
                            current,
                            ParagraphBuilder::new(
                                element
                                    .row_flex
                                    .clone()
                                    .or_else(|| paragraph_default.row_flex.clone()),
                                element.row_margin.or(paragraph_default.row_margin),
                            ),
                        )
                        .finish(self),
                    );
                    current.outline_level = paragraph_default.outline_level;
                    *emitted_any_block = true;
                    *pending_empty_line = true;
                } else if *pending_empty_line {
                    // 连续换行代表用户显式保留的空白行（如答题留白）
                    let mut empty_para = std::mem::replace(
                        current,
                        ParagraphBuilder::new(
                            element
                                .row_flex
                                .clone()
                                .or_else(|| paragraph_default.row_flex.clone()),
                            element.row_margin.or(paragraph_default.row_margin),
                        ),
                    );
                    empty_para.max_font_px = style.size.unwrap_or(self.default_size_px);
                    output.push_str(&empty_para.finish(self));
                    current.outline_level = paragraph_default.outline_level;
                    *emitted_any_block = true;
                } else {
                    // 首元素为 `\n`（例如 canvas-editor 列表/区块起始哨兵），将其行属性传递给下一段
                    current.row_flex = element
                        .row_flex
                        .clone()
                        .or_else(|| paragraph_default.row_flex.clone());
                    current.row_margin = element.row_margin.or(paragraph_default.row_margin);
                    *pending_empty_line = true;
                }
            }
        }
    }

    /// 向当前段落写入带样式的制表符 run（`render_blocks` 与 `render_list` 共用）。
    fn push_tab_run(&mut self, para: &mut ParagraphBuilder, style: &InheritedStyle) {
        para.note_paragraph_props(
            style.row_flex.as_deref(),
            style.row_margin,
            style.size.unwrap_or(self.default_size_px),
        );
        let rpr = self.render_run_properties(style, None);
        para.push_run(format!("<ztw:r>{rpr}<ztw:tab/></ztw:r>"));
    }

    /// 向当前段落写入段内软换行 `<ztw:br/>`（不拆分新段落或递增列表编号）。
    fn push_soft_break_run(para: &mut ParagraphBuilder) {
        para.push_run("<ztw:r><ztw:br/></ztw:r>".to_owned());
    }

    /// 在普通块流中递归渲染 `hyperlink`（安全降级为蓝色带下划线文本，绝不写入外链 URI，并支持内嵌公式与图片）。
    /// 当 `value_list` 缺失或为空时回退渲染 `element.value`。
    #[allow(clippy::too_many_arguments)]
    fn render_hyperlink_in_blocks(
        &mut self,
        element: &CanvasElement,
        style_base: &InheritedStyle,
        depth: usize,
        max_width_twips: u32,
        output: &mut String,
        current: &mut ParagraphBuilder,
        pending_empty_line: &mut bool,
        emitted_any_block: &mut bool,
        paragraph_default: &InheritedStyle,
    ) -> DocxResult<()> {
        if depth > MAX_CANVAS_DEPTH {
            return Err(DocxError::rejected(vec![Diagnostic::error(
                "PAPER_LAYOUT_NESTING_TOO_DEEP",
                Some(DOCUMENT_PART),
                "排版画布内容嵌套层级过深，已拒绝导出。",
            )]));
        }
        let link_style = hyperlink_style(style_base, element);
        if let Some(children) = element
            .value_list
            .as_deref()
            .filter(|list| !list.is_empty())
        {
            for child in children {
                self.element_count += 1;
                if self.element_count > MAX_CANVAS_ELEMENTS {
                    return Err(DocxError::rejected(vec![Diagnostic::error(
                        "PAPER_LAYOUT_TOO_LARGE",
                        Some(DOCUMENT_PART),
                        "排版画布元素数量超过安全上限，已拒绝导出。",
                    )]));
                }
                if child.hide == Some(true) {
                    continue;
                }
                match child.kind.as_deref().unwrap_or("text") {
                    "latex" => {
                        let latex = extract_canvas_latex(child);
                        if !latex.is_empty() {
                            *pending_empty_line = false;
                            let st = merge_style(&link_style, child);
                            current.note_paragraph_props(
                                st.row_flex.as_deref(),
                                st.row_margin,
                                st.size.unwrap_or(self.default_size_px),
                            );
                            current.push_run(self.render_formula_omml(&latex)?);
                        }
                    }
                    "image" => {
                        if !is_template_side_seal_element(child)
                            && let Some(run_xml) = self.render_image_run(child, max_width_twips)?
                        {
                            *pending_empty_line = false;
                            let st = merge_style(&link_style, child);
                            current.note_paragraph_props(
                                st.row_flex.as_deref(),
                                st.row_margin,
                                st.size.unwrap_or(self.default_size_px),
                            );
                            current.push_run(run_xml);
                        }
                    }
                    "tab" => {
                        *pending_empty_line = false;
                        let st = merge_style(&link_style, child);
                        self.push_tab_run(current, &st);
                    }
                    "hyperlink" => {
                        self.render_hyperlink_in_blocks(
                            child,
                            &link_style,
                            depth + 1,
                            max_width_twips,
                            output,
                            current,
                            pending_empty_line,
                            emitted_any_block,
                            paragraph_default,
                        )?;
                    }
                    "superscript" | "subscript" => {
                        let st = merge_style(&link_style, child);
                        let cleaned = child.value.replace(['\u{200b}', '\r'], "");
                        if !cleaned.is_empty() {
                            *pending_empty_line = false;
                            current.note_paragraph_props(
                                st.row_flex.as_deref(),
                                st.row_margin,
                                st.size.unwrap_or(self.default_size_px),
                            );
                            current.push_run(self.render_text_run(
                                &cleaned,
                                &st,
                                child.kind.as_deref(),
                            ));
                        }
                    }
                    _ => {
                        self.append_inline_text_element(
                            child,
                            &link_style,
                            output,
                            current,
                            pending_empty_line,
                            emitted_any_block,
                            paragraph_default,
                        );
                    }
                }
            }
        } else if !element.value.is_empty() {
            self.append_inline_text_element(
                element,
                &link_style,
                output,
                current,
                pending_empty_line,
                emitted_any_block,
                paragraph_default,
            );
        }
        Ok(())
    }

    /// 在单个列表项段落内渲染行内元素（支持 `latex`、`image`、`tab`、`hyperlink`、上下标及纯文本）。
    fn render_list_inline_element(
        &mut self,
        item_el: &CanvasElement,
        base_style: &InheritedStyle,
        para: &mut ParagraphBuilder,
        depth: usize,
        max_width_twips: u32,
    ) -> DocxResult<()> {
        if depth > MAX_CANVAS_DEPTH {
            return Err(DocxError::rejected(vec![Diagnostic::error(
                "PAPER_LAYOUT_NESTING_TOO_DEEP",
                Some(DOCUMENT_PART),
                "排版画布内容嵌套层级过深，已拒绝导出。",
            )]));
        }
        self.element_count += 1;
        if self.element_count > MAX_CANVAS_ELEMENTS {
            return Err(DocxError::rejected(vec![Diagnostic::error(
                "PAPER_LAYOUT_TOO_LARGE",
                Some(DOCUMENT_PART),
                "排版画布元素数量超过安全上限，已拒绝导出。",
            )]));
        }
        if item_el.hide == Some(true) {
            return Ok(());
        }
        match item_el.kind.as_deref().unwrap_or("text") {
            "latex" => {
                let latex = extract_canvas_latex(item_el);
                if !latex.is_empty() {
                    let st = merge_style(base_style, item_el);
                    para.note_paragraph_props(
                        st.row_flex.as_deref(),
                        st.row_margin,
                        st.size.unwrap_or(self.default_size_px),
                    );
                    para.push_run(self.render_formula_omml(&latex)?);
                }
            }
            "image" => {
                if !is_template_side_seal_element(item_el)
                    && let Some(run_xml) = self.render_image_run(item_el, max_width_twips)?
                {
                    let st = merge_style(base_style, item_el);
                    para.note_paragraph_props(
                        st.row_flex.as_deref(),
                        st.row_margin,
                        st.size.unwrap_or(self.default_size_px),
                    );
                    para.push_run(run_xml);
                }
            }
            "tab" => {
                let st = merge_style(base_style, item_el);
                self.push_tab_run(para, &st);
            }
            "hyperlink" => {
                let link_style = hyperlink_style(base_style, item_el);
                if let Some(children) = item_el
                    .value_list
                    .as_deref()
                    .filter(|list| !list.is_empty())
                {
                    for child in children {
                        self.render_list_inline_element(
                            child,
                            &link_style,
                            para,
                            depth + 1,
                            max_width_twips,
                        )?;
                    }
                } else {
                    self.render_list_text_with_soft_breaks(&item_el.value, &link_style, para);
                }
            }
            "superscript" | "subscript" => {
                let st = merge_style(base_style, item_el);
                let cleaned = item_el.value.replace(['\u{200b}', '\r'], "");
                if !cleaned.is_empty() {
                    para.note_paragraph_props(
                        st.row_flex.as_deref(),
                        st.row_margin,
                        st.size.unwrap_or(self.default_size_px),
                    );
                    para.push_run(self.render_text_run(&cleaned, &st, item_el.kind.as_deref()));
                }
            }
            _ => {
                let st = merge_style(base_style, item_el);
                self.render_list_text_with_soft_breaks(&item_el.value, &st, para);
            }
        }
        Ok(())
    }

    /// 在列表项段落内输出文本片段，遇到内嵌换行时以段内软换行 `<ztw:br/>` 输出而不拆项。
    fn render_list_text_with_soft_breaks(
        &mut self,
        raw_text: &str,
        style: &InheritedStyle,
        para: &mut ParagraphBuilder,
    ) {
        let normalized = raw_text
            .replace("\r\n", "\n")
            .replace(['\r', '\u{200b}'], "\n");
        if normalized.is_empty() {
            return;
        }
        let mut segments = normalized.split('\n').peekable();
        while let Some(segment) = segments.next() {
            if !segment.is_empty() {
                para.note_paragraph_props(
                    style.row_flex.as_deref(),
                    style.row_margin,
                    style.size.unwrap_or(self.default_size_px),
                );
                para.push_run(self.render_text_run(segment, style, None));
            }
            if segments.peek().is_some() {
                Self::push_soft_break_run(para);
            }
        }
    }

    fn render_list(
        &mut self,
        element: &CanvasElement,
        inherited: &InheritedStyle,
        depth: usize,
        max_width_twips: u32,
    ) -> DocxResult<String> {
        if depth > MAX_CANVAS_DEPTH {
            return Err(DocxError::rejected(vec![Diagnostic::error(
                "PAPER_LAYOUT_NESTING_TOO_DEEP",
                Some(DOCUMENT_PART),
                "排版画布内容嵌套层级过深，已拒绝导出。",
            )]));
        }
        let Some(children) = &element.value_list else {
            return Ok(String::new());
        };
        let is_ordered = element.list_type.as_deref() == Some("ol");
        let list_style =
            element
                .list_style
                .as_deref()
                .unwrap_or(if is_ordered { "decimal" } else { "disc" });
        let base_style = merge_style(inherited, element);

        enum ListItemPiece<'el> {
            Element(&'el CanvasElement),
            TextSegment {
                source: &'el CanvasElement,
                text: String,
            },
            SoftBreak,
        }

        // 按换行把 `valueList` 拆成独立列表项；`listWrap: true` 的换行改为段内软换行而不拆项。
        let mut items: Vec<Vec<ListItemPiece<'_>>> = vec![Vec::new()];
        for child in children {
            if child.hide == Some(true) {
                continue;
            }
            if is_plain_text_element(child) {
                let normalized = child
                    .value
                    .replace("\r\n", "\n")
                    .replace(['\r', '\u{200b}'], "\n");
                let soft_wrap = child.list_wrap == Some(true);
                let mut parts = normalized.split('\n').peekable();
                while let Some(part) = parts.next() {
                    if !part.is_empty() {
                        items
                            .last_mut()
                            .expect("non-empty")
                            .push(ListItemPiece::TextSegment {
                                source: child,
                                text: part.to_owned(),
                            });
                    }
                    if parts.peek().is_some() {
                        if soft_wrap {
                            items
                                .last_mut()
                                .expect("non-empty")
                                .push(ListItemPiece::SoftBreak);
                        } else if !items.last().expect("non-empty").is_empty() {
                            items.push(Vec::new());
                        }
                    }
                }
            } else {
                items
                    .last_mut()
                    .expect("non-empty")
                    .push(ListItemPiece::Element(child));
            }
        }
        if items.last().is_some_and(Vec::is_empty) {
            items.pop();
        }

        let mut output = String::new();
        for (idx, item_elements) in items.into_iter().enumerate() {
            let marker = if is_ordered {
                format!("{}. ", idx + 1)
            } else {
                match list_style {
                    "circle" => "○ ".to_owned(),
                    "square" => "▪ ".to_owned(),
                    _ => "• ".to_owned(),
                }
            };
            let mut para =
                ParagraphBuilder::new(base_style.row_flex.clone(), base_style.row_margin);
            para.list_hanging = true;
            let first_style = item_elements
                .iter()
                .find_map(|piece| match piece {
                    ListItemPiece::Element(el) => Some(merge_style(&base_style, el)),
                    ListItemPiece::TextSegment { source, .. } => {
                        Some(merge_style(&base_style, source))
                    }
                    ListItemPiece::SoftBreak => None,
                })
                .unwrap_or_else(|| base_style.clone());
            para.note_paragraph_props(
                first_style.row_flex.as_deref(),
                first_style.row_margin,
                first_style.size.unwrap_or(self.default_size_px),
            );
            para.push_run(self.render_text_run(&marker, &first_style, None));

            for piece in item_elements {
                match piece {
                    ListItemPiece::SoftBreak => {
                        Self::push_soft_break_run(&mut para);
                    }
                    ListItemPiece::TextSegment { source, text } => {
                        let st = merge_style(&base_style, source);
                        para.note_paragraph_props(
                            st.row_flex.as_deref(),
                            st.row_margin,
                            st.size.unwrap_or(self.default_size_px),
                        );
                        if !text.is_empty() {
                            para.push_run(self.render_text_run(&text, &st, None));
                        }
                    }
                    ListItemPiece::Element(item_el) => {
                        self.render_list_inline_element(
                            item_el,
                            &base_style,
                            &mut para,
                            depth + 1,
                            max_width_twips,
                        )?;
                    }
                }
            }
            output.push_str(&para.finish(self));
        }
        Ok(output)
    }

    fn render_table(
        &mut self,
        table: &CanvasElement,
        depth: usize,
        max_width_twips: u32,
    ) -> DocxResult<String> {
        self.table_count += 1;
        if self.table_count > MAX_CANVAS_TABLES {
            return Err(DocxError::rejected(vec![Diagnostic::error(
                "PAPER_EXPORT_TOO_MANY_TABLES",
                Some(DOCUMENT_PART),
                "排版画布中的表格数量超过安全上限。",
            )]));
        }
        let rows = table.tr_list.as_deref().unwrap_or(&[]);
        if rows.is_empty() {
            return Ok(String::new());
        }
        if rows.len() > MAX_CANVAS_TABLE_ROWS {
            return Err(DocxError::rejected(vec![Diagnostic::error(
                "PAPER_EXPORT_TABLE_TOO_LARGE",
                Some(DOCUMENT_PART),
                "表格行数超过安全上限。",
            )]));
        }

        // 计算列宽与总列数（兼容 colgroup 或基于行单元格自动推断）
        let raw_cols: Vec<f64> = table
            .colgroup
            .as_deref()
            .map(|cols| {
                cols.iter()
                    .map(|c| {
                        c.width
                            .filter(|w| w.is_finite() && *w > 0.0)
                            .unwrap_or(100.0)
                    })
                    .collect()
            })
            .unwrap_or_default();

        let inferred_col_count = rows
            .iter()
            .map(|row| {
                row.td_list
                    .iter()
                    .map(|cell| cell.colspan.max(1) as usize)
                    .sum::<usize>()
            })
            .max()
            .unwrap_or(1)
            .max(1);
        let col_count = raw_cols
            .len()
            .max(inferred_col_count)
            .min(MAX_CANVAS_TABLE_COLS);
        if col_count == 0 {
            return Ok(String::new());
        }

        let mut col_twips: Vec<u32> = (0..col_count)
            .map(|idx| {
                raw_cols
                    .get(idx)
                    .copied()
                    .map(px_to_twips)
                    .unwrap_or_else(|| (max_width_twips / col_count as u32).max(360))
                    .max(240)
            })
            .collect();
        let total_twips: u32 = col_twips.iter().copied().sum();
        if total_twips > max_width_twips && total_twips > 0 {
            let scale = f64::from(max_width_twips) / f64::from(total_twips);
            let mut adjusted_sum = 0u32;
            for width in &mut col_twips {
                let scaled = ((f64::from(*width) * scale).round() as u32).max(180);
                *width = scaled;
                adjusted_sum = adjusted_sum.saturating_add(scaled);
            }
            if adjusted_sum > max_width_twips
                && let Some(last) = col_twips.last_mut()
            {
                *last = last.saturating_sub(adjusted_sum - max_width_twips).max(180);
            }
        }
        let table_width_twips: u32 = col_twips.iter().copied().sum();

        let border_color = table
            .border_color
            .as_deref()
            .and_then(parse_css_color_hex)
            .unwrap_or_else(|| "000000".to_owned());
        let borders_xml = render_table_borders_xml(table.border_type.as_deref(), &border_color);

        let mut xml = String::new();
        xml.push_str("<ztw:tbl xmlns:ztw=\"");
        xml.push_str(self.namespace);
        xml.push_str(&format!(
            "\"><ztw:tblPr><ztw:tblW ztw:w=\"{table_width_twips}\" ztw:type=\"dxa\"/><ztw:tblLayout ztw:type=\"fixed\"/>{borders_xml}</ztw:tblPr><ztw:tblGrid>"
        ));
        for w in &col_twips {
            xml.push_str(&format!(r#"<ztw:gridCol ztw:w="{w}"/>"#));
        }
        xml.push_str("</ztw:tblGrid>");

        // 维护跨行合并（rowspan）网格状态，确保每行输出的逻辑列宽之和精确等于 col_count
        #[derive(Clone)]
        struct ActiveVMerge {
            remaining: u32,
            colspan: u32,
            is_leader: bool,
            width_twips: u32,
            bg_hex: Option<String>,
        }
        let mut active_vmerges: Vec<Option<ActiveVMerge>> = vec![None; col_count];

        for row in rows {
            xml.push_str("<ztw:tr>");
            let row_height_px = row
                .min_height
                .or(row.height)
                .filter(|h| h.is_finite() && *h > 0.0);
            if let Some(height_px) = row_height_px {
                let h_twips = px_to_twips(height_px).clamp(180, 14_400);
                xml.push_str(&format!(
                    r#"<ztw:trPr><ztw:trHeight ztw:val="{h_twips}" ztw:hRule="atLeast"/></ztw:trPr>"#
                ));
            }

            let mut col_cursor = 0usize;
            let mut td_iter = row.td_list.iter().peekable();
            while col_cursor < col_count {
                if let Some(active) = active_vmerges[col_cursor].clone() {
                    let span = active.colspan.max(1) as usize;
                    if active.is_leader {
                        xml.push_str("<ztw:tc><ztw:tcPr>");
                        xml.push_str(&format!(
                            r#"<ztw:tcW ztw:w="{}" ztw:type="dxa"/>"#,
                            active.width_twips
                        ));
                        if active.colspan > 1 {
                            xml.push_str(&format!(
                                r#"<ztw:gridSpan ztw:val="{}"/>"#,
                                active.colspan
                            ));
                        }
                        xml.push_str("<ztw:vMerge/>");
                        if let Some(bg) = &active.bg_hex {
                            xml.push_str(&format!(
                                r#"<ztw:shd ztw:val="clear" ztw:color="auto" ztw:fill="{bg}"/>"#
                            ));
                        }
                        xml.push_str("</ztw:tcPr><ztw:p xmlns:ztw=\"");
                        xml.push_str(self.namespace);
                        xml.push_str("\"/></ztw:tc>");
                    }
                    for offset in 0..span {
                        if let Some(slot) = active_vmerges.get_mut(col_cursor + offset)
                            && let Some(entry) = slot
                        {
                            if entry.remaining <= 1 {
                                *slot = None;
                            } else {
                                entry.remaining -= 1;
                            }
                        }
                    }
                    col_cursor += span;
                    continue;
                }

                let Some(cell) = td_iter.next() else {
                    let cell_w = col_twips[col_cursor];
                    xml.push_str(&format!(
                        "<ztw:tc><ztw:tcPr><ztw:tcW ztw:w=\"{cell_w}\" ztw:type=\"dxa\"/></ztw:tcPr><ztw:p xmlns:ztw=\"{}\"/></ztw:tc>",
                        self.namespace
                    ));
                    col_cursor += 1;
                    continue;
                };

                let max_span = (col_count - col_cursor) as u32;
                let colspan = cell.colspan.max(1).min(max_span);
                let rowspan = cell.rowspan.max(1);
                let cell_width: u32 = col_twips
                    .iter()
                    .skip(col_cursor)
                    .take(colspan as usize)
                    .copied()
                    .sum();
                let bg_hex = cell
                    .background_color
                    .as_deref()
                    .and_then(parse_css_color_hex);

                xml.push_str("<ztw:tc><ztw:tcPr>");
                xml.push_str(&format!(
                    r#"<ztw:tcW ztw:w="{cell_width}" ztw:type="dxa"/>"#
                ));
                if colspan > 1 {
                    xml.push_str(&format!(r#"<ztw:gridSpan ztw:val="{colspan}"/>"#));
                }
                if rowspan > 1 {
                    xml.push_str(r#"<ztw:vMerge ztw:val="restart"/>"#);
                    for offset in 0..(colspan as usize) {
                        if col_cursor + offset < col_count {
                            active_vmerges[col_cursor + offset] = Some(ActiveVMerge {
                                remaining: rowspan - 1,
                                colspan,
                                is_leader: offset == 0,
                                width_twips: cell_width,
                                bg_hex: bg_hex.clone(),
                            });
                        }
                    }
                }
                if let Some(bg) = &bg_hex {
                    xml.push_str(&format!(
                        r#"<ztw:shd ztw:val="clear" ztw:color="auto" ztw:fill="{bg}"/>"#
                    ));
                }
                if let Some(valign) = cell.vertical_align.as_deref().and_then(map_vertical_align) {
                    xml.push_str(&format!(r#"<ztw:vAlign ztw:val="{valign}"/>"#));
                }
                xml.push_str("</ztw:tcPr>");

                let cell_inner_max = cell_width.saturating_sub(160).max(360);
                let cell_xml = self.render_blocks(
                    &cell.value,
                    &InheritedStyle::default(),
                    depth + 1,
                    cell_inner_max,
                )?;
                xml.push_str(&cell_xml);
                // ECMA-376 §17.4.66 要求 `<w:tc>` 末尾必为 `<w:p>`
                if !cell_xml.ends_with("</ztw:p>") {
                    xml.push_str("<ztw:p xmlns:ztw=\"");
                    xml.push_str(self.namespace);
                    xml.push_str("\"/>");
                }
                xml.push_str("</ztw:tc>");

                col_cursor += colspan as usize;
            }

            xml.push_str("</ztw:tr>");
        }

        xml.push_str("</ztw:tbl>");
        Ok(xml)
    }

    fn render_formula_omml(&self, latex: &str) -> DocxResult<String> {
        let formula = tex2word_math::try_to_omath(latex).map_err(|message| {
            DocxError::rejected(vec![Diagnostic::error(
                "PAPER_EXPORT_FORMULA_UNSUPPORTED",
                Some(DOCUMENT_PART),
                format!("画布公式无法转换为 Word 原生公式：{message}"),
            )])
        })?;
        let math_namespace = if is_strict_word_namespace(self.namespace) {
            "http://purl.oclc.org/ooxml/officeDocument/math"
        } else {
            "http://schemas.openxmlformats.org/officeDocument/2006/math"
        };
        Ok(formula.replacen(
            "<m:oMath>",
            &format!("<m:oMath xmlns:m=\"{math_namespace}\">"),
            1,
        ))
    }

    fn render_image_run(
        &mut self,
        element: &CanvasElement,
        max_width_twips: u32,
    ) -> DocxResult<Option<String>> {
        let key = managed_image_resource_id(element).or_else(|| {
            self.inline_image_keys_by_data_url
                .get(&element.value)
                .cloned()
        });
        let Some(key) = key else {
            return Ok(None);
        };
        let Some(relationship) = self.image_relationships.get(&key) else {
            return Err(DocxError::rejected(vec![Diagnostic::error(
                "PAPER_EXPORT_IMAGE_RELATIONSHIP_MISSING",
                Some(DOCUMENT_PART),
                format!("排版画布中的图片 {key} 缺少 DOCX 关系注册。"),
            )]));
        };
        self.used_image_keys.insert(key);

        let intrinsic_w = relationship.intrinsic_width_px.max(1);
        let intrinsic_h = relationship.intrinsic_height_px.max(1);
        let mut req_w = element
            .width
            .filter(|v| v.is_finite() && *v >= 1.0)
            .map(|v| v.round() as u32)
            .unwrap_or(intrinsic_w)
            .clamp(1, 4_000);
        let mut req_h = element
            .height
            .filter(|v| v.is_finite() && *v >= 1.0)
            .map(|v| v.round() as u32)
            .unwrap_or_else(|| {
                ((u64::from(intrinsic_h) * u64::from(req_w)) / u64::from(intrinsic_w))
                    .clamp(1, 4_000) as u32
            })
            .clamp(1, 4_000);

        // 防止图片宽度超过当前栏/版心可用宽度导致右侧裁切
        let max_px = (max_width_twips / 15).max(120);
        if req_w > max_px {
            let ratio = f64::from(max_px) / f64::from(req_w);
            req_w = max_px;
            req_h = ((f64::from(req_h) * ratio).round() as u32).max(1);
        }

        let width_emu = u64::from(req_w) * 9_525;
        let height_emu = u64::from(req_h) * 9_525;
        let drawing_id = self.drawing_id;
        self.drawing_id = self.drawing_id.saturating_add(1);
        let rel = escape_xml_attribute(&relationship.relationship_id, &mut self.invalid_chars);
        let name = format!("Image {drawing_id}");
        let (wp_ns, a_ns, pic_ns, r_ns) = if is_strict_word_namespace(self.namespace) {
            (
                "http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing",
                "http://purl.oclc.org/ooxml/drawingml/main",
                "http://purl.oclc.org/ooxml/drawingml/picture",
                "http://purl.oclc.org/ooxml/officeDocument/relationships",
            )
        } else {
            (
                "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
                "http://schemas.openxmlformats.org/drawingml/2006/main",
                "http://schemas.openxmlformats.org/drawingml/2006/picture",
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
            )
        };
        Ok(Some(format!(
            "<ztw:r><ztw:drawing><wp:inline xmlns:wp=\"{wp_ns}\" distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\"><wp:extent cx=\"{width_emu}\" cy=\"{height_emu}\"/><wp:docPr id=\"{drawing_id}\" name=\"{name}\"/><a:graphic xmlns:a=\"{a_ns}\"><a:graphicData uri=\"{pic_ns}\"><pic:pic xmlns:pic=\"{pic_ns}\"><pic:nvPicPr><pic:cNvPr id=\"{drawing_id}\" name=\"{name}\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip xmlns:r=\"{r_ns}\" r:embed=\"{rel}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{width_emu}\" cy=\"{height_emu}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></ztw:drawing></ztw:r>"
        )))
    }

    fn render_text_run(
        &mut self,
        text: &str,
        style: &InheritedStyle,
        vert_align: Option<&str>,
    ) -> String {
        let rpr = self.render_run_properties(style, vert_align);
        let escaped = escape_xml_text(text, &mut self.invalid_chars);
        format!(r#"<ztw:r>{rpr}<ztw:t xml:space="preserve">{escaped}</ztw:t></ztw:r>"#)
    }

    fn render_run_properties(
        &mut self,
        style: &InheritedStyle,
        vert_align: Option<&str>,
    ) -> String {
        let font = normalized_font_name(style.font.as_deref().unwrap_or(&self.default_font));
        let escaped_font = escape_xml_attribute(&font, &mut self.invalid_chars);
        let size_px = style
            .size
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(self.default_size_px);
        let size_hp = px_to_half_points(size_px);

        let mut rpr = String::from("<ztw:rPr>");
        rpr.push_str(&format!(
            r#"<ztw:rFonts ztw:ascii="{escaped_font}" ztw:eastAsia="{escaped_font}" ztw:hAnsi="{escaped_font}" ztw:cs="{escaped_font}"/>"#
        ));
        if style.bold == Some(true) {
            rpr.push_str("<ztw:b/><ztw:bCs/>");
        }
        if style.italic == Some(true) {
            rpr.push_str("<ztw:i/><ztw:iCs/>");
        }
        if style.strikeout == Some(true) {
            rpr.push_str("<ztw:strike/>");
        }
        if let Some(color_hex) = style
            .color
            .as_deref()
            .and_then(parse_css_color_hex)
            .or_else(|| self.default_color.clone())
        {
            rpr.push_str(&format!(r#"<ztw:color ztw:val="{color_hex}"/>"#));
        }
        rpr.push_str(&format!(
            r#"<ztw:sz ztw:val="{size_hp}"/><ztw:szCs ztw:val="{size_hp}"/>"#
        ));
        if let Some(highlight_hex) = style.highlight.as_deref().and_then(parse_css_color_hex) {
            rpr.push_str(&format!(
                r#"<ztw:shd ztw:val="clear" ztw:color="auto" ztw:fill="{highlight_hex}"/>"#
            ));
        }
        if style.underline == Some(true) {
            let u_val = match style.underline_style.as_deref() {
                Some("double") => "double",
                Some("dashed") => "dash",
                Some("dotted") => "dotted",
                Some("wavy") => "wave",
                _ => "single",
            };
            rpr.push_str(&format!(r#"<ztw:u ztw:val="{u_val}"/>"#));
        }
        if let Some(vert) = vert_align {
            rpr.push_str(&format!(r#"<ztw:vertAlign ztw:val="{vert}"/>"#));
        }
        rpr.push_str("</ztw:rPr>");
        rpr
    }
}

fn merge_style(base: &InheritedStyle, element: &CanvasElement) -> InheritedStyle {
    InheritedStyle {
        font: element.font.clone().or_else(|| base.font.clone()),
        size: element.size.or(base.size),
        bold: element.bold.or(base.bold),
        italic: element.italic.or(base.italic),
        underline: element.underline.or(base.underline),
        underline_style: element
            .text_decoration
            .as_ref()
            .and_then(|d| d.style.clone())
            .or_else(|| base.underline_style.clone()),
        strikeout: element.strikeout.or(base.strikeout),
        color: element.color.clone().or_else(|| base.color.clone()),
        highlight: element.highlight.clone().or_else(|| base.highlight.clone()),
        row_flex: element.row_flex.clone().or_else(|| base.row_flex.clone()),
        row_margin: element.row_margin.or(base.row_margin),
        outline_level: base.outline_level,
    }
}

/// 生成超链接安全降级后的字符样式（默认蓝色 + 下划线，不继承或输出任何外链 URI）。
fn hyperlink_style(base: &InheritedStyle, element: &CanvasElement) -> InheritedStyle {
    InheritedStyle {
        color: element.color.clone().or_else(|| Some("#1E5CE6".to_owned())),
        underline: element.underline.or(Some(true)),
        ..merge_style(base, element)
    }
}

fn is_plain_text_element(element: &CanvasElement) -> bool {
    matches!(element.kind.as_deref(), None | Some("text"))
}

fn is_template_side_seal_element(element: &CanvasElement) -> bool {
    if element.kind.as_deref() != Some("image") {
        return false;
    }
    if element
        .extension
        .as_ref()
        .and_then(|ext| ext.get("kind"))
        .and_then(Value::as_str)
        == Some("template-side-seal")
    {
        return true;
    }
    // 兼容 0.1.109 及之前已保存的旧画布快照：通过浮动 SVG 密封线特征精准识别
    element.img_display.as_deref() == Some("float-top")
        && element.value.starts_with("data:image/svg+xml")
        && (element.value.contains("%E5%AF%86") || element.value.contains("密封线"))
}

fn managed_image_resource_id(element: &CanvasElement) -> Option<String> {
    let raw = element
        .extension
        .as_ref()?
        .get("resourceId")?
        .as_str()?
        .trim();
    let uuid = crate::infra::parse_strict_canonical_uuid(raw)?;
    Some(uuid.to_string())
}

fn extract_canvas_latex(element: &CanvasElement) -> String {
    if let Some(source) = element
        .extension
        .as_ref()
        .and_then(|ext| ext.get("sourceLatex"))
        .and_then(Value::as_str)
    {
        let trimmed = source.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    element.value.trim().to_owned()
}

fn decode_and_validate_data_url_image(raw: &str) -> DocxResult<(&'static str, Vec<u8>, u32, u32)> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("data:") else {
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "PAPER_EXPORT_UNSUPPORTED_CANVAS_IMAGE",
            Some(DOCUMENT_PART),
            "排版画布中包含无法安全嵌入 Word 的外部或无效图片地址。",
        )]));
    };
    let Some((meta, payload)) = rest.split_once(',') else {
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "PAPER_EXPORT_UNSUPPORTED_CANVAS_IMAGE",
            Some(DOCUMENT_PART),
            "排版画布中的图片编码格式无效。",
        )]));
    };
    let meta_lower = meta.to_ascii_lowercase();
    if !meta_lower.ends_with(";base64")
        || !(meta_lower.starts_with("image/png;")
            || meta_lower.starts_with("image/jpeg;")
            || meta_lower.starts_with("image/jpg;"))
    {
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "PAPER_EXPORT_UNSUPPORTED_CANVAS_IMAGE",
            Some(DOCUMENT_PART),
            "排版画布中仅支持嵌入 PNG 或 JPEG 格式的图片。",
        )]));
    }
    if payload.len() > (MAX_CANVAS_INLINE_IMAGE_BYTES * 4) / 3 + 16 {
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "PAPER_EXPORT_IMAGE_TOO_LARGE",
            Some(DOCUMENT_PART),
            "排版画布中的单张图片超过 10 MB 的安全上限。",
        )]));
    }
    let bytes = BASE64_STANDARD.decode(payload.trim()).map_err(|_| {
        DocxError::rejected(vec![Diagnostic::error(
            "PAPER_EXPORT_UNSUPPORTED_CANVAS_IMAGE",
            Some(DOCUMENT_PART),
            "排版画布中的图片 Base64 数据已损坏。",
        )])
    })?;
    if bytes.len() > MAX_CANVAS_INLINE_IMAGE_BYTES {
        return Err(DocxError::rejected(vec![Diagnostic::error(
            "PAPER_EXPORT_IMAGE_TOO_LARGE",
            Some(DOCUMENT_PART),
            "排版画布中的单张图片超过 10 MB 的安全上限。",
        )]));
    }
    let (mime_type, width_px, height_px) = inspect_raster_image(&bytes)?;
    Ok((mime_type, bytes, width_px, height_px))
}

fn title_level_defaults(level: Option<&str>) -> (f64, u8) {
    match level {
        Some("first") => (26.0, 0),
        Some("second") => (24.0, 1),
        Some("third") => (22.0, 2),
        Some("fourth") => (20.0, 3),
        Some("fifth") => (18.0, 4),
        Some("sixth") => (16.0, 5),
        _ => (20.0, 2),
    }
}

fn map_row_flex_to_jc(flex: &str) -> Option<&'static str> {
    match flex.to_ascii_lowercase().as_str() {
        "left" => Some("left"),
        "center" => Some("center"),
        "right" => Some("right"),
        "alignment" | "justify" => Some("both"),
        _ => None,
    }
}

fn map_vertical_align(align: &str) -> Option<&'static str> {
    match align.to_ascii_lowercase().as_str() {
        "top" => Some("top"),
        "middle" | "center" => Some("center"),
        "bottom" => Some("bottom"),
        _ => None,
    }
}

fn render_table_borders_xml(border_type: Option<&str>, color: &str) -> String {
    let val = match border_type {
        Some("empty") => return "<ztw:tblBorders><ztw:top ztw:val=\"none\"/><ztw:left ztw:val=\"none\"/><ztw:bottom ztw:val=\"none\"/><ztw:right ztw:val=\"none\"/><ztw:insideH ztw:val=\"none\"/><ztw:insideV ztw:val=\"none\"/></ztw:tblBorders>".to_owned(),
        Some("dash") => "dashed",
        _ => "single",
    };
    match border_type {
        Some("external") => format!(
            "<ztw:tblBorders><ztw:top ztw:val=\"{val}\" ztw:sz=\"4\" ztw:color=\"{color}\"/><ztw:left ztw:val=\"{val}\" ztw:sz=\"4\" ztw:color=\"{color}\"/><ztw:bottom ztw:val=\"{val}\" ztw:sz=\"4\" ztw:color=\"{color}\"/><ztw:right ztw:val=\"{val}\" ztw:sz=\"4\" ztw:color=\"{color}\"/><ztw:insideH ztw:val=\"none\"/><ztw:insideV ztw:val=\"none\"/></ztw:tblBorders>"
        ),
        Some("internal") => format!(
            "<ztw:tblBorders><ztw:top ztw:val=\"none\"/><ztw:left ztw:val=\"none\"/><ztw:bottom ztw:val=\"none\"/><ztw:right ztw:val=\"none\"/><ztw:insideH ztw:val=\"{val}\" ztw:sz=\"4\" ztw:color=\"{color}\"/><ztw:insideV ztw:val=\"{val}\" ztw:sz=\"4\" ztw:color=\"{color}\"/></ztw:tblBorders>"
        ),
        _ => format!(
            "<ztw:tblBorders><ztw:top ztw:val=\"{val}\" ztw:sz=\"4\" ztw:color=\"{color}\"/><ztw:left ztw:val=\"{val}\" ztw:sz=\"4\" ztw:color=\"{color}\"/><ztw:bottom ztw:val=\"{val}\" ztw:sz=\"4\" ztw:color=\"{color}\"/><ztw:right ztw:val=\"{val}\" ztw:sz=\"4\" ztw:color=\"{color}\"/><ztw:insideH ztw:val=\"{val}\" ztw:sz=\"4\" ztw:color=\"{color}\"/><ztw:insideV ztw:val=\"{val}\" ztw:sz=\"4\" ztw:color=\"{color}\"/></ztw:tblBorders>"
        ),
    }
}

fn px_to_twips(px: f64) -> u32 {
    if !px.is_finite() || px <= 0.0 {
        return 0;
    }
    (px * 15.0).round() as u32
}

fn px_to_half_points(px: f64) -> u32 {
    if !px.is_finite() || px <= 0.0 {
        return 24;
    }
    ((px * 1.5).round() as u32).clamp(10, 200)
}

fn normalized_font_name(raw: &str) -> String {
    let cleaned = raw
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches(|c| c == '"' || c == '\'');
    if cleaned.is_empty() {
        DEFAULT_FONT_NAME.to_owned()
    } else {
        cleaned.chars().take(64).collect()
    }
}

/// 解析 CSS 颜色值（`#RGB` / `#RRGGBB` / `rgb(r,g,b)` / `rgba(...)` / 常用色名）为 6 位大写十六进制。
fn parse_css_color_hex(raw: &str) -> Option<String> {
    let value = raw.trim().to_ascii_lowercase();
    if value.is_empty() || value == "transparent" || value == "inherit" || value == "auto" {
        return None;
    }
    if let Some(hex) = value.strip_prefix('#') {
        let bytes = hex.as_bytes();
        if bytes.len() == 3 && bytes.iter().all(u8::is_ascii_hexdigit) {
            let expanded = format!(
                "{0}{0}{1}{1}{2}{2}",
                hex.chars().next()?,
                hex.chars().nth(1)?,
                hex.chars().nth(2)?
            );
            return Some(expanded.to_ascii_uppercase());
        }
        if (bytes.len() == 6 || bytes.len() == 8) && bytes.iter().all(u8::is_ascii_hexdigit) {
            if bytes.len() == 8 && &hex[6..8] == "00" {
                return None;
            }
            return Some(hex[0..6].to_ascii_uppercase());
        }
        return None;
    }
    if let Some(inner) = value
        .strip_prefix("rgb(")
        .or_else(|| value.strip_prefix("rgba("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner
            .split([',', '/'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() < 3 {
            return None;
        }
        if parts.len() >= 4
            && let Ok(alpha) = parts[3].parse::<f64>()
            && alpha <= 0.01
        {
            return None;
        }
        let r = parts[0].parse::<f64>().ok()?.round().clamp(0.0, 255.0) as u8;
        let g = parts[1].parse::<f64>().ok()?.round().clamp(0.0, 255.0) as u8;
        let b = parts[2].parse::<f64>().ok()?.round().clamp(0.0, 255.0) as u8;
        return Some(format!("{r:02X}{g:02X}{b:02X}"));
    }
    let named = match value.as_str() {
        "black" => "000000",
        "white" => "FFFFFF",
        "red" => "FF0000",
        "green" => "008000",
        "blue" => "0000FF",
        "yellow" => "FFFF00",
        "orange" => "FFA500",
        "purple" => "800080",
        "gray" | "grey" => "808080",
        "cyan" => "00FFFF",
        "magenta" => "FF00FF",
        _ => return None,
    };
    Some(named.to_owned())
}

fn detect_word_namespace(document_xml: &[u8], limits: &DocxLimits) -> DocxResult<&'static str> {
    match detect_document_word_namespace(document_xml, DOCUMENT_PART, limits)? {
        WordDocumentNamespace::Supported(uri) => Ok(uri),
        WordDocumentNamespace::Unsupported => Err(DocxError::rejected(vec![Diagnostic::error(
            "PAPER_EXPORT_WORD_NAMESPACE_UNSUPPORTED",
            Some(DOCUMENT_PART),
            "文档根元素未使用受支持的 WordprocessingML 命名空间。",
        )])),
        WordDocumentNamespace::MissingRoot => Err(DocxError::rejected(vec![Diagnostic::error(
            "PAPER_EXPORT_DOCUMENT_ROOT_MISSING",
            Some(DOCUMENT_PART),
            "word/document.xml 缺少有效的 Word 文档根节点。",
        )])),
    }
}

fn resolve_word_ns_str(namespace: &ResolveResult<'_>) -> &'static str {
    match namespace {
        ResolveResult::Bound(Namespace(uri)) if *uri == WML_STRICT => {
            "http://purl.oclc.org/ooxml/wordprocessingml/main"
        }
        _ => "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    }
}

fn is_strict_word_namespace(namespace: &str) -> bool {
    namespace.as_bytes() == WML_STRICT
}

fn element_prefix_bytes(raw_name: &[u8]) -> Option<Vec<u8>> {
    raw_name
        .iter()
        .position(|&b| b == b':')
        .map(|idx| raw_name[..idx].to_vec())
}

fn extract_start_tag_name(tag_bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(tag_bytes).ok()?;
    let after_lt = text.strip_prefix('<')?;
    let end = after_lt
        .find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
        .unwrap_or(after_lt.len());
    let name = &after_lt[..end];
    (!name.is_empty()).then_some(name)
}

fn escape_xml_text(value: &str, invalid: &mut usize) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        if !is_xml_1_0_character(character) {
            *invalid += 1;
            output.push('\u{fffd}');
            continue;
        }
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            _ => output.push(character),
        }
    }
    output
}

fn escape_xml_attribute(value: &str, invalid: &mut usize) -> String {
    escape_xml_text(value, invalid)
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// 判断 WordprocessingML `CT_OnOff` 布尔元素是否处于开启态（无 `val` 属性或非 `0`/`false`/`off` 为真）。
fn wml_on_off_enabled(start: &quick_xml::events::BytesStart<'_>) -> bool {
    let decoder = start.decoder();
    for attr in start.attributes().flatten() {
        let raw_key = attr.key.as_ref();
        if raw_key == b"xmlns" || raw_key.starts_with(b"xmlns:") {
            continue;
        }
        if attr.key.local_name().as_ref() == b"val" {
            #[allow(deprecated)]
            if let Ok(val) = attr.decode_and_unescape_value(decoder) {
                return !matches!(
                    val.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off"
                );
            }
        }
    }
    true
}

/// 判断 `<w:headerReference>` / `<w:footerReference>` 是否为 `w:type="even"` 偶数页引用。
fn sect_hf_ref_is_even(start: &quick_xml::events::BytesStart<'_>) -> bool {
    let decoder = start.decoder();
    for attr in start.attributes().flatten() {
        let raw_key = attr.key.as_ref();
        if raw_key == b"xmlns" || raw_key.starts_with(b"xmlns:") {
            continue;
        }
        if attr.key.local_name().as_ref() == b"type" {
            #[allow(deprecated)]
            if let Ok(val) = attr.decode_and_unescape_value(decoder) {
                return val.trim().eq_ignore_ascii_case("even");
            }
        }
    }
    false
}

fn is_xml_1_0_character(character: char) -> bool {
    matches!(character, '\u{9}' | '\u{a}' | '\u{d}')
        || ('\u{20}'..='\u{d7ff}').contains(&character)
        || ('\u{e000}'..='\u{fffd}').contains(&character)
        || ('\u{10000}'..='\u{10ffff}').contains(&character)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docx::{inspect_docx, read_omml_from_docx};
    use serde_json::json;
    use std::io::Cursor;

    const ONE_BY_ONE_PNG_DATA_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aZisAAAAASUVORK5CYII=";

    #[test]
    fn page_fields_already_present_in_retained_headers_are_not_duplicated() {
        let numbering = CanvasPageNumber {
            format: "第 {pageNo} 页，共 {pageCount} 页".to_owned(),
            ..Default::default()
        };
        assert_eq!(numbering.missing_format((true, true)), None);
        assert_eq!(
            numbering.missing_format((true, false)),
            Some("共 {pageCount} 页")
        );
        assert_eq!(
            numbering.missing_format((false, true)),
            Some("第 {pageNo} 页")
        );
    }

    #[test]
    fn page_fields_follow_canvas_format_and_leave_legacy_footers_unchanged() {
        for (format, disabled, current, total) in [
            ("第 {pageNo} 页", false, 1, 0),
            ("共 {pageCount} 页", false, 0, 1),
            ("第 {pageNo} 页，共 {pageCount} 页", true, 0, 0),
        ] {
            let layout = parse_canvas_layout(
                &json!({
                    "options": {
                        "pageNumber": {"disabled": disabled, "format":format, "bottom":42},
                        "footer": {"bottom":58}
                    },
                    "data":{"main":[{"value":"题面"}],"footer":[{"value":"保留文字"}]}
                })
                .to_string(),
            )
            .unwrap();
            let metrics = resolve_canvas_page_metrics(&layout);
            assert_eq!(metrics.footer_twips, if disabled { 870 } else { 630 });
            let base = build_standalone_canvas_template_docx(&layout).unwrap();
            let mut archive = zip::ZipArchive::new(Cursor::new(&base)).unwrap();
            let mut document = Vec::new();
            std::io::Read::read_to_end(
                &mut archive.by_name("word/document.xml").unwrap(),
                &mut document,
            )
            .unwrap();
            let rendered = render_canvas_paper_document_xml(
                &document,
                &layout,
                &BTreeMap::new(),
                &BTreeMap::new(),
                false,
                None,
                Some("rIdFooter"),
                &DocxLimits::default(),
            )
            .unwrap();
            let footer = String::from_utf8(rendered.footer_xml.unwrap()).unwrap();
            assert!(footer.contains("保留文字"));
            assert_eq!(footer.matches(" PAGE ").count(), current);
            assert_eq!(footer.matches(" NUMPAGES ").count(), total);
        }
        let legacy =
            parse_canvas_layout(r#"{"options":{},"data":{"main":[{"value":"旧卷"}]}}"#).unwrap();
        assert!(!canvas_needs_footer_part(&legacy, false));
    }

    #[test]
    fn canvas_standalone_export_preserves_landscape_margins_columns_styles_tables_formulas_images_and_hf()
     {
        let managed_id = "019fa7fc-2c03-7111-a8b6-4166afe943bc";
        let layout_json = json!({
            "schemaVersion": 1,
            "pageSetup": { "widthMm": 364.0, "heightMm": 257.0 },
            "options": {
                "width": 971,
                "height": 1376,
                "paperDirection": "horizontal",
                "margins": [90, 60, 72, 48],
                "defaultFont": "宋体",
                "defaultSize": 14,
                "defaultRowMargin": 1.0,
                "defaultBasicRowMarginHeight": 8,
                "column": { "count": 2, "gap": 28, "separator": true },
                "header": { "top": 36, "disabled": false },
                "footer": { "bottom": 36, "disabled": false }
            },
            "data": {
                "header": [
                    { "value": "高三数学联考页眉", "rowFlex": "center", "size": 12 },
                    { "type": "image", "value": ONE_BY_ONE_PNG_DATA_URL, "width": 40, "height": 20 }
                ],
                "footer": [
                    { "value": "第 1 卷 机密", "rowFlex": "right", "size": 12 }
                ],
                "main": [
                    {
                        "value": "2026 年高三期末数学试卷",
                        "font": "黑体",
                        "size": 24,
                        "bold": true,
                        "color": "#1e40af",
                        "rowFlex": "center",
                        "rowMargin": 1.5
                    },
                    { "value": "\n", "rowFlex": "right", "rowMargin": 1.0 },
                    {
                        "value": "右对齐斜体虚线下划线",
                        "italic": true,
                        "underline": true,
                        "textDecoration": { "style": "dashed" },
                        "strikeout": true,
                        "highlight": "#ffff00"
                    },
                    { "type": "superscript", "value": "2" },
                    { "type": "subscript", "value": "n" },
                    { "value": "\n\n", "rowFlex": "alignment" },
                    { "value": "空行后的两端对齐公式：" },
                    { "type": "latex", "value": "\\frac{x^2 + 1}{2}" },
                    { "value": "\n" },
                    {
                        "type": "hyperlink",
                        "url": "https://example.invalid/spec",
                        "valueList": [{ "value": "外部链接仅作纯文本样式" }]
                    },
                    {
                        "type": "title",
                        "level": "second",
                        "valueList": [{ "value": "一、选择题" }]
                    },
                    {
                        "type": "list",
                        "listType": "ol",
                        "listStyle": "decimal",
                        "valueList": [{ "value": "第一条要求\n第二条要求" }]
                    },
                    { "type": "separator", "value": "" },
                    { "type": "pageBreak", "value": "" },
                    {
                        "type": "table",
                        "borderType": "dash",
                        "borderColor": "#334155",
                        "colgroup": [{ "width": 200 }, { "width": 300 }],
                        "trList": [
                            {
                                "minHeight": 40,
                                "tdList": [
                                    {
                                        "colspan": 2,
                                        "rowspan": 1,
                                        "backgroundColor": "#eef2ff",
                                        "verticalAlign": "middle",
                                        "value": [{ "value": "合并表头", "bold": true }]
                                    }
                                ]
                            },
                            {
                                "tdList": [
                                    {
                                        "colspan": 1,
                                        "rowspan": 2,
                                        "value": [{ "value": "跨两行" }]
                                    },
                                    {
                                        "colspan": 1,
                                        "rowspan": 1,
                                        "value": [{ "type": "latex", "value": "a+b" }]
                                    }
                                ]
                            },
                            {
                                "tdList": [
                                    {
                                        "colspan": 1,
                                        "rowspan": 1,
                                        "value": [{ "value": "右下单元格" }]
                                    }
                                ]
                            }
                        ]
                    },
                    {
                        "type": "image",
                        "value": ONE_BY_ONE_PNG_DATA_URL,
                        "width": 240,
                        "height": 120,
                        "extension": { "kind": "managed-image", "resourceId": managed_id }
                    },
                    {
                        "type": "image",
                        "value": ONE_BY_ONE_PNG_DATA_URL,
                        "width": 160,
                        "height": 80
                    }
                ]
            }
        });

        let layout = parse_canvas_layout(&layout_json.to_string()).unwrap();
        let metrics = resolve_canvas_page_metrics(&layout);
        assert!(metrics.landscape);
        // 横向逆旋还原：[left=90, top=60, right=72, bottom=48] -> top=900, right=1080, bottom=720, left=1350
        assert_eq!(metrics.margin_top_twips, 900);
        assert_eq!(metrics.margin_right_twips, 1080);
        assert_eq!(metrics.margin_bottom_twips, 720);
        assert_eq!(metrics.margin_left_twips, 1350);
        assert_eq!(
            metrics.column_override,
            Some(PaperColumnOverride {
                count: 2,
                gap_twips: 420,
                separator: true,
            })
        );

        let collected = collect_canvas_images(&layout).unwrap();
        assert_eq!(
            collected.managed_resource_ids,
            BTreeSet::from([managed_id.to_owned()])
        );
        assert_eq!(collected.inline_images.len(), 1);
        let inline_key = collected.inline_images[0].key.clone();

        let skeleton = build_standalone_canvas_template_docx(&layout).unwrap();
        assert!(
            inspect_docx(Cursor::new(&skeleton), &DocxLimits::default())
                .unwrap()
                .is_acceptable()
        );
        let mut archive = zip::ZipArchive::new(Cursor::new(&skeleton)).unwrap();
        let mut base_doc = Vec::new();
        std::io::Read::read_to_end(
            &mut archive.by_name("word/document.xml").unwrap(),
            &mut base_doc,
        )
        .unwrap();

        let image_rels = BTreeMap::from([
            (
                managed_id.to_owned(),
                PaperImageRelationship {
                    relationship_id: "rIdImgManaged".to_owned(),
                    intrinsic_width_px: 480,
                    intrinsic_height_px: 240,
                },
            ),
            (
                inline_key.clone(),
                PaperImageRelationship {
                    relationship_id: "rIdImgInline".to_owned(),
                    intrinsic_width_px: 1,
                    intrinsic_height_px: 1,
                },
            ),
        ]);

        let rendered = render_canvas_paper_document_xml(
            &base_doc,
            &layout,
            &image_rels,
            &collected.inline_image_keys_by_data_url,
            false,
            Some("rIdHdr1"),
            Some("rIdFtr1"),
            &DocxLimits::default(),
        )
        .unwrap();

        let doc_str = String::from_utf8(rendered.document_xml.clone()).unwrap();
        // 页面尺寸、横向、逆旋边距、分栏与页眉页脚引用
        assert!(doc_str.contains(r#"w:orient="landscape""#), "{doc_str}");
        assert!(doc_str.contains(r#"w:top="900""#), "{doc_str}");
        assert!(doc_str.contains(r#"w:left="1350""#), "{doc_str}");
        assert!(doc_str.contains(r#"w:num="2""#), "{doc_str}");
        assert!(doc_str.contains(r#"w:sep="1""#), "{doc_str}");
        assert!(doc_str.contains(r#"ztr:id="rIdHdr1""#), "{doc_str}");
        assert!(doc_str.contains(r#"ztr:id="rIdFtr1""#), "{doc_str}");
        // 字体、字号、颜色、高亮、下划线、删除线、上下标、对齐、大纲、列表、分页、分割线
        assert!(doc_str.contains(r#"ztw:eastAsia="黑体""#), "{doc_str}");
        assert!(
            doc_str.contains(r#"ztw:color ztw:val="1E40AF""#),
            "{doc_str}"
        );
        assert!(doc_str.contains(r#"ztw:fill="FFFF00""#), "{doc_str}");
        assert!(doc_str.contains(r#"ztw:u ztw:val="dash""#), "{doc_str}");
        assert!(doc_str.contains("<ztw:strike/>"), "{doc_str}");
        assert!(
            doc_str.contains(r#"ztw:vertAlign ztw:val="superscript""#),
            "{doc_str}"
        );
        assert!(
            doc_str.contains(r#"ztw:vertAlign ztw:val="subscript""#),
            "{doc_str}"
        );
        assert!(doc_str.contains(r#"ztw:jc ztw:val="center""#), "{doc_str}");
        assert!(doc_str.contains(r#"ztw:jc ztw:val="right""#), "{doc_str}");
        assert!(doc_str.contains(r#"ztw:jc ztw:val="both""#), "{doc_str}");
        assert!(
            doc_str.contains(r#"ztw:outlineLvl ztw:val="1""#),
            "{doc_str}"
        );
        assert!(doc_str.contains("1. "), "{doc_str}");
        assert!(doc_str.contains("2. "), "{doc_str}");
        assert!(
            doc_str.contains(r#"<ztw:br ztw:type="page"/>"#),
            "{doc_str}"
        );
        assert!(doc_str.contains("<ztw:pBdr>"), "{doc_str}");
        // 超链接安全降级为蓝色带下划线文本，绝不包含外链 URI
        assert!(doc_str.contains("外部链接仅作纯文本样式"));
        assert!(!doc_str.contains("https://example.invalid"));
        // 表格全要素：colspan、rowspan restart 与续行 vMerge、背景色、垂直居中、虚线边框
        assert!(
            doc_str.contains(r#"<ztw:gridSpan ztw:val="2"/>"#),
            "{doc_str}"
        );
        assert!(
            doc_str.contains(r#"<ztw:vMerge ztw:val="restart"/>"#),
            "{doc_str}"
        );
        assert!(doc_str.contains("<ztw:vMerge/>"), "{doc_str}");
        assert!(doc_str.contains(r#"ztw:fill="EEF2FF""#), "{doc_str}");
        assert!(
            doc_str.contains(r#"<ztw:vAlign ztw:val="center"/>"#),
            "{doc_str}"
        );
        assert!(doc_str.contains(r#"ztw:val="dashed""#), "{doc_str}");
        // 公式 OMML 与两张图片
        assert!(doc_str.contains("<m:oMath"), "{doc_str}");
        assert!(doc_str.contains("<m:f>"), "{doc_str}");
        assert!(doc_str.contains(r#"r:embed="rIdImgManaged""#), "{doc_str}");
        assert!(doc_str.contains(r#"r:embed="rIdImgInline""#), "{doc_str}");
        // 画布缩放尺寸 240×120 px -> 2_286_000 × 1_143_000 EMU
        assert!(
            doc_str.contains(r#"cx="2286000" cy="1143000""#),
            "{doc_str}"
        );

        // 页眉（含图片键追踪）与页脚
        let hdr = String::from_utf8(rendered.header_xml.expect("header xml")).unwrap();
        assert!(hdr.contains("高三数学联考页眉"));
        assert!(hdr.contains(r#"r:embed="rIdImgInline""#));
        assert_eq!(rendered.header_image_keys, BTreeSet::from([inline_key]));

        let ftr = String::from_utf8(rendered.footer_xml.expect("footer xml")).unwrap();
        assert!(ftr.contains("第 1 卷 机密"));
        assert!(rendered.footer_image_keys.is_empty());

        // 将渲染结果重新封装检验 OMML 可逆读取
        let mut replacements = BTreeMap::new();
        replacements.insert("word/document.xml".to_owned(), rendered.document_xml);
        let rewritten = crate::docx::raw_copy_with_replacements(
            Cursor::new(&skeleton),
            Cursor::new(Vec::new()),
            &replacements,
            &DocxLimits::default(),
        )
        .unwrap();
        let formulas = read_omml_from_docx(
            Cursor::new(rewritten.output.into_inner()),
            &DocxLimits::default(),
        )
        .unwrap();
        assert_eq!(formulas.len(), 2);
    }

    #[test]
    fn canvas_template_export_preserves_native_side_seal_respects_sectpr_order_and_titlepg() {
        let template_doc = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:v="urn:schemas-microsoft-com:vml">
  <w:body>
    <w:p><w:r><w:pict><v:shape id="seal"><v:textbox><w:txbxContent><w:p><w:r><w:t>班级 姓名 考号 密封线</w:t></w:r></w:p></w:txbxContent></v:textbox></v:shape></w:pict></w:r><w:r><w:t>旧标题</w:t></w:r></w:p>
    <w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p>
    <w:sectPr>
      <w:pgSz w:w="23811" w:h="16838" w:orient="landscape"/>
      <w:pgMar w:top="720" w:right="720" w:bottom="720" w:left="1440" w:header="560" w:footer="560" w:gutter="0"/>
      <w:titlePg/>
      <w:docGrid w:linePitch="312"/>
    </w:sectPr>
  </w:body>
</w:document>"#
            .as_bytes();

        let layout_json = json!({
            "options": {
                "column": { "count": 3, "gap": 24, "separator": false }
            },
            "data": {
                "header": [{ "value": "自定义页眉" }],
                "main": [
                    {
                        "type": "image",
                        "imgDisplay": "float-top",
                        "value": "data:image/svg+xml;utf8,%3Csvg%3E%E5%AF%86%E5%B0%81%E7%BA%BF%3C/svg%3E",
                        "extension": { "kind": "template-side-seal" }
                    },
                    { "value": "\n", "size": 1, "rowMargin": 0 },
                    { "value": "画布正文第一题" }
                ]
            }
        });
        let layout = parse_canvas_layout(&layout_json.to_string()).unwrap();
        let rendered = render_canvas_paper_document_xml(
            template_doc,
            &layout,
            &BTreeMap::new(),
            &BTreeMap::new(),
            true,
            Some("rIdZhitikuHeader1"),
            None,
            &DocxLimits::default(),
        )
        .unwrap();

        let doc_str = String::from_utf8(rendered.document_xml).unwrap();
        // 原模板浮动密封线被保留且旧正文标题被剥离
        assert!(doc_str.contains("班级 姓名 考号 密封线"), "{doc_str}");
        assert!(!doc_str.contains("旧标题"), "{doc_str}");
        // 画布预览 SVG 未被嵌入且正文准确输出
        assert!(!doc_str.contains("data:image/svg+xml"), "{doc_str}");
        assert!(doc_str.contains("画布正文第一题"), "{doc_str}");
        // `<w:cols>` 插入于 `<w:titlePg/>` 和 `<w:docGrid` 之前（ECMA-376 合法顺序）
        let cols_pos = doc_str.find(r#"<w:cols w:num="3""#).expect("cols present");
        let title_pg_pos = doc_str.find("<w:titlePg/>").expect("titlePg present");
        let doc_grid_pos = doc_str.find("<w:docGrid").expect("docGrid present");
        assert!(cols_pos < title_pg_pos && title_pg_pos < doc_grid_pos);
        // 含 `<w:titlePg/>` 时自动同时挂载 default 与 first 页眉引用，确保首页不丢失页眉
        assert!(doc_str.contains(r#"ztw:type="default" ztr:id="rIdZhitikuHeader1""#));
        assert!(doc_str.contains(r#"ztw:type="first" ztr:id="rIdZhitikuHeader1""#));
    }

    #[test]
    fn canvas_image_validation_rejects_external_urls_and_unsupported_mime_types() {
        let external = parse_canvas_layout(
            &json!({
                "data": { "main": [{ "type": "image", "value": "https://example.invalid/a.png" }] }
            })
            .to_string(),
        )
        .unwrap();
        assert!(collect_canvas_images(&external).is_err());

        let svg = parse_canvas_layout(
            &json!({
                "data": { "main": [{ "type": "image", "value": "data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=" }] }
            })
            .to_string(),
        )
        .unwrap();
        assert!(collect_canvas_images(&svg).is_err());
    }

    fn standard_exam_document_xml() -> Vec<u8> {
        let pkg = crate::api::builtin_templates::build_standard_exam_template_docx()
            .expect("内置标准考试试卷模板应可构建");
        let mut archive = zip::ZipArchive::new(Cursor::new(&pkg)).unwrap();
        let mut doc = Vec::new();
        std::io::Read::read_to_end(&mut archive.by_name(DOCUMENT_PART).unwrap(), &mut doc).unwrap();
        doc
    }

    fn collect_doc_pr_ids(xml: &[u8]) -> Vec<u32> {
        let mut reader = NsReader::from_reader(xml);
        let mut buf = Vec::new();
        let mut ids = Vec::new();
        loop {
            match reader.read_event_into(&mut buf).unwrap() {
                Event::Start(ref s) | Event::Empty(ref s)
                    if s.local_name().as_ref() == b"docPr" =>
                {
                    for attr in s.attributes().flatten() {
                        if attr.key.local_name().as_ref() == b"id" {
                            let val = std::str::from_utf8(attr.value.as_ref()).unwrap();
                            ids.push(val.parse::<u32>().unwrap());
                        }
                    }
                }
                Event::Eof => break,
                _ => {}
            }
            buf.clear();
        }
        ids
    }

    #[test]
    fn canvas_export_on_standard_exam_keeps_side_seal_and_avoids_docpr_id_collision() {
        let base_doc = standard_exam_document_xml();
        let managed_id = "019fa7fc-2c03-7111-a8b6-4166afe943bd";
        let layout_json = json!({
            "options": {
                "column": { "count": 2, "gap": 28, "separator": true }
            },
            "data": {
                "main": [
                    { "value": "含图画布题目：" },
                    {
                        "type": "image",
                        "value": ONE_BY_ONE_PNG_DATA_URL,
                        "width": 120,
                        "height": 60,
                        "extension": { "kind": "managed-image", "resourceId": managed_id }
                    },
                    {
                        "type": "image",
                        "value": ONE_BY_ONE_PNG_DATA_URL,
                        "width": 80,
                        "height": 40
                    }
                ]
            }
        });
        let layout = parse_canvas_layout(&layout_json.to_string()).unwrap();
        let collected = collect_canvas_images(&layout).unwrap();
        let inline_key = collected.inline_images[0].key.clone();
        let image_rels = BTreeMap::from([
            (
                managed_id.to_owned(),
                PaperImageRelationship {
                    relationship_id: "rIdCanvasManaged".to_owned(),
                    intrinsic_width_px: 120,
                    intrinsic_height_px: 60,
                },
            ),
            (
                inline_key,
                PaperImageRelationship {
                    relationship_id: "rIdCanvasInline".to_owned(),
                    intrinsic_width_px: 1,
                    intrinsic_height_px: 1,
                },
            ),
        ]);

        let rendered = render_canvas_paper_document_xml(
            &base_doc,
            &layout,
            &image_rels,
            &collected.inline_image_keys_by_data_url,
            true,
            None,
            None,
            &DocxLimits::default(),
        )
        .unwrap();

        let doc_str = String::from_utf8(rendered.document_xml.clone()).unwrap();
        assert!(doc_str.contains(r#"name="装订密封线""#), "{doc_str}");
        let doc_pr_ids = collect_doc_pr_ids(&rendered.document_xml);
        assert_eq!(doc_pr_ids, vec![1, 2, 3]);
        let unique: BTreeSet<u32> = doc_pr_ids.iter().copied().collect();
        assert_eq!(unique.len(), doc_pr_ids.len());
    }

    #[test]
    fn canvas_export_column_null_switches_dual_column_standard_exam_back_to_single_column() {
        let base_doc = standard_exam_document_xml();
        let base_str = String::from_utf8(base_doc.clone()).unwrap();
        assert!(base_str.contains(r#"w:num="2""#));

        // 1. 显式 `"column": null` 必须解析为单栏覆写，并改写双栏模板 `<w:cols>`
        let single_col_raw = json!({
            "options": {
                "width": 1376,
                "height": 971,
                "paperDirection": "horizontal",
                "margins": [151, 76, 76, 76],
                "column": null
            },
            "data": {
                "main": [{ "value": "切回单栏后的试卷正文" }]
            }
        })
        .to_string();
        let single_layout = parse_canvas_layout(&single_col_raw).unwrap();
        assert_eq!(single_layout.options.column, Some(None));
        let single_metrics = resolve_canvas_page_metrics(&single_layout);
        assert_eq!(
            single_metrics.column_override,
            Some(PaperColumnOverride {
                count: 1,
                gap_twips: 720,
                separator: false,
            })
        );
        assert_eq!(
            extract_canvas_column_override(&single_col_raw),
            single_metrics.column_override
        );

        let rendered = render_canvas_paper_document_xml(
            &base_doc,
            &single_layout,
            &BTreeMap::new(),
            &BTreeMap::new(),
            true,
            None,
            None,
            &DocxLimits::default(),
        )
        .unwrap();
        let out_str = String::from_utf8(rendered.document_xml).unwrap();
        assert!(out_str.contains("<w:cols"), "{out_str}");
        assert!(
            !out_str.contains(r#"w:num="2""#),
            "双栏属性必须被清除：{out_str}"
        );
        assert!(
            !out_str.contains(r#"w:sep="1""#),
            "中缝线属性必须被清除：{out_str}"
        );
        assert!(out_str.contains("切回单栏后的试卷正文"), "{out_str}");

        // 2. 缺失 `column` 字段时保持 `None`（沿用模板原有分栏）
        let omitted_raw = json!({
            "options": {},
            "data": { "main": [{ "value": "沿用模板分栏" }] }
        })
        .to_string();
        let omitted_layout = parse_canvas_layout(&omitted_raw).unwrap();
        assert_eq!(omitted_layout.options.column, None);
        assert_eq!(
            resolve_canvas_page_metrics(&omitted_layout).column_override,
            None
        );
        let kept = render_canvas_paper_document_xml(
            &base_doc,
            &omitted_layout,
            &BTreeMap::new(),
            &BTreeMap::new(),
            true,
            None,
            None,
            &DocxLimits::default(),
        )
        .unwrap();
        let kept_str = String::from_utf8(kept.document_xml).unwrap();
        assert!(kept_str.contains(r#"w:num="2""#), "{kept_str}");
    }

    #[test]
    fn canvas_list_preserves_hyperlink_tab_and_list_wrap_soft_breaks() {
        let layout_json = json!({
            "options": {
                "defaultFont": "宋体",
                "defaultSize": 14
            },
            "data": {
                "main": [
                    {
                        "type": "list",
                        "listType": "ol",
                        "listStyle": "decimal",
                        "valueList": [
                            { "value": "第一项前缀" },
                            { "type": "tab", "value": "\t" },
                            {
                                "type": "hyperlink",
                                "url": "https://example.invalid/doc",
                                "valueList": [{ "value": "查看参考说明", "bold": true }]
                            },
                            { "value": "\n", "listWrap": true },
                            { "value": "第一项软换行续行" },
                            { "value": "\n第二项含回退链接：" },
                            {
                                "type": "hyperlink",
                                "url": "https://example.invalid/fallback",
                                "valueList": [],
                                "value": "空列表回退文本"
                            }
                        ]
                    },
                    {
                        "type": "list",
                        "listType": "ul",
                        "listStyle": "disc",
                        "valueList": [
                            { "value": "无序行一\n无序软换行二", "listWrap": true },
                            { "type": "tab", "value": "\t" },
                            { "value": "同项制表后续" }
                        ]
                    }
                ]
            }
        });
        let layout = parse_canvas_layout(&layout_json.to_string()).unwrap();
        let skeleton = build_standalone_canvas_template_docx(&layout).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(&skeleton)).unwrap();
        let mut base_doc = Vec::new();
        std::io::Read::read_to_end(&mut archive.by_name(DOCUMENT_PART).unwrap(), &mut base_doc)
            .unwrap();

        let rendered = render_canvas_paper_document_xml(
            &base_doc,
            &layout,
            &BTreeMap::new(),
            &BTreeMap::new(),
            false,
            None,
            None,
            &DocxLimits::default(),
        )
        .unwrap();
        let doc_str = String::from_utf8(rendered.document_xml).unwrap();

        // 1. 有序列表链接文字与蓝色下划线均未丢失，且无外链 URL 泄露
        assert!(doc_str.contains("查看参考说明"), "{doc_str}");
        assert!(doc_str.contains("空列表回退文本"), "{doc_str}");
        assert!(
            doc_str.contains(r#"ztw:color ztw:val="1E5CE6""#),
            "{doc_str}"
        );
        assert!(doc_str.contains(r#"ztw:u ztw:val="single""#), "{doc_str}");
        assert!(!doc_str.contains("https://example.invalid"), "{doc_str}");

        // 2. 制表符存在
        assert_eq!(doc_str.matches("<ztw:tab/>").count(), 2, "{doc_str}");

        // 3. listWrap 软换行输出 `<ztw:r><ztw:br/></ztw:r>` 且不递增列表编号
        assert_eq!(
            doc_str.matches("<ztw:r><ztw:br/></ztw:r>").count(),
            2,
            "{doc_str}"
        );
        assert!(doc_str.contains("1. "), "{doc_str}");
        assert!(doc_str.contains("2. "), "{doc_str}");
        assert!(!doc_str.contains("3. "), "软换行不得拆出第 3 项：{doc_str}");
        assert!(doc_str.contains("第一项软换行续行"), "{doc_str}");

        // 4. 无序列表同样只产生一个 `• ` 项目符号，不因 listWrap 拆项
        assert_eq!(doc_str.matches("• ").count(), 1, "{doc_str}");
        assert!(doc_str.contains("无序行一"), "{doc_str}");
        assert!(doc_str.contains("无序软换行二"), "{doc_str}");
        assert!(doc_str.contains("同项制表后续"), "{doc_str}");
    }

    #[test]
    fn canvas_hyperlink_renders_nested_latex_and_inline_images_in_body_and_table_cells() {
        let body_latex = r"\frac{a+b}{c}";
        let cell_latex = r"\sqrt{x^2+1}";
        let layout_json = json!({
            "options": {
                "defaultFont": "宋体",
                "defaultSize": 14
            },
            "data": {
                "main": [
                    {
                        "type": "hyperlink",
                        "url": "https://example.invalid/body-link",
                        "valueList": [
                            { "value": "正文链接前缀：" },
                            { "type": "latex", "value": body_latex },
                            { "type": "image", "value": ONE_BY_ONE_PNG_DATA_URL, "width": 36, "height": 18 }
                        ]
                    },
                    {
                        "type": "table",
                        "colgroup": [{ "width": 260 }],
                        "trList": [
                            {
                                "tdList": [
                                    {
                                        "colspan": 1,
                                        "rowspan": 1,
                                        "value": [
                                            {
                                                "type": "hyperlink",
                                                "url": "https://example.invalid/cell-link",
                                                "valueList": [
                                                    { "value": "单元格链接：" },
                                                    { "type": "latex", "value": cell_latex },
                                                    { "type": "image", "value": ONE_BY_ONE_PNG_DATA_URL, "width": 24, "height": 12 }
                                                ]
                                            }
                                        ]
                                    }
                                ]
                            }
                        ]
                    }
                ]
            }
        });
        let layout = parse_canvas_layout(&layout_json.to_string()).unwrap();
        let collected = collect_canvas_images(&layout).unwrap();
        assert_eq!(collected.inline_images.len(), 1);
        let inline_img = &collected.inline_images[0];
        let image_relationships = BTreeMap::from([(
            inline_img.key.clone(),
            PaperImageRelationship {
                relationship_id: "rIdInline1".to_owned(),
                intrinsic_width_px: inline_img.width_px,
                intrinsic_height_px: inline_img.height_px,
            },
        )]);

        let skeleton = build_standalone_canvas_template_docx(&layout).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(&skeleton)).unwrap();
        let mut base_doc = Vec::new();
        std::io::Read::read_to_end(&mut archive.by_name(DOCUMENT_PART).unwrap(), &mut base_doc)
            .unwrap();

        let rendered = render_canvas_paper_document_xml(
            &base_doc,
            &layout,
            &image_relationships,
            &collected.inline_image_keys_by_data_url,
            false,
            None,
            None,
            &DocxLimits::default(),
        )
        .unwrap();
        let doc_str = String::from_utf8(rendered.document_xml.clone()).unwrap();

        assert_eq!(doc_str.matches("<m:oMath").count(), 2, "{doc_str}");
        assert_eq!(doc_str.matches("<ztw:drawing>").count(), 2, "{doc_str}");
        assert_eq!(doc_str.matches("<wp:docPr ").count(), 2, "{doc_str}");
        assert!(!doc_str.contains("data:image/"), "{doc_str}");
        assert!(!doc_str.contains(body_latex), "{doc_str}");
        assert!(!doc_str.contains(cell_latex), "{doc_str}");
        assert!(!doc_str.contains("https://example.invalid"), "{doc_str}");

        let parsed = parse_document_xml(&rendered.document_xml, &DocxLimits::default()).unwrap();
        assert_eq!(parsed.tables.len(), 1);
        let all_visible_text = parsed
            .paragraphs
            .iter()
            .map(|p| p.logical_text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all_visible_text.contains("正文链接前缀："));
        assert!(all_visible_text.contains("单元格链接："));
        assert!(!all_visible_text.contains("data:image/"));
        assert!(!all_visible_text.contains("iVBORw0KGgo"));
        assert!(!all_visible_text.contains(body_latex));
        assert!(!all_visible_text.contains(cell_latex));
    }

    #[test]
    fn settings_even_and_odd_headers_and_sect_pr_even_refs_are_respected() {
        let limits = DocxLimits::default();
        assert!(
            settings_xml_has_even_and_odd_headers(
                br#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:evenAndOddHeaders/></w:settings>"#,
                &limits
            )
            .unwrap()
        );
        assert!(
            settings_xml_has_even_and_odd_headers(
                br#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:evenAndOddHeaders w:val="true"/></w:settings>"#,
                &limits
            )
            .unwrap()
        );
        for disabled_val in ["0", "false", "off"] {
            let xml = format!(
                r#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:evenAndOddHeaders w:val="{disabled_val}"/></w:settings>"#
            );
            assert!(
                !settings_xml_has_even_and_odd_headers(xml.as_bytes(), &limits).unwrap(),
                "disabled_val={disabled_val}"
            );
        }
    }

    #[test]
    fn sect_pr_rewrite_preserves_pg_sz_when_foreign_namespace_paired_tags_follow_self_closing_elements()
     {
        let limits = DocxLimits::default();
        let base_doc = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
  xmlns:ext="urn:example:vendor-sect-ext">
  <w:body>
    <w:p><w:r><w:t>{{ZT_QUESTIONS}}</w:t></w:r></w:p>
    <w:sectPr>
      <w:headerReference w:type="default" r:id="rOldHeader"/>
      <w:footerReference w:type="default" r:id="rOldFooter"/>
      <w:cols w:num="1" w:space="720"/>
      <w:pgSz w:w="11906" w:h="16838"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"/>
      <ext:headerReference><ext:meta>vendor-header</ext:meta></ext:headerReference>
      <ext:footerReference><ext:meta>vendor-footer</ext:meta></ext:footerReference>
      <ext:cols><ext:col w="360"/></ext:cols>
    </w:sectPr>
  </w:body>
</w:document>"#;

        let layout_json = json!({
            "options": {
                "defaultFont": "宋体",
                "defaultSize": 14,
                "column": { "count": 2, "gap": 24, "separator": true }
            },
            "data": {
                "header": [{ "value": "试卷页眉" }],
                "main": [{ "value": "1. 正文题目" }],
                "footer": [{ "value": "试卷页脚" }]
            }
        });
        let layout = parse_canvas_layout(&layout_json.to_string()).unwrap();
        let rendered = render_canvas_paper_document_xml(
            base_doc,
            &layout,
            &BTreeMap::new(),
            &BTreeMap::new(),
            true,
            Some("rCanvasHeader"),
            Some("rCanvasFooter"),
            &limits,
        )
        .expect("重写页眉引用与分栏时不得破坏 XML 结构");
        let doc_str = String::from_utf8(rendered.document_xml).unwrap();

        assert!(
            doc_str.contains(r#"<w:pgSz w:w="11906" w:h="16838"/>"#),
            "原模板 <w:pgSz> 不得被异构命名空间闭合标签误删：{doc_str}"
        );
        assert!(
            doc_str.contains(
                r#"<w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"/>"#
            ),
            "原模板 <w:pgMar> 不得被误删：{doc_str}"
        );
        assert!(!doc_str.contains("rOldHeader"), "{doc_str}");
        assert!(!doc_str.contains("rOldFooter"), "{doc_str}");
        assert!(doc_str.contains(r#"ztr:id="rCanvasHeader""#), "{doc_str}");
        assert!(doc_str.contains(r#"ztr:id="rCanvasFooter""#), "{doc_str}");
        assert!(doc_str.contains(r#"w:cols w:num="2""#), "{doc_str}");
        assert!(
            doc_str.contains(
                "<ext:headerReference><ext:meta>vendor-header</ext:meta></ext:headerReference>"
            ),
            "非 Word 命名空间成对 <ext:headerReference> 必须原样保留：{doc_str}"
        );
        assert!(
            doc_str.contains("<ext:cols><ext:col w=\"360\"/></ext:cols>"),
            "非 Word 命名空间成对 <ext:cols> 必须原样保留：{doc_str}"
        );
    }

    #[test]
    fn explicit_blank_lines_survive_hidden_hyperlink_and_empty_latex_nodes() {
        let layout_json = json!({
            "options": {
                "defaultFont": "宋体",
                "defaultSize": 14
            },
            "data": {
                "main": [
                    { "value": "第一段正文\n" },
                    {
                        "type": "hyperlink",
                        "url": "https://example.invalid/hidden",
                        "valueList": [
                            { "value": "隐藏链接文字", "hide": true }
                        ]
                    },
                    { "value": "\n第二段正文\n" },
                    { "type": "latex", "value": "" },
                    { "value": "\n第三段正文" }
                ]
            }
        });
        let layout = parse_canvas_layout(&layout_json.to_string()).unwrap();
        let skeleton = build_standalone_canvas_template_docx(&layout).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(&skeleton)).unwrap();
        let mut base_doc = Vec::new();
        std::io::Read::read_to_end(&mut archive.by_name(DOCUMENT_PART).unwrap(), &mut base_doc)
            .unwrap();

        let rendered = render_canvas_paper_document_xml(
            &base_doc,
            &layout,
            &BTreeMap::new(),
            &BTreeMap::new(),
            false,
            None,
            None,
            &DocxLimits::default(),
        )
        .unwrap();
        let parsed = parse_document_xml(&rendered.document_xml, &DocxLimits::default()).unwrap();
        let logical_lines = parsed
            .paragraphs
            .iter()
            .map(|p| p.logical_text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            logical_lines,
            vec!["第一段正文", "", "第二段正文", "", "第三段正文"],
            "夹在换行元素之间的全隐藏空 hyperlink 或空 latex 不得吞没显式留白空行"
        );
    }
}
