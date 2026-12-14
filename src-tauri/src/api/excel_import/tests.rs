use std::{
    fs::{self, File, OpenOptions},
    io::{Cursor, Write},
    path::{Path, PathBuf},
};

use calamine::{Data, DataRef};
use uuid::Uuid;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::*;

#[test]
fn numeric_options_keep_their_workbook_display() {
    for (file, options) in [
        ("percent.xlsx", ["50%", "五分之一"]),
        ("displayed-numbers.xlsx", ["01", "001"]),
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/print-import")
            .join(file);
        let source = prepare_import(ExcelImportRequestApi {
            input_path: path.to_str().unwrap().into(),
            sheet_name: None,
        })
        .unwrap();
        assert_eq!(source.analysis.rows[0].options, options);
        assert!(source.analysis.rows[0].field_column_review.is_none());
    }
    let mut value = Data::Float(0.125);
    assert!(apply_display_format(&mut value, Some("0.0%")));
    assert_eq!(value, Data::String("12.5%".into()));
    assert!(!apply_display_format(
        &mut Data::Int(1),
        Some("[$-804]yyyy")
    ));
}

use crate::api::{
    models::{QuestionApi, QuestionOptionApi, RichContentApi, TagApi},
    question_bank_export::write_xlsx_archive,
};

fn rich(value: &str) -> RichContentApi {
    RichContentApi {
        schema_version: 1,
        editor: None,
        editor_version: None,
        document: None,
        html: format!("<p>{value}</p>"),
        plain_text: value.to_owned(),
        source_ooxml: None,
    }
}

fn exported_question() -> QuestionApi {
    QuestionApi {
        unit_id: None,
        unit_name: None,
        id: Uuid::now_v7().to_string(),
        question_type: "single_choice".to_owned(),
        question_type_name: Some("单选题".to_owned()),
        stem: rich("Excel 导出后能否重新导入？"),
        options: vec![
            QuestionOptionApi {
                id: Uuid::now_v7().to_string(),
                position: 0,
                content: rich("可以"),
            },
            QuestionOptionApi {
                id: Uuid::now_v7().to_string(),
                position: 1,
                content: rich("不可以"),
            },
        ],
        answer: rich("A"),
        explanation: rich("当前导出格式应与导入格式兼容。"),
        subject_id: Uuid::now_v7().to_string(),
        chapter_id: Uuid::now_v7().to_string(),
        subject_name: "网设".to_owned(),
        chapter_name: "1".to_owned(),
        tags: vec![TagApi {
            id: Uuid::now_v7().to_string(),
            name: "基础".to_owned(),
            question_count: 1,
            created_at: 0,
            updated_at: 0,
        }],
        resource_refs: Vec::new(),
        last_used_at: None,
        deleted_at: None,
        created_at: 0,
        updated_at: 0,
        content_version: 1,
    }
}

#[test]
fn template_is_readable_and_uses_question_sheet_by_default() {
    let root = std::env::temp_dir().join(format!("zhitiku-xlsx-template-{}", Uuid::now_v7()));
    fs::create_dir(&root).unwrap();
    let output = root.join("导入模板.xlsx");
    let result = create_template(output.to_string_lossy().into_owned()).unwrap();
    assert!(result.output_bytes > 0);
    let inspected = inspect_workbook(output.to_string_lossy().into_owned()).unwrap();
    assert_eq!(inspected.sheet_names, ["题库", "填写说明"]);
    assert_eq!(inspected.default_sheet_name, "题库");
    fs::remove_file(output).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn conflicting_columns_retain_the_source_and_agreeing_or_empty_aliases_import_normally() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/excel-conflicting-columns.xlsx");
    let analysis = prepare_import(ExcelImportRequestApi {
        input_path: path.to_string_lossy().into_owned(),
        sheet_name: None,
    })
    .unwrap()
    .analysis;
    let rows = &analysis.rows;
    assert_eq!(rows.len(), 6);
    assert!(!analysis.warnings.is_empty());
    assert!(rows[0].option_review_required);
    let source = rows[0].source_option_text.as_deref().unwrap();
    assert!(source.contains("选项B　氮") && source.contains("B选项　氦"));
    assert!(rows[1].answer_review_required && rows[1].answer.is_empty());
    let source = rows[1].source_option_text.as_deref().unwrap();
    assert!(source.contains("答案　A") && source.contains("正确答案　B"));
    assert!(rows[2].option_review_required);
    assert!(
        rows[2]
            .source_option_text
            .as_deref()
            .unwrap()
            .contains("B. 氦")
    );
    for row in &rows[3..5] {
        assert!(!row.option_review_required && !row.answer_review_required);
        assert_eq!(row.answer, "B");
        assert_eq!(row.options, ["氢", "氦"]);
    }
    assert!(rows[5].answer_review_required && rows[5].answer.is_empty());
}

#[test]
fn xlsx_rows_preserve_the_letter_of_each_option_after_an_empty_cell() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/excel-option-gap.xlsx");
    let source = prepare_import(ExcelImportRequestApi {
        input_path: path.to_string_lossy().into_owned(),
        sheet_name: None,
    })
    .unwrap();
    let rows = &source.analysis.rows;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].options, ["甲", "", "丙", "丁"]);
    assert_eq!(rows[1].options, ["甲", "乙", "丙", "丁"]);
    for row in rows {
        assert_eq!(row.answer, "C");
        assert_eq!(row.options[2], "丙");
    }
}

#[test]
fn missing_headers_and_combined_option_labels_use_the_same_positions() {
    let cells = |values: &[&str]| {
        values
            .iter()
            .map(|s| Data::String((*s).into()))
            .collect::<Vec<_>>()
    };
    let headers = HeaderMapping::from_row(&cells(&["选项D", "选项A", "选项C", "选项F"]));
    let expected = ["甲", "", "丙", "丁"];
    assert_eq!(
        headers.options(&cells(&["丁", "甲", "丙", ""]), "").0,
        expected
    );
    assert_eq!(
        parse_combined_options("Ｄ．丁\nＡ．甲\nＢ．\nＣ．丙").0,
        expected
    );
    assert_eq!(
        headers.options(&[], "C.\n丙\nD. 丁").0,
        ["", "", "丙", "丁"]
    );
}

#[test]
fn combined_options_and_export_placeholders_are_normalized() {
    assert_eq!(
        parse_combined_options("A. 第一项\nB、第二项\nC：第三项").0,
        ["第一项", "第二项", "第三项"],
    );
    assert_eq!(without_empty_placeholder("（未填写）"), "");
    assert_eq!(split_tags("基础、重点;基础"), ["基础", "重点"]);
}

#[test]
fn alias_conflicts_require_field_review_and_blank_aliases_fall_back_per_row() {
    let analyse = |file| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(file);
        prepare_import(ExcelImportRequestApi {
            input_path: path.to_string_lossy().into_owned(),
            sheet_name: None,
        })
        .unwrap()
        .analysis
        .rows
    };
    let rows = analyse("review-stem-alias.xlsx");
    assert!(rows[0].stem.is_empty());
    let notes = rows[0].field_column_review.as_ref().unwrap();
    assert!(notes.contains("哪个最小") && notes.contains("哪个最大"));
    assert_eq!(rows[1].stem, "仅在第二列填写的题目");
    assert!(rows[1].field_column_review.is_none());
    let row = analyse("review-type-alias.xlsx").remove(0);
    assert!(row.question_type.is_empty());
    assert!(row.type_column_conflict.unwrap().note.contains("多选题"));
    let row = analyse("review-long-tag.xlsx").remove(0);
    assert_eq!(row.tag_sources.len(), 2);
    assert!(
        row.tag_sources[0].names[0].ends_with('甲') && row.tag_sources[1].names[0].ends_with('乙')
    );
    assert!(
        row.tag_sources
            .iter()
            .all(|s| s.names[0].chars().count() == 81)
    );
    let row = analyse("review-excel-control.xlsx").remove(0);
    assert!(row.answer_review_required && row.answer.is_empty());
    assert!(row.source_option_text.unwrap().contains("内容已截断"));
}

#[test]
fn literal_proofs_belong_to_one_source_cell_and_uncertain_quotes_keep_the_printed_key() {
    let value = "有意引用…（内容已截断）";
    let base = truncation_literal_digest("题库", 2, 8, "q1", "选项B", value).unwrap();
    for (sheet, row, col, id, header) in [
        ("旧表", 2, 8, "q1", "选项B"),
        ("题库", 3, 8, "q1", "选项B"),
        ("题库", 2, 7, "q1", "选项B"),
        ("题库", 2, 8, "q2", "选项B"),
        ("题库", 2, 8, "q1", "解析"),
    ] {
        assert_ne!(
            truncation_literal_digest(sheet, row, col, id, header, value).unwrap(),
            base
        );
    }
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for (file, answer) in [("excel-mixed-same", ""), ("excel-quote-with-id", "B")] {
        let row = prepare_import(ExcelImportRequestApi {
            input_path: fixtures
                .join(format!("review25-{file}.xlsx"))
                .to_string_lossy()
                .into_owned(),
            sheet_name: None,
        })
        .unwrap()
        .analysis
        .rows
        .remove(0);
        assert!(row.field_column_review.is_some(), "{file}");
        assert_eq!(row.answer, answer, "{file}");
        if answer.is_empty() {
            assert!(row.answer_review_required);
        } else {
            assert_eq!(row.options[1], "界面显示…（内容已截断），请重试");
        }
    }
}

#[test]
fn unresolved_truncation_requires_review_independent_of_the_question_wording() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for (name, retain_source) in [
        ("removed-id", false),
        ("subject-alias", false),
        ("uuid-as-source", true),
        ("external-instruction", true),
        ("external-important", true),
    ] {
        let row = prepare_import(ExcelImportRequestApi {
            input_path: fixtures
                .join(format!("review24-{name}.xlsx"))
                .to_string_lossy()
                .into_owned(),
            sheet_name: None,
        })
        .unwrap()
        .analysis
        .rows
        .remove(0);
        assert!(row.field_column_review.is_some(), "{name}");
        assert_eq!(
            row.options[1].ends_with("…（内容已截断）"),
            retain_source,
            "{name}"
        );
        assert_eq!(row.answer, if retain_source { "B" } else { "" }, "{name}");
    }
}

