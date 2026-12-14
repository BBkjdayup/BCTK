//! DOCX 模板区域配置、样式采样、密封装订线几何解析与非正文 MathType 净化模块。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::TemplatePackageAnalysis;
#[cfg(test)]
use super::{DocxError, DocxLimits, analyze_template_package, inspect_docx};

mod layout;
mod mathtype_sanitize;
mod side_seal;
mod style_profile;
#[cfg(test)]
mod tests;

pub use layout::{
    configure_template_package, preview_template_configuration, preview_template_layout,
};
#[cfg(test)]
pub(crate) use mathtype_sanitize::sanitize_non_body_mathtype_if_body_clean;
pub(crate) use mathtype_sanitize::verify_and_sanitize_template_mathtype;
#[cfg(test)]
use mathtype_sanitize::{
    collect_mathtype_object_relationships_in_part, strip_mathtype_objects_from_xml,
};
#[cfg(test)]
use side_seal::{extract_side_seal_layout, resolved_side_seal_axis};
pub(crate) use side_seal::{is_side_seal_paragraph, preserve_floating_object_paragraph};
#[cfg(test)]
use style_profile::extract_paragraph_style_properties;
pub(crate) use style_profile::retained_page_fields;

const CONTENT_TYPES_PART: &str = "[Content_Types].xml";
const DOCUMENT_PART: &str = "word/document.xml";
const DOCUMENT_RELS_PART: &str = "word/_rels/document.xml.rels";
const SUPPORTED_ANCHORS: [&str; 4] = ["ZT_TITLE", "ZT_QUESTIONS", "ZT_ANSWERS", "ZT_EXPLANATIONS"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplateRegionPlacement {
    ReplaceParagraph(usize),
    ReplaceRange {
        start_paragraph: usize,
        end_paragraph: usize,
    },
    AfterParagraph(usize),
    DocumentEnd,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TemplateStyleSelection {
    pub section_heading: Option<usize>,
    pub question: Option<usize>,
    pub option: Option<usize>,
    pub answer: Option<usize>,
    pub explanation: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateRegionConfiguration {
    pub questions: TemplateRegionPlacement,
    pub styles: TemplateStyleSelection,
    /// `None` keeps an existing title anchor and otherwise leaves the template
    /// title untouched.
    pub title: Option<TemplateRegionPlacement>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSourceRange {
    pub start_paragraph_index: usize,
    pub end_paragraph_index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParagraphStylePrototype {
    pub source_paragraph_index: usize,
    #[serde(default, with = "hex_bytes")]
    pub paragraph_properties: Vec<u8>,
    #[serde(default, with = "hex_bytes")]
    pub run_properties: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateStyleProfile {
    pub schema_version: u32,
    pub source_range: Option<TemplateSourceRange>,
    pub roles: BTreeMap<String, ParagraphStylePrototype>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateConfigurationParagraph {
    pub index: usize,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateConfigurationPreview {
    pub paragraphs: Vec<TemplateConfigurationParagraph>,
    pub has_questions_anchor: bool,
    pub has_title_anchor: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplatePageSetup {
    pub width_twips: u32,
    pub height_twips: u32,
    pub margin_top_twips: u32,
    pub margin_right_twips: u32,
    pub margin_bottom_twips: u32,
    pub margin_left_twips: u32,
    pub header_twips: u32,
    pub footer_twips: u32,
    pub column_count: u32,
    pub column_gap_twips: u32,
    pub column_separator: bool,
    #[serde(default)]
    pub document_grid_type: Option<String>,
    #[serde(default)]
    pub document_grid_line_pitch_twips: Option<u32>,
}

impl Default for TemplatePageSetup {
    fn default() -> Self {
        Self {
            // ISO A4, expressed in twentieths of a point.
            width_twips: 11_906,
            height_twips: 16_838,
            margin_top_twips: 1_440,
            margin_right_twips: 1_440,
            margin_bottom_twips: 1_440,
            margin_left_twips: 1_440,
            header_twips: 720,
            footer_twips: 720,
            column_count: 1,
            column_gap_twips: 720,
            column_separator: false,
            document_grid_type: None,
            document_grid_line_pitch_twips: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateFontTheme {
    pub major_latin: Option<String>,
    pub major_east_asia: Option<String>,
    pub minor_latin: Option<String>,
    pub minor_east_asia: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSideSealRun {
    pub text: String,
    pub underline: bool,
    pub size_half_points: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSideSealLine {
    pub alignment: Option<String>,
    pub runs: Vec<TemplateSideSealRun>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSideSealLayout {
    pub horizontal_relative_from: Option<String>,
    pub vertical_relative_from: Option<String>,
    pub horizontal_offset_emu: Option<i64>,
    pub vertical_offset_emu: Option<i64>,
    pub page_x_emu: Option<i64>,
    pub page_y_emu: Option<i64>,
    pub width_emu: u64,
    pub height_emu: u64,
    pub text_direction: Option<String>,
    pub line_x_emu: Option<i64>,
    pub line_width_emu: Option<u64>,
    pub line_dash: Option<String>,
    pub lines: Vec<TemplateSideSealLine>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateLayoutBlock {
    pub kind: String,
    pub text: String,
    pub style: Option<ParagraphStylePrototype>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_seal: Option<TemplateSideSealLayout>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateLayoutPreview {
    pub page: TemplatePageSetup,
    pub blocks: Vec<TemplateLayoutBlock>,
    pub font_theme: TemplateFontTheme,
    pub page_number_format: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfiguredTemplatePackage {
    pub bytes: Vec<u8>,
    pub analysis: TemplatePackageAnalysis,
    pub style_profile: Option<TemplateStyleProfile>,
}

mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    pub fn serialize<S>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut encoded = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            use std::fmt::Write as _;
            write!(&mut encoded, "{byte:02x}").expect("writing to String cannot fail");
        }
        serializer.serialize_str(&encoded)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let encoded = String::deserialize(deserializer)?;
        if encoded.len() % 2 != 0 {
            return Err(D::Error::custom("hex byte string has an odd length"));
        }
        encoded
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let high = hex_digit(pair[0])
                    .ok_or_else(|| D::Error::custom("hex byte string contains invalid data"))?;
                let low = hex_digit(pair[1])
                    .ok_or_else(|| D::Error::custom("hex byte string contains invalid data"))?;
                Ok((high << 4) | low)
            })
            .collect()
    }

    fn hex_digit(value: u8) -> Option<u8> {
        match value {
            b'0'..=b'9' => Some(value - b'0'),
            b'a'..=b'f' => Some(value - b'a' + 10),
            b'A'..=b'F' => Some(value - b'A' + 10),
            _ => None,
        }
    }
}
