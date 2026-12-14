// Run through the workspace Office acceptance driver with synthetic inputs and a private database.
fn acceptance_directory() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("TK_REVIEW19").unwrap())
}
fn acceptance_file<T: serde::Serialize>(name: &str, body: &T) {
    std::fs::write(
        acceptance_directory().join(name),
        serde_json::to_vec_pretty(body).unwrap(),
    )
    .unwrap();
}
#[tokio::test]
#[ignore = "uses the isolated Office acceptance manifest and original fixtures"]
async fn office_acceptance() {
    let out = acceptance_directory();
    let persistent = std::env::var_os("TKUP_ACCEPTANCE_DB").map(std::path::PathBuf::from);
    if let Some(root) = &persistent {
        assert_eq!(root, &std::env::temp_dir().join("question-bank"));
    }
    let dir = persistent
        .clone()
        .unwrap_or_else(|| test_root("office-acceptance"));
    let db = crate::api::open_database(&dir, "test").await.unwrap();
    let pool = db.pool();
    let (subject, chapter) =
        insert_test_classification(pool, &Uuid::now_v7().to_string(), "1").await;
    let manual: Vec<(String, QuestionDraftApi)> =
        serde_json::from_slice(&std::fs::read(out.join("manual.json")).unwrap()).unwrap();
    let mut identity = Vec::new();
    let mut ids = Vec::new();
    let mut exported = Vec::new();
    for (label, mut q) in manual {
        q.id = None;
        q.subject_id = subject.clone();
        q.chapter_id = chapter.clone();
        let check = check_question_duplicate(pool, &q).await.unwrap();
        let id = save_question(pool, &q, "test").await.unwrap().id;
        let saved = get_question(pool, &id).await.unwrap().unwrap();
        identity.push(serde_json::json!({"label":label, "status":check.status, "options":saved.options.iter().map(|o|&o.content.plain_text).collect::<Vec<_>>(),"answer":saved.answer.plain_text}));
        let input:super::super::models::PaperApi=serde_json::from_value(serde_json::json!({
                "id":"","title":label,"compositionMode":"manual","status":"saved",
                "items":[{"id":Uuid::now_v7().to_string(),"position":0,"sourceQuestionId":id,"snapshot":saved}],
                "exportContentMode":"paper_only","subjectSummaryText":"","rowVersion":0,"createdAt":1,"updatedAt":1
            })).unwrap();
        let paper = super::super::papers::save_paper(pool, &input, "test")
            .await
            .unwrap();
        ids.push((label.clone(), paper.id));
        if label.starts_with("docx-export-") {
            let p = out.join(format!("{label}.docx"));
            let tx = pool.begin().await.unwrap();
            let response = super::super::paper_export::export_question_bank_docx(
                &db,
                tx,
                vec![saved.clone()],
                p.to_string_lossy().into_owned(),
            )
            .await;
            exported
                .push(serde_json::json!({"name":label,"error":response.err().map(|e|e.message)}));
        }
        if label == "audit-export-bulk" {
            super::super::question_bank_export::export_question_bank(
                &db,
                "docx",
                out.join("bulk.docx").to_string_lossy().into_owned(),
            )
            .await
            .unwrap();
        }
        if label == "audit-export-src" {
            let outpath = out.join("audit-native-placeholder.docx");
            let tx = pool.begin().await.unwrap();
            super::super::paper_export::export_question_bank_docx(
                &db,
                tx,
                vec![saved.clone()],
                outpath.to_string_lossy().into_owned(),
            )
            .await
            .unwrap();
        }
        if label == "roundtrip-indent" || label == "makefile-roundtrip" {
            let staging = out.join(if label == "makefile-roundtrip" {
                "makefile-current.xlsx"
            } else {
                "current-export-literal.xlsx"
            });
            super::super::question_bank_export::write_xlsx_archive(
                std::fs::File::create(staging).unwrap(),
                std::slice::from_ref(&saved),
                8 * 1024 * 1024,
            )
            .unwrap();
        }
        if label == "cache-control" {
            let staging = dir.join("oversize-export.xlsx");
            let err = super::super::question_bank_export::write_xlsx_archive(
                std::fs::File::create(staging).unwrap(),
                &[saved],
                8 * 1024 * 1024,
            )
            .unwrap_err();
            assert!(err.message.contains("答案") && err.message.contains("第 2 行"));
            acceptance_file("export-limit.json", &err.message);
        }
    }
    acceptance_file("docx-exports.json", &exported);
    acceptance_file("native-identity.json", &identity);

    let sources: Vec<(String, String, String)> =
        serde_json::from_slice(&std::fs::read(out.join("sources.json")).unwrap()).unwrap();
    let mut analysed = Vec::new();
    let mut consumed = Vec::new();
    for (label, kind, input_path) in sources {
        let actual = if label == "literal-make" {
            out.join("makefile-current.xlsx")
        } else if label == "roundtrip-indent" || input_path == "native-roundtrip" {
            out.join("current-export-literal.xlsx")
        } else {
            std::path::PathBuf::from(input_path)
        };
        let bytes = std::fs::read(&actual).unwrap();
        consumed.push(serde_json::json!({"label":label, "kind":kind,"path":actual.file_name().unwrap().to_str().unwrap(),"sha256":format!("{:x}",<sha2::Sha256 as sha2::Digest>::digest(&bytes))}));
        let input_path = actual.to_string_lossy().into_owned();
        let data = if kind == "word" {
            let p = match super::super::docx::prepare_word_import(
                super::super::models::AnalyzeDocxRequestApi { input_path },
            ) {
                Ok(p) => p,
                Err(error) => {
                    analysed
                        .push(serde_json::json!({"label":label,"kind":kind,"error":error.message}));
                    continue;
                }
            };
            assert!(p.analysis.is_valid);
            if !p.images.is_empty() || !p.formulas.is_empty() || !p.tables.is_empty() {
                let b = super::super::resources::begin_word_import(db.pool(), db.paths(), p)
                    .await
                    .unwrap();
                let mut payloads = Vec::new();
                for occurrence in &b.images {
                    let payload = super::super::resources::get_managed_image(
                        db.pool(),
                        db.paths(),
                        &occurrence.resource_id,
                    )
                    .await
                    .unwrap();
                    payloads.push(payload);
                }
                let mut a = serde_json::to_value(b.analysis).unwrap();
                a["auditManagedImages"] = serde_json::to_value(payloads).unwrap();
                a["auditImages"] = serde_json::to_value(b.images).unwrap();
                a["auditFormulas"] = serde_json::to_value(b.formulas).unwrap();
                a["auditTables"] = serde_json::to_value(b.tables).unwrap();
                super::super::drafts::delete_word_import_draft(db.pool())
                    .await
                    .unwrap();

                a
            } else {
                serde_json::to_value(p.analysis).unwrap()
            }
        } else {
            let a = super::super::excel_import::prepare_import(
                super::super::models::ExcelImportRequestApi {
                    input_path,
                    sheet_name: None,
                },
            )
            .unwrap()
            .analysis;
            serde_json::to_value(a).unwrap()
        };
        analysed.push(serde_json::json!({"label":label,"kind":kind,"data":data}));
    }
    acceptance_file("native-analysis.json", &analysed);
    acceptance_file("consumed-office.json", &consumed);
    db.close().await;
    drop(db);
    let reopened = crate::api::open_database(&dir, "test").await.unwrap();
    let mut papers = Vec::new();
    for (label, id) in ids {
        let paper = super::super::papers::get_paper(reopened.pool(), &id)
            .await
            .unwrap()
            .unwrap();
        let source = paper.items[0].source_question_id.as_ref().unwrap();
        let saved = get_question(reopened.pool(), source)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::to_value(&saved.answer).unwrap(),
            serde_json::to_value(&paper.items[0].snapshot.answer).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&saved.options).unwrap(),
            serde_json::to_value(&paper.items[0].snapshot.options).unwrap()
        );
        papers.push(serde_json::json!([label, paper]));
    }
    acceptance_file("sqlite-papers.json", &papers);
    reopened.close().await;
    if persistent.is_none() {
        remove_test_root(&dir).await;
    }
}