#[test]
fn historical_truncation_checks_the_cell_boundary_even_with_renamed_headers() {
    let read = |path: PathBuf| {
        prepare_import(ExcelImportRequestApi {
            input_path: path.to_string_lossy().into_owned(),
            sheet_name: None,
        })
        .unwrap()
        .analysis
        .rows
    };
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for name in [
        "v010107-truncated-choices.xlsx",
        "legacy-truncated-dedicated.xlsx",
        "legacy-truncated-renamed-usage.xlsx",
        "legacy-truncated-edited.xlsx",
        "legacy-short-truncation.xlsx",
        "legacy-sheet-in-new-workbook.xlsx",
        "inline-tail.xlsx",
        "resaved.xlsx",
        "excel-remove-id.xlsx",
        "review24-removed-usage.xlsx",
    ] {
        let row = read(fixtures.join(name)).remove(0);
        assert!(
            row.option_review_required && row.answer_review_required && row.answer.is_empty(),
            "expected manual review for {name}"
        );
        assert!(row.field_column_review.unwrap().contains("补齐选项"));
        assert!(row.source_option_text.unwrap().contains("…（内容已截断）"));
        assert!(row.options.iter().all(|o| !o.ends_with("…（内容已截断）")));
    }
    let external = read(fixtures.join("external-literal.xlsx")).remove(0);
    assert!(
        external
            .field_column_review
            .as_deref()
            .unwrap()
            .contains("保留")
    );
    assert!(!external.option_review_required && !external.answer_review_required);
    assert!(
        external
            .options
            .last()
            .unwrap()
            .ends_with("…（内容已截断）")
    );
    let literal = read(fixtures.join("external-literal-placeholder.xlsx")).remove(0);
    assert_eq!(literal.answer, "（未填写）");
    assert_eq!(literal.explanation, "(未填写)。");
    let types = read(fixtures.join("equivalent-type-columns.xlsx"));
    assert!(types.iter().all(|row| !row.question_type.is_empty()
        && row.type_column_conflict.is_none()
        && row.field_column_review.is_none()));
    let root = std::env::temp_dir().join(format!("tkup-excel-suffix-{}", Uuid::now_v7()));
    fs::create_dir(&root).unwrap();
    let path = root.join("current.xlsx");
    let mut question = exported_question();
    let suffix = "…（内容已截断）";
    for answer in [
        format!("系统显示{suffix}"),
        format!(
            "{}{suffix}",
            "x".repeat(MAX_CELL_CHARS - suffix.chars().count())
        ),
    ] {
        question.answer = rich(&answer);
        write_xlsx_archive(
            File::create(&path).unwrap(),
            std::slice::from_ref(&question),
            MAX_TEMPLATE_BYTES,
        )
        .unwrap();
        let row = read(path.clone()).remove(0);
        assert!(!row.answer_review_required);
        assert_eq!(row.answer, answer);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn long_excel_fields_fail_with_row_and_field_but_exact_limit_round_trips() {
    for label in ["题干", "答案", "解析"] {
        let mut q = exported_question();
        let root = std::env::temp_dir().join(format!("tkup-excel-limit-{}", Uuid::now_v7()));
        fs::create_dir(&root).unwrap();
        let path = root.join("sheet.xlsx");
        for length in [32767, 32768] {
            let long = rich(&"x".repeat(length));
            match label {
                "题干" => q.stem = long,
                "答案" => q.answer = long,
                _ => q.explanation = long,
            }
            let result = super::super::question_bank_export::write_xlsx_archive(
                File::create(&path).unwrap(),
                std::slice::from_ref(&q),
                8 * 1024 * 1024,
            );
            if length == 32767 {
                result.unwrap();
                let row = prepare_import(ExcelImportRequestApi {
                    input_path: path.to_string_lossy().into_owned(),
                    sheet_name: None,
                })
                .unwrap()
                .analysis
                .rows
                .remove(0);
                assert_eq!(
                    match label {
                        "题干" => row.stem,
                        "答案" => row.answer,
                        _ => row.explanation,
                    }
                    .len(),
                    length
                );
            } else {
                let error = result.unwrap_err().message;
                assert!(
                    error.contains("第 2 行") && error.contains(label),
                    "{error}"
                );
            }
        }
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
}

#[test]
fn common_third_party_header_aliases_are_mapped() {
    let row = [
        "题型",
        "题干内容",
        "题目解析",
        "正确答案",
        "选项 A",
        "B选项",
        "标签名称",
    ]
    .into_iter()
    .map(|value| Data::String(value.to_owned()))
    .collect::<Vec<_>>();

    let mapping = HeaderMapping::from_row(&row);
    assert!(mapping.is_complete());
    assert_eq!(mapping.question_type, [0]);
    assert_eq!(mapping.stem, [1]);
    assert_eq!(mapping.explanation, [2]);
    assert_eq!(mapping.answer, [3]);
    assert_eq!(mapping.option_columns, [('A', 4), ('B', 5)]);
    assert_eq!(mapping.tags, [6]);
}

#[test]
fn exported_option_cells_round_trip_without_reinterpreting_their_text() {
    let output = std::env::temp_dir().join(format!("option-fidelity-{}.xlsx", Uuid::now_v7()));
    let mut question = exported_question();
    let texts = [
        "x²",
        "x2",
        "  第一段\nB cells form antibodies.\n\nC. 第二段  ",
        "H₂O\r\n① <&>",
        "Ａ．原文 _x0041_ _x000D_ _x005F_ 😀",
    ];
    question.options = texts
        .iter()
        .enumerate()
        .map(|(i, text)| QuestionOptionApi {
            id: Uuid::now_v7().to_string(),
            position: i as u32,
            content: rich(text),
        })
        .collect();
    let short = exported_question();
    write_xlsx_archive(
        File::create_new(&output).unwrap(),
        &[question, short],
        8 * 1024 * 1024,
    )
    .unwrap();
    let parsed = prepare_import(ExcelImportRequestApi {
        input_path: output.to_string_lossy().into_owned(),
        sheet_name: None,
    })
    .unwrap();
    fs::remove_file(output).unwrap();
    assert_eq!(parsed.analysis.rows[0].options, texts);
    assert!(!parsed.analysis.rows[0].option_review_required);
    assert_eq!(parsed.analysis.rows[1].options, ["可以", "不可以"]);
}

#[test]
fn bare_labels_do_not_silently_split_a_terminal_quotation() {
    let (options, review) =
        parse_combined_options("A 以上皆非\nB 文件记录原文如下\nC 2024 年修订稿");
    assert!(review);
    assert_eq!(options, ["以上皆非", "文件记录原文如下\nC 2024 年修订稿"]);
}

#[test]
fn marked_options_round_trip_and_flattened_workbooks_require_review() {
    let output = std::env::temp_dir().join(format!("tk-marks-{}.xlsx", Uuid::now_v7()));
    let mut q = exported_question();
    for (option, tag) in q.options.iter_mut().zip(["sup", "sub"]) {
        option.content = rich("x2");
        option.content.html = format!("<p>x<{tag}>2</{tag}></p>");
    }
    write_xlsx_archive(File::create_new(&output).unwrap(), &[q], 1024 * 1024).unwrap();
    let read = |path: &Path| {
        prepare_import(ExcelImportRequestApi {
            input_path: path.to_string_lossy().into_owned(),
            sheet_name: None,
        })
        .unwrap()
        .analysis
        .rows
        .remove(0)
    };
    let row = read(&output);
    fs::remove_file(&output).unwrap();
    assert_eq!(row.options, ["x²", "x₂"]);
    assert!(!row.option_review_required);
    let old = read(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/legacy-flattened-options.xlsx"),
    );
    assert_eq!(old.options, ["x2", "x2"]);
    assert!(old.option_review_required);
    assert!(old.source_option_text.unwrap().contains("B. x2"));
}

#[test]
fn legacy_export_preserves_superscripts_and_retains_ambiguous_lines_for_review() {
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/excel-legacy-option-text.xlsx");
    let parsed = prepare_import(ExcelImportRequestApi {
        input_path: file.to_string_lossy().into_owned(),
        sheet_name: None,
    })
    .unwrap();
    assert_eq!(parsed.analysis.rows[0].options, ["x²", "x2"]);
    assert!(!parsed.analysis.rows[0].option_review_required);
    assert_eq!(
        parsed.analysis.rows[1].options,
        ["第一段\nB cells form antibodies.", "另一个选项"]
    );
    assert!(parsed.analysis.rows[1].option_review_required);
    assert!(parsed.analysis.warnings.iter().any(|w| w.contains("核对")));
    assert_eq!(
        parse_combined_options("Ａ．x²\nＢ．y₃\nＢ．原文").0,
        ["x²", "y₃\nＢ．原文"]
    );
    assert!(parse_combined_options("Ａ．x²\nＢ．y₃\nＢ．原文").1);
    assert_eq!(
        parse_combined_options("A. 抗体\nB cells form antibodies.\nC. 项目  "),
        (
            vec![
                "抗体\nB cells form antibodies.".into(),
                String::new(),
                "项目  ".into()
            ],
            true
        )
    );
}

#[test]
fn legacy_terminal_initial_and_reordered_english_keep_the_original_answer() {
    let read = |name| {
        let input = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        prepare_import(ExcelImportRequestApi {
            input_path: input.to_string_lossy().into_owned(),
            sheet_name: None,
        })
        .unwrap()
        .analysis
    };
    let terminal = read("excel-legacy-terminal.xlsx");
    assert_eq!(
        terminal.rows[0].options,
        [
            "Short response",
            "The statement was made by\nC. Lewis in 1942."
        ]
    );
    assert!(terminal.rows[0].option_review_required);
    assert_eq!(terminal.rows[0].answer, "B");
    assert_eq!(
        terminal.rows[0].source_option_text.as_deref(),
        Some("A. Short response\nB. The statement was made by\nC. Lewis in 1942.")
    );
    let reordered = read("excel-legacy-english-rows.xlsx");
    assert_eq!(reordered.rows[3].options, ["Apple", "Banana", "Cherry"]);
    assert!(reordered.rows[3].option_review_required);
    assert_eq!(reordered.rows[3].answer, "C");
    assert_eq!(
        parse_combined_options("A. Apple\nB. Banana\nC. Cherry").0,
        ["Apple", "Banana", "Cherry"]
    );
    assert_eq!(
        parse_combined_options(
            "A. First choice\nB. Second choice\nC. Third choice\nD. Final choice"
        ),
        (
            vec![
                "First choice".into(),
                "Second choice".into(),
                "Third choice".into(),
                "Final choice".into()
            ],
            true
        )
    );
}

#[test]
fn duplicate_tag_aliases_preserve_all_nonempty_sources_and_allow_new_names() {
    for (file, expected, candidate) in [
        ("repeat-json.xlsx", "重点", None),
        ("repeat-legacy.xlsx", "重点", Some("古文")),
        ("legacy-unknown.xlsx", "重点", Some("新课程标签")),
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(file);
        let parsed = prepare_import(ExcelImportRequestApi {
            input_path: path.to_string_lossy().into_owned(),
            sheet_name: None,
        })
        .unwrap();
        let row = &parsed.analysis.rows[0];
        assert_eq!(row.tag_names, [expected], "{file}");
        assert_eq!(row.tag_column_review.is_some(), candidate.is_some());
        if let Some(name) = candidate {
            assert_eq!(row.tag_sources.len(), 2);
            assert_ne!(row.tag_sources[0].label, row.tag_sources[1].label);
            assert!(row.tag_sources.iter().any(|s| s.names == [name]));
            assert!(row.tag_column_review.as_ref().unwrap().contains(name));
        }
    }
}

#[test]
fn mixed_tag_columns_use_the_values_in_each_row() {
    for (filename, needs_review) in [
        ("tag-mixed-blank.xlsx", false),
        ("tag-mixed-agree.xlsx", false),
        ("tag-mixed-conflict.xlsx", true),
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(filename);
        let parsed = prepare_import(ExcelImportRequestApi {
            input_path: path.to_string_lossy().into_owned(),
            sheet_name: None,
        })
        .unwrap();
        let row = &parsed.analysis.rows[0];
        assert_eq!(row.tag_column_review.is_some(), needs_review, "{filename}");
        if let Some(source) = &row.tag_column_review {
            assert!(source.contains("标签　") && source.contains("标签（JSON）　"));
        } else {
            assert_eq!(row.tag_names, ["重点"]);
        }
    }
}

#[test]
fn historical_quoted_numbers_require_review_and_color_choices_are_independent_of_the_key() {
    let read = |file| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(file);
        prepare_import(ExcelImportRequestApi {
            input_path: path.to_string_lossy().into_owned(),
            sheet_name: None,
        })
        .unwrap()
        .analysis
    };
    for (filename, quote) in [
        ("excel-legacy-quoted-comma.xlsx", "C、2024 年修订稿"),
        ("excel-legacy-quoted-bracket.xlsx", "C) 2024 年修订稿"),
    ] {
        let imported = read(filename);
        let row = &imported.rows[0];
        assert_eq!(
            row.options,
            ["以上皆非".to_owned(), format!("文件记录原文如下\n{quote}")]
        );
        assert!(row.option_review_required && !imported.warnings.is_empty());
        assert!(row.source_option_text.as_deref().unwrap().ends_with(quote));
    }
    let tags = read("excel-legacy-tag-boundary.xlsx");
    assert_eq!(tags.rows[0].legacy_tag_text.as_deref(), Some("古文、诗词"));
    assert_eq!(tags.rows[0].tag_names, ["古文", "诗词"]);
    assert!(parse_combined_options("A. 文献记录如下\nB、2024 年说明").1);
    assert!(!parse_combined_options("Ａ）甲\nB)乙").1);
    let quoted = read("excel-legacy-quoted-number.xlsx");
    let row = &quoted.rows[0];
    assert_eq!(
        row.options,
        ["以上皆非", "文件记录原文如下\nC. 2024 年修订稿"]
    );
    assert_eq!(row.answer, "B");
    assert!(row.option_review_required && !quoted.warnings.is_empty());
    assert_eq!(
        row.source_option_text.as_deref(),
        Some("A. 以上皆非\nB. 文件记录原文如下\nC. 2024 年修订稿")
    );
    let chinese = parse_combined_options("A. 甲\nB. 原始记录\nC. 附录二");
    assert!(chinese.1);
    let colors = read("excel-legacy-three-colors.xlsx");
    assert_eq!(colors.rows[0].answer, "A");
    assert_eq!(colors.rows[0].options, ["Red", "Black", "Dark green"]);
    assert!(colors.rows[0].option_review_required);
    assert_eq!(
        parse_combined_options("A. Red\nB. Black\nC. It is dark green.").0,
        ["Red", "Black", "It is dark green."]
    );
}

#[test]
fn tag_formats_keep_their_own_boundaries_and_invalid_json_identifies_the_row() {
    let mapping = |headers: &[&str]| {
        HeaderMapping::from_row(
            &headers
                .iter()
                .map(|s| Data::String((*s).into()))
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        mapping(&["标签"]).tag_names("甲,乙;丙", "", 2).unwrap(),
        ["甲", "乙", "丙"]
    );
    assert_eq!(
        mapping(&["题目ID", "最近使用", "标签"])
            .tag_names("语文,写作、数学", "", 2)
            .unwrap(),
        ["语文,写作", "数学"]
    );
    let modern = mapping(&[TAG_LIST_HEADER]);
    assert!(modern.tag_names("重点", "[]", 2).unwrap().is_empty());
    assert_eq!(
        modern
            .tag_names("", r#"["语文、写作","引号\"","语文、写作"]"#, 3)
            .unwrap(),
        ["语文、写作", "引号\""]
    );
    assert!(
        modern
            .tag_names("", "语文,写作", 9)
            .unwrap_err()
            .message
            .contains("第 9 行")
    );
}

#[test]
fn excel_roundtrip_preserves_content_whitespace_and_short_literal_receipts() {
    let path = std::env::temp_dir().join(format!("excel-source-{}.xlsx", Uuid::now_v7()));
    let mut question = exported_question();
    question.options.clear();
    question.question_type_name = Some("简答题".into());
    question.stem = rich("    if x:  ");
    question.answer = rich("    print(x)");
    question.explanation = rich("故意引用…（内容已截断）");
    write_xlsx_archive(
        File::create_new(&path).unwrap(),
        &[question],
        8 * 1024 * 1024,
    )
    .unwrap();
    let data = prepare_import(ExcelImportRequestApi {
        input_path: path.to_string_lossy().into_owned(),
        sheet_name: None,
    })
    .unwrap();
    fs::remove_file(path).unwrap();
    let row = &data.analysis.rows[0];
    assert_eq!(row.stem, "    if x:  ");
    assert_eq!(row.answer, "    print(x)");
    assert_eq!(row.explanation, "故意引用…（内容已截断）");
    assert!(row.field_column_review.is_none());
}

#[test]
fn current_workbook_preserves_literal_placeholder_answers_and_tag_boundaries() {
    let path = std::env::temp_dir().join(format!("literal-and-tags-{}.xlsx", Uuid::now_v7()));
    let mut question = exported_question();
    question.options.clear();
    question.question_type = "short_answer".into();
    question.question_type_name = Some("简答题".into());
    question.answer = rich("（未填写）");
    question.explanation = rich("(未填写)。");
    let sample = question.tags[0].clone();
    let names = ["语文,写作", "章、节", "引号\"与分号;", "多\n行"];
    question.tags = names
        .iter()
        .map(|name| TagApi {
            id: Uuid::now_v7().to_string(),
            name: (*name).into(),
            ..sample.clone()
        })
        .collect();
    write_xlsx_archive(
        File::create_new(&path).unwrap(),
        &[question],
        8 * 1024 * 1024,
    )
    .unwrap();
    let file = prepare_import(ExcelImportRequestApi {
        input_path: path.to_string_lossy().into_owned(),
        sheet_name: None,
    })
    .unwrap();
    fs::remove_file(path).unwrap();
    let row = &file.analysis.rows[0];
    assert_eq!(row.answer, "（未填写）");
    assert_eq!(row.explanation, "(未填写)。");
    assert_eq!(row.tag_names, names);
}

#[test]
fn legacy_dotted_initials_stay_with_their_option_and_require_review() {
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/excel-legacy-initials.xlsx");
    let prepared = prepare_import(ExcelImportRequestApi {
        input_path: file.to_string_lossy().into_owned(),
        sheet_name: None,
    })
    .unwrap();
    let row = &prepared.analysis.rows[0];
    assert_eq!(
        row.options,
        ["First paragraph\nC. Lewis wrote the story.", "Other choice"]
    );
    assert_eq!(row.answer, "A");
    assert!(row.option_review_required);
    assert!(
        prepared
            .analysis
            .warnings
            .iter()
            .any(|w| w.contains("核对"))
    );
    let (unordered, review) = parse_combined_options("A. 甲\nC. 丙\nB. 乙");
    assert_eq!(unordered, ["甲", "乙", "丙"]);
    assert!(review);
    for line in [
        "C. S. Lewis wrote this.",
        "C. Émile wrote this.",
        "C. I agree.",
    ] {
        assert_eq!(
            parse_combined_options(&format!("A. Intro\n{line}\nB. End")),
            (vec![format!("Intro\n{line}"), "End".into()], true)
        );
    }
    assert_eq!(
        parse_combined_options("A. Intro\nB. Jones wrote it.\nB. End"),
        (vec!["Intro\nB. Jones wrote it.".into(), "End".into()], true)
    );
}

#[test]
fn current_excel_export_can_be_read_back_as_one_question() {
    let root = std::env::temp_dir().join(format!("zhitiku-xlsx-roundtrip-{}", Uuid::now_v7()));
    fs::create_dir(&root).unwrap();
    let output = root.join("题库导出.xlsx");
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&output)
        .unwrap();
    let mut question = exported_question();
    question.unit_id = Some(Uuid::now_v7().to_string());
    question.unit_name = Some("导出单元".to_owned());
    write_xlsx_archive(file, &[question], 8 * 1024 * 1024).unwrap();

    let prepared = prepare_import(ExcelImportRequestApi {
        input_path: output.to_string_lossy().into_owned(),
        sheet_name: Some("题库".to_owned()),
    })
    .unwrap();
    assert_eq!(prepared.analysis.rows.len(), 1);
    let row = &prepared.analysis.rows[0];
    assert_eq!(row.question_type, "单选题");
    assert_eq!(row.stem, "Excel 导出后能否重新导入？");
    assert_eq!(row.options, ["可以", "不可以"]);
    assert_eq!(row.answer, "A");
    assert_eq!(row.explanation, "当前导出格式应与导入格式兼容。");
    assert_eq!(row.tag_names, ["基础"]);
    assert_eq!(row.unit_name.as_deref(), Some("导出单元"));

    fs::remove_file(output).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn sparse_extreme_coordinates_do_not_oom_and_wide_columns_fail_fast() {
    let make_xlsx = |sheet: &str| -> PathBuf {
        let path = std::env::temp_dir().join(format!("zhitiku-sparse-{}.xlsx", Uuid::now_v7()));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        for (name, body) in [
            (
                "[Content_Types].xml",
                r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="题库" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            ("xl/worksheets/sheet1.xml", sheet),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    };

    // 极端稀疏行号（第 1 行表头 + 第 1048576 行数据）在流式稀疏读取下应瞬时完成且行号精确
    let sparse_row_sheet = r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="A1:C1048576"/><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>题型</t></is></c><c r="B1" t="inlineStr"><is><t>题干</t></is></c><c r="C1" t="inlineStr"><is><t>答案</t></is></c></row><row r="1048576"><c r="A1048576" t="inlineStr"><is><t>简答题</t></is></c><c r="B1048576" t="inlineStr"><is><t>稀疏末行</t></is></c><c r="C1048576" t="inlineStr"><is><t>答</t></is></c></row></sheetData></worksheet>"#;
    let sparse_path = make_xlsx(sparse_row_sheet);
    let prepared = prepare_import(ExcelImportRequestApi {
        input_path: sparse_path.to_string_lossy().into_owned(),
        sheet_name: None,
    })
    .unwrap();
    fs::remove_file(sparse_path).unwrap();
    assert_eq!(prepared.analysis.rows.len(), 1);
    assert_eq!(prepared.analysis.rows[0].row_number, 1_048_576);
    assert_eq!(prepared.analysis.rows[0].stem, "稀疏末行");

    // 远端列 XFD1 超过 128 列，流式读取应立即拒绝且零大矩阵分配
    let wide_col_sheet = r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="A1:XFD1048576"/><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>题型</t></is></c><c r="XFD1" t="inlineStr"><is><t>远端列</t></is></c></row></sheetData></worksheet>"#;
    let wide_path = make_xlsx(wide_col_sheet);
    let err = prepare_import(ExcelImportRequestApi {
        input_path: wide_path.to_string_lossy().into_owned(),
        sheet_name: None,
    })
    .err()
    .expect("超宽列必须被立即拒绝");
    fs::remove_file(wide_path).unwrap();
    assert_eq!(err.code, "XLSX_TOO_MANY_COLUMNS");
}

#[test]
fn display_format_is_exact_bounded_and_never_emits_negative_zero_or_saturated_values() {
    // 大数超 2^53 必须返回 false 转人工复核，不得静默饱和
    for (input, fmt) in [
        (Data::Float(1e20), "0"),
        (Data::Float(6.02e23), "0.00"),
        (Data::Float(900719925474099.0), "0.00"),
        (Data::Float(1e14), "0%"),
        (Data::Float(0.99999999996), "0.00000000000"),
        (Data::Float(f64::NAN), "0.00"),
        (Data::Float(f64::INFINITY), "0"),
    ] {
        let mut value = input.clone();
        assert!(
            !apply_display_format(&mut value, Some(fmt)),
            "期望 {input:?} 配 {fmt:?} 转人工复核"
        );
        match (&value, &input) {
            (Data::Float(actual), Data::Float(expected)) if expected.is_nan() => {
                assert!(actual.is_nan());
            }
            _ => assert_eq!(value, input),
        }
    }

    // Data::Int 达到或超过 2^53、超 Excel 15 位有效数字上限及超过 10 位小数掩码必须返回 false 转人工复核，与浮点精确边界一致
    for (input, fmt) in [
        (Data::Int(9_007_199_254_740_991), "0"),
        (Data::Int(9_007_199_254_740_992), "0"),
        (Data::Int(9_007_199_254_740_993), "0"),
        (Data::Int(-9_007_199_254_740_992), "0"),
        (Data::Int(90_071_992_547_410), "0%"),
        (Data::Int(9_007_199_254_740_993), "0.00%"),
        (Data::Int(1), "0.00000000000"),
        (Data::Int(42), "0.00000000000%"),
    ] {
        let mut value = input.clone();
        assert!(
            !apply_display_format(&mut value, Some(fmt)),
            "期望 {input:?} 配 {fmt:?} 转人工复核"
        );
        assert_eq!(value, input);
    }

    // Data::Int 精确边界内（< 2^53 且剥离尾随零后 <= 15 位有效数字，以及 10 位小数上限）正常格式化
    let mut max_exact_int = Data::Int(9_007_199_254_740_990);
    assert!(apply_display_format(&mut max_exact_int, Some("0")));
    assert_eq!(max_exact_int, Data::String("9007199254740990".into()));

    let mut int_ten_decimals = Data::Int(1);
    assert!(apply_display_format(
        &mut int_ten_decimals,
        Some("0.0000000000")
    ));
    assert_eq!(int_ten_decimals, Data::String("1.0000000000".into()));

    // 舍入归零的负值绝不得输出负号
    let mut neg_small = Data::Float(-0.004);
    assert!(apply_display_format(&mut neg_small, Some("0.00")));
    assert_eq!(neg_small, Data::String("0.00".into()));

    let mut neg_pct = Data::Float(-0.0001);
    assert!(apply_display_format(&mut neg_pct, Some("0%")));
    assert_eq!(neg_pct, Data::String("0%".into()));

    let mut neg_zero = Data::Float(-0.0);
    assert!(apply_display_format(&mut neg_zero, Some("0.00")));
    assert_eq!(neg_zero, Data::String("0.00".into()));

    // 常见合法格式与 10 位小数进位精确处理
    let mut half = Data::Float(0.5);
    assert!(apply_display_format(&mut half, Some("0%")));
    assert_eq!(half, Data::String("50%".into()));

    let mut padded = Data::Int(1);
    assert!(apply_display_format(&mut padded, Some("000")));
    assert_eq!(padded, Data::String("001".into()));

    let mut neg_padded = Data::Int(-7);
    assert!(apply_display_format(&mut neg_padded, Some("000")));
    assert_eq!(neg_padded, Data::String("-007".into()));

    let mut ten_decimals = Data::Float(0.99999999996);
    assert!(apply_display_format(
        &mut ten_decimals,
        Some("0.0000000000")
    ));
    assert_eq!(ten_decimals, Data::String("1.0000000000".into()));
}

#[test]
fn unmapped_builtin_num_fmt_id_does_not_pass_as_general() {
    let mut num = Data::Int(100);
    assert!(!apply_display_format_with_id(
        &mut num,
        Some("General"),
        Some(5)
    ));
    assert!(apply_display_format_with_id(
        &mut num,
        Some("General"),
        Some(0)
    ));

    // 构造真实 xlsx：style 1 使用 numFmtId=31（中文内置日期格式），style 2 使用 numFmtId=5（内置货币格式）
    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="1"><font/></fonts>
  <fills count="1"><fill/></fills>
  <borders count="1"><border/></borders>
  <cellXfs count="3">
<xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
<xf numFmtId="31" fontId="0" fillId="0" borderId="0" applyNumberFormat="1"/>
<xf numFmtId="5" fontId="0" fillId="0" borderId="0" applyNumberFormat="1"/>
  </cellXfs>
</styleSheet>"#;
    let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
<row r="1">
  <c r="A1" t="inlineStr"><is><t>题型</t></is></c>
  <c r="B1" t="inlineStr"><is><t>题干</t></is></c>
  <c r="C1" t="inlineStr"><is><t>答案</t></is></c>
</row>
<row r="2">
  <c r="A2" t="inlineStr"><is><t>简答题</t></is></c>
  <c r="B2" s="1"><v>45000</v></c>
  <c r="C2" s="2"><v>128</v></c>
</row>
  </sheetData>
</worksheet>"#;
    let path = std::env::temp_dir().join(format!("zhitiku-numfmtid-{}.xlsx", Uuid::now_v7()));
    {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        for (name, body) in [
            (
                "[Content_Types].xml",
                r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="题库" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
            ),
            ("xl/styles.xml", styles_xml),
            ("xl/worksheets/sheet1.xml", sheet_xml),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    let prepared = prepare_import(ExcelImportRequestApi {
        input_path: path.to_string_lossy().into_owned(),
        sheet_name: None,
    })
    .unwrap();
    fs::remove_file(path).unwrap();
    let review = prepared.analysis.rows[0]
        .field_column_review
        .as_deref()
        .expect("未映射的内置 numFmtId 必须生成复核告警");
    assert!(review.contains("内置日期格式 #31"), "{review}");
    assert!(review.contains("内置格式 #5"), "{review}");
}

#[test]
fn empty_cells_and_formula_scan_respect_hard_scan_limits() {
    let build_xlsx_bytes = |sheet: &str| -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let options = SimpleFileOptions::default();
            for (name, body) in [
                (
                    "[Content_Types].xml",
                    r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
                ),
                (
                    "_rels/.rels",
                    r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
                ),
                (
                    "xl/workbook.xml",
                    r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="题库" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
                ),
                (
                    "xl/_rels/workbook.xml.rels",
                    r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
                ),
                ("xl/worksheets/sheet1.xml", sheet),
            ] {
                zip.start_file(name, options).unwrap();
                zip.write_all(body.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        cursor.into_inner()
    };

    // 10 个空单元格 + 1 个非空单元格：max_raw_cells=5 时必须被拦截，不得借 Data::Empty 绕过
    let mut empty_cells = String::new();
    for row in 1..=10 {
        empty_cells.push_str(&format!(r#"<row r="{row}"><c r="A{row}"/></row>"#));
    }
    empty_cells.push_str(r#"<row r="11"><c r="A11" t="inlineStr"><is><t>ok</t></is></c></row>"#);
    let sheet = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{empty_cells}</sheetData></worksheet>"#
    );
    let bytes = build_xlsx_bytes(&sheet);
    let mut workbook = open_xlsx(&bytes).unwrap();
    let err = scan_worksheet_with_limits(
        &mut workbook,
        "题库",
        &super::super::tasks::Context::default(),
        5,
        100,
        100,
    )
    .err()
    .expect("大量空单元格超过 raw 上限时必须拒绝");
    assert_eq!(err.code, "XLSX_TOO_MANY_CELLS");

    // 公式扫描阶段同样受独立上限保护
    let formula_sheet = r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><f>1+1</f><v>2</v></c><c r="B1"><f>2+2</f><v>4</v></c><c r="C1"><f>3+3</f><v>6</v></c></row></sheetData></worksheet>"#;
    let formula_bytes = build_xlsx_bytes(formula_sheet);
    let mut workbook = open_xlsx(&formula_bytes).unwrap();
    let err = scan_worksheet_with_limits(
        &mut workbook,
        "题库",
        &super::super::tasks::Context::default(),
        100,
        100,
        2,
    )
    .err()
    .expect("formula_scan 超过上限时必须拒绝");
    assert_eq!(err.code, "XLSX_TOO_MANY_CELLS");
}

#[test]
fn decimal_float_rounding_avoids_binary_representation_drift() {
    for (input, fmt, expected) in [
        (0.145, "0%", "15%"),
        (1.005, "0.00", "1.01"),
        (2.675, "0.00", "2.68"),
        (-0.004, "0.00", "0.00"),
        (-0.005, "0.00", "-0.01"),
        (-0.145, "0%", "-15%"),
        (0.00001, "0.00000", "0.00001"),
    ] {
        let mut value = Data::Float(input);
        assert!(
            apply_display_format(&mut value, Some(fmt)),
            "期望 {input} 配 {fmt} 精确格式化成功"
        );
        assert_eq!(value, Data::String(expected.to_owned()));
    }

    // 支持科学计数法字符串解析
    assert_eq!(
        parse_decimal_float("1.45e-1"),
        Some((false, vec![1, 4, 5], -3))
    );
    assert_eq!(parse_decimal_float("-2.5E+3"), Some((true, vec![2, 5], 2)));

    // 超过 15 位有效数字转人工复核
    let mut high_precision = Data::Float(0.1 + 0.2);
    assert!(!apply_display_format(&mut high_precision, Some("0.00")));
}

#[test]
fn custom_general_num_fmt_id_is_allowed_and_iso_temporal_types_require_review() {
    assert!(!is_unmapped_general_format(Some("General"), Some(0)));
    assert!(is_unmapped_general_format(Some("General"), Some(1)));
    assert!(is_unmapped_general_format(Some("General"), Some(163)));
    assert!(!is_unmapped_general_format(Some("General"), Some(164)));
    assert!(!is_unmapped_general_format(Some("General"), Some(200)));

    let mut custom_general = Data::Int(42);
    assert!(apply_display_format_with_id(
        &mut custom_general,
        Some("General"),
        Some(164)
    ));
    assert_eq!(custom_general, Data::Int(42));

    let mut builtin_unmapped = Data::Int(42);
    assert!(!apply_display_format_with_id(
        &mut builtin_unmapped,
        Some("General"),
        Some(163)
    ));

    let mut iso_dt = Data::DateTimeIso("2026-11-28T08:00:00".to_owned());
    assert!(!apply_display_format_with_id(
        &mut iso_dt,
        Some("General"),
        Some(0)
    ));

    let mut iso_dur = Data::DurationIso("PT1H30M".to_owned());
    assert!(!apply_display_format_with_id(
        &mut iso_dur,
        Some("General"),
        Some(0)
    ));
}

#[test]
fn preflight_archive_rejects_exact_duplicate_worksheet_entries() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default();
        for (name, body) in [
            ("[Content_Types].xml", b"<Types/>".as_slice()),
            ("xl/workbook.xml", b"<workbook/>".as_slice()),
            (
                "xl/worksheets/sheet1.xml",
                b"<worksheet><v>1</v></worksheet>".as_slice(),
            ),
            (
                "xl/worksheets/sheet2.xml",
                b"<worksheet><v>2</v></worksheet>".as_slice(),
            ),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(body).unwrap();
        }
        zip.finish().unwrap();
    }
    let mut bytes = cursor.into_inner();
    let from = b"xl/worksheets/sheet2.xml";
    let to = b"xl/worksheets/sheet1.xml";
    let offsets = bytes
        .windows(from.len())
        .enumerate()
        .filter_map(|(pos, w)| (w == from).then_some(pos))
        .collect::<Vec<_>>();
    assert_eq!(offsets.len(), 2);
    for pos in offsets {
        bytes[pos..pos + to.len()].copy_from_slice(to);
    }

    let err = preflight_archive(&bytes).expect_err("精确同名重复 sheet1.xml 必须被拒绝");
    assert_eq!(err.code, "XLSX_ARCHIVE_DUPLICATE_PART");
}

#[test]
fn preflight_archive_rejects_case_collision_symlink_prepended_and_accepts_uppercase_required_parts()
{
    let build_zip = |entries: &[(&str, &[u8])]| -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let options = SimpleFileOptions::default();
            for (name, body) in entries {
                zip.start_file(*name, options).unwrap();
                zip.write_all(body).unwrap();
            }
            zip.finish().unwrap();
        }
        cursor.into_inner()
    };

    // 1. ASCII 大小写冲突部件名必须被拒绝
    let case_conflict = build_zip(&[
        ("[Content_Types].xml", b"<Types/>"),
        ("xl/workbook.xml", b"<workbook/>"),
        ("xl/worksheets/sheet1.xml", b"<worksheet/>"),
        ("xl/worksheets/Sheet1.xml", b"<worksheet/>"),
    ]);
    let err = preflight_archive(&case_conflict).expect_err("ASCII 大小写冲突部件名必须被拒绝");
    assert_eq!(err.code, "XLSX_ARCHIVE_DUPLICATE_PART");

    // 2. 包含符号链接条目必须被拒绝
    let symlink_bytes = {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let options = SimpleFileOptions::default();
            zip.start_file("[Content_Types].xml", options).unwrap();
            zip.write_all(b"<Types/>").unwrap();
            zip.start_file("xl/workbook.xml", options).unwrap();
            zip.write_all(b"<workbook/>").unwrap();
            zip.add_symlink("xl/link.xml", "/etc/passwd", options)
                .unwrap();
            zip.finish().unwrap();
        }
        cursor.into_inner()
    };
    let err = preflight_archive(&symlink_bytes).expect_err("符号链接条目必须被拒绝");
    assert_eq!(err.code, "XLSX_ARCHIVE_SYMLINK_PART");

    // 3. 合法大写必选部件与大小写变体 docProps/app.xml 应通过预检且正确识别导出格式
    let valid_v2_digest = "v2:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let uppercase_required = build_zip(&[
        ("[CONTENT_TYPES].XML", b"<Types/>"),
        ("XL/WORKBOOK.XML", b"<workbook/>"),
        (
            "DOCPROPS/APP.XML",
            format!("<Properties><Application>{LOSSLESS_EXPORT_APP}</Application></Properties>")
                .as_bytes(),
        ),
        (
            "XL/TKUP-LITERAL-DIGESTS.TXT",
            format!("{valid_v2_digest}\n").as_bytes(),
        ),
    ]);
    preflight_archive(&uppercase_required).expect("合法大写必选部件应通过预检");
    assert_eq!(export_format(&uppercase_required), Some(2));
    assert!(literal_digests(&uppercase_required).contains(valid_v2_digest));

    // 4. 带前导字节的 xlsx 必须被严格拒收
    let mut prepended = b"STUB".to_vec();
    prepended.extend_from_slice(&uppercase_required);
    let err = preflight_archive(&prepended).expect_err("带前导数据的 xlsx 必须被拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");
}

#[test]
fn preflight_archive_rejects_zip_adjusted_zip32_and_zip64_polyglots() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default();
        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(b"<Types/>").unwrap();
        zip.start_file("xl/workbook.xml", options).unwrap();
        zip.write_all(b"<workbook/>").unwrap();
        zip.finish().unwrap();
    }
    let base = cursor.into_inner();
    let prefix = b"%PDF-1.7\nPOLYGLOT-XLSX\n";
    let shift_u32 = u32::try_from(prefix.len()).unwrap();
    let shift_u64 = prefix.len() as u64;

    let eocd_pos = (0..=base.len() - 22)
        .rev()
        .find(|&pos| {
            base[pos..pos + 4] == [0x50, 0x4b, 0x05, 0x06]
                && pos + 22 + usize::from(u16::from_le_bytes([base[pos + 20], base[pos + 21]]))
                    == base.len()
        })
        .expect("base xlsx must contain EOCD");
    let entry_count = usize::from(u16::from_le_bytes([
        base[eocd_pos + 10],
        base[eocd_pos + 11],
    ]));
    let orig_cd_size = usize::try_from(u32::from_le_bytes([
        base[eocd_pos + 12],
        base[eocd_pos + 13],
        base[eocd_pos + 14],
        base[eocd_pos + 15],
    ]))
    .unwrap();
    let orig_cd_offset = usize::try_from(u32::from_le_bytes([
        base[eocd_pos + 16],
        base[eocd_pos + 17],
        base[eocd_pos + 18],
        base[eocd_pos + 19],
    ]))
    .unwrap();

    // 1. ZIP32 偏移重算型 Polyglot（zip -A）
    let mut zip32_polyglot = Vec::with_capacity(prefix.len() + base.len());
    zip32_polyglot.extend_from_slice(prefix);
    zip32_polyglot.extend_from_slice(&base);
    let new_cd_offset = orig_cd_offset + prefix.len();
    let new_eocd_pos = eocd_pos + prefix.len();
    zip32_polyglot[new_eocd_pos + 16..new_eocd_pos + 20]
        .copy_from_slice(&u32::try_from(new_cd_offset).unwrap().to_le_bytes());
    let mut pos = new_cd_offset;
    for _ in 0..entry_count {
        let name_len = usize::from(u16::from_le_bytes([
            zip32_polyglot[pos + 28],
            zip32_polyglot[pos + 29],
        ]));
        let extra_len = usize::from(u16::from_le_bytes([
            zip32_polyglot[pos + 30],
            zip32_polyglot[pos + 31],
        ]));
        let comment_len = usize::from(u16::from_le_bytes([
            zip32_polyglot[pos + 32],
            zip32_polyglot[pos + 33],
        ]));
        let old_off = u32::from_le_bytes([
            zip32_polyglot[pos + 42],
            zip32_polyglot[pos + 43],
            zip32_polyglot[pos + 44],
            zip32_polyglot[pos + 45],
        ]);
        zip32_polyglot[pos + 42..pos + 46].copy_from_slice(&(old_off + shift_u32).to_le_bytes());
        pos += 46 + name_len + extra_len + comment_len;
    }
    assert_eq!(pos, new_eocd_pos);
    assert_eq!(
        ZipArchive::new(Cursor::new(&zip32_polyglot))
            .unwrap()
            .offset(),
        0
    );
    let err = preflight_archive(&zip32_polyglot)
        .expect_err("ZIP32 zip -A 偏移重算型 xlsx Polyglot 必须被拦截拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 2. ZIP64 Extra Field 0x0001 偏移重算型 Polyglot
    let mut zip64_polyglot = Vec::with_capacity(prefix.len() + base.len() + 256);
    zip64_polyglot.extend_from_slice(prefix);
    zip64_polyglot.extend_from_slice(&base[..orig_cd_offset]);
    let z64_cd_offset = zip64_polyglot.len() as u64;
    let mut src = orig_cd_offset;
    for _ in 0..entry_count {
        let mut header = [0u8; 46];
        header.copy_from_slice(&base[src..src + 46]);
        let comp = u64::from(u32::from_le_bytes([
            header[20], header[21], header[22], header[23],
        ]));
        let uncomp = u64::from(u32::from_le_bytes([
            header[24], header[25], header[26], header[27],
        ]));
        let name_len = usize::from(u16::from_le_bytes([header[28], header[29]]));
        let extra_len = usize::from(u16::from_le_bytes([header[30], header[31]]));
        let comment_len = usize::from(u16::from_le_bytes([header[32], header[33]]));
        let local_off = u64::from(u32::from_le_bytes([
            header[42], header[43], header[44], header[45],
        ])) + shift_u64;

        let name_start = src + 46;
        let extra_start = name_start + name_len;
        let comment_start = extra_start + extra_len;
        let next_src = comment_start + comment_len;

        let mut new_extra = base[extra_start..comment_start].to_vec();
        new_extra.extend_from_slice(&0x0001u16.to_le_bytes());
        new_extra.extend_from_slice(&24u16.to_le_bytes());
        new_extra.extend_from_slice(&uncomp.to_le_bytes());
        new_extra.extend_from_slice(&comp.to_le_bytes());
        new_extra.extend_from_slice(&local_off.to_le_bytes());

        header[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
        header[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
        header[30..32].copy_from_slice(&u16::try_from(new_extra.len()).unwrap().to_le_bytes());
        header[42..46].copy_from_slice(&u32::MAX.to_le_bytes());

        zip64_polyglot.extend_from_slice(&header);
        zip64_polyglot.extend_from_slice(&base[name_start..extra_start]);
        zip64_polyglot.extend_from_slice(&new_extra);
        zip64_polyglot.extend_from_slice(&base[comment_start..next_src]);
        src = next_src;
    }
    assert_eq!(src, orig_cd_offset + orig_cd_size);

    let z64_cd_size = zip64_polyglot.len() as u64 - z64_cd_offset;
    let z64_eocd_offset = zip64_polyglot.len() as u64;
    zip64_polyglot.extend_from_slice(&[0x50, 0x4b, 0x06, 0x06]);
    zip64_polyglot.extend_from_slice(&44u64.to_le_bytes());
    zip64_polyglot.extend_from_slice(&45u16.to_le_bytes());
    zip64_polyglot.extend_from_slice(&45u16.to_le_bytes());
    zip64_polyglot.extend_from_slice(&0u32.to_le_bytes());
    zip64_polyglot.extend_from_slice(&0u32.to_le_bytes());
    zip64_polyglot.extend_from_slice(&(entry_count as u64).to_le_bytes());
    zip64_polyglot.extend_from_slice(&(entry_count as u64).to_le_bytes());
    zip64_polyglot.extend_from_slice(&z64_cd_size.to_le_bytes());
    zip64_polyglot.extend_from_slice(&z64_cd_offset.to_le_bytes());

    zip64_polyglot.extend_from_slice(&[0x50, 0x4b, 0x06, 0x07]);
    zip64_polyglot.extend_from_slice(&0u32.to_le_bytes());
    zip64_polyglot.extend_from_slice(&z64_eocd_offset.to_le_bytes());
    zip64_polyglot.extend_from_slice(&1u32.to_le_bytes());

    let mut eocd = base[eocd_pos..].to_vec();
    eocd[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
    eocd[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
    eocd[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    eocd[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    zip64_polyglot.extend_from_slice(&eocd);

    let err = preflight_archive(&zip64_polyglot)
        .expect_err("ZIP64 zip -A 偏移重算型 xlsx Polyglot 必须被拦截拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");
}

#[test]
fn preflight_archive_closes_zip64_extra_field_parser_differentials() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default();
        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(b"<Types/>").unwrap();
        zip.start_file("xl/workbook.xml", options).unwrap();
        zip.write_all(b"<workbook/>").unwrap();
        zip.finish().unwrap();
    }
    let base = cursor.into_inner();

    fn rewrite_xlsx_cd<F>(base: &[u8], prefix: &[u8], mut mutate: F) -> Vec<u8>
    where
        F: FnMut(usize, &mut [u8; 46], u64, u64, u64, &mut Vec<u8>),
    {
        let shift = prefix.len() as u64;
        let eocd_pos = (0..=base.len() - 22)
            .rev()
            .find(|&pos| {
                base[pos..pos + 4] == [0x50, 0x4b, 0x05, 0x06]
                    && pos + 22 + usize::from(u16::from_le_bytes([base[pos + 20], base[pos + 21]]))
                        == base.len()
            })
            .expect("base xlsx must contain EOCD");
        let entry_count = usize::from(u16::from_le_bytes([
            base[eocd_pos + 10],
            base[eocd_pos + 11],
        ]));
        let orig_cd_size = usize::try_from(u32::from_le_bytes([
            base[eocd_pos + 12],
            base[eocd_pos + 13],
            base[eocd_pos + 14],
            base[eocd_pos + 15],
        ]))
        .unwrap();
        let orig_cd_offset = usize::try_from(u32::from_le_bytes([
            base[eocd_pos + 16],
            base[eocd_pos + 17],
            base[eocd_pos + 18],
            base[eocd_pos + 19],
        ]))
        .unwrap();

        let mut out = Vec::with_capacity(prefix.len() + base.len() + 256);
        out.extend_from_slice(prefix);
        out.extend_from_slice(&base[..orig_cd_offset]);

        let new_cd_offset = out.len();
        let mut src = orig_cd_offset;
        for index in 0..entry_count {
            let mut header = [0u8; 46];
            header.copy_from_slice(&base[src..src + 46]);
            let comp = u64::from(u32::from_le_bytes([
                header[20], header[21], header[22], header[23],
            ]));
            let uncomp = u64::from(u32::from_le_bytes([
                header[24], header[25], header[26], header[27],
            ]));
            let name_len = usize::from(u16::from_le_bytes([header[28], header[29]]));
            let extra_len = usize::from(u16::from_le_bytes([header[30], header[31]]));
            let comment_len = usize::from(u16::from_le_bytes([header[32], header[33]]));
            let shifted_offset = u64::from(u32::from_le_bytes([
                header[42], header[43], header[44], header[45],
            ])) + shift;

            let name_start = src + 46;
            let extra_start = name_start + name_len;
            let comment_start = extra_start + extra_len;
            let next_src = comment_start + comment_len;

            let mut extra = base[extra_start..comment_start].to_vec();
            mutate(index, &mut header, uncomp, comp, shifted_offset, &mut extra);
            header[30..32].copy_from_slice(&u16::try_from(extra.len()).unwrap().to_le_bytes());

            out.extend_from_slice(&header);
            out.extend_from_slice(&base[name_start..extra_start]);
            out.extend_from_slice(&extra);
            out.extend_from_slice(&base[comment_start..next_src]);
            src = next_src;
        }
        assert_eq!(src, orig_cd_offset + orig_cd_size);

        let new_cd_size = out.len() - new_cd_offset;
        let mut eocd = base[eocd_pos..].to_vec();
        eocd[12..16].copy_from_slice(&u32::try_from(new_cd_size).unwrap().to_le_bytes());
        eocd[16..20].copy_from_slice(&u32::try_from(new_cd_offset).unwrap().to_le_bytes());
        out.extend_from_slice(&eocd);
        out
    }

    // 1. local_header_offset_32 == 0 + 24 字节 0x0001 + 偏移 0 伪造 PK\x03\x04 前导载荷必须拒收
    let forged_prefix = b"PK\x03\x04FAKE-XLSX-PRELUDE";
    let differential_xlsx = rewrite_xlsx_cd(
        &base,
        forged_prefix,
        |_index, header, uncomp, comp, shifted_offset, extra| {
            header[42..46].copy_from_slice(&0u32.to_le_bytes());
            extra.extend_from_slice(&0x0001u16.to_le_bytes());
            extra.extend_from_slice(&24u16.to_le_bytes());
            extra.extend_from_slice(&uncomp.to_le_bytes());
            extra.extend_from_slice(&comp.to_le_bytes());
            extra.extend_from_slice(&shifted_offset.to_le_bytes());
        },
    );
    {
        let mut archive = ZipArchive::new(Cursor::new(&differential_xlsx)).unwrap();
        assert_eq!(archive.offset(), 0);
        assert_eq!(
            archive.by_index_raw(0).unwrap().header_start(),
            forged_prefix.len() as u64
        );
    }
    let err = preflight_archive(&differential_xlsx)
        .expect_err("24 字节 0x0001 覆写非零前导偏移的 xlsx 必须拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 2. 重复 0x0001 子块必须拒收
    let duplicate_zip64_xlsx =
        rewrite_xlsx_cd(&base, b"", |index, _header, uncomp, comp, offset, extra| {
            if index == 0 {
                for _ in 0..2 {
                    extra.extend_from_slice(&0x0001u16.to_le_bytes());
                    extra.extend_from_slice(&24u16.to_le_bytes());
                    extra.extend_from_slice(&uncomp.to_le_bytes());
                    extra.extend_from_slice(&comp.to_le_bytes());
                    extra.extend_from_slice(&offset.to_le_bytes());
                }
            }
        });
    let err = preflight_archive(&duplicate_zip64_xlsx).expect_err("重复 0x0001 子块必须拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 3a. 仅 local_header_offset_32 == u32::MAX 但塞入 24B 0x0001（uncomp, comp, offset）：
    //     zip-8.6.0 与 calamine(zip-9.8.2) 对 offset 的解析结果分裂，必须拒收。
    let partial_sentinel_conflict_xlsx =
        rewrite_xlsx_cd(&base, b"", |_index, header, uncomp, comp, offset, extra| {
            assert!(uncomp > 0);
            header[42..46].copy_from_slice(&u32::MAX.to_le_bytes());
            extra.extend_from_slice(&0x0001u16.to_le_bytes());
            extra.extend_from_slice(&24u16.to_le_bytes());
            extra.extend_from_slice(&uncomp.to_le_bytes());
            extra.extend_from_slice(&comp.to_le_bytes());
            extra.extend_from_slice(&offset.to_le_bytes());
        });
    let err = preflight_archive(&partial_sentinel_conflict_xlsx)
        .expect_err("单哨兵配 24B 0x0001 在 zip-8 与 zip-9 间产生位移分裂，必须拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 3b. 32 位 uncompressed_size 藏超大值，而 24B 0x0001 写小值：
    //     zip-8.6.0 看到小值企图绕过 512 MiB 上限，calamine(zip-9.8.2) 回退读 32 位超大值，必须拒收。
    let hidden_size_differential_xlsx =
        rewrite_xlsx_cd(&base, b"", |index, header, uncomp, comp, offset, extra| {
            if index == 1 {
                header[24..28].copy_from_slice(&(600_000_000u32).to_le_bytes());
                extra.extend_from_slice(&0x0001u16.to_le_bytes());
                extra.extend_from_slice(&24u16.to_le_bytes());
                extra.extend_from_slice(&uncomp.to_le_bytes());
                extra.extend_from_slice(&comp.to_le_bytes());
                extra.extend_from_slice(&offset.to_le_bytes());
            }
        });
    let err = preflight_archive(&hidden_size_differential_xlsx)
        .expect_err("24B 0x0001 与 32 位 uncompressed_size 冲突的 xlsx 必须拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 3c. 等值冗余 24B 0x0001（全非哨兵且 64 位与 32 位完全等值）、全哨兵 24B 0x0001、
    //     以及严格单哨兵 8B APPNOTE 0x0001 均在 zip-8 与 zip-9 下完全一致，必须正常放行。
    let benign_redundant_24b_xlsx = rewrite_xlsx_cd(
        &base,
        b"",
        |_index, _header, uncomp, comp, offset, extra| {
            extra.extend_from_slice(&0x0001u16.to_le_bytes());
            extra.extend_from_slice(&24u16.to_le_bytes());
            extra.extend_from_slice(&uncomp.to_le_bytes());
            extra.extend_from_slice(&comp.to_le_bytes());
            extra.extend_from_slice(&offset.to_le_bytes());
        },
    );
    preflight_archive(&benign_redundant_24b_xlsx)
        .expect("等值冗余 24B 0x0001 的合法 xlsx 必须通过预检");

    let full_sentinel_24b_xlsx =
        rewrite_xlsx_cd(&base, b"", |_index, header, uncomp, comp, offset, extra| {
            header[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
            header[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
            header[42..46].copy_from_slice(&u32::MAX.to_le_bytes());
            extra.extend_from_slice(&0x0001u16.to_le_bytes());
            extra.extend_from_slice(&24u16.to_le_bytes());
            extra.extend_from_slice(&uncomp.to_le_bytes());
            extra.extend_from_slice(&comp.to_le_bytes());
            extra.extend_from_slice(&offset.to_le_bytes());
        });
    preflight_archive(&full_sentinel_24b_xlsx).expect("全哨兵 24B 0x0001 的合法 xlsx 必须通过预检");

    let single_sentinel_8b_xlsx = rewrite_xlsx_cd(
        &base,
        b"",
        |_index, header, _uncomp, _comp, offset, extra| {
            header[42..46].copy_from_slice(&u32::MAX.to_le_bytes());
            extra.extend_from_slice(&0x0001u16.to_le_bytes());
            extra.extend_from_slice(&8u16.to_le_bytes());
            extra.extend_from_slice(&offset.to_le_bytes());
        },
    );
    preflight_archive(&single_sentinel_8b_xlsx)
        .expect("严格单哨兵 8B APPNOTE 0x0001 的合法 xlsx 必须通过预检");
}

#[test]
fn preflight_archive_rejects_forged_zip64_compressed_size_overflow_and_wraparound_overlap() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(b"<Types/>").unwrap();
        zip.start_file("xl/workbook.xml", options).unwrap();
        zip.write_all(b"<workbook/>").unwrap();
        let repeated_sheet = b"<worksheet><sheetData><row/></sheetData></worksheet>".repeat(32);
        zip.start_file("xl/worksheets/sheet1.xml", options).unwrap();
        zip.write_all(&repeated_sheet).unwrap();
        zip.start_file("xl/worksheets/sheet2.xml", options).unwrap();
        zip.write_all(&repeated_sheet).unwrap();
        zip.finish().unwrap();
    }
    let base = cursor.into_inner();
    preflight_archive(&base).expect("合法基础 xlsx 必须通过预检");

    fn find_eocd(bytes: &[u8]) -> usize {
        (0..=bytes.len() - 22)
            .rev()
            .find(|&pos| {
                bytes[pos..pos + 4] == [0x50, 0x4b, 0x05, 0x06]
                    && pos
                        + 22
                        + usize::from(u16::from_le_bytes([bytes[pos + 20], bytes[pos + 21]]))
                        == bytes.len()
            })
            .expect("base xlsx must contain EOCD")
    }

    fn rewrite_cd<F>(base: &[u8], mut mutate: F) -> Vec<u8>
    where
        F: FnMut(usize, &mut [u8; 46], u64, u64, u64, &mut Vec<u8>),
    {
        let eocd_pos = find_eocd(base);
        let entry_count = usize::from(u16::from_le_bytes([
            base[eocd_pos + 10],
            base[eocd_pos + 11],
        ]));
        let orig_cd_size = usize::try_from(u32::from_le_bytes([
            base[eocd_pos + 12],
            base[eocd_pos + 13],
            base[eocd_pos + 14],
            base[eocd_pos + 15],
        ]))
        .unwrap();
        let orig_cd_offset = usize::try_from(u32::from_le_bytes([
            base[eocd_pos + 16],
            base[eocd_pos + 17],
            base[eocd_pos + 18],
            base[eocd_pos + 19],
        ]))
        .unwrap();

        let mut out = Vec::with_capacity(base.len() + 256);
        out.extend_from_slice(&base[..orig_cd_offset]);

        let new_cd_offset = out.len();
        let mut src = orig_cd_offset;
        for index in 0..entry_count {
            let mut header = [0u8; 46];
            header.copy_from_slice(&base[src..src + 46]);
            let comp = u64::from(u32::from_le_bytes([
                header[20], header[21], header[22], header[23],
            ]));
            let uncomp = u64::from(u32::from_le_bytes([
                header[24], header[25], header[26], header[27],
            ]));
            let name_len = usize::from(u16::from_le_bytes([header[28], header[29]]));
            let extra_len = usize::from(u16::from_le_bytes([header[30], header[31]]));
            let comment_len = usize::from(u16::from_le_bytes([header[32], header[33]]));
            let offset = u64::from(u32::from_le_bytes([
                header[42], header[43], header[44], header[45],
            ]));

            let name_start = src + 46;
            let extra_start = name_start + name_len;
            let comment_start = extra_start + extra_len;
            let next_src = comment_start + comment_len;

            let mut extra = base[extra_start..comment_start].to_vec();
            mutate(index, &mut header, uncomp, comp, offset, &mut extra);
            header[30..32].copy_from_slice(&u16::try_from(extra.len()).unwrap().to_le_bytes());

            out.extend_from_slice(&header);
            out.extend_from_slice(&base[name_start..extra_start]);
            out.extend_from_slice(&extra);
            out.extend_from_slice(&base[comment_start..next_src]);
            src = next_src;
        }
        assert_eq!(src, orig_cd_offset + orig_cd_size);

        let new_cd_size = out.len() - new_cd_offset;
        let mut eocd = base[eocd_pos..].to_vec();
        eocd[12..16].copy_from_slice(&u32::try_from(new_cd_size).unwrap().to_le_bytes());
        eocd[16..20].copy_from_slice(&u32::try_from(new_cd_offset).unwrap().to_le_bytes());
        out.extend_from_slice(&eocd);
        out
    }

    // 1. 第 0 条目附加 24B 0x0001 伪造 compressed_size_64 = u64::MAX -> 必被拒收且 Debug 下绝不 Panic
    let max_comp_xlsx = rewrite_cd(&base, |index, _header, uncomp, _comp, offset, extra| {
        if index == 0 {
            extra.extend_from_slice(&0x0001u16.to_le_bytes());
            extra.extend_from_slice(&24u16.to_le_bytes());
            extra.extend_from_slice(&uncomp.to_le_bytes());
            extra.extend_from_slice(&u64::MAX.to_le_bytes());
            extra.extend_from_slice(&offset.to_le_bytes());
        }
    });
    {
        let mut archive = ZipArchive::new(Cursor::new(&max_comp_xlsx)).unwrap();
        assert_eq!(archive.by_index_raw(0).unwrap().compressed_size(), u64::MAX);
        let cd_offset = u64::from(u32::from_le_bytes([
            max_comp_xlsx[find_eocd(&max_comp_xlsx) + 16],
            max_comp_xlsx[find_eocd(&max_comp_xlsx) + 17],
            max_comp_xlsx[find_eocd(&max_comp_xlsx) + 18],
            max_comp_xlsx[find_eocd(&max_comp_xlsx) + 19],
        ]));
        let direct_err = crate::zip_guard::check_archive_entry_ranges_and_overlap(
            &mut archive,
            cd_offset,
            max_comp_xlsx.len() as u64,
        )
        .expect_err("独立区间校验器面对 compressed_size = u64::MAX 必须报错且不 Panic");
        assert_eq!(direct_err.kind(), std::io::ErrorKind::InvalidData);
    }
    let err = preflight_archive(&max_comp_xlsx)
        .expect_err("伪造 compressed_size_64 = u64::MAX 的 xlsx 必须被拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 提取 sheet1（索引 2）的 LFH 偏移、数据起址和元数据，用于构造共享同一 LFH 的双 Deflate 重叠条目
    let (sheet1_header_start, sheet1_data_start, sheet1_crc, sheet1_comp, sheet1_uncomp) = {
        let mut archive = ZipArchive::new(Cursor::new(&base)).unwrap();
        let file = archive.by_index_raw(2).unwrap();
        (
            file.header_start(),
            file.data_start().unwrap(),
            file.crc32(),
            file.compressed_size(),
            file.size(),
        )
    };
    assert!(sheet1_data_start >= 30);
    let wraparound_compressed_size = u64::MAX - sheet1_data_start + 1;
    assert_eq!(
        sheet1_data_start.wrapping_add(wraparound_compressed_size),
        0
    );

    // 2. 共享同一 LFH 的双 Deflate 重叠条目 + 附加 24B 0x0001 伪造 Release 回绕值 -> 必须 100% 拒收
    let wraparound_overlap_xlsx =
        rewrite_cd(&base, |index, header, _uncomp, _comp, _offset, extra| {
            if index == 2 || index == 3 {
                header[16..20].copy_from_slice(&sheet1_crc.to_le_bytes());
                header[20..24].copy_from_slice(&u32::try_from(sheet1_comp).unwrap().to_le_bytes());
                header[24..28]
                    .copy_from_slice(&u32::try_from(sheet1_uncomp).unwrap().to_le_bytes());
                header[42..46]
                    .copy_from_slice(&u32::try_from(sheet1_header_start).unwrap().to_le_bytes());
                extra.extend_from_slice(&0x0001u16.to_le_bytes());
                extra.extend_from_slice(&24u16.to_le_bytes());
                extra.extend_from_slice(&sheet1_uncomp.to_le_bytes());
                extra.extend_from_slice(&wraparound_compressed_size.to_le_bytes());
                extra.extend_from_slice(&sheet1_header_start.to_le_bytes());
            }
        });
    {
        let mut archive = ZipArchive::new(Cursor::new(&wraparound_overlap_xlsx)).unwrap();
        let (h2, d2, c2) = {
            let f = archive.by_index_raw(2).unwrap();
            (
                f.header_start(),
                f.data_start().unwrap(),
                f.compressed_size(),
            )
        };
        let (h3, d3, c3) = {
            let f = archive.by_index_raw(3).unwrap();
            (
                f.header_start(),
                f.data_start().unwrap(),
                f.compressed_size(),
            )
        };
        assert_eq!(h2, h3);
        assert_eq!(d2, d3);
        assert_eq!(c2, wraparound_compressed_size);
        assert_eq!(c3, wraparound_compressed_size);
        let eocd_pos = find_eocd(&wraparound_overlap_xlsx);
        let cd_offset = u64::from(u32::from_le_bytes([
            wraparound_overlap_xlsx[eocd_pos + 16],
            wraparound_overlap_xlsx[eocd_pos + 17],
            wraparound_overlap_xlsx[eocd_pos + 18],
            wraparound_overlap_xlsx[eocd_pos + 19],
        ]));
        let direct_err = crate::zip_guard::check_archive_entry_ranges_and_overlap(
            &mut archive,
            cd_offset,
            wraparound_overlap_xlsx.len() as u64,
        )
        .expect_err("独立区间校验器必须拒绝 Release 回绕 compressed_size 绕过");
        assert_eq!(direct_err.kind(), std::io::ErrorKind::InvalidData);
    }
    let err = preflight_archive(&wraparound_overlap_xlsx)
        .expect_err("共享 LFH 且伪造 Release 回绕 compressed_size 的 xlsx 必须 100% 拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 3. 真实共享同一 LFH 的双 Deflate 重叠条目（不伪造越界压缩长度）-> 精准报 XLSX_ARCHIVE_OVERLAPPING_ENTRIES
    let plain_overlap_xlsx = rewrite_cd(&base, |index, header, _uncomp, _comp, _offset, _extra| {
        if index == 3 {
            header[16..20].copy_from_slice(&sheet1_crc.to_le_bytes());
            header[20..24].copy_from_slice(&u32::try_from(sheet1_comp).unwrap().to_le_bytes());
            header[24..28].copy_from_slice(&u32::try_from(sheet1_uncomp).unwrap().to_le_bytes());
            header[42..46]
                .copy_from_slice(&u32::try_from(sheet1_header_start).unwrap().to_le_bytes());
        }
    });
    let err = preflight_archive(&plain_overlap_xlsx)
        .expect_err("共享同一 LFH 的重叠 xlsx 条目必须被拒绝");
    assert_eq!(err.code, "XLSX_ARCHIVE_OVERLAPPING_ENTRIES");
}

#[test]
fn data_int_display_format_enforces_excel_15_significant_digit_limit() {
    // 16 位有效数字（即便 < 2^53）在 Excel 中会被截断，必须返回 false 转人工复核
    for raw in [
        9_007_199_254_740_991i64,
        -9_007_199_254_740_991,
        1_000_000_000_000_001,
    ] {
        let mut value = Data::Int(raw);
        assert!(
            !apply_display_format(&mut value, Some("0")),
            "{raw} 超过 15 位有效数字必须转人工复核"
        );
        assert_eq!(value, Data::Int(raw));
    }

    // 剥离尾随零后不超过 15 位有效数字且在 2^53 以内的整数允许精确格式化
    for (raw, fmt, expected) in [
        (1_000_000_000_000_000i64, "0", "1000000000000000"),
        (9_007_199_254_740_990i64, "0", "9007199254740990"),
        (0i64, "0.00", "0.00"),
        (10_000_000_000_000i64, "0%", "1000000000000000%"),
    ] {
        let mut value = Data::Int(raw);
        assert!(
            apply_display_format(&mut value, Some(fmt)),
            "{raw} 配 {fmt} 剥离尾随零后 <= 15 位有效数字应允许格式化"
        );
        assert_eq!(value, Data::String(expected.to_owned()));
    }
}

fn build_minimal_openable_xlsx_with_extra_parts(extra_parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default();
        let base_parts: &[(&str, &[u8])] = &[
            (
                "[Content_Types].xml",
                br#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                br#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                br#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row></sheetData></worksheet>"#,
            ),
        ];
        for (name, body) in base_parts {
            if extra_parts
                .iter()
                .any(|(override_name, _)| override_name.eq_ignore_ascii_case(name))
            {
                continue;
            }
            zip.start_file(*name, options).unwrap();
            zip.write_all(body).unwrap();
        }
        for (name, body) in extra_parts {
            zip.start_file(*name, options).unwrap();
            zip.write_all(body).unwrap();
        }
        zip.finish().unwrap();
    }
    cursor.into_inner()
}

fn crc32_ieee_test(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[test]
fn preflight_archive_rejects_nested_secondary_eocd_and_unicode_path_differentials() {
    let valid_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/sharedStrings.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="1" uniqueCount="1"><si><t>Hello</t></si></sst>"#,
    )]);
    preflight_archive(&valid_xlsx).expect("合法最小 xlsx 必须通过预检");

    // 1. 尾注释内嵌次级 EOCD_fake（comment_len = 0）+ 1 字节 0x00 填充 -> 必须干净拦截，绝不分裂或 OOM
    let mut nested_padded = valid_xlsx.clone();
    let real_eocd_pos = (0..=nested_padded.len() - 22)
        .rev()
        .find(|&pos| {
            nested_padded[pos..pos + 4] == [0x50, 0x4b, 0x05, 0x06]
                && pos
                    + 22
                    + usize::from(u16::from_le_bytes([
                        nested_padded[pos + 20],
                        nested_padded[pos + 21],
                    ]))
                    == nested_padded.len()
        })
        .unwrap();
    let mut fake_eocd = [0u8; 22];
    fake_eocd[0..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
    nested_padded[real_eocd_pos + 20..real_eocd_pos + 22].copy_from_slice(&23u16.to_le_bytes());
    nested_padded.extend_from_slice(&fake_eocd);
    nested_padded.push(0x00);
    {
        let archive = ZipArchive::new(Cursor::new(&nested_padded)).unwrap();
        assert_eq!(
            archive.len(),
            0,
            "实证 zip-8.6.0 会优先命中注释内带 1B 填充的 EOCD_fake"
        );
    }
    let err = preflight_archive(&nested_padded)
        .expect_err("注释内嵌次级 EOCD + 1B 填充的 xlsx 必须被预检直接拦截");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 辅助函数：重写单个中央目录条目的 extra 字段
    fn mutate_entry_extra(base: &[u8], target_name: &[u8], append_extra: &[u8]) -> Vec<u8> {
        let eocd_pos = (0..=base.len() - 22)
            .rev()
            .find(|&pos| {
                base[pos..pos + 4] == [0x50, 0x4b, 0x05, 0x06]
                    && pos + 22 + usize::from(u16::from_le_bytes([base[pos + 20], base[pos + 21]]))
                        == base.len()
            })
            .unwrap();
        let entry_count = usize::from(u16::from_le_bytes([
            base[eocd_pos + 10],
            base[eocd_pos + 11],
        ]));
        let cd_size = usize::try_from(u32::from_le_bytes([
            base[eocd_pos + 12],
            base[eocd_pos + 13],
            base[eocd_pos + 14],
            base[eocd_pos + 15],
        ]))
        .unwrap();
        let cd_offset = usize::try_from(u32::from_le_bytes([
            base[eocd_pos + 16],
            base[eocd_pos + 17],
            base[eocd_pos + 18],
            base[eocd_pos + 19],
        ]))
        .unwrap();

        let mut out = Vec::with_capacity(base.len() + append_extra.len() + 64);
        out.extend_from_slice(&base[..cd_offset]);
        let new_cd_offset = out.len();
        let mut src = cd_offset;
        for _ in 0..entry_count {
            let mut header = [0u8; 46];
            header.copy_from_slice(&base[src..src + 46]);
            let name_len = usize::from(u16::from_le_bytes([header[28], header[29]]));
            let extra_len = usize::from(u16::from_le_bytes([header[30], header[31]]));
            let comment_len = usize::from(u16::from_le_bytes([header[32], header[33]]));
            let name_start = src + 46;
            let extra_start = name_start + name_len;
            let comment_start = extra_start + extra_len;
            let next_src = comment_start + comment_len;

            let name = &base[name_start..extra_start];
            let mut extra = base[extra_start..comment_start].to_vec();
            if name == target_name {
                extra.extend_from_slice(append_extra);
            }
            header[30..32].copy_from_slice(&u16::try_from(extra.len()).unwrap().to_le_bytes());
            out.extend_from_slice(&header);
            out.extend_from_slice(name);
            out.extend_from_slice(&extra);
            out.extend_from_slice(&base[comment_start..next_src]);
            src = next_src;
        }
        assert_eq!(src, cd_offset + cd_size);
        let new_cd_size = out.len() - new_cd_offset;
        let mut eocd = base[eocd_pos..].to_vec();
        eocd[12..16].copy_from_slice(&u32::try_from(new_cd_size).unwrap().to_le_bytes());
        eocd[16..20].copy_from_slice(&u32::try_from(new_cd_offset).unwrap().to_le_bytes());
        out.extend_from_slice(&eocd);
        out
    }

    fn make_upath_block(crc: u32, name: &[u8]) -> Vec<u8> {
        let mut block = Vec::with_capacity(9 + name.len());
        block.extend_from_slice(&0x7075u16.to_le_bytes());
        block.extend_from_slice(&u16::try_from(5 + name.len()).unwrap().to_le_bytes());
        block.push(1u8);
        block.extend_from_slice(&crc.to_le_bytes());
        block.extend_from_slice(name);
        block
    }

    // 2. 多 0x7075 链式覆盖：zip-8.6.0 看到 "xl/safe.xml"，calamine(zip-9.8.2) 看到 "xl/sharedStrings.xml" -> 必须拦截
    let placeholder_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/sst_raw.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="1" uniqueCount="1"><si><t>Hello</t></si></sst>"#,
    )]);
    let mut chained_extra =
        make_upath_block(crc32_ieee_test(b"xl/sst_raw.xml"), b"xl/sharedStrings.xml");
    chained_extra.extend_from_slice(&make_upath_block(
        crc32_ieee_test(b"xl/sharedStrings.xml"),
        b"xl/safe.xml",
    ));
    let multi_upath_xlsx = mutate_entry_extra(&placeholder_xlsx, b"xl/sst_raw.xml", &chained_extra);
    let err = preflight_archive(&multi_upath_xlsx)
        .expect_err("同一条目含多个 0x7075 块的 xlsx 必须被预检拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 3. 合法单个 0x7075 块（将 xl/sst_raw.xml 统一映射为 xl/sharedStrings.xml）：
    //    zip-8.6.0 与 calamine(zip-9.8.2) 视图 100% 一致，必须通过预检并可由 calamine 正常打开读取。
    let single_extra =
        make_upath_block(crc32_ieee_test(b"xl/sst_raw.xml"), b"xl/sharedStrings.xml");
    let valid_single_upath_xlsx =
        mutate_entry_extra(&placeholder_xlsx, b"xl/sst_raw.xml", &single_extra);
    preflight_archive(&valid_single_upath_xlsx).expect("合法单 0x7075 块的 xlsx 必须通过预检");
    let mut wb = open_xlsx(&valid_single_upath_xlsx)
        .expect("合法单 0x7075 块的 xlsx 必须能被 calamine 正常打开");
    let mut cells = wb.worksheet_cells_reader("Sheet1").unwrap();
    let (cell, _) = cells.next_cell_with_style_id().unwrap().unwrap();
    assert_eq!(cell.get_value(), &DataRef::SharedString("Hello"));
}

#[test]
fn preflight_archive_blocks_malicious_shared_strings_unique_count_oom() {
    // 1. 仅约 2 KB 的恶意 .xlsx：声明 uniqueCount="2000000000"（若直接进入 calamine 0.38.0
    //    会执行 Vec<String>::reserve(2_000_000_000) 企图分配 48 GiB 导致主进程 abort），
    //    必须在 preflight_archive 阶段即干净返回错误，绝不 OOM。
    let malicious_sst = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="1" uniqueCount="2000000000"><si><t>boom</t></si></sst>"#;
    let oom_xlsx =
        build_minimal_openable_xlsx_with_extra_parts(&[("xl/sharedStrings.xml", malicious_sst)]);
    assert!(
        oom_xlsx.len() < 4096,
        "恶意样本应为几 KB 级极小归档，实际 {} bytes",
        oom_xlsx.len()
    );
    let err = preflight_archive(&oom_xlsx)
        .expect_err("uniqueCount=2000000000 的恶意 xlsx 必须在 preflight_archive 直接拦截");
    assert_eq!(err.code, "XLSX_SHARED_STRINGS_LIMIT_EXCEEDED");

    // 2. 带命名空间前缀与自闭合标签 `<x:sst uniqueCount="2000000000"/>` 同样必须拦截
    let prefixed_empty_sst = br#"<?xml version="1.0" encoding="UTF-8"?>
<x:sst xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main" uniqueCount="2000000000"/>"#;
    let prefixed_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/SHAREDSTRINGS.XML",
        prefixed_empty_sst,
    )]);
    let err = preflight_archive(&prefixed_xlsx)
        .expect_err("带命名空间前缀与大写路径的恶意 <x:sst/> 必须被拦截");
    assert_eq!(err.code, "XLSX_SHARED_STRINGS_LIMIT_EXCEEDED");

    // 3. 通过 _rels/.rels 重定向 xl_path 到 custom/ 并埋入 custom/sharedStrings.xml -> 必须拦截
    let redirected_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="custom/workbook.xml"/></Relationships>"#,
        ),
        ("xl/workbook.xml", b"<workbook/>"),
        (
            "custom/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"/>"#,
        ),
        ("custom/sharedStrings.xml", malicious_sst),
    ]);
    let err = preflight_archive(&redirected_xlsx)
        .expect_err("通过 _rels/.rels 重定向目录的恶意 sharedStrings.xml 必须被拦截");
    assert_eq!(err.code, "XLSX_SHARED_STRINGS_LIMIT_EXCEEDED");

    // 4. 通过 workbook.xml.rels 指向非标准文件名 xl/my_strings.xml -> 必须拦截
    let rels_custom_name_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="my_strings.xml"/></Relationships>"#,
        ),
        ("xl/my_strings.xml", malicious_sst),
    ]);
    let err = preflight_archive(&rels_custom_name_xlsx)
        .expect_err("通过 workbook.xml.rels 引用的自定义文件名恶意 sharedStrings 必须被拦截");
    assert_eq!(err.code, "XLSX_SHARED_STRINGS_LIMIT_EXCEEDED");

    // 5. 合法正常 sharedStrings.xml（合理 uniqueCount）必须正常放行并可被 calamine 打开
    let valid_sst = r#"<?xml version="1.0" encoding="UTF-8"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="2" uniqueCount="2"><si><t>题干</t></si><si><t>答案</t></si></sst>"#
        .as_bytes();
    let valid_xlsx =
        build_minimal_openable_xlsx_with_extra_parts(&[("xl/sharedStrings.xml", valid_sst)]);
    preflight_archive(&valid_xlsx).expect("合法 sharedStrings.xml 必须正常放行");
    let mut wb = open_xlsx(&valid_xlsx).expect("合法工作簿必须能被 calamine 正常打开");
    let mut cells = wb.worksheet_cells_reader("Sheet1").unwrap();
    let (cell, _) = cells.next_cell_with_style_id().unwrap().unwrap();
    assert_eq!(cell.get_value(), &DataRef::SharedString("题干"));
}

