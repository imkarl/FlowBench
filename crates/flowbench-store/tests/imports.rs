use chrono::{Duration, Utc};
use flowbench_core::*;
use flowbench_store::{CreateProblemInput, NewImportTask, Store, StoreError};

fn repo(store: &Store) -> Repository {
    store
        .create_repository(CreateRepositoryRequest {
            owner: "o".into(),
            name: "r".into(),
            github_url: None,
            local_repo_path: "/tmp/r".into(),
            default_branch: "main".into(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 60,
            issue_filter_query: DEFAULT_ISSUE_FILTER_QUERY.into(),
            initial_sync_mode: InitialSyncMode::ImportAll,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap()
}

fn session(repo_id: &str) -> ImportSession {
    ImportSession {
        id: "ses".into(),
        repo_id: repo_id.into(),
        doc_url: "https://t.feishu.cn/wiki/T".into(),
        doc_token: "doc".into(),
        doc_title: "记录".into(),
        identity: SheetIdentity::User,
        revision: 1,
        sheets: vec![],
        configs: vec![],
        step: ImportStep::Columns,
        start_mode: ImportStartMode::Queue,
        enrich_spec: None,
        enrich_fallback_specs: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        finished_at: None,
    }
}

fn row(id: &str, number: u32) -> ImportRow {
    serde_json::from_value(serde_json::json!({
        "id": id, "sheet_id": "s1", "sheet_name": "表", "row_number": number,
        "content": {"title": format!("问题 {number}"), "sections": []},
        "fingerprint": format!("fp{number}"), "selected": true,
    }))
    .unwrap()
}

fn task(repo_id: &str, row_id: &str, status: WorkItemStatus) -> NewImportTask {
    NewImportTask {
        row_id: row_id.into(),
        doc_token: "doc".into(),
        source_url: "https://t.feishu.cn/wiki/T?sheet=s1".into(),
        problem: CreateProblemInput {
            repo_id: repo_id.into(),
            title: "t".into(),
            body: "b".into(),
            author: "local".into(),
            labels: vec![],
        },
        initial_status: status,
        summary: "s".into(),
        status_target: None,
    }
}

#[test]
fn a_row_is_imported_once_and_keeps_its_source_link() {
    let store = Store::open_in_memory().unwrap();
    let repo = repo(&store);
    store.create_import_session(&session(&repo.id)).unwrap();
    store
        .replace_import_rows("ses", &[row("r1", 1), row("r2", 2)])
        .unwrap();

    let item = store
        .create_import_work_item("ses", task(&repo.id, "r1", WorkItemStatus::PausedByUser))
        .unwrap();
    assert!(item.is_problem());
    assert_eq!(item.html_url, "https://t.feishu.cn/wiki/T?sheet=s1");
    assert_eq!(item.status, WorkItemStatus::PausedByUser);
    assert!(item.paused_at.is_some());
    let stored = &store.list_import_rows("ses").unwrap()[0];
    assert!(stored.imported);
    assert_eq!(stored.work_item_id.as_deref(), Some(item.id.as_str()));

    let again = store.create_import_work_item("ses", task(&repo.id, "r1", WorkItemStatus::Queued));
    assert!(matches!(again, Err(StoreError::Conflict(_))));
    assert_eq!(store.list_work_items(&Default::default()).unwrap().len(), 1);
}

#[test]
fn records_do_not_follow_a_reused_task_number() {
    let store = Store::open_in_memory().unwrap();
    let repo = repo(&store);
    store.create_import_session(&session(&repo.id)).unwrap();
    store.replace_import_rows("ses", &[row("r1", 1)]).unwrap();
    let first = store
        .create_import_work_item("ses", task(&repo.id, "r1", WorkItemStatus::Queued))
        .unwrap();
    store.delete_work_item(&first.id).unwrap();

    let unrelated = store
        .create_problem_work_item(
            task(&repo.id, "x", WorkItemStatus::Queued).problem,
            WorkItemStatus::Queued,
            "s",
        )
        .unwrap();
    assert_eq!(unrelated.id, first.id, "the number is reused");
    assert_eq!(unrelated.html_url, "");
    let records = store.list_import_records(&repo.id, "doc").unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].work_item_id, None);
}

#[test]
fn unfinished_sessions_protect_their_images_until_they_expire() {
    let store = Store::open_in_memory().unwrap();
    let repo = repo(&store);
    store.create_import_session(&session(&repo.id)).unwrap();
    store.replace_import_rows("ses", &[row("r1", 1)]).unwrap();
    let docs = || store.list_open_import_row_documents().unwrap().len();
    let expire = |cutoff| store.delete_import_sessions_before(cutoff).unwrap();
    assert_eq!(expire(Utc::now() - Duration::days(7)), 0);
    assert_eq!(docs(), 1);
    store
        .update_import_session("ses", |s| s.finished_at = Some(Utc::now()))
        .unwrap();
    assert_eq!(docs(), 0);
    assert!(store.list_open_import_sessions().unwrap().is_empty());
    assert_eq!(expire(Utc::now() + Duration::seconds(5)), 1);
    assert!(store.list_import_rows("ses").unwrap().is_empty());
}

#[test]
fn setups_saved_before_status_columns_get_the_suggestion() {
    let store = Store::open_in_memory().unwrap();
    let mut config: ImportSheetConfig =
        serde_json::from_value(serde_json::json!({"sheet_id": "s1", "title_column": 0})).unwrap();
    store.save_import_profile("new", &config).unwrap();
    let load = |key| store.get_import_profile(key, Some(3)).unwrap().unwrap();
    assert_eq!(load("new").status_column, None, "a chosen none is kept");
    config.status_column = Some(1);
    store.save_import_profile("new", &config).unwrap();
    assert_eq!(load("new").status_column, Some(1));
}

#[test]
fn a_status_update_is_requested_once_per_phase_and_survives_newer_requests() {
    let store = Store::open_in_memory().unwrap();
    let repo = repo(&store);
    store.create_import_session(&session(&repo.id)).unwrap();
    store
        .replace_import_rows("ses", &[row("r1", 1), row("r2", 2)])
        .unwrap();
    let config = serde_json::from_value(serde_json::json!({"sheet_id": "s1"})).unwrap();
    let followed = store
        .create_import_work_item(
            "ses",
            NewImportTask {
                status_target: Some(SheetStatusTarget {
                    doc_url: "https://t.feishu.cn/wiki/T".into(),
                    identity: SheetIdentity::User,
                    row: SheetStatusRef {
                        column: 5,
                        header: "状态".into(),
                        config,
                    },
                    key: SheetRowKey::default(),
                }),
                ..task(&repo.id, "r1", WorkItemStatus::Queued)
            },
        )
        .unwrap();
    let other = store
        .create_import_work_item("ses", task(&repo.id, "r2", WorkItemStatus::Queued))
        .unwrap();
    let set = |id: &str, status| {
        store
            .update_work_item_state(id, status, None, 0, "s")
            .unwrap()
    };
    let due = || store.list_due_sheet_status_jobs(Utc::now()).unwrap();
    let updated = SheetStatusOutcome::Updated;

    assert!(due().is_empty(), "nothing happens before the task starts");
    assert!(store.retry_sheet_status(&followed.id).is_err());
    set(&other.id, WorkItemStatus::Preparing);
    assert!(due().is_empty(), "no status column was chosen");
    assert!(store.get_sheet_status(&other.id).unwrap().is_none());

    set(&followed.id, WorkItemStatus::Preparing);
    let started = due().remove(0);
    assert_eq!(started.phase, SheetStatusPhase::InProgress);
    let later = Utc::now() + Duration::minutes(1);
    store
        .finish_sheet_status_job(&started, SheetStatusOutcome::Failed, "x", Some(later))
        .unwrap();
    assert!(due().is_empty(), "waits for the next attempt");
    let retry = store.list_due_sheet_status_jobs(later).unwrap().remove(0);
    assert_eq!(retry.attempts, 1);

    // The task completes while the earlier update is still being written.
    store
        .update_work_item_delivery(&followed.id, WorkItemStatus::Completed, None, None, "s")
        .unwrap();
    assert!(
        !store
            .finish_sheet_status_job(&retry, updated, "x", None)
            .unwrap()
    );
    let done = due().remove(0);
    assert_eq!(done.phase, SheetStatusPhase::ReadyForAcceptance);
    assert_eq!(done.attempts, 0);
    assert!(
        store
            .finish_sheet_status_job(&done, updated, "ok", None)
            .unwrap()
    );
    store
        .update_work_item_delivery(&followed.id, WorkItemStatus::Completed, None, None, "s")
        .unwrap();
    assert!(due().is_empty(), "the same phase is not requested again");

    set(&followed.id, WorkItemStatus::Implementing);
    assert_eq!(due()[0].phase, SheetStatusPhase::InProgress, "rework");
}

#[test]
fn records_keep_the_texts_of_their_row_and_older_ones_take_them_from_the_status_target() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    // A database from before the texts were kept.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE import_records (
                id INTEGER PRIMARY KEY AUTOINCREMENT, repo_id TEXT NOT NULL,
                doc_token TEXT NOT NULL, sheet_id TEXT NOT NULL, row_number INTEGER NOT NULL,
                prefix TEXT NOT NULL, fingerprint TEXT NOT NULL,
                work_item_id TEXT REFERENCES work_items(id) ON DELETE SET NULL,
                created_at TEXT NOT NULL)",
        )
        .unwrap();
    let store = Store::open(&path).unwrap();
    let repo = repo(&store);
    store.create_import_session(&session(&repo.id)).unwrap();
    store
        .replace_import_rows("ses", &[row("r1", 1), row("r2", 2)])
        .unwrap();
    for id in ["r1", "r2"] {
        store
            .create_import_work_item("ses", task(&repo.id, id, WorkItemStatus::Queued))
            .unwrap();
    }
    let problems = |store: &Store| -> Vec<String> {
        store
            .list_import_records(&repo.id, "doc")
            .unwrap()
            .into_iter()
            .map(|r| r.key.problem)
            .collect()
    };
    assert_eq!(problems(&store), ["问题 1", "问题 2"]);

    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute("UPDATE import_records SET row_key = NULL", [])
        .unwrap();
    let target = serde_json::json!({
        "doc_url": "u", "identity": "user", "column": 1, "header": "状态",
        "config": {"sheet_id": "s1"}, "key": {"problem": "旧问题", "steps": "", "expected": ""},
    });
    conn.execute(
        "UPDATE import_records SET status_target = ?1 WHERE row_number = 1",
        [target.to_string()],
    )
    .unwrap();
    assert_eq!(problems(&store), ["旧问题", ""]);
}
