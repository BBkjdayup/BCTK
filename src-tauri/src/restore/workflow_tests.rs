//! Restart tests use separate real SQLite databases and .tqb archives. Directory
//! moves model a process stopping at each boundary, without touching user data.
use super::*;

struct Fixture {
    directory: PathBuf,
    data_root: PathBuf,
    restore_root: PathBuf,
    operation: PathBuf,
    journal: ActiveRestoreJournal,
    original_uuid: String,
    original_hashes: Vec<String>,
    incoming_hashes: Vec<String>,
}

async fn seed(database: &Database, label: &str) {
    sqlx::query("INSERT INTO subjects(id,name,name_key,sort_order,created_at_ms,updated_at_ms) VALUES(?,?,?,0,1,1)")
        .bind(Uuid::now_v7().to_string()).bind(label).bind(label)
        .execute(database.pool()).await.unwrap();
    let sid: String = sqlx::query_scalar("SELECT id FROM subjects WHERE name=?")
        .bind(label)
        .fetch_one(database.pool())
        .await
        .unwrap();
    let cid = Uuid::now_v7().to_string();
    sqlx::query("INSERT INTO chapters(id,subject_id,name,name_key,created_at_ms,updated_at_ms) VALUES(?,?,'one','one',1,1)").bind(&cid).bind(&sid).execute(database.pool()).await.unwrap();
    sqlx::query("INSERT INTO questions(id,question_type,subject_id,chapter_id,stem_json,answer_json,explanation_json,stem_plain,answer_plain,exact_fingerprint,created_at_ms,updated_at_ms) VALUES(?,'short_answer',?,?,'{\"schemaVersion\":1,\"html\":\"<p>audit keyword here</p>\",\"plainText\":\"audit keyword here\"}','{\"schemaVersion\":1,\"html\":\"<p>value</p>\",\"plainText\":\"value\"}','{\"schemaVersion\":1,\"html\":\"<p></p>\",\"plainText\":\"\"}','audit keyword here','value',zeroblob(32),1,1)").bind(Uuid::now_v7().to_string()).bind(&sid).bind(&cid).execute(database.pool()).await.unwrap();
    let png = include_bytes!("../../icons/32x32.png").as_slice();
    let docx = crate::docx::minimal_docx(&format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{label}</w:t></w:r></w:p></w:body></w:document>"#
    ));
    fs::write(
        database
            .paths()
            .data_root()
            .join("resources/registered.png"),
        png,
    )
    .unwrap();
    fs::write(
        database
            .paths()
            .data_root()
            .join("templates/registered.docx"),
        &docx,
    )
    .unwrap();
    sqlx::query("INSERT INTO resources(id,sha256,resource_kind,mime_type,storage_rel_path,byte_size,created_at_ms) VALUES(?,?,'image','image/png','registered.png',?,1)")
        .bind(Uuid::now_v7().to_string()).bind(Sha256::digest(png).to_vec()).bind(png.len() as i64).execute(database.pool()).await.unwrap();
    sqlx::query("INSERT INTO word_templates(id,name,name_key,file_rel_path,file_sha256,file_byte_size,analysis_status,analysis_json,parser_version,created_at_ms,updated_at_ms) VALUES(?,'test','test','registered.docx',?,?,'ready','{}','test',1,1)")
        .bind(Uuid::now_v7().to_string()).bind(Sha256::digest(&docx).to_vec()).bind(docx.len() as i64).execute(database.pool()).await.unwrap();
    for name in ["resources", "templates"] {
        fs::write(
            database.paths().data_root().join(name).join("fixture.txt"),
            label,
        )
        .unwrap();
    }
}

fn component_hashes(root: &Path) -> Vec<String> {
    COMPONENTS
        .iter()
        .map(|name| hash_candidate_tree_blocking(&root.join(name)).unwrap())
        .collect()
}

async fn prepared_fixture() -> (PathBuf, PathBuf, AppState, Database, RestorePlanApi, String) {
    prepared_fixture_at(false).await
}

async fn prepared_fixture_at(
    moved: bool,
) -> (PathBuf, PathBuf, AppState, Database, RestorePlanApi, String) {
    let directory =
        std::env::temp_dir().join(format!("tk-restore-restart-{}", Uuid::now_v7().simple()));
    fs::create_dir(&directory).unwrap();
    let source = crate::api::open_database(directory.join("source"), "0.1.101-test")
        .await
        .unwrap();
    seed(&source, "backup-content").await;
    let archive = directory.join("source.tqb");
    backups::create_manual_backup(&source, archive.clone(), "0.1.101-test")
        .await
        .unwrap();
    source.close().await;
    drop(source);

    let data_root = directory.join("live");
    let source_root = if moved {
        directory.join("before-move")
    } else {
        data_root.clone()
    };
    let mut state = AppState::initialize(source_root.clone(), "0.1.101-test".into()).await;
    assert!(state.initialization_error().await.is_none());
    let database = state.database().await.unwrap();
    seed(&database, "original-content").await;
    let original_uuid = database.database_uuid().await.unwrap();
    drop(database);
    if moved {
        use crate::{api::models::ScheduleDataMoveRequestApi, data_move};
        let local = directory.join("local");
        let bootstrap = local.join("bootstrap");
        fs::create_dir(&data_root).unwrap();
        let plan = data_move::prepare_data_move(&state, data_root.clone())
            .await
            .unwrap();
        let scheduled = data_move::schedule_data_move(
            &state,
            &bootstrap,
            &ScheduleDataMoveRequestApi {
                move_token: plan.move_token,
                expected_source_data_root: plan.source_data_root,
                expected_target_data_root: plan.target_data_root,
                confirmed_keep_old_data: true,
            },
        )
        .await
        .unwrap();
        drop(state);
        state = crate::startup::initialize(
            source_root,
            local,
            "0.1.101-test".into(),
            &Default::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            fs::canonicalize(state.data_root()).unwrap(),
            fs::canonicalize(&data_root).unwrap()
        );
        data_move::acknowledge_data_move_result(&bootstrap, &scheduled.operation_id).unwrap();
    }
    let owned: Database = (*state.database().await.unwrap()).clone();
    let plan = prepare_restore(&state, archive).await.unwrap();
    assert_ne!(plan.incoming_summary.database_uuid, original_uuid);
    (directory, data_root, state, owned, plan, original_uuid)
}

impl Fixture {
    async fn new() -> Self {
        Self::scheduled(false).await
    }

    async fn scheduled(moved: bool) -> Self {
        let (directory, data_root, state, owned, plan, original_uuid) =
            prepared_fixture_at(moved).await;
        schedule_restore(
            &state,
            &ScheduleRestoreRequestApi {
                restore_token: plan.restore_token.clone(),
                expected_archive_sha256_hex: plan.archive_inspection.archive_sha256_hex,
                confirmed_current_data_replacement: true,
            },
        )
        .await
        .unwrap();
        owned.close().await;
        drop(owned);
        drop(state);
        let restore_root = existing_restore_root(&data_root).unwrap().unwrap();
        let operation = checked_operation_dir(&restore_root, &plan.restore_token).unwrap();
        let journal = read_json(&restore_root.join("active.json")).unwrap();
        validate_active_restore(&data_root, &operation, &journal)
            .await
            .unwrap();
        let original_hashes = component_hashes(&data_root);
        let incoming_hashes = component_hashes(&operation.join("incoming"));
        Self {
            directory,
            data_root,
            restore_root,
            operation,
            journal,
            original_uuid,
            original_hashes,
            incoming_hashes,
        }
    }

    async fn switch(&self) {
        switch_operation(&self.data_root, &self.operation, &self.journal)
            .await
            .unwrap();
    }

    fn interrupt_switch(&self, completed_moves: usize) {
        let old = self.operation.join("old");
        fs::create_dir(&old).unwrap();
        let moves = COMPONENTS
            .iter()
            .map(|name| (self.data_root.join(name), old.join(name)))
            .chain(COMPONENTS.iter().map(|name| {
                (
                    self.operation.join("incoming").join(name),
                    self.data_root.join(name),
                )
            }));
        for (source, destination) in moves.take(completed_moves) {
            fs::rename(source, destination).unwrap();
        }
    }