#[test]
fn preflight_archive_blocks_uppercase_sst_wrapper_bypass_and_styles_quadratic_clone_bomb() {
    // 1. 高危 2：大小写根元素分歧绕过 `<SST><sst uniqueCount="18446744073709551615"/></SST>`
    //    必须因首个根节点不是严格小写 `<sst>` 立即被拒收（XLSX_ARCHIVE_INVALID），绝不进入 calamine OOM。
    let uppercase_sst_bypass = br#"<?xml version="1.0" encoding="UTF-8"?>
<SST><sst uniqueCount="18446744073709551615"/></SST>"#;
    let bypass_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/sharedStrings.xml",
        uppercase_sst_bypass,
    )]);
    let err = preflight_archive(&bypass_xlsx)
        .expect_err("<SST><sst uniqueCount=MAX/></SST> 必须被 preflight_archive 立即拦截");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    let foreign_root_bypass = br#"<?xml version="1.0" encoding="UTF-8"?>
<root><sst uniqueCount="18446744073709551615"/></root>"#;
    let foreign_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/sharedStrings.xml",
        foreign_root_bypass,
    )]);
    let err = preflight_archive(&foreign_xlsx)
        .expect_err("<root><sst uniqueCount=MAX/></root> 非 <sst> 根必须被拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 2. 高危 3：styles.xml 二次方字符串克隆炸弹拦截
    // 2a. 超长 <font><name val>（> 4,096 字节）直接被属性长度上限拦截
    let mut long_font_styles = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font><name val=""#,
    );
    long_font_styles.extend(std::iter::repeat_n('F', 8_192));
    long_font_styles.push_str(
        r#""/></font></fonts><cellXfs count="1"><xf fontId="0"/></cellXfs></styleSheet>"#,
    );
    let long_font_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/styles.xml",
        long_font_styles.as_bytes(),
    )]);
    let err = preflight_archive(&long_font_xlsx)
        .expect_err("超长字体名 styles.xml 必须被 preflight_styles_parts 拦截");
    assert_eq!(err.code, "XLSX_STYLES_LIMIT_EXCEEDED");

    // 2b. 单属性压在 4,000 字节内 + 10,000 个 <xf>（calamine 克隆将放大 40 MiB+）必须被估算预算拦截
    let mut quadratic_styles = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts count="1"><numFmt numFmtId="164" formatCode=""#,
    );
    quadratic_styles.extend(std::iter::repeat_n('0', 4_000));
    quadratic_styles.push_str(r#""/></numFmts><fonts count="1"><font><name val=""#);
    quadratic_styles.extend(std::iter::repeat_n('A', 4_000));
    quadratic_styles.push_str(r#""/></font></fonts><cellXfs count="10000">"#);
    for _ in 0..10_000 {
        quadratic_styles.push_str(r#"<xf numFmtId="164" fontId="0"/>"#);
    }
    quadratic_styles.push_str("</cellXfs></styleSheet>");
    let quadratic_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/styles.xml",
        quadratic_styles.as_bytes(),
    )]);
    let err = preflight_archive(&quadratic_xlsx)
        .expect_err("styles.xml 二次方克隆炸弹必须被 preflight_styles_parts 拦截");
    assert_eq!(err.code, "XLSX_STYLES_LIMIT_EXCEEDED");

    // 2c. 通过 workbook.xml.rels 重定向到自定义命名的恶意样式部件也必须被拦截
    let rels_custom_styles_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="my_custom_styles.xml"/></Relationships>"#,
        ),
        ("xl/my_custom_styles.xml", long_font_styles.as_bytes()),
    ]);
    let err = preflight_archive(&rels_custom_styles_xlsx)
        .expect_err("关系重定向的自定义样式部件炸弹必须被拦截");
    assert_eq!(err.code, "XLSX_STYLES_LIMIT_EXCEEDED");

    // 2d. 含 DOCTYPE 的 styles.xml 必须被拒收
    let doctype_styles = br#"<?xml version="1.0"?><!DOCTYPE styleSheet><styleSheet/>"#;
    let doctype_xlsx =
        build_minimal_openable_xlsx_with_extra_parts(&[("xl/styles.xml", doctype_styles)]);
    let err = preflight_archive(&doctype_xlsx).expect_err("含 DOCTYPE 的 styles.xml 必须拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 2e. 合法常规 styles.xml 正常放行
    let valid_styles = br#"<?xml version="1.0" encoding="UTF-8"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts count="1"><numFmt numFmtId="164" formatCode="0.00"/></numFmts><fonts count="1"><font><name val="Calibri"/></font></fonts><fills count="1"><fill><patternFill patternType="none"/></fill></fills><borders count="1"><border/></borders><cellXfs count="1"><xf numFmtId="164" fontId="0" fillId="0" borderId="0"/></cellXfs></styleSheet>"#;
    let valid_styles_xlsx =
        build_minimal_openable_xlsx_with_extra_parts(&[("xl/styles.xml", valid_styles)]);
    preflight_archive(&valid_styles_xlsx).expect("合法 styles.xml 必须正常放行");
    open_xlsx(&valid_styles_xlsx).expect("合法 styles.xml 必须可被 calamine 打开");
}

