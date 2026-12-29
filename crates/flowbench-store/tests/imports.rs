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
