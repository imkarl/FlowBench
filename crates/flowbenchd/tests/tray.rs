use flowbenchd::AppState;
use flowbenchd::tray::build_tray_snapshot;

use flowbench_core::{
    CreateRepositoryRequest, DeliveryPolicy, FlowBenchPaths, InitialSyncMode, ServerConfig,
    WorkItemStatus,
};
use flowbench_github::GitHubClient;
use flowbench_orchestrator::Orchestrator;
use flowbench_store::{Store, UpsertIssueInput};

fn build_test_state() -> (AppState, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let store = Store::open_in_memory().unwrap();
    let orch = Orchestrator::new(store.clone(), paths.clone(), GitHubClient::default());
    let (state, _rx) = AppState::new(orch, store, paths, ServerConfig::default());
    (state, dir)
}

#[test]
fn tray_snapshot_reflects_idle_running_blockers_and_paused_scheduler() {
    let (state, dir) = build_test_state();

    let idle = build_tray_snapshot(&state);
    assert_eq!(idle.status_line, "FlowBench · 运行中");
    assert_eq!(idle.detail_line, "127.0.0.1:1024 · 空闲");
    assert_eq!(idle.toggle_label, "暂停全部调度…");
    assert!(!idle.scheduler_paused);
    assert_eq!(idle.toggle_confirm_title, "暂停全部调度？");
    assert_eq!(idle.toggle_confirm_button, "全部暂停");
    assert_eq!(idle.badge_title, "");

    let repo = state
        .store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "demo".to_string(),
            github_url: None,
            local_repo_path: dir.path().to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 60,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            initial_sync_mode: InitialSyncMode::ImportAll,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let (item, _) = state
        .store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id.clone(),
                external_number: 42,
                title: "Need decision".to_string(),
                body: "Body".to_string(),
                author: "octocat".to_string(),
                assignees: vec![],
                labels: vec![],
                html_url: "https://github.com/octocat/demo/issues/42".to_string(),
                source_state: "open".to_string(),
                source_updated_at: "2026-12-29T00:00:00Z".to_string(),
            },
            WorkItemStatus::PausedForDecision,
            "等待卡点决策",
        )
        .unwrap();

    let with_blocker = build_tray_snapshot(&state);
    assert_eq!(with_blocker.status_line, "FlowBench · 1 项待决策");
    assert!(with_blocker.detail_line.contains("待决策 1"));
    assert_eq!(with_blocker.badge_title, " 1");

    state
        .store
        .update_work_item_state(&item.id, WorkItemStatus::Implementing, Some("implement"), 60, "编码中")
        .unwrap();
    let running = build_tray_snapshot(&state);
    assert_eq!(running.status_line, "FlowBench · 1 项运行中");
    assert!(running.detail_line.contains("运行中 1"));
    assert_eq!(running.toggle_label, "暂停全部调度…");
    assert_eq!(running.toggle_confirm_title, "暂停调度和 1 项任务？");
    assert_eq!(running.toggle_confirm_button, "全部暂停");
    assert_eq!(running.badge_title, "");

    state.store.set_scheduler_paused(true).unwrap();
    let paused = build_tray_snapshot(&state);
    assert_eq!(paused.status_line, "FlowBench · 调度已冻结");
    assert_eq!(paused.toggle_label, "恢复全部调度…");
    assert!(paused.scheduler_paused);
    assert_eq!(paused.toggle_confirm_title, "恢复全部调度？");
    assert_eq!(paused.toggle_confirm_button, "全部恢复");

    state
        .store
        .update_work_item_state(&item.id, WorkItemStatus::PausedByUser, Some("implement"), 60, "手动暂停")
        .unwrap();
    let paused_with_item = build_tray_snapshot(&state);
    assert_eq!(
        paused_with_item.toggle_confirm_title,
        "恢复调度和 1 项已暂停任务？"
    );
    assert!(paused_with_item
        .toggle_confirm_message
        .contains("1 项手动暂停的任务"));

    // Archived completed items are excluded from tray active counts
    state.store.set_scheduler_paused(false).unwrap();
    state
        .store
        .update_work_item_state(&item.id, WorkItemStatus::Completed, Some("integrate"), 100, "已完成")
        .unwrap();
    state.store.mark_work_item_archived(&item.id).unwrap();
    let after_archive = build_tray_snapshot(&state);
    assert_eq!(after_archive.detail_line, "127.0.0.1:1024 · 空闲");
}

#[cfg(target_os = "macos")]
#[test]
fn embeds_valid_png_menubar_templates() {
    const PNG_SIG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    const ICON_1X: &[u8] = include_bytes!("../assets/menubar-template.png");
    const ICON_2X: &[u8] = include_bytes!("../assets/menubar-template@2x.png");
    const ICON_3X: &[u8] = include_bytes!("../assets/menubar-template@3x.png");
    assert!(ICON_1X.starts_with(PNG_SIG));
    assert!(ICON_2X.starts_with(PNG_SIG));
    assert!(ICON_3X.starts_with(PNG_SIG));
}