#[test]
fn preflight_archive_blocks_legacy_non_ascii_encoding_differential_between_zip8_and_zip9() {
    // 构造真实跨解析器路径碰撞样本：
    // - 条目 1（无 0x0800 标志）：原始字节 b"xl/\xC3\xA9.xml"
    //   zip-8.6.0 按 CP437 解码为 "xl/├⌐.xml"，而 calamine(zip-9.8.2) 优先按 UTF-8 解码为 "xl/é.xml"；
    // - 条目 2（带 0x0800 标志）：原始字节 b"XL/\xC3\xA9.xml"（"XL/é.xml"）
    //   两条目原始字节不同（绕过 raw duplicate 检查），在 zip-8.6.0 小写化后也不同（"xl/├⌐.xml" vs "xl/é.xml"），
    //   但进入 calamine(zip-9.8.2) 的 zip_path_cache 后会撞成同一个键 "xl/é.xml" 造成覆盖。
    let legacy_utf8_bytes = "xl/é.xml".as_bytes();
    let placeholder_bytes = b"xl/ab.xml";
    assert_eq!(legacy_utf8_bytes.len(), placeholder_bytes.len());

    let base = build_minimal_openable_xlsx_with_extra_parts(&[
        ("xl/ab.xml", b"<legacy/>"),
        ("XL/é.xml", b"<real/>"),
    ]);
    let mut legacy_collision = base.clone();
    let mut replaced = 0usize;
    for pos in 0..legacy_collision
        .len()
        .saturating_sub(placeholder_bytes.len())
    {
        if &legacy_collision[pos..pos + placeholder_bytes.len()] == placeholder_bytes {
            legacy_collision[pos..pos + placeholder_bytes.len()].copy_from_slice(legacy_utf8_bytes);
            replaced += 1;
        }
    }
    assert_eq!(replaced, 2, "本地头与中央目录头中的占位文件名均应被替换");

    // 实证 zip-8.6.0 确实将无 0x0800 条目解成 CP437，与 "XL/é.xml" 呈现不同路径视图
    {
        let mut archive =
            crate::zip_guard::open_zip_archive_known_zero(Cursor::new(&legacy_collision)).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index_raw(i).unwrap().name().to_owned())
            .collect();
        assert!(
            names.iter().any(|n| n == "xl/\u{251c}\u{2310}.xml"),
            "zip-8.6.0 应将无 0x0800 条目按 CP437 解码：{names:?}"
        );
        assert!(
            names.iter().any(|n| n == "XL/é.xml"),
            "带 0x0800 条目应保留 UTF-8 路径：{names:?}"
        );
    }

    let err = preflight_archive(&legacy_collision)
        .expect_err("flags & 0x0800 == 0 且无 0x7075 的非 ASCII 条目必须被预检拦截");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 仅含正常 UTF-8 标志（0x0800）的中文/非 ASCII 部件名仍应正常放行
    let valid_utf8_part =
        build_minimal_openable_xlsx_with_extra_parts(&[("xl/自定义.xml", b"<ok/>")]);
    preflight_archive(&valid_utf8_part).expect("正常带 UTF-8 标志的非 ASCII 部件名必须放行");
}