    async fn interrupt_rollback(&self, completed_moves: usize) -> PathBuf {
        self.switch().await;
        let rejected = self.operation.join("failed-new");
        fs::create_dir(&rejected).unwrap();
        let moves = COMPONENTS.iter().rev().flat_map(|name| {
            [
                (self.data_root.join(name), rejected.join(name)),
                (
                    self.operation.join("old").join(name),
                    self.data_root.join(name),
                ),
            ]
        });
        for (source, destination) in moves.take(completed_moves) {
            fs::rename(source, destination).unwrap();
        }
        rejected
    }

    async fn start_configured(&self) -> Result<AppState, String> {
        crate::startup::initialize(
            self.directory.join("before-move"),
            self.directory.join("local"),
            "0.1.101-test".into(),
            &Default::default(),
        )
        .await
    }

    async fn assert_configured_database(&self, expected_uuid: &str, label: &str) {
        let state = self.start_configured().await.unwrap();
        assert_eq!(
            fs::canonicalize(state.data_root()).unwrap(),
            fs::canonicalize(&self.data_root).unwrap()
        );
        let database = state.database().await.unwrap();
        assert_eq!(database.database_uuid().await.unwrap(), expected_uuid);
        let names: Vec<String> = sqlx::query_scalar("SELECT name FROM subjects")
            .fetch_all(database.pool())
            .await
            .unwrap();
        assert_eq!(names, vec![label]);
        database.verify_integrity().await.unwrap();
        drop(database);
        state.take_offline_for_test().await;
        for component in ["resources", "templates"] {
            assert_eq!(
                fs::read_to_string(self.data_root.join(component).join("fixture.txt")).unwrap(),
                label
            );
        }
    }

    fn assert_original_unchanged(&self) {
        assert_eq!(component_hashes(&self.data_root), self.original_hashes);
    }

    fn assert_finished(&self, outcome: &str) {
        assert!(!self.restore_root.join("active.json").exists());
        let terminal: RestoreResultApi = read_json(&self.operation.join("terminal.json")).unwrap();
        let last = get_last_restore_result(&self.data_root).unwrap().unwrap();
        assert_eq!(terminal.operation_id, self.journal.operation_id);
        assert_eq!(terminal.outcome, outcome);
        assert_eq!(
            serde_json::to_value(terminal).unwrap(),
            serde_json::to_value(last).unwrap()
        );
    }

    async fn assert_database(&self, expected_uuid: &str, label: &str) {
        let state = crate::startup::initialize_data_root(
            self.data_root.clone(),
            "0.1.101-test".into(),
            &crate::startup::StartupProgress::default(),
        )
        .await;
        assert!(state.initialization_error().await.is_none());
        let database = state.database().await.unwrap();
        assert_eq!(database.database_uuid().await.unwrap(), expected_uuid);
        let names: Vec<String> = sqlx::query_scalar("SELECT name FROM subjects ORDER BY name")
            .fetch_all(database.pool())
            .await
            .unwrap();
        assert_eq!(names, vec![label]);
        database.verify_integrity().await.unwrap();
        database.close().await;
        drop(database);
        drop(state);
        for name in ["resources", "templates"] {
            assert_eq!(
                fs::read_to_string(self.data_root.join(name).join("fixture.txt")).unwrap(),
                label
            );
        }
    }

    async fn cleanup(self) {
        let path = fs::canonicalize(&self.directory).unwrap();
        assert_eq!(
            path.parent(),
            Some(fs::canonicalize(std::env::temp_dir()).unwrap().as_path())
        );
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("tk-restore-restart-")
        );
        crate::db::remove_test_root(&path).await;
    }
}

#[tokio::test]
async fn moved_library_reopens_twice_after_each_switch_and_rollback_interruption() {
    for (rollback, moves) in (1..=6)
        .map(|n| (false, n))
        .chain((0..=6).map(|n| (true, n)))
    {
        let fixture = Fixture::scheduled(true).await;
        if rollback {
            fixture.interrupt_rollback(moves).await;
        } else {
            fixture.interrupt_switch(moves);
        }
        for _ in 0..2 {
            fixture
                .assert_configured_database(&fixture.original_uuid, "original-content")
                .await;
            fixture.assert_finished("rolled_back");
        }
        fixture.cleanup().await;
    }
}

#[tokio::test]
async fn moved_library_recovers_missing_or_empty_candidate_sqlite_after_switch_interruption() {
    for empty in [false, true] {
        let fixture = Fixture::scheduled(true).await;
        // Originals are already in old/. Only the incoming database directory
        // reached its live path when the process stopped.
        fixture.interrupt_switch(4);
        let database = fixture.data_root.join("database/zhitiku.sqlite3");
        if empty {
            fs::write(&database, b"").unwrap();
        } else {
            rename_with_retry(&database, &fixture.directory.join("missing.sqlite3")).unwrap();
        }
        assert_eq!(
            component_hashes(&fixture.operation.join("old")),
            fixture.original_hashes
        );
        for _ in 0..2 {
            fixture
                .assert_configured_database(&fixture.original_uuid, "original-content")
                .await;
            fixture.assert_finished("rolled_back");
        }
        let rejected = fixture
            .operation
            .join("failed-new/database/zhitiku.sqlite3");
        if empty {
            assert_eq!(fs::metadata(rejected).unwrap().len(), 0);
        } else {
            assert!(!rejected.exists());
        }
        fixture.cleanup().await;
    }
}

#[tokio::test]
async fn moved_library_gap_rejects_unsafe_candidate_and_unavailable_or_unrelated_original() {
    let fixture = Fixture::scheduled(true).await;
    fixture.interrupt_switch(4);
    let database = fixture.data_root.join("database/zhitiku.sqlite3");
    let incoming = fixture.directory.join("incoming.sqlite3");
    let retained = fixture.operation.join("old/database/zhitiku.sqlite3");
    let original = fixture.directory.join("original.sqlite3");
    rename_with_retry(&database, &incoming).unwrap();
    fs::create_dir(&database).unwrap();
    assert!(fixture.start_configured().await.is_err());
    assert!(database.is_dir());
    fs::remove_dir(&database).unwrap();
    rename_with_retry(&retained, &original).unwrap();
    assert!(fixture.start_configured().await.is_err());
    fs::write(&retained, b"").unwrap();
    assert!(fixture.start_configured().await.is_err());
    fs::copy(&incoming, &retained).unwrap();
    assert!(fixture.start_configured().await.is_err());
    assert!(fixture.restore_root.join("active.json").is_file());
    assert!(!fixture.operation.join("failed-new").exists());
    assert!(!database.exists());
    fs::remove_file(&retained).unwrap();
    rename_with_retry(&original, &retained).unwrap();
    fixture
        .assert_configured_database(&fixture.original_uuid, "original-content")
        .await;
    fixture.assert_finished("rolled_back");
    fixture.cleanup().await;
}

#[tokio::test]
async fn moved_library_requires_its_own_restore_journal_before_recovering_a_gap() {
    let fixture = Fixture::scheduled(true).await;
    fixture.interrupt_switch(1);
    let active = fixture.restore_root.join("active.json");
    fs::remove_file(&active).unwrap();
    assert!(fixture.start_configured().await.is_err());
    assert!(!fixture.data_root.join("database").exists());
    let mut unrelated = fixture.journal.clone();
    unrelated.operation_id = Uuid::now_v7().to_string();
    fs::write(&active, serde_json::to_vec(&unrelated).unwrap()).unwrap();
    assert!(fixture.start_configured().await.is_err());
    assert!(!fixture.data_root.join("database").exists());
    let mut mismatched = fixture.journal.clone();
    mismatched.incoming_tree_sha256_hex = "ab".repeat(32);
    fs::write(&active, serde_json::to_vec(&mismatched).unwrap()).unwrap();
    assert!(fixture.start_configured().await.is_err());
    assert!(!fixture.data_root.join("database").exists());
    fs::write(&active, serde_json::to_vec(&fixture.journal).unwrap()).unwrap();
    fixture
        .assert_configured_database(&fixture.original_uuid, "original-content")
        .await;
    fixture.assert_finished("rolled_back");
    fixture.cleanup().await;
}

