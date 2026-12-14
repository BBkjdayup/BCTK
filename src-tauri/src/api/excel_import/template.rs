//! 空白 Excel 导入模板生成、安全落盘与落盘后回检逻辑。

use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use uuid::Uuid;
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::{
    api::models::{CommandError, CommandResult, ExcelImportTemplateResultApi},
    infra::excel_column_label,
};

use super::{
    preflight::preflight_archive,
    reader::{open_xlsx, safe_sheet_names},
};

pub(super) const MAX_TEMPLATE_BYTES: u64 = 8 * 1024 * 1024;

pub(crate) fn create_template(output_path: String) -> CommandResult<ExcelImportTemplateResultApi> {
    let output = validate_template_output_path(&output_path)?;
    let filename = output
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| CommandError::validation("Excel 模板文件名包含无法处理的字符。"))?
        .to_owned();
    let parent = output
        .parent()
        .ok_or_else(|| CommandError::validation("Excel 模板路径缺少保存目录。"))?;
    let temporary = parent.join(format!(".{filename}.{}.tmp", Uuid::now_v7()));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| {
            CommandError::new(
                "XLSX_TEMPLATE_CREATE_FAILED",
                format!("无法创建 Excel 模板临时文件：{error}"),
            )
        })?;
    let bytes = match write_template_archive(file) {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
    };
    if let Err(error) = inspect_template(&temporary) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    if fs::symlink_metadata(&output).is_ok() {
        let _ = fs::remove_file(&temporary);
        return Err(CommandError::new(
            "XLSX_TEMPLATE_OUTPUT_EXISTS",
            "保存位置已经出现同名文件。为避免覆盖，已停止保存。",
        ));
    }
    fs::rename(&temporary, &output).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        CommandError::new(
            "XLSX_TEMPLATE_COMMIT_FAILED",
            format!("Excel 模板无法保存到最终位置：{error}"),
        )
    })?;
    Ok(ExcelImportTemplateResultApi {
        output_path: output.to_string_lossy().into_owned(),
        output_filename: filename,
        output_bytes: bytes,
    })
}

fn validate_template_output_path(raw: &str) -> CommandResult<PathBuf> {
    let requested = PathBuf::from(raw.trim());
    if raw.trim().is_empty() || !requested.is_absolute() {
        return Err(CommandError::validation(
            "Excel 模板必须使用非空的绝对路径。",
        ));
    }
    if !requested
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xlsx"))
    {
        return Err(CommandError::validation(
            "Excel 模板保存路径必须以 .xlsx 结尾。",
        ));
    }
    if fs::symlink_metadata(&requested).is_ok() {
        return Err(CommandError::new(
            "XLSX_TEMPLATE_OUTPUT_EXISTS",
            "保存位置已经存在同名文件，请换一个文件名。",
        ));
    }
    let file_name = requested
        .file_name()
        .ok_or_else(|| CommandError::validation("Excel 模板路径缺少文件名。"))?;
    let parent = requested
        .parent()
        .ok_or_else(|| CommandError::validation("Excel 模板路径缺少保存目录。"))?;
    let parent = fs::canonicalize(parent).map_err(|error| {
        CommandError::new(
            "XLSX_TEMPLATE_DIRECTORY_UNAVAILABLE",
            format!("模板保存目录不存在或无法访问：{error}"),
        )
    })?;
    let metadata = fs::symlink_metadata(&parent).map_err(|error| {
        CommandError::new(
            "XLSX_TEMPLATE_DIRECTORY_UNAVAILABLE",
            format!("无法检查模板保存目录：{error}"),
        )
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(CommandError::new(
            "XLSX_TEMPLATE_DIRECTORY_UNSAFE",
            "模板保存位置不是安全的真实目录。",
        ));
    }
    Ok(parent.join(file_name))
}

fn write_template_archive(file: File) -> CommandResult<u64> {
    const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>"#;
    const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
    const WORKBOOK: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="题库" sheetId="1" r:id="rId1"/><sheet name="填写说明" sheetId="2" r:id="rId2"/></sheets></workbook>"#;
    const WORKBOOK_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
    const STYLES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><sz val="11"/><name val="等线"/></font><font><b/><color rgb="FFFFFFFF"/><sz val="11"/><name val="等线"/></font></fonts><fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FF2563EB"/><bgColor indexed="64"/></patternFill></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="3"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="2" borderId="0" xfId="0" applyFont="1" applyFill="1"/><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0" applyAlignment="1"><alignment vertical="top" wrapText="1"/></xf></cellXfs></styleSheet>"#;
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, content) in [
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", ROOT_RELS),
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS),
        ("xl/styles.xml", STYLES),
    ] {
        writer
            .start_file(name, options)
            .map_err(template_zip_error)?;
        writer
            .write_all(content.as_bytes())
            .map_err(template_write_error)?;
    }
    let headers = [
        "题型", "学科", "章节", "题干", "选项A", "选项B", "选项C", "选项D", "选项E", "选项F",
        "选项G", "选项H", "答案", "解析", "标签", "单元",
    ];
    let sheet1 = sheet_xml(&[headers.iter().map(|value| (*value).to_owned()).collect()]);
    writer
        .start_file("xl/worksheets/sheet1.xml", options)
        .map_err(template_zip_error)?;
    writer
        .write_all(sheet1.as_bytes())
        .map_err(template_write_error)?;
    let guide_rows = vec![
        vec![
            "字段".to_owned(),
            "是否必填".to_owned(),
            "填写规则".to_owned(),
        ],
        vec![
            "题型".to_owned(),
            "是".to_owned(),
            "单选题、多选题、填空题、判断题、简答题，或软件中已有的自定义题型".to_owned(),
        ],
        vec![
            "题干".to_owned(),
            "是".to_owned(),
            "每行一道题，可在单元格中换行".to_owned(),
        ],
        vec![
            "答案".to_owned(),
            "是".to_owned(),
            "选择题可填 A 或 A、B、C；判断题可填正确/错误、对/错、√/×".to_owned(),
        ],
        vec![
            "选项A-H".to_owned(),
            "选择题必填".to_owned(),
            "至少填写两个非空选项；非选择题留空".to_owned(),
        ],
        vec![
            "单元".to_owned(),
            "可选".to_owned(),
            "填写所属章节下已有单元名称；本列留空表示未分单元。旧模板没有本列时使用当前选中单元。"
                .to_owned(),
        ],
        vec![
            "学科/章节".to_owned(),
            "可选".to_owned(),
            "名称必须与软件中已有分类一致；留空时使用进入导入页时选中的分类".to_owned(),
        ],
        vec![
            "标签".to_owned(),
            "可选".to_owned(),
            "多个标签可用顿号、逗号、分号或换行分隔".to_owned(),
        ],
        vec![
            "说明".to_owned(),
            "".to_owned(),
            "请把题目填写在“题库”工作表；软件不会执行公式，也不导入浮动图片、复杂表格或公式对象"
                .to_owned(),
        ],
    ];
    let sheet2 = sheet_xml(&guide_rows);
    writer
        .start_file("xl/worksheets/sheet2.xml", options)
        .map_err(template_zip_error)?;
    writer
        .write_all(sheet2.as_bytes())
        .map_err(template_write_error)?;
    let file = writer.finish().map_err(template_zip_error)?;
    file.sync_all().map_err(template_write_error)?;
    let bytes = file.metadata().map_err(template_write_error)?.len();
    if bytes > MAX_TEMPLATE_BYTES {
        return Err(CommandError::new(
            "XLSX_TEMPLATE_TOO_LARGE",
            "生成的 Excel 模板超过 8 MB 安全上限。",
        ));
    }
    Ok(bytes)
}