#[test]
fn blocks_reversed_or_out_of_bounds_worksheet_dimensions_and_cell_coordinates() {
    // 1. 反向区间 <dimension ref="B2:A1"/> 必须在预检拦截，绝不在 calamine::get_dimension 下溢 panic
    for bad_dim in [
        "B2:A1",
        "A5:A1",
        "C1:A1",
        "A1:XFE1",
        "A1:A1048577",
        "AAAAAAAA1",
        "",
    ] {
        let sheet_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="{bad_dim}"/><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#
        );
        let xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
            "xl/worksheets/sheet1.xml",
            sheet_xml.as_bytes(),
        )]);
        let err = preflight_archive(&xlsx)
            .err()
            .unwrap_or_else(|| panic!("非法 dimension ref={bad_dim:?} 必须被预检拒收"));
        assert_eq!(err.code, "XLSX_CELL_COORD_INVALID");
    }

    // 2. 合法边界 <dimension ref="A1:XFD1048576"/> 与单格 <dimension ref="A1"/> 正常放行
    for ok_dim in ["A1", "A1:C10", "A1:XFD1048576"] {
        let sheet_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="{ok_dim}"/><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#
        );
        let xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
            "xl/worksheets/sheet1.xml",
            sheet_xml.as_bytes(),
        )]);
        preflight_archive(&xlsx)
            .unwrap_or_else(|err| panic!("合法 dimension ref={ok_dim:?} 不得误杀：{err:?}"));
    }

    // 3. 无 <dimension> 的工作表若在 <sheetData> 中含越界单元格（XFE1 或 A1048577），
    //    既必须在 preflight_archive 提前拦截，直接调用 scan_worksheet_with_limits 时也同样返回 XLSX_CELL_COORD_INVALID
    for bad_cell in ["XFE1", "A1048577"] {
        let sheet_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="{bad_cell}"><v>1</v></c></row></sheetData></worksheet>"#
        );
        let xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
            "xl/worksheets/sheet1.xml",
            sheet_xml.as_bytes(),
        )]);
        let preflight_err = preflight_archive(&xlsx)
            .err()
            .unwrap_or_else(|| panic!("越界单元格 {bad_cell} 必须被 preflight_archive 提前拦截"));
        assert_eq!(preflight_err.code, "XLSX_CELL_COORD_INVALID");
        let mut wb = open_xlsx(&xlsx).unwrap();
        let err = scan_worksheet_with_limits(
            &mut wb,
            "Sheet1",
            &crate::api::tasks::Context::default(),
            MAX_SCANNED_RAW_CELLS,
            MAX_SCANNED_NON_EMPTY_CELLS,
            MAX_SCANNED_RAW_CELLS,
        )
        .err()
        .unwrap_or_else(|| panic!("越界单元格 {bad_cell} 必须被扫描器拦截"));
        assert_eq!(err.code, "XLSX_CELL_COORD_INVALID");
    }
}

