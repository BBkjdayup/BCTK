//! Offline, bounded DOCX/OPC inspection and extraction primitives.
//!
//! This module deliberately does not try to model the whole WordprocessingML
//! standard.  It validates the ZIP/OPC container first, then exposes a narrow
//! reader for the pieces Zhitiku needs: visible paragraph text, raw OMML
//! fragments and template anchors.  Untouched ZIP members can be copied as-is
//! during export so unsupported Word features are not needlessly rewritten.

mod body_walker;
mod canvas_export;
mod diagnostic;
mod document;
mod error;
mod export;
mod images;
mod limits;
mod mathtype;
mod numbering;
mod omml;
pub(crate) use numbering::paragraph_labels;
mod package;
mod paper;
mod rich_content;
mod template;
mod template_config;
mod template_package;
mod template_source;
mod types;
mod wmf;
mod xml;
pub(crate) use xml::next_available_drawing_id_in_package;

pub use canvas_export::{
    CanvasPaperLayout, PaperColumnOverride, build_standalone_canvas_template_docx,
    canvas_has_active_header, collect_canvas_images, extract_canvas_column_override,
    override_document_columns, parse_canvas_layout,
};
pub(crate) use canvas_export::{
    canvas_needs_footer_part, package_has_even_and_odd_headers,
    render_canvas_paper_document_xml_with_package_context,
};
pub use diagnostic::{Diagnostic, DiagnosticSeverity};
pub use document::{
    DocumentTable, FORMULA_PLACEHOLDER, Paragraph, ParsedDocument, ScriptKind, ScriptRun,
    parse_document_xml,
};
pub use error::{DocxError, DocxResult};
pub use export::{
    RawCopyExport, raw_copy_with_replacements, raw_copy_with_replacements_and_additions,
    raw_copy_with_replacements_and_removals,
};
pub use images::ExtractedImageOccurrence;
pub(crate) use images::inspect_raster_image;
pub(crate) use images::read_images_from_package;
pub use limits::DocxLimits;
pub(crate) use mathtype::read_mathtype_from_package;
pub use mathtype::{ExtractedMathTypeOccurrence, read_mathtype_from_docx};
pub use omml::ExtractedEditableFormulaOccurrence;
pub(crate) use omml::read_omml_from_document;
#[cfg(test)]
pub use omml::read_omml_from_docx;
pub(crate) use omml::unicode_math_text_to_latex;
pub(crate) use package::ValidatedPackage;
#[cfg(test)]
pub(crate) use package::test_support::minimal_docx;
pub use package::{PackageInspection, PackageKind, inspect_docx};
#[cfg(test)]
pub use paper::render_rich_paper_document_xml_with_styles;
pub(crate) use paper::render_rich_paper_document_xml_with_styles_and_drawing_id;
pub use paper::{
    PaperContentMode, PaperImageRelationship, PaperPageSetupOverride, PaperRichDocument,
    PaperRichItem, override_document_page_setup,
};
#[cfg(test)]
pub use rich_content::PaperBlock;
pub use rich_content::{PaperRichContent, parse_rich_content};
pub use template::{AnchorKind, TemplateAnchor, check_template_anchors};
pub use template_config::ParagraphStylePrototype;
#[cfg(test)]
pub(crate) use template_config::sanitize_non_body_mathtype_if_body_clean;
pub(crate) use template_config::verify_and_sanitize_template_mathtype;
pub use template_config::{
    TemplateFontTheme, TemplateLayoutBlock, TemplateLayoutPreview, TemplatePageSetup,
    TemplateRegionConfiguration, TemplateRegionPlacement, TemplateStyleProfile,
    TemplateStyleSelection, configure_template_package, preview_template_configuration,
    preview_template_layout,
};
pub use template_package::{
    TemplatePackageAnalysis, analyze_template_package, analyze_template_package_with_requirements,
};
pub(crate) use template_source::prepare_template_source;
pub use types::ByteSpan;