// Older readers inspect every location-*.json before selecting the latest.
fn read_v1_locations(bootstrap: &Path, source_uuid: &str) -> Vec<(PathBuf, String)> {
    // Exact v1 layout in desktop 7242eb5, src-tauri/src/data_move.rs, lines 48-66.
    #[allow(dead_code)]
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct OldLocationRecord {
        version: u32,
        record_id: String,
        created_at: i64,
        operation_id: String,
        state: String,
        active_data_root: String,
        fallback_data_root: Option<String>,
        source_database_uuid: String,
        #[serde(default)]
        source_schema_version: Option<i64>,
        target_tree_sha256_hex: String,
        copied_file_count: u64,
        copied_byte_size: u64,
        duration_ms: i64,
        error_message: Option<String>,
    }
    let mut records = Vec::new();
    for entry in fs::read_dir(bootstrap).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let name = name.to_str().unwrap();
        if name.starts_with("location-") && name.ends_with(".json") {
            let record: OldLocationRecord = read_json(&entry.path()).unwrap();
            assert_eq!(record.version, 1);
            assert_eq!(record.source_database_uuid, source_uuid);
            records.push((entry.path(), record.record_id));
        }
    }
    records
}

fn simulate_v1_location(bootstrap: &Path, source_uuid: &str) {
    let records = read_v1_locations(bootstrap, source_uuid);
    assert_eq!(records.len(), 2);
    let (marker, id) = records
        .iter()
        .find(|(path, _)| path.to_str().unwrap().ends_with(".id.json"))
        .unwrap();
    let stem = marker
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_suffix(".id.json")
        .unwrap();
    rename_with_retry(marker, &bootstrap.join(format!("{stem}.json"))).unwrap();
    fs::remove_file(bootstrap.join(format!("identity-{id}.json"))).unwrap();
}

#[tokio::test]
async fn moved_library_keeps_strict_v1_records_readable_on_upgrade_and_restart() {
    let (directory, data_root, state, db, plan, original_uuid) = prepared_fixture_at(true).await;
    cancel_restore(&state, &plan.restore_token).await.unwrap();
    drop(db);
    state.take_offline_for_test().await;
    let local = directory.join("local");
    let bootstrap = local.join("bootstrap");
    simulate_v1_location(&bootstrap, &original_uuid);
    let progress = crate::startup::StartupProgress::default();
    let start = || {
        crate::startup::initialize(
            directory.join("before-move"),
            local.clone(),
            "0.1.113".into(),
            &progress,
        )
    };
    for _ in 0..2 {
        let opened = start().await.unwrap();
        assert_eq!(
            fs::canonicalize(opened.data_root()).unwrap(),
            fs::canonicalize(&data_root).unwrap()
        );
        assert_eq!(
            opened
                .database()
                .await
                .unwrap()
                .database_uuid()
                .await
                .unwrap(),
            original_uuid
        );
        opened.take_offline_for_test().await;
        assert_eq!(read_v1_locations(&bootstrap, &original_uuid).len(), 3);
    }
    drop(progress);
    crate::db::remove_test_root(&directory).await;
}

#[tokio::test]
async fn moved_library_inspects_identity_once_without_pending_restore() {
    use crate::restore::candidate::IDENTITY_INSPECTIONS;
    use std::cell::Cell;

    let fixture = Fixture::scheduled(true).await;
    rename_with_retry(
        &fixture.restore_root.join("active.json"),
        &fixture.directory.join("saved-active.json"),
    )
    .unwrap();
    for has_restore_dir in [true, false] {
        if !has_restore_dir {
            rename_with_retry(
                &fixture.restore_root,
                &fixture.directory.join("saved-restore"),
            )
            .unwrap();
        }
        IDENTITY_INSPECTIONS
            .scope(Cell::new(0), async {
                fixture
                    .assert_configured_database(&fixture.original_uuid, "original-content")
                    .await;
                assert_eq!(IDENTITY_INSPECTIONS.with(Cell::get), 1);
            })
            .await;
    }
    fixture.cleanup().await;
}