#[test]
fn preflight_archive_blocks_si_flood_workbook_sheet_defined_name_and_theme_bombs() {
    // 1. 省略 uniqueCount 但塞入 2,000,001 个 <si/>（压缩后仅数十 KB，解压约 10 MiB）-> 拦截 XLSX_SHARED_STRINGS_LIMIT_EXCEEDED
    let mut si_flood = Vec::with_capacity(10_500_000);
    si_flood.extend_from_slice(
        br#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
    );
    for _ in 0..=MAX_SHARED_STRINGS_UNIQUE_COUNT {
        si_flood.extend_from_slice(b"<si/>");
    }
    si_flood.extend_from_slice(b"</sst>");
    let si_flood_xlsx =
        build_minimal_openable_xlsx_with_extra_parts(&[("xl/sharedStrings.xml", &si_flood)]);
    let err = preflight_archive(&si_flood_xlsx)
        .expect_err("缺失 uniqueCount 但含超 2,000,000 个 <si/> 必须被拦截");
    assert_eq!(err.code, "XLSX_SHARED_STRINGS_LIMIT_EXCEEDED");

    // 2. workbook.xml 含 21 个 <sheet> -> 提前在预检拦截 XLSX_SHEET_COUNT_INVALID
    let mut many_sheets = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
    );
    for i in 1..=21 {
        many_sheets.push_str(&format!(
            r#"<sheet name="S{i}" sheetId="{i}" r:id="rId1"/>"#
        ));
    }
    many_sheets.push_str("</sheets></workbook>");
    let many_sheets_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/workbook.xml",
        many_sheets.as_bytes(),
    )]);
    let err = preflight_archive(&many_sheets_xlsx)
        .expect_err("超过 20 个 <sheet> 的 workbook.xml 必须在预检拦截");
    assert_eq!(err.code, "XLSX_SHEET_COUNT_INVALID");

    // 3. workbook.xml 含 10,001 个 <definedName> -> 拦截 XLSX_ARCHIVE_TOO_LARGE
    let mut many_names = String::with_capacity(400_000);
    many_names.push_str(
        r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets><definedNames>"#,
    );
    for i in 0..=MAX_WORKBOOK_DEFINED_NAMES {
        many_names.push_str(&format!(
            r#"<definedName name="N{i}">Sheet1!$A$1</definedName>"#
        ));
    }
    many_names.push_str("</definedNames></workbook>");
    let many_names_xlsx =
        build_minimal_openable_xlsx_with_extra_parts(&[("xl/workbook.xml", many_names.as_bytes())]);
    let err = preflight_archive(&many_names_xlsx)
        .expect_err("超过 10,000 个 <definedName> 的 workbook.xml 必须在预检拦截");
    assert_eq!(err.code, "XLSX_ARCHIVE_TOO_LARGE");

    // 4. workbook.xml 含 DOCTYPE -> 拦截 XLSX_ARCHIVE_INVALID
    let doctype_wb = br#"<?xml version="1.0"?><!DOCTYPE workbook><workbook/>"#;
    let doctype_wb_xlsx =
        build_minimal_openable_xlsx_with_extra_parts(&[("xl/workbook.xml", doctype_wb)]);
    let err = preflight_archive(&doctype_wb_xlsx).expect_err("workbook.xml DOCTYPE 必须拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 5. theme1.xml 超过 8 MiB -> 拦截 XLSX_ARCHIVE_TOO_LARGE
    let mut huge_theme = Vec::with_capacity(8 * 1024 * 1024 + 256);
    huge_theme.extend_from_slice(b"<theme><!--");
    huge_theme.resize(8 * 1024 * 1024 + 64, b'T');
    huge_theme.extend_from_slice(b"--></theme>");
    let huge_theme_xlsx =
        build_minimal_openable_xlsx_with_extra_parts(&[("xl/theme/theme1.xml", &huge_theme)]);
    let err =
        preflight_archive(&huge_theme_xlsx).expect_err("超过 8 MiB 的 theme1.xml 必须在预检拦截");
    assert_eq!(err.code, "XLSX_ARCHIVE_TOO_LARGE");
}