pub(super) fn sheet_xml(rows: &[Vec<String>]) -> String {
    let row_count = rows.len().max(1);
    let column_count = rows.iter().map(Vec::len).max().unwrap_or(1);
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><dimension ref=\"A1:{}{}\"/><sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews><cols><col min=\"1\" max=\"3\" width=\"18\" customWidth=\"1\"/><col min=\"4\" max=\"15\" width=\"28\" customWidth=\"1\"/></cols><sheetData>",
        excel_column_label(column_count),
        row_count,
    );
    for (row_index, row) in rows.iter().enumerate() {
        let row_number = row_index + 1;
        xml.push_str(&format!("<row r=\"{row_number}\">"));
        for (column_index, value) in row.iter().enumerate() {
            let reference = format!("{}{}", excel_column_label(column_index + 1), row_number);
            let style = if row_index == 0 { 1 } else { 2 };
            xml.push_str(&format!(
                "<c r=\"{reference}\" t=\"inlineStr\" s=\"{style}\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                escape_xml(value),
            ));
        }
        xml.push_str("</row>");
    }
    xml.push_str("</sheetData></worksheet>");
    xml
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn template_zip_error(error: zip::result::ZipError) -> CommandError {
    CommandError::new(
        "XLSX_TEMPLATE_BUILD_FAILED",
        format!("Excel 模板文件包生成失败：{error}"),
    )
}

fn template_write_error(error: std::io::Error) -> CommandError {
    CommandError::new(
        "XLSX_TEMPLATE_WRITE_FAILED",
        format!("Excel 模板写入失败：{error}"),
    )
}

fn inspect_template(path: &Path) -> CommandResult<()> {
    let bytes = fs::read(path).map_err(template_write_error)?;
    preflight_archive(&bytes)?;
    let workbook = open_xlsx(&bytes)?;
    let names = safe_sheet_names(&workbook)?;
    if names != ["题库", "填写说明"] {
        return Err(CommandError::new(
            "XLSX_TEMPLATE_VERIFY_FAILED",
            "生成的 Excel 模板工作表结构不完整。",
        ));
    }
    Ok(())
}