#[tokio::test]
async fn moved_library_rejects_missing_or_mismatched_identity_before_restore() {
    let fixture = Fixture::scheduled(true).await;
    let bootstrap = fixture.directory.join("local/bootstrap");
    let (_, id) = read_v1_locations(&bootstrap, &fixture.original_uuid)
        .into_iter()
        .find(|(path, _)| path.to_str().unwrap().ends_with(".id.json"))
        .unwrap();
    let identity = bootstrap.join(format!("identity-{id}.json"));
    let saved = fs::read(&identity).unwrap();
    fs::remove_file(&identity).unwrap();
    assert!(fixture.start_configured().await.is_err());
    for field in [
        "recordId",
        "operationId",
        "sourceDatabaseUuid",
        "activeDatabaseUuid",
    ] {
        let mut changed: serde_json::Value = serde_json::from_slice(&saved).unwrap();
        changed[field] = Uuid::now_v7().to_string().into();
        fs::write(&identity, serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(fixture.start_configured().await.is_err(), "{field}");
    }
    fixture.assert_original_unchanged();
    assert!(fixture.restore_root.join("active.json").is_file());
    fs::write(&identity, saved).unwrap();
    fixture
        .assert_configured_database(&fixture.journal.source_database_uuid, "backup-content")
        .await;
    fixture.assert_finished("success");
    fixture.cleanup().await;
}

#[tokio::test]
async fn moved_library_accepts_a_verified_restore_after_downgrade_only_once() {
    let fixture = Fixture::scheduled(true).await;
    let bootstrap = fixture.directory.join("local/bootstrap");
    let incoming = &fixture.journal.source_database_uuid;
    // The older client accepts the paired v1 record, but never updates the
    // identity file. Its acknowledged restore leaves only operation history.
    assert_eq!(
        read_v1_locations(&bootstrap, &fixture.original_uuid).len(),
        2
    );
    apply_pending_restore(&fixture.data_root)
        .await
        .unwrap()
        .unwrap();
    acknowledge_restore_result(&fixture.data_root, &fixture.journal.operation_id).unwrap();
    assert!(!fixture.restore_root.join("active.json").exists());
    assert!(!fixture.restore_root.join("last-result.json").exists());

    let plan_path = fixture.operation.join("plan.json");
    let plan: RestorePlanFile = read_json(&plan_path).unwrap();
    for stale_time in [1, i64::MAX] {
        let mut stale = plan.clone();
        stale.created_at = stale_time;
        fs::write(&plan_path, serde_json::to_vec(&stale).unwrap()).unwrap();
        assert!(fixture.start_configured().await.is_err());
    }
    fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();
    let old = fixture.operation.join("old/database");
    let original = fixture.directory.join("retained-original");
    let other = fixture.directory.join("source/database");
    rename_with_retry(&old, &original).unwrap();
    assert!(fixture.start_configured().await.is_err());
    rename_with_retry(&other, &old).unwrap();
    assert!(fixture.start_configured().await.is_err());
    rename_with_retry(&old, &other).unwrap();
    rename_with_retry(&original, &old).unwrap();

    // Replacing the restored library with the previously bound UUID is still
    // a mismatch, even before the first upgraded startup has published a pair.
    let live = fixture.data_root.join("database");
    let saved = fixture.directory.join("saved-live");
    let initial = fixture.directory.join("before-move/database");
    rename_with_retry(&live, &saved).unwrap();
    rename_with_retry(&initial, &live).unwrap();
    assert!(fixture.start_configured().await.is_err());
    rename_with_retry(&live, &initial).unwrap();
    rename_with_retry(&saved, &live).unwrap();
    assert_eq!(
        read_v1_locations(&bootstrap, &fixture.original_uuid).len(),
        2
    );
    for _ in 0..2 {
        fixture
            .assert_configured_database(incoming, "backup-content")
            .await;
        assert_eq!(
            read_v1_locations(&bootstrap, &fixture.original_uuid).len(),
            3
        );
    }

    // A second downgrade can deliberately restore the first library, provided
    // that this restore starts at B, the most recently registered UUID.
    let archive = fixture.directory.join("initial.tqb");
    let source = crate::api::open_database(fixture.directory.join("before-move"), "0.1.113")
        .await
        .unwrap();
    backups::create_manual_backup(&source, archive.clone(), "0.1.113")
        .await
        .unwrap();
    source.close().await;
    drop(source);
    let state = AppState::initialize(fixture.data_root.clone(), "0.1.113".into()).await;
    let plan = prepare_restore(&state, archive).await.unwrap();
    let scheduled = schedule_restore(
        &state,
        &ScheduleRestoreRequestApi {
            restore_token: plan.restore_token,
            expected_archive_sha256_hex: plan.archive_inspection.archive_sha256_hex,
            confirmed_current_data_replacement: true,
        },
    )
    .await
    .unwrap();
    drop(state);
    apply_pending_restore(&fixture.data_root)
        .await
        .unwrap()
        .unwrap();
    acknowledge_restore_result(&fixture.data_root, &scheduled.operation_id).unwrap();
    for _ in 0..2 {
        fixture
            .assert_configured_database(&fixture.original_uuid, "original-content")
            .await;
        assert_eq!(
            read_v1_locations(&bootstrap, &fixture.original_uuid).len(),
            4
        );
    }
    fixture.cleanup().await;
}

#[tokio::test]
async fn moved_library_tracks_verified_cross_uuid_restore_and_legacy_acknowledgement() {
    for (legacy, registered) in [(false, true), (true, true), (true, false)] {
        let fixture = Fixture::scheduled(true).await;
        let incoming = &fixture.journal.source_database_uuid;
        assert_ne!(incoming, &fixture.original_uuid);
        let bootstrap = fixture.directory.join("local/bootstrap");
        if legacy {
            // Older builds wrote no current UUID and removed last-result.json
            // on acknowledgement. Their operation's terminal record remains.
            simulate_v1_location(&bootstrap, &fixture.original_uuid);
            apply_pending_restore(&fixture.data_root)
                .await
                .unwrap()
                .unwrap();
        } else {
            fixture
                .assert_configured_database(incoming, "backup-content")
                .await;
        }
        fixture.assert_finished("success");
        acknowledge_restore_result(&fixture.data_root, &fixture.journal.operation_id).unwrap();
        if !registered {
            fs::remove_file(
                fixture
                    .directory
                    .join("local")
                    .join(crate::uninstall::UNINSTALL_DATA_ROOT_RECORD_FILENAME),
            )
            .unwrap();
        }
        for _ in 0..2 {
            fixture
                .assert_configured_database(incoming, "backup-content")
                .await;
            assert!(
                crate::data_move::get_last_data_move_result(&bootstrap)
                    .unwrap()
                    .is_none()
            );
        }
        // Keep the same directory marker, but swap only the installed database.
        // Even the previous migration UUID must not be accepted after restore.
        assert_eq!(
            read_v1_locations(&bootstrap, &fixture.original_uuid).len(),
            3
        );
        let current = fixture.data_root.join("database");
        rename_with_retry(&current, &fixture.directory.join("restored-database")).unwrap();
        rename_with_retry(&fixture.directory.join("before-move/database"), &current).unwrap();
        assert!(fixture.start_configured().await.is_err());
        fixture.cleanup().await;
    }
}

#[tokio::test]
async fn moved_library_retry_checks_identity_and_rescue_preserves_unreadable_original() {
    let (directory, live, state, db, plan, _) = prepared_fixture_at(true).await;
    cancel_restore(&state, &plan.restore_token).await.unwrap();
    db.close().await;
    drop(db);
    drop(state);
    let current = live.join("database");
    let damaged = b"damaged original SQLite";
    fs::write(current.join("zhitiku.sqlite3"), damaged).unwrap();
    let progress = crate::startup::StartupProgress::default();
    let start = || {
        crate::startup::initialize(
            directory.join("before-move"),
            directory.join("local"),
            "0.1.101-test".into(),
            &progress,
        )
    };
    let unavailable = start().await.unwrap();
    assert!(unavailable.database().await.is_err());
    assert!(unavailable.recovery_capabilities().can_rescue_restore);
    fs::rename(&current, directory.join("broken")).unwrap();
    fs::rename(directory.join("source/database"), &current).unwrap();
    assert!(unavailable.retry_initialize().await.is_err());
    assert!(unavailable.database().await.is_err());
    fs::rename(&current, directory.join("source/database")).unwrap();
    fs::rename(directory.join("broken"), &current).unwrap();
    let plan = prepare_restore(&unavailable, directory.join("source.tqb"))
        .await
        .unwrap();
    assert!(!plan.current_database_healthy);
    schedule_restore(
        &unavailable,
        &ScheduleRestoreRequestApi {
            restore_token: plan.restore_token.clone(),
            expected_archive_sha256_hex: plan.archive_inspection.archive_sha256_hex,
            confirmed_current_data_replacement: true,
        },
    )
    .await
    .unwrap();
    drop(unavailable);
    for _ in 0..2 {
        let state = start().await.unwrap();
        let db = state.database().await.unwrap();
        assert_eq!(
            db.database_uuid().await.unwrap(),
            plan.incoming_summary.database_uuid
        );
        db.verify_integrity().await.unwrap();
        db.close().await;
    }
    assert_eq!(
        fs::read(
            live.join(".restore")
                .join(plan.restore_token)
                .join("old/database/zhitiku.sqlite3")
        )
        .unwrap(),
        damaged
    );
    drop(progress);
    crate::db::remove_test_root(&directory).await;
}

#[tokio::test]
async fn unreadable_identity_text_keeps_explicit_rescue_available() {
    let (directory, _, state, db, plan, _) = prepared_fixture_at(true).await;
    cancel_restore(&state, &plan.restore_token).await.unwrap();
    // Preserve the length constraint while making the UUID impossible to decode as UTF-8.
    sqlx::query("UPDATE app_meta SET database_uuid = CAST(x'ff' || substr(database_uuid, 2) AS TEXT) WHERE singleton_id = 1")
        .execute(db.pool()).await.unwrap();
    db.close().await;
    drop(db);
    drop(state);
    let unavailable = crate::startup::initialize(
        directory.join("before-move"),
        directory.join("local"),
        "0.1.101-test".into(),
        &crate::startup::StartupProgress::default(),
    )
    .await
    .unwrap();
    assert!(unavailable.database().await.is_err());
    assert!(unavailable.recovery_capabilities().can_rescue_restore);
    drop(unavailable);
    crate::db::remove_test_root(&directory).await;
}

#[tokio::test]
async fn qa14_legacy_rescue_can_only_roll_back_an_interrupted_switch() {
    let fixture = Fixture::scheduled(true).await;
    let database = fixture.data_root.join("database/zhitiku.sqlite3");
    let damaged = b"unreadable original library";
    fs::write(&database, damaged).unwrap();
    // 0.1.107 (schema 26) recorded rescueMode only in active.json.
    let path = fixture.operation.join("plan.json");
    let active = fixture.restore_root.join("active.json");
    let mut plan: serde_json::Value = read_json(&path).unwrap();
    let mut journal: serde_json::Value = read_json(&active).unwrap();
    plan.as_object_mut().unwrap().remove("rescueMode");
    journal
        .as_object_mut()
        .unwrap()
        .remove("originalDatabaseSha256");
    journal["rescueMode"] = true.into();
    journal["preRestoreBackup"] = serde_json::Value::Null;
    for item in [&mut plan, &mut journal] {
        item["incomingSummary"]["databaseSchemaVersion"] = 26.into();
    }
    fs::write(&active, serde_json::to_vec(&journal).unwrap()).unwrap();
    fs::write(&path, serde_json::to_vec(&plan).unwrap()).unwrap();
    assert!(fixture.start_configured().await.is_err());
    assert_eq!(fs::read(&database).unwrap(), damaged);
    fixture.interrupt_switch(1);
    for (key, value) in [
        ("rescueMode", false.into()),
        ("rescueMode", serde_json::Value::Null),
        ("operationId", Uuid::now_v7().to_string().into()),
        ("incomingTreeSha256Hex", "ab".repeat(32).into()),
    ] {
        let mut invalid = plan.clone();
        invalid[key] = value;
        fs::write(&path, serde_json::to_vec(&invalid).unwrap()).unwrap();
        assert!(fixture.start_configured().await.is_err(), "{key}");
        assert!(!database.exists());
        assert!(active.exists());
    }
    fs::write(&path, serde_json::to_vec(&plan).unwrap()).unwrap();
    let terminal = fixture.operation.join("terminal.json");
    let mut record: ActiveRestoreJournal = read_json(&active).unwrap();
    let success = RestoreResultApi {
        operation_id: record.operation_id.clone(),
        outcome: "success".into(),
        restored_database_uuid: Some(record.source_database_uuid.clone()),
        pre_restore_backup_filename: None,
        summary: None,
        duration_ms: 0,
        warnings: vec![],
        error_message: None,
    };
    write_json_new(&terminal, &success).unwrap();
    assert!(retained_original(&fixture.data_root).is_err());
    fs::remove_file(terminal).unwrap();
    for schema in [42, 41] {
        plan["incomingSummary"]["databaseSchemaVersion"] = schema.into();
        record.incoming_summary.database_schema_version = schema;
        fs::write(&path, serde_json::to_vec(&plan).unwrap()).unwrap();
        assert_eq!(
            retained_for_journal(&fixture.restore_root, &record).is_ok(),
            schema == 41
        );
    }
    plan["incomingSummary"]["databaseSchemaVersion"] = 26.into();
    fs::write(&path, serde_json::to_vec(&plan).unwrap()).unwrap();
    let first = fixture.start_configured().await;
    if let Ok(state) = &first {
        assert!(state.database().await.is_err());
        assert!(state.recovery_capabilities().can_rescue_restore);
        fixture.assert_finished("rolled_back");
        assert_eq!(fs::read(&database).unwrap(), damaged);
        assert!(
            fixture
                .start_configured()
                .await
                .unwrap()
                .database()
                .await
                .is_err()
        );
    }
    fixture.cleanup().await;
    first.unwrap();
}

#[tokio::test]
async fn qa14_wal_identity_rejects_another_library_without_creating_shm() {
    check_configured_identity_with_journal(true).await;
}

#[tokio::test]
async fn qa14_hot_journal_recovers_committed_identity_before_opening() {
    check_configured_identity_with_journal(false).await;
}

async fn check_configured_identity_with_journal(wal: bool) {
    use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
    let fixture = Fixture::scheduled(true).await;
    fs::remove_file(fixture.restore_root.join("active.json")).unwrap();
    let database = fixture.data_root.join("database/zhitiku.sqlite3");
    let source = fixture.directory.join("writer");
    fs::copy(&database, &source).unwrap();
    let mut writer = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&source))
        .await
        .unwrap();
    let setup = if wal {
        "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0"
    } else {
        "PRAGMA journal_mode=DELETE; PRAGMA cache_size=3; BEGIN IMMEDIATE"
    };
    sqlx::raw_sql(setup).execute(&mut writer).await.unwrap();
    let other = Uuid::now_v7().to_string();
    sqlx::query("UPDATE app_meta SET database_uuid=?")
        .bind(&other)
        .execute(&mut writer)
        .await
        .unwrap();
    if !wal {
        // Spill dirty pages to disk without committing the identity change.
        sqlx::query("UPDATE subjects SET name=hex(zeroblob(262144))")
            .execute(&mut writer)
            .await
            .unwrap();
    }
    let suffix = if wal { "-wal" } else { "-journal" };
    let sidecar = database.with_file_name(format!("zhitiku.sqlite3{suffix}"));
    fs::copy(&source, &database).unwrap();
    assert!(fs::copy(source.with_file_name(format!("writer{suffix}")), &sidecar).unwrap() > 0);
    writer.close().await.unwrap();
    let before = component_hashes(&fixture.data_root);
    let identity = crate::restore::existing_database_uuid(&fixture.data_root).await;
    let unchanged = component_hashes(&fixture.data_root) == before;
    let opened = fixture.start_configured().await;
    let accepted = match opened {
        Ok(state) if state.initialization_error().await.is_none() => {
            let uuid = state
                .database()
                .await
                .unwrap()
                .database_uuid()
                .await
                .unwrap();
            state.take_offline_for_test().await;
            Some(uuid)
        }
        _ => None,
    };
    let original = fixture.original_uuid.clone();
    let untouched = !wal || component_hashes(&fixture.data_root) == before;
    fixture.cleanup().await;
    assert_eq!(&identity.unwrap(), if wal { &other } else { &original });
    assert!(
        unchanged && untouched,
        "identity checks modified the original files"
    );
    assert_eq!(accepted, (!wal).then_some(original));
}