#[test]
fn preflight_archive_blocks_path_normalization_rels_external_and_worksheet_coord_bypasses() {
    // 1. 严格条目路径校验：拦截 enclosed_name 折叠段、尾随空格、盘符、前导斜杠、反斜杠
    for bad_path in [
        "xl/./worksheets/evil.xml",
        "xl//worksheets/evil.xml",
        "xl/worksheets/evil.xml ",
        "C:xl/worksheets/evil.xml",
        "/xl/worksheets/evil.xml",
        "xl\\worksheets\\evil.xml",
    ] {
        let xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(bad_path, b"<worksheet/>")]);
        let err = preflight_archive(&xlsx)
            .err()
            .unwrap_or_else(|| panic!("非规范路径 {bad_path:?} 必须被拒收"));
        assert_eq!(err.code, "XLSX_ARCHIVE_PATH_UNSAFE", "path={bad_path:?}");
    }

    // 合法目录项（如 "xl/"）正常放行
    let dir_xlsx = {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let options = SimpleFileOptions::default();
            zip.add_directory("xl/", options).unwrap();
            zip.start_file("[Content_Types].xml", options).unwrap();
            zip.write_all(b"<Types/>").unwrap();
            zip.start_file("xl/workbook.xml", options).unwrap();
            zip.write_all(b"<workbook/>").unwrap();
            zip.finish().unwrap();
        }
        cursor.into_inner()
    };
    preflight_archive(&dir_xlsx).expect("合法目录项 xl/ 必须正常放行");

    // 2. 核心关系 TargetMode="External" 及 Target 实体/空白分叉必须拒收，非核心 hyperlink External 正常放行
    let external_ws_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml" TargetMode="External"/></Relationships>"#;
    let ext_ws_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/_rels/workbook.xml.rels",
        external_ws_rels,
    )]);
    let err = preflight_archive(&ext_ws_xlsx)
        .expect_err("核心 worksheet 关系 TargetMode=External 必须拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    let entity_target_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1&#x2e;xml"/></Relationships>"#;
    let entity_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/_rels/workbook.xml.rels",
        entity_target_rels,
    )]);
    let err = preflight_archive(&entity_xlsx).expect_err("核心关系 Target 含字符实体分叉必须拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    let padded_target_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target=" worksheets/sheet1.xml "/></Relationships>"#;
    let padded_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/_rels/workbook.xml.rels",
        padded_target_rels,
    )]);
    let err = preflight_archive(&padded_xlsx).expect_err("核心关系 Target 含首尾空白必须拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    let valid_hyperlink_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/?a=1&amp;b=2" TargetMode="External"/></Relationships>"#;
    let valid_hyperlink_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/_rels/workbook.xml.rels",
        valid_hyperlink_rels,
    )]);
    preflight_archive(&valid_hyperlink_xlsx)
        .expect("非核心 External hyperlink 含 &amp; 必须正常放行");

    // 3. 超过 1 MiB 头部填充后隐藏畸形 <dimension ref="B2:A1"/> -> 必须拒收（取消静默截断放行）
    let mut padded_header_sheet = Vec::with_capacity(1_200_000);
    padded_header_sheet.extend_from_slice(
        br#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><!--"#,
    );
    padded_header_sheet.resize(1_100_000, b'P');
    padded_header_sheet.extend_from_slice(
        br#"--><dimension ref="B2:A1"/><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#,
    );
    let padded_header_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/worksheets/sheet1.xml",
        &padded_header_sheet,
    )]);
    let err =
        preflight_archive(&padded_header_xlsx).expect_err("超过 1 MiB 的工作表头部必须直接拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 4. 共享公式反向 ref、超界 <row r> / <c r> 及隐式递增越界必须全部拦截
    for (label, sheet_xml) in [
        (
            "共享公式反向区间",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><f t="shared" ref="B2:A1" si="0">1+1</f><v>2</v></c></row></sheetData></worksheet>"#,
        ),
        (
            "共享公式超界区间",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><f t="shared" ref="A1:XFE1" si="0">1</f><v>1</v></c></row></sheetData></worksheet>"#,
        ),
        (
            "row r=u32::MAX 回绕载荷",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="4294967295"><c><v>1</v></c></row><row><c><v>2</v></c></row></sheetData></worksheet>"#,
        ),
        (
            "row 1048576 后隐式行递增越界",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1048576"><c r="A1048576"><v>1</v></c></row><row><c><v>2</v></c></row></sheetData></worksheet>"#,
        ),
        (
            "列 XFD 后隐式列递增越界",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="XFD1"><v>1</v></c><c><v>2</v></c></row></sheetData></worksheet>"#,
        ),
        (
            "超长单元格引用 AAAAAAAA1",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="AAAAAAAA1"><v>1</v></c></row></sheetData></worksheet>"#,
        ),
    ] {
        let xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
            "xl/worksheets/sheet1.xml",
            sheet_xml.as_bytes(),
        )]);
        let err = preflight_archive(&xlsx)
            .err()
            .unwrap_or_else(|| panic!("{label} 必须在 preflight_archive 拦截"));
        assert_eq!(err.code, "XLSX_CELL_COORD_INVALID", "{label}");
    }

    // 5. 合法隐式行列、纯列 <c r="B"/>、普通公式与合法共享公式必须正常放行
    let valid_sparse_formula_sheet = br#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row><c><v>1</v></c><c r="B"><f>SUM(A1:A3)</f><v>2</v></c></row><row r="2"><c r="A2"><f t="shared" ref="A2:A4" si="0">B2+1</f><v>3</v></c><c/></row></sheetData></worksheet>"#;
    let valid_sparse_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/worksheets/sheet1.xml",
        valid_sparse_formula_sheet,
    )]);
    preflight_archive(&valid_sparse_xlsx)
        .expect("合法隐式行列、纯列坐标、普通公式与合法共享公式不得被误杀");

    // 6. 中危 1：flags = 0x0800 但原始文件名含非法 UTF-8 字节 -> 拦截 XLSX_ARCHIVE_INVALID
    let placeholder = "xl/测试.xml";
    let utf8_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(placeholder, b"<ok/>")]);
    let mut forged_utf8_flag = utf8_xlsx.clone();
    let needle = placeholder.as_bytes();
    let mut invalid_name = needle.to_vec();
    for b in &mut invalid_name[3..needle.len() - 4] {
        *b = 0xFF;
    }
    let mut replaced = 0usize;
    for pos in 0..forged_utf8_flag.len().saturating_sub(needle.len()) {
        if &forged_utf8_flag[pos..pos + needle.len()] == needle {
            forged_utf8_flag[pos..pos + needle.len()].copy_from_slice(&invalid_name);
            replaced += 1;
        }
    }
    assert_eq!(replaced, 2);
    let err = preflight_archive(&forged_utf8_flag)
        .expect_err("flags=0x0800 但含非法 UTF-8 部件名的 xlsx 必须拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");
}

#[test]
fn scan_worksheet_blocks_shared_string_clone_oom_and_oversized_single_cell() {
    let task = crate::api::tasks::Context::default();

    // 1. 单个 5 MiB 共享字符串（> 4 MiB 单格上界）在首次克隆前立即报 XLSX_CELL_TOO_LARGE
    let mut oversized_sst = Vec::with_capacity(5 * 1024 * 1024 + 256);
    oversized_sst.extend_from_slice(
        br#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="1" uniqueCount="1"><si><t>"#,
    );
    oversized_sst.resize(oversized_sst.len() + 5 * 1024 * 1024, b'A');
    oversized_sst.extend_from_slice(b"</t></si></sst>");
    let oversized_xlsx =
        build_minimal_openable_xlsx_with_extra_parts(&[("xl/sharedStrings.xml", &oversized_sst)]);
    preflight_archive(&oversized_xlsx)
        .expect("5 MiB sst 应通过预检并在单元格扫描阶段被单格限额拦截");
    let mut wb = open_xlsx(&oversized_xlsx).unwrap();
    let err = scan_worksheet_with_limits(
        &mut wb,
        "Sheet1",
        &task,
        MAX_SCANNED_RAW_CELLS,
        MAX_SCANNED_NON_EMPTY_CELLS,
        MAX_SCANNED_RAW_CELLS,
    )
    .err()
    .expect("超过 4 MiB 的单格共享字符串必须立即返回错误");
    assert_eq!(err.code, "XLSX_CELL_TOO_LARGE");

    // 2. 单个 1 MiB 共享字符串（合法 <= 4 MiB）跨 70 个单元格复用（累计 70 MiB > 64 MiB）-> 报 XLSX_TEXT_LIMIT_EXCEEDED
    let mut big_sst = Vec::with_capacity(1024 * 1024 + 256);
    big_sst.extend_from_slice(
        br#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="70" uniqueCount="1"><si><t>"#,
    );
    big_sst.resize(big_sst.len() + 1024 * 1024, b'B');
    big_sst.extend_from_slice(b"</t></si></sst>");
    let mut reuse_sheet = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for row in 1..=70 {
        reuse_sheet.push_str(&format!(
            r#"<row r="{row}"><c r="A{row}" t="s"><v>0</v></c></row>"#
        ));
    }
    reuse_sheet.push_str("</sheetData></worksheet>");
    let reuse_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[
        ("xl/sharedStrings.xml", &big_sst),
        ("xl/worksheets/sheet1.xml", reuse_sheet.as_bytes()),
    ]);
    preflight_archive(&reuse_xlsx).unwrap();
    let mut wb = open_xlsx(&reuse_xlsx).unwrap();
    let err = scan_worksheet_with_limits(
        &mut wb,
        "Sheet1",
        &task,
        MAX_SCANNED_RAW_CELLS,
        MAX_SCANNED_NON_EMPTY_CELLS,
        MAX_SCANNED_RAW_CELLS,
    )
    .err()
    .expect("1 MiB 共享字符串跨 70 格复用超过 64 MiB 配额必须被拦截");
    assert_eq!(err.code, "XLSX_TEXT_LIMIT_EXCEEDED");

    // 3. 合法 40,000 字符单元格（略超 MAX_CELL_CHARS 但远小于 4 MiB）仍正常读出并沿用下游截断语义
    let mut long_normal_sst = Vec::with_capacity(41_000);
    long_normal_sst.extend_from_slice(
        br#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="1" uniqueCount="1"><si><t>"#,
    );
    long_normal_sst.resize(long_normal_sst.len() + 40_000, b'C');
    long_normal_sst.extend_from_slice(b"</t></si></sst>");
    let normal_xlsx =
        build_minimal_openable_xlsx_with_extra_parts(&[("xl/sharedStrings.xml", &long_normal_sst)]);
    preflight_archive(&normal_xlsx).unwrap();
    let mut wb = open_xlsx(&normal_xlsx).unwrap();
    let scanned = scan_worksheet_with_limits(
        &mut wb,
        "Sheet1",
        &task,
        MAX_SCANNED_RAW_CELLS,
        MAX_SCANNED_NON_EMPTY_CELLS,
        MAX_SCANNED_RAW_CELLS,
    )
    .expect("40,000 字符单元格不应被单格安全上限误杀");
    assert_eq!(scanned.sparse_rows.len(), 1);
}