#[tokio::test]
async fn moved_library_replays_success_if_identity_commit_was_interrupted() {
    let fixture = Fixture::scheduled(true).await;
    let error = apply_configured_restore(&fixture.data_root, Some(&fixture.original_uuid), |_| {
        Err(CommandError::new("TEST_INTERRUPTION", "身份记录尚未写入"))
    })
    .await
    .unwrap_err();
    assert_eq!(error.code, "TEST_INTERRUPTION");
    assert!(fixture.restore_root.join("active.json").is_file());
    // A terminal success can be replayed only after verifying the installed
    // candidate. Its old/ copy must never authorize filling this gap.
    let installed = fixture.data_root.join("database/zhitiku.sqlite3");
    let saved = fixture.directory.join("installed.sqlite3");
    rename_with_retry(&installed, &saved).unwrap();
    assert!(fixture.start_configured().await.is_err());
    assert!(!installed.exists());
    assert!(fixture.restore_root.join("active.json").is_file());
    rename_with_retry(&saved, &installed).unwrap();
    for _ in 0..2 {
        fixture
            .assert_configured_database(&fixture.journal.source_database_uuid, "backup-content")
            .await;
        fixture.assert_finished("success");
    }
    fixture.cleanup().await;
}

#[tokio::test]
async fn completed_rollback_without_terminal_recovers_original_data_on_restart() {
    let fixture = Fixture::new().await;
    fixture.switch().await;
    rollback_operation(&fixture.data_root, &fixture.operation).unwrap();
    fixture.assert_original_unchanged();
    assert_eq!(
        component_hashes(&fixture.operation.join("failed-new")),
        fixture.incoming_hashes
    );
    assert!(!fixture.operation.join("terminal.json").exists());
    assert!(
        COMPONENTS
            .iter()
            .all(|name| !fixture.operation.join("old").join(name).exists())
    );

    let result = apply_pending_restore(&fixture.data_root)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.outcome, "rolled_back");
    fixture.assert_original_unchanged();
    fixture.assert_finished("rolled_back");
    assert!(
        apply_pending_restore(&fixture.data_root)
            .await
            .unwrap()
            .is_none()
    );
    fixture
        .assert_database(&fixture.original_uuid, "original-content")
        .await;
    fixture.cleanup().await;
}

#[tokio::test]
async fn restart_after_each_switch_move_rolls_back_without_losing_either_tree() {
    for completed_moves in 1..=6 {
        let fixture = Fixture::new().await;
        // Reach every legal cut point, including a gap with no live database.
        fixture.interrupt_switch(completed_moves);
        let result = apply_pending_restore(&fixture.data_root)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            result.outcome, "rolled_back",
            "switch cut {completed_moves}"
        );
        fixture.assert_original_unchanged();
        fixture.assert_finished("rolled_back");
        for (index, name) in COMPONENTS.iter().enumerate() {
            let incoming = fixture.operation.join("incoming").join(name);
            let rejected = fixture.operation.join("failed-new").join(name);
            assert_ne!(incoming.exists(), rejected.exists());
            assert_eq!(
                hash_candidate_tree_blocking(if incoming.exists() {
                    &incoming
                } else {
                    &rejected
                })
                .unwrap(),
                fixture.incoming_hashes[index]
            );
        }
        fixture
            .assert_database(&fixture.original_uuid, "original-content")
            .await;
        fixture.cleanup().await;
    }
}

#[tokio::test]
async fn restart_after_each_rollback_move_finishes_the_same_rollback() {
    for completed_moves in 0..=6 {
        let fixture = Fixture::new().await;
        let rejected = fixture.interrupt_rollback(completed_moves).await;
        let result = apply_pending_restore(&fixture.data_root)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            result.outcome, "rolled_back",
            "rollback cut {completed_moves}"
        );
        fixture.assert_original_unchanged();
        assert_eq!(component_hashes(&rejected), fixture.incoming_hashes);
        fixture.assert_finished("rolled_back");
        assert!(
            apply_pending_restore(&fixture.data_root)
                .await
                .unwrap()
                .is_none()
        );
        fixture.cleanup().await;
    }
}

#[tokio::test]
async fn empty_rollback_staging_prevents_restarting_an_aborted_switch() {
    let fixture = Fixture::new().await;
    fs::create_dir(fixture.operation.join("old")).unwrap();
    // A switch can fail before its first rename. Rollback still records its
    // phase, although both old/ and failed-new/ then remain empty.
    rollback_operation(&fixture.data_root, &fixture.operation).unwrap();
    assert_eq!(
        fs::read_dir(fixture.operation.join("failed-new"))
            .unwrap()
            .count(),
        0
    );
    let result = apply_pending_restore(&fixture.data_root)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.outcome, "rolled_back");
    fixture.assert_original_unchanged();
    assert_eq!(
        component_hashes(&fixture.operation.join("incoming")),
        fixture.incoming_hashes
    );
    fixture.assert_finished("rolled_back");
    fixture.cleanup().await;
}

#[tokio::test]
async fn a_scheduled_restore_with_no_moves_still_applies_the_backup() {
    for old_directory_created in [false, true] {
        let fixture = Fixture::new().await;
        if old_directory_created {
            fs::create_dir(fixture.operation.join("old")).unwrap();
        }
        let result = apply_pending_restore(&fixture.data_root)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.outcome, "success");
        assert_eq!(
            result.restored_database_uuid.as_deref(),
            Some(fixture.journal.source_database_uuid.as_str())
        );
        assert_eq!(
            component_hashes(&fixture.operation.join("old")),
            fixture.original_hashes
        );
        fixture.assert_finished("success");
        fixture
            .assert_database(&fixture.journal.source_database_uuid, "backup-content")
            .await;
        fixture.cleanup().await;
    }
}

#[tokio::test]
async fn terminal_result_survives_result_write_failure_and_repeated_startup() {
    for rolled_back in [false, true] {
        let fixture = Fixture::new().await;
        if rolled_back {
            fixture.switch().await;
            rollback_operation(&fixture.data_root, &fixture.operation).unwrap();
        }
        // Force result persistence to fail after terminal.json was committed.
        // Removing this empty fixture directory models the I/O fault clearing.
        let last_path = fixture.restore_root.join("last-result.json");
        fs::create_dir(&last_path).unwrap();
        let error = apply_pending_restore(&fixture.data_root).await.unwrap_err();
        assert_eq!(error.code, "RESTORE_STATE_INVALID");
        assert!(fixture.operation.join("terminal.json").is_file());
        assert!(fixture.restore_root.join("active.json").is_file());
        let before_retry = component_hashes(&fixture.data_root);
        fs::remove_dir(&last_path).unwrap();
        let result = apply_pending_restore(&fixture.data_root)
            .await
            .unwrap()
            .unwrap();
        let expected = if rolled_back {
            "rolled_back"
        } else {
            "success"
        };
        assert_eq!(result.outcome, expected);
        assert_eq!(component_hashes(&fixture.data_root), before_retry);
        fixture.assert_finished(expected);

        // A restart after terminal/last-result commit but before active.json
        // deletion must only repeat bookkeeping, never switch directories again.
        write_json_new(&fixture.restore_root.join("active.json"), &fixture.journal).unwrap();
        let repeated = apply_pending_restore(&fixture.data_root)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::to_value(repeated).unwrap(),
            serde_json::to_value(result).unwrap()
        );
        assert_eq!(component_hashes(&fixture.data_root), before_retry);
        fixture.assert_finished(expected);
        if rolled_back {
            fixture.assert_original_unchanged();
        }
        fixture.cleanup().await;
    }
}

#[tokio::test]
async fn missing_original_component_keeps_database_closed_and_retry_can_finish() {
    let fixture = Fixture::new().await;
    fixture.switch().await;
    rollback_operation(&fixture.data_root, &fixture.operation).unwrap();
    let parked = fixture.directory.join("parked-templates");
    fs::rename(fixture.data_root.join("templates"), &parked).unwrap();
    let database_file = fixture.data_root.join("database/zhitiku.sqlite3");
    let before = fs::read(&database_file).unwrap();
    let state = crate::startup::initialize_data_root(
        fixture.data_root.clone(),
        "0.1.101-test".into(),
        &crate::startup::StartupProgress::default(),
    )
    .await;
    assert!(state.initialization_error().await.is_some());
    assert!(state.database().await.is_err());
    assert_eq!(fs::read(&database_file).unwrap(), before);
    assert!(!fixture.data_root.join("templates").exists());
    assert!(!fixture.operation.join("terminal.json").exists());
    assert!(fixture.restore_root.join("active.json").exists());

    fs::rename(&parked, fixture.data_root.join("templates")).unwrap();
    state.retry_initialize().await.unwrap();
    assert!(state.initialization_error().await.is_none());
    let database = state.database().await.unwrap();
    assert_eq!(
        database.database_uuid().await.unwrap(),
        fixture.original_uuid
    );
    database.close().await;
    drop(database);
    drop(state);
    fixture.assert_finished("rolled_back");
    fixture
        .assert_database(&fixture.original_uuid, "original-content")
        .await;
    fixture.cleanup().await;
}

#[tokio::test]
async fn invalid_rollback_marker_and_missing_retained_root_fail_closed() {
    for marker_is_file in [true, false] {
        let fixture = Fixture::new().await;
        fixture.switch().await;
        rollback_operation(&fixture.data_root, &fixture.operation).unwrap();
        if marker_is_file {
            fs::rename(
                fixture.operation.join("failed-new"),
                fixture.operation.join("parked-candidate"),
            )
            .unwrap();
            fs::write(fixture.operation.join("failed-new"), "not a directory").unwrap();
        } else {
            fs::remove_dir(fixture.operation.join("old")).unwrap();
        }
        let error = apply_pending_restore(&fixture.data_root).await.unwrap_err();
        assert_eq!(
            error.code,
            if marker_is_file {
                "RESTORE_DIRECTORY_INVALID"
            } else {
                "RESTORE_ROLLBACK_SOURCE_MISSING"
            }
        );
        fixture.assert_original_unchanged();
        assert!(!fixture.operation.join("terminal.json").exists());
        assert!(fixture.restore_root.join("active.json").exists());
        fixture.cleanup().await;
    }
}

#[cfg(windows)]
#[tokio::test]
async fn cancel_preflight_retries_locked_files_without_losing_ownership() {
    use std::os::windows::fs::OpenOptionsExt;
    let (root, live, state, db, first, _) = prepared_fixture().await;
    let original = component_hashes(&live);
    let mut plan = first;
    for file in ["source.tqb", "plan.json"] {
        let operation = live.join(".restore").join(&plan.restore_token);
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(operation.join(file))
            .unwrap();
        assert!(cancel_restore(&state, &plan.restore_token).await.is_err());
        assert!(operation.join("plan.json").is_file());
        drop(lock);
        cancel_restore(&state, &plan.restore_token).await.unwrap();
        assert!(!operation.exists());
        plan = prepare_restore(&state, root.join("source.tqb"))
            .await
            .unwrap();
    }
    let operation = live.join(".restore").join(&plan.restore_token);
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(operation.join("plan.json"))
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(75));
        drop(lock);
    });
    cancel_restore(&state, &plan.restore_token).await.unwrap();
    release.join().unwrap();
    cancel_restore(&state, &plan.restore_token).await.unwrap();
    assert!(!operation.exists());
    assert_eq!(component_hashes(&live), original);
    db.close().await;
    drop(db);
    drop(state);
    crate::db::remove_test_root(&root).await;
}

#[tokio::test]
async fn startup_removes_only_expired_owned_preflights() {
    let (root, live, state, db, expired, uuid) = prepared_fixture().await;
    let restore = live.join(".restore");
    let expire = |id: &str| {
        let path = restore.join(id).join("plan.json");
        let mut plan: RestorePlanFile = read_json(&path).unwrap();
        plan.expires_at = now_millis().unwrap() - 1;
        fs::write(path, serde_json::to_vec(&plan).unwrap()).unwrap();
    };
    expire(&expired.restore_token);
    let fresh = prepare_restore(&state, root.join("source.tqb"))
        .await
        .unwrap();
    let protected = prepare_restore(&state, root.join("source.tqb"))
        .await
        .unwrap();
    expire(&protected.restore_token);
    fs::create_dir(restore.join(&protected.restore_token).join("old")).unwrap();
    let unknown = restore.join(Uuid::now_v7().to_string());
    fs::create_dir(&unknown).unwrap();
    fs::write(unknown.join("source.tqb"), "keep").unwrap();
    db.close().await;
    drop(db);
    drop(state);
    let resumed = crate::startup::initialize_data_root(
        live.clone(),
        "test".into(),
        &crate::startup::StartupProgress::default(),
    )
    .await;
    assert!(resumed.initialization_error().await.is_none());
    assert!(!restore.join(&expired.restore_token).exists());
    assert!(
        restore
            .join(&fresh.restore_token)
            .join("source.tqb")
            .is_file()
    );
    assert!(
        restore
            .join(&protected.restore_token)
            .join("source.tqb")
            .is_file()
    );
    assert!(unknown.join("source.tqb").is_file());
    let database = resumed.database().await.unwrap();
    assert_eq!(database.database_uuid().await.unwrap(), uuid);
    let owned: Database = (*database).clone();
    drop(database);
    owned.close().await;
    drop(owned);
    drop(resumed);
    crate::db::remove_test_root(&root).await;
}