#[test]
fn preflight_archive_blocks_chartsheet_dialogsheet_and_root_theme_bypasses() {
    let evil_sheet = br#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="B2:A1"/><sheetData/></worksheet>"#;

    // 1. chartsheet 关系指向 xl/custom/evil.xml（含反向 <dimension ref="B2:A1"/>）必须被精准拦截
    let chartsheet_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chartsheet" Target="custom/evil.xml"/></Relationships>"#;
    let chartsheet_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[
        ("xl/_rels/workbook.xml.rels", chartsheet_rels),
        ("xl/custom/evil.xml", evil_sheet),
    ]);
    let err = preflight_archive(&chartsheet_xlsx)
        .expect_err("chartsheet 指向含非法 dimension 的部件必须在预检拦截");
    assert_eq!(err.code, "XLSX_CELL_COORD_INVALID");

    // 2. dialogsheet 关系指向 xl/custom/evil_dialog.xml 同样必须被拦截
    let dialogsheet_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/dialogsheet" Target="custom/evil_dialog.xml"/></Relationships>"#;
    let dialogsheet_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[
        ("xl/_rels/workbook.xml.rels", dialogsheet_rels),
        ("xl/custom/evil_dialog.xml", evil_sheet),
    ]);
    let err = preflight_archive(&dialogsheet_xlsx)
        .expect_err("dialogsheet 指向含非法 dimension 的部件必须在预检拦截");
    assert_eq!(err.code, "XLSX_CELL_COORD_INVALID");

    // 3. 被 <sheet r:id="rId1"/> 引用但使用 External TargetMode 或未知关系类型同样拦截
    let external_custom_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://example.invalid/customSheet" Target="https://evil.test/s.xml" TargetMode="External"/></Relationships>"#;
    let external_custom_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/_rels/workbook.xml.rels",
        external_custom_rels,
    )]);
    let err = preflight_archive(&external_custom_xlsx)
        .expect_err("被 <sheet r:id> 引用的 External 关系必须拒收");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 4. 合法空 chartsheet 不得被误杀
    let valid_chartsheet_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chartsheet" Target="chartsheets/sheet1.xml"/></Relationships>"#;
    let valid_chartsheet = br#"<?xml version="1.0" encoding="UTF-8"?><chartsheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetViews><sheetView workbookViewId="0"/></sheetViews></chartsheet>"#;
    let valid_chart_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[
        ("xl/_rels/workbook.xml.rels", valid_chartsheet_rels),
        ("xl/chartsheets/sheet1.xml", valid_chartsheet),
    ]);
    preflight_archive(&valid_chart_xlsx).expect("合法空 chartsheet 必须正常放行");

    // 5. 根目录 workbook.xml + 超过 8 MiB 的 theme/theme1.xml -> 必须触发 XLSX_ARCHIVE_TOO_LARGE
    let mut huge_root_theme = Vec::with_capacity(8 * 1024 * 1024 + 256);
    huge_root_theme.extend_from_slice(b"<theme><!--");
    huge_root_theme.resize(8 * 1024 * 1024 + 64, b'R');
    huge_root_theme.extend_from_slice(b"--></theme>");
    let root_wb_theme_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="workbook.xml"/></Relationships>"#,
        ),
        (
            "workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        ),
        ("theme/theme1.xml", &huge_root_theme),
    ]);
    let err = preflight_archive(&root_wb_theme_xlsx)
        .expect_err("根目录 workbook.xml 搭配超大 theme/theme1.xml 必须被拦截");
    assert_eq!(err.code, "XLSX_ARCHIVE_TOO_LARGE");
}

#[test]
fn preflight_archive_rejects_prefixed_decoy_and_duplicate_rels_row_cell_attrs() {
    // 1. 根 .rels 带 x:Type 覆盖 officeDocument 必须返回 XLSX_ARCHIVE_INVALID
    let root_type_decoy = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships" xmlns:x="urn:decoy"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" x:Type="urn:benign" Target="xl/workbook.xml"/></Relationships>"#;
    let xlsx = build_minimal_openable_xlsx_with_extra_parts(&[("_rels/.rels", root_type_decoy)]);
    let err = preflight_archive(&xlsx)
        .expect_err("根 .rels 中 Type 与 x:Type 并存必须返回 XLSX_ARCHIVE_INVALID");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 2. 根 .rels 与工作簿 .rels 中 TargetMode="External" x:TargetMode="Internal" 必须返回 XLSX_ARCHIVE_INVALID
    let root_mode_decoy = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships" xmlns:x="urn:decoy"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="https://attacker.example/wb.xml" TargetMode="External" x:TargetMode="Internal"/></Relationships>"#;
    let xlsx = build_minimal_openable_xlsx_with_extra_parts(&[("_rels/.rels", root_mode_decoy)]);
    let err = preflight_archive(&xlsx)
        .expect_err("根 .rels 中 TargetMode=External 与 x:TargetMode=Internal 必须拦截");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    let sheet_rels_decoy = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships" xmlns:x="urn:decoy"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="https://attacker.example/sheet.xml" TargetMode="External" x:TargetMode="Internal"/></Relationships>"#;
    let xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/_rels/workbook.xml.rels",
        sheet_rels_decoy,
    )]);
    let err = preflight_archive(&xlsx)
        .expect_err("工作簿 .rels 中 TargetMode=External 与 x:TargetMode=Internal 必须拦截");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    let sheet_rels_type_decoy = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships" xmlns:x="urn:decoy"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" x:Type="urn:benign" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/_rels/workbook.xml.rels",
        sheet_rels_type_decoy,
    )]);
    let err = preflight_archive(&xlsx).expect_err("工作簿 .rels 中 Type 与 x:Type 并存必须拦截");
    assert_eq!(err.code, "XLSX_ARCHIVE_INVALID");

    // 3. 工作表 <row r="1048577" x:r="1">、<c r="ZZZZZZZZ1" x:r="A1"> 与重复 r 必须返回 XLSX_ARCHIVE_INVALID
    for (label, sheet_xml) in [
        (
            "<row r=1048577 x:r=1>",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:x="urn:decoy"><sheetData><row r="1048577" x:r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#,
        ),
        (
            "<row r=1048576 x:r=1> 隐式递推绕过",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:x="urn:decoy"><sheetData><row r="1048576" x:r="1"><c r="A1048576"><v>1</v></c></row><row><c><v>2</v></c></row></sheetData></worksheet>"#,
        ),
        (
            "<c r=ZZZZZZZZ1 x:r=A1>",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:x="urn:decoy"><sheetData><row r="1"><c r="ZZZZZZZZ1" x:r="A1"><v>1</v></c></row></sheetData></worksheet>"#,
        ),
        (
            "<dimension ref=B2:A1 x:ref=A1:A1>",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:x="urn:decoy"><dimension ref="B2:A1" x:ref="A1:A1"/><sheetData/></worksheet>"#,
        ),
        (
            "<row r=1 r=1> 重复无前缀属性",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1" r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#,
        ),
    ] {
        let xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
            "xl/worksheets/sheet1.xml",
            sheet_xml.as_bytes(),
        )]);
        let err = preflight_archive(&xlsx)
            .err()
            .unwrap_or_else(|| panic!("{label} 必须在 preflight_archive 拒收"));
        assert_eq!(err.code, "XLSX_ARCHIVE_INVALID", "{label}");
    }
}

#[test]
fn scan_worksheet_enforces_text_budget_for_long_custom_format_notes() {
    let task = crate::api::tasks::Context::default();
    let long_format_code = format!("{}#0", "￥".repeat(80));
    let styles_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts count="1"><numFmt numFmtId="164" formatCode="{long_format_code}"/></numFmts><fonts count="1"><font><name val="Calibri"/></font></fonts><fills count="1"><fill><patternFill patternType="none"/></fill></fills><borders count="1"><border/></borders><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/><xf numFmtId="164" fontId="0" fillId="0" borderId="0" applyNumberFormat="1"/></cellXfs></styleSheet>"#
    );
    let wb_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;

    // 1. 400 个短数值单元格复用同一长自定义 formatCode：原始单元格文本为 0 字节，
    //    但累计 format_notes 超过 64 KiB 预算，必须触发 XLSX_TEXT_LIMIT_EXCEEDED。
    let mut heavy_sheet = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for row in 1..=400 {
        heavy_sheet.push_str(&format!(
            r#"<row r="{row}"><c r="A{row}" s="1"><v>1</v></c></row>"#
        ));
    }
    heavy_sheet.push_str("</sheetData></worksheet>");
    let heavy_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[
        ("xl/_rels/workbook.xml.rels", wb_rels),
        ("xl/styles.xml", styles_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", heavy_sheet.as_bytes()),
    ]);
    preflight_archive(&heavy_xlsx).unwrap();
    let mut wb = open_xlsx(&heavy_xlsx).unwrap();
    let err = scan_worksheet_with_text_limits(
        &mut wb,
        "Sheet1",
        &task,
        MAX_SCANNED_RAW_CELLS,
        MAX_SCANNED_NON_EMPTY_CELLS,
        MAX_SCANNED_RAW_CELLS,
        MAX_SINGLE_CELL_RAW_BYTES,
        64 * 1024,
    )
    .err()
    .expect("海量带长自定义 formatCode 的短数值格必须计入累计文本预算并拦截");
    assert_eq!(err.code, "XLSX_TEXT_LIMIT_EXCEEDED");

    // 2. 正常规模的自定义格式表格在默认 64 MiB 预算下不受影响，仍完整生成 format_notes
    let small_sheet = br#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" s="1"><v>1</v></c></row><row r="2"><c r="A2" s="1"><v>2</v></c></row><row r="3"><c r="A3" s="1"><v>3</v></c></row></sheetData></worksheet>"#;
    let small_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[
        ("xl/_rels/workbook.xml.rels", wb_rels),
        ("xl/styles.xml", styles_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", small_sheet),
    ]);
    preflight_archive(&small_xlsx).unwrap();
    let mut small_wb = open_xlsx(&small_xlsx).unwrap();
    let scanned = scan_worksheet_with_limits(
        &mut small_wb,
        "Sheet1",
        &task,
        MAX_SCANNED_RAW_CELLS,
        MAX_SCANNED_NON_EMPTY_CELLS,
        MAX_SCANNED_RAW_CELLS,
    )
    .expect("正常带自定义格式的教学工作表不应被预算上限误杀");
    assert_eq!(scanned.format_notes.len(), 3);
}

#[test]
fn preflight_archive_blocks_short_rel_type_xmlns_id_blank_sheet_id_and_duplicate_rels_ids() {
    let evil_sheet = br#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="B2:A1"/><sheetData/></worksheet>"#;

    // 1. 非常规目录工作表 + 不含前导 `/` 的短名 Type="worksheet" 必须被预检发现并拦截
    let short_type_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="worksheet" Target="hidden_dir/evil.xml"/></Relationships>"#;
    let short_type_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[
        ("xl/_rels/workbook.xml.rels", short_type_rels),
        ("xl/hidden_dir/evil.xml", evil_sheet),
    ]);
    let err = preflight_archive(&short_type_xlsx)
        .expect_err("短名 Type=\"worksheet\" 指向非常规目录的非法工作表必须被预检拦截");
    assert_eq!(err.code, "XLSX_CELL_COORD_INVALID");

    // 1b. 短名 Type="sharedStrings" 指向非标准文件名恶意 sst 同样必须被拦截
    let short_sst_rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="sharedStrings" Target="custom_sst.xml"/></Relationships>"#;
    let malicious_sst = br#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" uniqueCount="2000000000"/>"#;
    let short_sst_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[
        ("xl/_rels/workbook.xml.rels", short_sst_rels),
        ("xl/custom_sst.xml", malicious_sst),
    ]);
    let err = preflight_archive(&short_sst_xlsx)
        .expect_err("短名 Type=\"sharedStrings\" 指向的恶意共享字符串表必须被拦截");
    assert_eq!(err.code, "XLSX_SHARED_STRINGS_LIMIT_EXCEEDED");

    // 2. <sheet xmlns:id="...">、重复/多前缀 id 属性、空/纯空白 r:id 必须一律返回 XLSX_ARCHIVE_INVALID
    for (label, workbook_xml) in [
        (
            "sheet 含 xmlns:id 歧义属性",
            r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" xmlns:id="rId1" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "sheet 多前缀重复 id 属性",
            r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:x="urn:decoy"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1" x:id="rId2"/></sheets></workbook>"#,
        ),
        (
            "sheet 纯空白关系 ID",
            r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="   "/></sheets></workbook>"#,
        ),
        (
            "sheet 空关系 ID",
            r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id=""/></sheets></workbook>"#,
        ),
    ] {
        let xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
            "xl/workbook.xml",
            workbook_xml.as_bytes(),
        )]);
        let err = preflight_archive(&xlsx)
            .err()
            .unwrap_or_else(|| panic!("{label} 必须返回 XLSX_ARCHIVE_INVALID"));
        assert_eq!(err.code, "XLSX_ARCHIVE_INVALID", "{label}");
    }

    // 3. .rels 中 Relationship Id 缺失、纯空白或重复出现必须返回 XLSX_ARCHIVE_INVALID
    for (label, part_name, rels_xml) in [
        (
            "工作簿 rels 缺少 Id",
            "xl/_rels/workbook.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
        (
            "工作簿 rels 纯空白 Id",
            "xl/_rels/workbook.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="  " Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
        (
            "工作簿 rels 重复 Id",
            "xl/_rels/workbook.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com" TargetMode="External"/></Relationships>"#,
        ),
        (
            "根 rels 重复 Id",
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/><Relationship Id=" rId1 " Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/></Relationships>"#,
        ),
    ] {
        let xlsx =
            build_minimal_openable_xlsx_with_extra_parts(&[(part_name, rels_xml.as_bytes())]);
        let err = preflight_archive(&xlsx)
            .err()
            .unwrap_or_else(|| panic!("{label} 必须返回 XLSX_ARCHIVE_INVALID"));
        assert_eq!(err.code, "XLSX_ARCHIVE_INVALID", "{label}");
    }

    // 4. 正常标准 .xlsx 不受影响
    let normal_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[]);
    preflight_archive(&normal_xlsx).expect("正常标准 xlsx 必须正常通过预检");
}

#[test]
fn literal_digests_filters_invalid_lines_and_preflight_blocks_oversized_worksheet_nodes() {
    // 1. literal_digests 仅接受 64 位小写 hex 或 v2: + 64 位小写 hex，过滤非法短行、大写 hex、超长无换行行
    let valid_v1 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let valid_v2 = "v2:fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    let mut digest_payload = String::new();
    for _ in 0..1_000 {
        digest_payload.push_str("a\n");
    }
    digest_payload.push_str(&"z".repeat(4_096));
    digest_payload.push('\n');
    digest_payload.push_str("v2:ABCD\n");
    digest_payload.push_str(&format!("{}\n", valid_v1.to_ascii_uppercase()));
    digest_payload.push_str(&format!("{valid_v1}\r\n"));
    digest_payload.push_str(valid_v2);
    let digest_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        LITERAL_DIGESTS,
        digest_payload.as_bytes(),
    )]);
    let parsed = literal_digests(&digest_xlsx);
    assert_eq!(parsed.len(), 2);
    assert!(parsed.contains(valid_v1));
    assert!(parsed.contains(valid_v2));

    // 1b. 超过最大允许条数限制时直接中止返回空集
    let mut too_many = HashSet::new();
    let mut buf = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_vec();
    let mut overflow = false;
    assert!(push_literal_digest_line(
        &mut buf,
        &mut overflow,
        &mut too_many,
        1
    ));
    assert_eq!(too_many.len(), 1);
    buf = b"fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210".to_vec();
    assert!(!push_literal_digest_line(
        &mut buf,
        &mut overflow,
        &mut too_many,
        1
    ));

    // 2. 工作表单个超大内联字符串 <is><t>（> 4 MiB）在 preflight_archive 阶段即报 XLSX_CELL_TOO_LARGE
    let mut huge_inline_sheet = Vec::with_capacity(MAX_SINGLE_CELL_RAW_BYTES + 256);
    huge_inline_sheet.extend_from_slice(
        br#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>"#,
    );
    huge_inline_sheet.resize(
        huge_inline_sheet.len() + MAX_SINGLE_CELL_RAW_BYTES + 1,
        b'X',
    );
    huge_inline_sheet.extend_from_slice(b"</t></is></c></row></sheetData></worksheet>");
    let huge_inline_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/worksheets/sheet1.xml",
        &huge_inline_sheet,
    )]);
    let err = preflight_archive(&huge_inline_xlsx)
        .expect_err("超过 4 MiB 的单个 <is><t> 节点必须在 preflight_archive 拦截");
    assert_eq!(err.code, "XLSX_CELL_TOO_LARGE");

    // 3. 工作表单个超大公式 <f>（> 4 MiB）在 preflight_archive 阶段即报 XLSX_CELL_TOO_LARGE
    let mut huge_formula_sheet = Vec::with_capacity(MAX_SINGLE_CELL_RAW_BYTES + 256);
    huge_formula_sheet.extend_from_slice(
        br#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><f>"#,
    );
    huge_formula_sheet.resize(
        huge_formula_sheet.len() + MAX_SINGLE_CELL_RAW_BYTES + 1,
        b'1',
    );
    huge_formula_sheet.extend_from_slice(b"</f></c></row></sheetData></worksheet>");
    let huge_formula_xlsx = build_minimal_openable_xlsx_with_extra_parts(&[(
        "xl/worksheets/sheet1.xml",
        &huge_formula_sheet,
    )]);
    let err = preflight_archive(&huge_formula_xlsx)
        .expect_err("超过 4 MiB 的单个 <f> 公式节点必须在 preflight_archive 拦截");
    assert_eq!(err.code, "XLSX_CELL_TOO_LARGE");
}