#[tokio::test]
async fn scheduled_restore_prunes_interrupted_preparation_but_preserves_active_data() {
    let (root, live, state, db, abandoned, _) = prepared_fixture().await;
    let dir = live.join(".restore").join(&abandoned.restore_token);
    fs::remove_file(dir.join("plan.json")).unwrap();
    let marker = dir.join("preparing.json");
    let mut owner: PreflightOwner = read_json(&marker).unwrap();
    owner.created_at -= RESTORE_PLAN_LIFETIME_MS + 1;
    fs::write(marker, serde_json::to_vec(&owner).unwrap()).unwrap();
    let active = prepare_restore(&state, root.join("source.tqb"))
        .await
        .unwrap();
    let expected = active.incoming_summary.database_uuid.clone();
    schedule_restore(
        &state,
        &ScheduleRestoreRequestApi {
            restore_token: active.restore_token.clone(),
            expected_archive_sha256_hex: active.archive_inspection.archive_sha256_hex,
            confirmed_current_data_replacement: true,
        },
    )
    .await
    .unwrap();
    db.close().await;
    drop(db);
    drop(state);
    let result = apply_pending_restore(&live).await.unwrap().unwrap();
    assert_eq!(result.restored_database_uuid, Some(expected));
    assert!(!dir.exists());
    assert!(
        live.join(".restore")
            .join(active.restore_token)
            .join("old")
            .is_dir()
    );
    crate::db::remove_test_root(&root).await;
}

#[cfg(windows)]
#[test]
fn failed_preparation_keeps_owner_of_a_locked_backup_until_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = std::env::temp_dir().join(format!("tkup-owned-restore-{}", Uuid::now_v7()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("preparing.json"), b"fixture owner").unwrap();
    let archive = root.join("source.tqb");
    fs::write(&archive, b"synthetic backup").unwrap();
    let holder = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&archive)
        .unwrap();
    drop(OperationCleanup::new(root.clone()));
    let retained = archive.is_file() && root.join("preparing.json").is_file();
    drop(holder);
    remove_preflight(&root).unwrap();
    assert!(retained);
    assert!(!root.exists());
}

#[tokio::test]
async fn damaged_unmoved_candidate_reopens_verified_original_across_restarts() {
    let f = Fixture::new().await;
    fs::write(
        f.operation.join("incoming/resources/fixture.txt"),
        "changed",
    )
    .unwrap();
    for _ in 0..2 {
        f.assert_database(&f.original_uuid, "original-content")
            .await;
        f.assert_finished("rolled_back");
    }
    assert!(
        get_last_restore_result(&f.data_root)
            .unwrap()
            .unwrap()
            .error_message
            .unwrap()
            .contains("摘要")
    );
    f.cleanup().await;
}

#[tokio::test]
async fn damaged_original_and_candidate_keep_recovery_pending() {
    let f = Fixture::new().await;
    fs::write(
        f.operation.join("incoming/resources/fixture.txt"),
        "changed",
    )
    .unwrap();
    fs::write(f.data_root.join("database/zhitiku.sqlite3"), "broken").unwrap();
    assert!(apply_pending_restore(&f.data_root).await.is_err());
    assert!(f.restore_root.join("active.json").is_file());
    f.cleanup().await;
}

#[tokio::test]
async fn prune_only_expired_exclusive_first_owner_temps() {
    let f = Fixture::new().await;
    for (expired, valid, exclusive) in [
        (true, true, true),
        (false, true, true),
        (true, false, true),
        (true, true, false),
    ] {
        let id = Uuid::now_v7().to_string();
        let dir = f.restore_root.join(&id);
        fs::create_dir(&dir).unwrap();
        let tmp = dir.join(format!(".restore-state-{}.tmp", Uuid::now_v7().simple()));
        let owner = PreflightOwner {
            version: RESTORE_STATE_VERSION,
            operation_id: if valid {
                id.clone()
            } else {
                Uuid::now_v7().to_string()
            },
            created_at: now_millis().unwrap()
                - if expired {
                    RESTORE_PLAN_LIFETIME_MS + 1000
                } else {
                    0
                },
        };
        fs::write(&tmp, serde_json::to_vec(&owner).unwrap()).unwrap();
        if !exclusive {
            fs::write(dir.join("other"), b"keep").unwrap();
        }
        prune_expired_preflights(&f.restore_root, Some(&f.journal.operation_id)).unwrap();
        assert_eq!(tmp.exists(), !(expired && valid && exclusive));
    }
    f.cleanup().await;
}

#[tokio::test]
async fn failed_restore_rechecks_registered_original_media_and_templates() {
    for name in ["resources/registered.png", "templates/registered.docx"] {
        let f = Fixture::new().await;
        fs::write(f.operation.join("incoming/resources/fixture.txt"), "bad").unwrap();
        let file = f.data_root.join(name);
        let mut contents = fs::read(&file).unwrap();
        contents[0] ^= 1;
        fs::write(file, contents).unwrap();
        for _ in 0..2 {
            let state = crate::startup::initialize_data_root(
                f.data_root.clone(),
                "test".into(),
                &crate::startup::StartupProgress::default(),
            )
            .await;
            assert!(
                state
                    .initialization_error()
                    .await
                    .unwrap()
                    .contains("SHA-256")
            );
            assert!(state.database().await.is_err());
            assert!(f.restore_root.join("active.json").exists());
        }
        f.cleanup().await;
    }
}

#[tokio::test]
async fn missing_operation_and_broken_notification_reopen_only_verified_original() {
    for damage_assets in [false, true] {
        let f = Fixture::new().await;
        fs::rename(&f.operation, f.directory.join("detached")).unwrap();
        fs::write(f.restore_root.join("last-result.json"), "{partial").unwrap();
        if damage_assets {
            fs::write(f.data_root.join("resources/fixture.txt"), "wrong").unwrap();
        }
        for _ in 0..2 {
            if damage_assets {
                assert!(apply_pending_restore(&f.data_root).await.is_err());
                assert!(f.restore_root.join("active.json").is_file());
            } else {
                f.assert_database(&f.original_uuid, "original-content")
                    .await;
                f.assert_finished("rolled_back");
            }
        }
        if !damage_assets {
            assert!(fs::read_dir(&f.restore_root).unwrap().flatten().any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("last-result.invalid-")
            }));
        }
        f.cleanup().await;
    }
}

#[tokio::test]
async fn interrupted_rollback_keeps_journal_until_original_and_attachments_are_healthy() {
    for target in [
        "resources/registered.png",
        "templates/registered.docx",
        "database/zhitiku.sqlite3",
    ] {
        let f = Fixture::new().await;
        f.switch().await;
        let retained = f.operation.join("old").join(target);
        let original = fs::read(&retained).unwrap();
        let mut changed = original.clone();
        changed[0] ^= 1;
        fs::write(retained, changed).unwrap();
        for _ in 0..2 {
            assert!(
                apply_pending_restore(&f.data_root).await.is_err(),
                "{target}"
            );
            assert!(f.restore_root.join("active.json").is_file());
            assert!(!f.operation.join("terminal.json").exists());
        }
        fs::write(f.data_root.join(target), original).unwrap();
        assert_eq!(
            apply_pending_restore(&f.data_root)
                .await
                .unwrap()
                .unwrap()
                .outcome,
            "rolled_back"
        );
        assert!(!f.restore_root.join("active.json").exists());
        f.cleanup().await;
    }
}

#[tokio::test]
async fn replayed_success_keeps_pending_state_until_installed_files_are_verified() {
    for target in [
        "resources/registered.png",
        "templates/registered.docx",
        "database/zhitiku.sqlite3",
    ] {
        let f = Fixture::new().await;
        let last = f.restore_root.join("last-result.json");
        fs::create_dir(&last).unwrap();
        assert!(apply_pending_restore(&f.data_root).await.is_err());
        fs::remove_dir(last).unwrap();
        let file = f.data_root.join(target);
        let original = fs::read(&file).unwrap();
        let mut damaged = original.clone();
        damaged[0] ^= 1;
        fs::write(&file, damaged).unwrap();
        for _ in 0..2 {
            assert!(
                apply_pending_restore(&f.data_root).await.is_err(),
                "{target}"
            );
            assert!(f.restore_root.join("active.json").is_file());
            assert!(get_last_restore_result(&f.data_root).unwrap().is_none());
        }
        fs::write(file, original).unwrap();
        assert_eq!(
            apply_pending_restore(&f.data_root)
                .await
                .unwrap()
                .unwrap()
                .outcome,
            "success"
        );
        f.cleanup().await;
    }
}

#[tokio::test]
async fn rollback_verifies_original_business_data_even_with_legacy_journal() {
    for legacy in [false, true] {
        let f = Fixture::new().await;
        f.switch().await;
        if legacy {
            let path = f.restore_root.join("active.json");
            let mut old: serde_json::Value = read_json(&path).unwrap();
            old.as_object_mut()
                .unwrap()
                .remove("originalDatabaseSha256");
            fs::write(path, serde_json::to_vec(&old).unwrap()).unwrap();
        }
        let retained = f.operation.join("old/database/zhitiku.sqlite3");
        let original = fs::read(&retained).unwrap();
        let mut changed = original.clone();
        let offset = changed
            .windows(b"original-content".len())
            .position(|w| w == b"original-content")
            .unwrap();
        changed[offset] = b'a';
        fs::write(retained, changed).unwrap();
        for _ in 0..2 {
            assert!(apply_pending_restore(&f.data_root).await.is_err());
            assert!(f.restore_root.join("active.json").is_file());
        }
        fs::write(f.data_root.join("database/zhitiku.sqlite3"), original).unwrap();
        assert_eq!(
            apply_pending_restore(&f.data_root)
                .await
                .unwrap()
                .unwrap()
                .outcome,
            "rolled_back"
        );
        f.assert_database(&f.original_uuid, "original-content")
            .await;
        f.cleanup().await;
    }
}

#[tokio::test]
async fn legacy_replay_checks_archive_contents_safety_catalogue_and_search_index() {
    use sqlx::{Connection, SqliteConnection};

    let mut rows = Vec::new();
    for mode in [
        "current-success-control",
        "legacy-success-control",
        "legacy-success-data",
        "current-success-data",
        "success-missing-safety",
        "legacy-original-control",
        "legacy-original-path",
        "legacy-original-fts",
        "current-original-fts",
    ] {
        let f = Fixture::new().await;
        let journal = f.restore_root.join("active.json");
        if mode.starts_with("legacy-") {
            let mut old: serde_json::Value = read_json(&journal).unwrap();
            assert!(
                old.as_object_mut()
                    .unwrap()
                    .remove("originalDatabaseSha256")
                    .is_some()
            );
            fs::write(&journal, serde_json::to_vec(&old).unwrap()).unwrap();
        }
        if mode.contains("success") {
            let barrier = f.restore_root.join("last-result.json");
            fs::create_dir(&barrier).unwrap();
            assert!(apply_pending_restore(&f.data_root).await.is_err());
            let t: RestoreResultApi = read_json(&f.operation.join("terminal.json")).unwrap();
            assert_eq!(t.outcome, "success");
            fs::remove_dir(&barrier).unwrap();
            if mode.starts_with("legacy-") {
                fs::remove_file(f.operation.join("installed-database.json")).unwrap();
            }
            if mode.ends_with("-data") {
                let file = f.data_root.join("database/zhitiku.sqlite3");
                let mut c = SqliteConnection::connect_with(
                    &sqlx::sqlite::SqliteConnectOptions::new().filename(file),
                )
                .await
                .unwrap();
                assert_eq!(
                    sqlx::query(
                        "UPDATE subjects SET name='changed-content' WHERE name='backup-content'"
                    )
                    .execute(&mut c)
                    .await
                    .unwrap()
                    .rows_affected(),
                    1
                );
                c.close().await.unwrap();
            }
            if mode.ends_with("-safety") {
                fs::remove_file(
                    f.data_root.join("backup").join(
                        &f.journal
                            .pre_restore_backup
                            .as_ref()
                            .unwrap()
                            .display_filename,
                    ),
                )
                .unwrap();
            }
        } else {
            f.switch().await;
            let mut c = SqliteConnection::connect_with(
                &sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(f.operation.join("old/database/zhitiku.sqlite3")),
            )
            .await
            .unwrap();
            if mode.ends_with("-path") {
                assert_eq!(sqlx::query("UPDATE backup_records SET archive_rel_path='absent-safe-copy.tqb' WHERE backup_kind='pre_restore'").execute(&mut c).await.unwrap().rows_affected(),1);
            }
            if mode.ends_with("-fts") {
                let hits: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM question_fts WHERE question_fts MATCH 'keyword'",
                )
                .fetch_one(&mut c)
                .await
                .unwrap();
                assert_eq!(hits, 1);
                sqlx::query("INSERT INTO question_fts(question_fts) VALUES('delete-all')")
                    .execute(&mut c)
                    .await
                    .unwrap();
            }
            c.close().await.unwrap();
        }
        let healthy = mode.ends_with("-control");
        let mut boots = Vec::new();
        for boot in 1..=2 {
            let state = crate::startup::initialize_data_root(
                f.data_root.clone(),
                "review".into(),
                &crate::startup::StartupProgress::default(),
            )
            .await;
            let error = state.initialization_error().await;
            let database = state.database().await;
            assert_eq!(database.is_ok(), healthy, "{mode} start {boot}: {error:?}");
            assert_eq!(journal.exists(), !healthy, "{mode} start {boot}");
            if let Ok(db) = database {
                let names: Vec<String> = sqlx::query_scalar("SELECT name FROM subjects")
                    .fetch_all(db.pool())
                    .await
                    .unwrap();
                assert_eq!(
                    names,
                    [if mode.contains("success") {
                        "backup-content"
                    } else {
                        "original-content"
                    }]
                );
                let hits: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM question_fts WHERE question_fts MATCH 'keyword'",
                )
                .fetch_one(db.pool())
                .await
                .unwrap();
                assert_eq!(hits, 1);
                assert!(backups::list_backups(&db).await.unwrap().iter().any(
                    |rec| rec.backup_kind == "pre_restore" && rec.file_available == Some(true)
                ));
                if mode == "legacy-original-control" && boot == 2 {
                    let id: String = sqlx::query_scalar("SELECT id FROM questions")
                        .fetch_one(db.pool())
                        .await
                        .unwrap();
                    let question = crate::api::read_restore_test_question(db.pool(), &id)
                        .await
                        .unwrap()
                        .unwrap();
                    let mut draft: crate::api::models::QuestionDraftApi =
                        serde_json::from_value(serde_json::to_value(question).unwrap()).unwrap();
                    draft.id = None;
                    draft.question_id = Some(id);
                    draft.base_content_version = Some(1);
                    draft.stem.html = "<p>edited keyword</p>".into();
                    draft.stem.plain_text = "edited keyword".into();
                    crate::api::save_restore_test_question(db.pool(), &draft, "test")
                        .await
                        .unwrap();
                    let matches: i64 = sqlx::query_scalar(
                        "SELECT count(*) FROM question_fts WHERE question_fts MATCH 'edited'",
                    )
                    .fetch_one(db.pool())
                    .await
                    .unwrap();
                    assert_eq!(matches, 1);
                }
                db.close().await;
            }
            boots.push(serde_json::json!({"boot":boot,"opened":healthy,"pending":journal.is_file(),"error":error}));
            drop(state);
        }
        rows.push(serde_json::json!({"case":mode,"boots":boots}));
        f.cleanup().await;
    }
    if let Some(path) = std::env::var_os("TKUP_RESTORE_EVIDENCE") {
        fs::write(path, serde_json::to_vec_pretty(&rows).unwrap()).unwrap();
    }
}
