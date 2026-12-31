use std::fs;
use std::path::Path;

use axum::Router;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::response::Response;
use chrono::Utc;
use flowbench_core::{
    CreateRepositoryRequest, NotificationKind, PipelineConfig, ServerConfig, WorkItemStatus,
};
use flowbench_store::UpsertIssueInput;
use flowbenchd::{AppState, build_router};
use serde_json::{Value, json};

use axum::body::Body;
use axum::http::Method;
use flowbench_core::{
    AgentKind, BlockerCategory, BlockerOption, BlockerSeverity, BlockerSpec, DeliveryPolicy,
    EffortRiskLevel, FlowBenchPaths, InitialSyncMode, ResumeTarget,
};
use flowbench_github::GitHubClient;
use flowbench_orchestrator::Orchestrator;
use flowbench_store::Store;
use std::net::TcpListener;
use tower::ServiceExt;

async fn send_req(app: &Router, req: Request<Body>) -> Response {
    app.clone().oneshot(req).await.unwrap()
}

#[tokio::test]
async fn paused_for_decision_returns_409_and_port_validation_rejects_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    );

    let repo = store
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
    let (wi, _) = store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id.clone(),
                external_number: 1,
                title: "Blocker API guard test".to_string(),
                body: "body".to_string(),
                author: "octocat".to_string(),
                assignees: vec![],
                labels: vec![],
                html_url: "https://github.com/octocat/demo/issues/1".to_string(),
                source_state: "open".to_string(),
                source_updated_at: Utc::now().to_rfc3339(),
            },
            WorkItemStatus::PausedForDecision,
            "Waiting for decision",
        )
        .unwrap();
    store
        .create_blockers(
            &wi.id,
            None,
            "analysis",
            &[BlockerSpec {
                id: "blk-1".to_string(),
                category: BlockerCategory::Ambiguity,
                severity: BlockerSeverity::Blocking,
                title: "Need decision".to_string(),
                brief: String::new(),
                context: "ctx".to_string(),
                impact: "imp".to_string(),
                resume_target: ResumeTarget::NextStageWithDecision,
                recommended_option_id: Some("opt-a".to_string()),
                recommendation_reason: Some("Best".to_string()),
                options: vec![BlockerOption {
                    id: "opt-a".to_string(),
                    label: "A".to_string(),
                    effect: String::new(),
                    description: "Desc".to_string(),
                    pros: vec!["Pro".to_string()],
                    cons: vec!["Con".to_string()],
                    effort: EffortRiskLevel::Low,
                    risk: EffortRiskLevel::Low,
                    external_assist: None,
                }],
                allow_custom_input: true,
            }],
        )
        .unwrap();

    let (state, _rx) = AppState::new(orch, store, paths, ServerConfig::default());
    let app = build_router(state);

    let encoded_id = wi.id.replace('#', "%23");
    // Pause on paused_for_decision -> 409 Conflict
    let resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/work-items/{encoded_id}/pause"))
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    // Cleanup on paused_for_decision -> 409 Conflict
    let resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/work-items/{encoded_id}/cleanup"))
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    // Resume on paused_for_decision -> 409 Conflict
    let resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/work-items/{encoded_id}/resume"))
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    // DNS rebinding Host check rejects foreign host
    let resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/health")
            .header(header::HOST, "evil.example.com:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Port conflict check returns 409 Conflict
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let occupied_port = occupied.local_addr().unwrap().port();
    let resp = send_req(
        &app,
        Request::builder()
            .method(Method::PUT)
            .uri("/api/v1/settings/server")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "host": "127.0.0.1", "port": occupied_port, "apply_immediately": false }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    drop(occupied);

    // Verify embedded React SPA serves compiled index.html on `/` and client-side SPA routes
    let spa_resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/settings")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(spa_resp.status(), StatusCode::OK);
    let spa_bytes = axum::body::to_bytes(spa_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let spa_html = String::from_utf8_lossy(&spa_bytes);
    assert!(spa_html.contains("FlowBench"));
    assert!(spa_html.contains("<div id=\"root\"></div>"));
    assert!(spa_html.contains("/assets/"));

    // Verify POST /api/v1/work-items creates a problem work item without requiring a GitHub issue
    let bad_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/work-items")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "repo": repo.id, "description": "   " }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    let create_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/work-items")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "repo": "octocat/demo",
                    "description": "修复登录超时导致页面白屏\n复现步骤：等待 30 分钟后点击刷新",
                    "labels": ["bug", "frontend"]
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(create_resp.status(), StatusCode::OK);
    let create_bytes = axum::body::to_bytes(create_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let created: Value = serde_json::from_slice(&create_bytes).unwrap();
    assert_eq!(created["source_kind"], "problem");
    assert_eq!(created["external_number"], 1);
    assert_eq!(created["title"], "修复登录超时导致页面白屏");
    assert_eq!(created["status"], "queued");
    assert_eq!(created["html_url"], "");

    // Verify DELETE /api/v1/work-items/{id} deletes a single work item
    let created_id = created["id"].as_str().unwrap().replace('#', "%23");
    let del_resp = send_req(
        &app,
        Request::builder()
            .method(Method::DELETE)
            .uri(format!("/api/v1/work-items/{created_id}"))
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(del_resp.status(), StatusCode::OK);

    let get_deleted = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri(format!("/api/v1/work-items/{created_id}"))
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(get_deleted.status(), StatusCode::NOT_FOUND);

    // Verify POST /api/v1/work-items/batch-delete validates empty list and deletes multiple items
    let empty_batch = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/work-items/batch-delete")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "ids": [] }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(empty_batch.status(), StatusCode::BAD_REQUEST);

    let batch_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/work-items/batch-delete")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "ids": [wi.id, "nonexistent#9"] }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(batch_resp.status(), StatusCode::OK);
    let batch_bytes = axum::body::to_bytes(batch_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let batch_val: Value = serde_json::from_slice(&batch_bytes).unwrap();
    assert_eq!(batch_val["deleted_ids"], json!([wi.id]));
    assert_eq!(batch_val["not_found_ids"], json!(["nonexistent#9"]));
}

#[tokio::test]
async fn put_and_patch_repo_updates_fields_clears_nulls_and_validates_paths() {
    let dir = tempfile::tempdir().unwrap();
    let git_repo_1 = dir.path().join("repo-1");
    let git_repo_2 = dir.path().join("repo-2");
    let non_git_dir = dir.path().join("not-a-git-repo");
    fs::create_dir_all(&git_repo_1).unwrap();
    fs::create_dir_all(&git_repo_2).unwrap();
    fs::create_dir_all(&non_git_dir).unwrap();
    for repo_dir in [&git_repo_1, &git_repo_2] {
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo_dir)
            .status()
            .expect("git init");
        assert!(status.success());
    }

    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    );

    let repo1 = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "demo".to_string(),
            github_url: None,
            local_repo_path: git_repo_1.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: Some("/tmp/wt-old".to_string()),
            enabled: true,
            poll_interval_secs: 60,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            initial_sync_mode: InitialSyncMode::NewOnly,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: Some(PipelineConfig::default()),
            commit_conventions: None,
        })
        .unwrap();
    let _repo2 = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "other".to_string(),
            github_url: None,
            local_repo_path: git_repo_2.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 60,
            issue_filter_query: String::new(),
            initial_sync_mode: InitialSyncMode::ManualPick,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let (state, _rx) = AppState::new(orch, store, paths, ServerConfig::default());
    let app = build_router(state);

    // Invalid new local_repo_path is rejected with 400 Bad Request
    let invalid_path_resp = send_req(
        &app,
        Request::builder()
            .method(Method::PUT)
            .uri(format!("/api/v1/repos/{}", repo1.id))
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "local_repo_path": non_git_dir.to_string_lossy() }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(invalid_path_resp.status(), StatusCode::BAD_REQUEST);

    // Duplicate (owner, name) returns 409 Conflict
    let dup_resp = send_req(
        &app,
        Request::builder()
            .method(Method::PUT)
            .uri(format!("/api/v1/repos/{}", repo1.id))
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "owner": "octocat", "name": "other" }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(dup_resp.status(), StatusCode::CONFLICT);

    // Full PUT updates fields, validates new git repo path, clears worktree_root via null,
    // and preserves omitted pipeline_override
    let put_resp = send_req(
        &app,
        Request::builder()
            .method(Method::PUT)
            .uri(format!("/api/v1/repos/{}", repo1.id))
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "owner": "acme",
                    "name": "workbench",
                    "local_repo_path": git_repo_2.to_string_lossy(),
                    "default_branch": "develop",
                    "worktree_root": null,
                    "enabled": false,
                    "poll_interval_secs": 120,
                    "issue_filter_query": "is:issue state:open label:bug",
                    "initial_sync_mode": "import_all",
                    "delivery_policy": {
                        "auto_push": true,
                        "auto_draft_pr": true,
                        "auto_comment_analysis": false
                    },
                    "commit_conventions": "  使用中文单行提交，末尾附 (#issue)  "
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(put_resp.status(), StatusCode::OK);
    let put_bytes = axum::body::to_bytes(put_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let updated: Value = serde_json::from_slice(&put_bytes).unwrap();
    assert_eq!(updated["owner"], "acme");
    assert_eq!(updated["name"], "workbench");
    assert_eq!(updated["github_url"], "https://github.com/acme/workbench");
    assert_eq!(updated["default_branch"], "develop");
    assert!(updated["worktree_root"].is_null());
    assert_eq!(updated["enabled"], false);
    assert_eq!(updated["poll_interval_secs"], 120);
    assert_eq!(updated["issue_filter_query"], "is:issue state:open label:bug");
    assert_eq!(updated["initial_sync_mode"], "import_all");
    assert_eq!(updated["delivery_policy"]["auto_draft_pr"], true);
    assert_eq!(
        updated["commit_conventions"],
        "使用中文单行提交，末尾附 (#issue)"
    );
    assert!(!updated["pipeline_override"].is_null());

    // PATCH clearing commit_conventions via null keeps pipeline_override intact
    let clear_commit_resp = send_req(
        &app,
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/v1/repos/{}", repo1.id))
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "commit_conventions": null }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(clear_commit_resp.status(), StatusCode::OK);
    let clear_commit_bytes = axum::body::to_bytes(clear_commit_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let clear_commit_json: Value = serde_json::from_slice(&clear_commit_bytes).unwrap();
    assert!(clear_commit_json["commit_conventions"].is_null());
    assert!(!clear_commit_json["pipeline_override"].is_null());

    // Global default_commit_conventions roundtrip & prompt preview rendering
    let put_general_resp = send_req(
        &app,
        Request::builder()
            .method(Method::PUT)
            .uri("/api/v1/settings/general")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "max_concurrency": 4,
                    "default_commit_conventions": "  全局规范：feat(scope): 简明描述 (#issue)  ",
                    "fix_summary_limit": 5000
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(put_general_resp.status(), StatusCode::OK);
    let gen_bytes = axum::body::to_bytes(put_general_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let gen_json: Value = serde_json::from_slice(&gen_bytes).unwrap();
    assert_eq!(
        gen_json["default_commit_conventions"],
        "全局规范：feat(scope): 简明描述 (#issue)"
    );
    assert_eq!(gen_json["fix_summary_limit"], 500, "clamped to the maximum");

    // Omitting default_commit_conventions in subsequent PUT preserves it
    let put_general_partial = send_req(
        &app,
        Request::builder()
            .method(Method::PUT)
            .uri("/api/v1/settings/general")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "max_concurrency": 5 }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(put_general_partial.status(), StatusCode::OK);
    let gen_partial_bytes = axum::body::to_bytes(put_general_partial.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let gen_partial_json: Value = serde_json::from_slice(&gen_partial_bytes).unwrap();
    assert_eq!(
        gen_partial_json["default_commit_conventions"],
        "全局规范：feat(scope): 简明描述 (#issue)"
    );
    assert_eq!(gen_partial_json["fix_summary_limit"], 500);

    // Prompt preview automatically embeds saved global default_commit_conventions
    let preview_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/settings/prompts/render-preview")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "stage": "implement" }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(preview_resp.status(), StatusCode::OK);
    let preview_bytes = axum::body::to_bytes(preview_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let preview_json: Value = serde_json::from_slice(&preview_bytes).unwrap();
    assert!(
        preview_json["rendered"]
            .as_str()
            .unwrap_or("")
            .contains("全局规范：feat(scope): 简明描述 (#issue)")
    );

    assert!(
        preview_json["rendered"]
            .as_str()
            .unwrap_or("")
            .contains("500 字以内")
    );

    // PATCH with explicit {"pipeline_override": null} clears pipeline_override
    let patch_resp = send_req(
        &app,
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/v1/repos/{}", repo1.id))
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "pipeline_override": null }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(patch_resp.status(), StatusCode::OK);
    let patch_bytes = axum::body::to_bytes(patch_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let patched: Value = serde_json::from_slice(&patch_bytes).unwrap();
    assert!(patched["pipeline_override"].is_null());
    assert_eq!(patched["owner"], "acme");
}

#[tokio::test]
async fn notifications_and_notification_settings_api_endpoints_work() {
    use flowbench_core::NotificationSeverity;
    use flowbench_store::NewNotification;

    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    );

    let n1 = store
        .create_notification(NewNotification {
            kind: NotificationKind::NewIssue,
            severity: NotificationSeverity::Info,
            title: "发现新 Issue 任务 · #5".to_string(),
            body: "Fix search".to_string(),
            work_item_id: None,
            repo_id: None,
            repo_full_name: Some("octocat/demo".to_string()),
            work_item_ref: Some("#5".to_string()),
            work_item_title: Some("Fix search".to_string()),
            stage: None,
        })
        .unwrap();
    let n2 = store
        .create_notification(NewNotification {
            kind: NotificationKind::BlockerRaised,
            severity: NotificationSeverity::Warning,
            title: "任务遇到卡点 · #5".to_string(),
            body: "等待决策".to_string(),
            work_item_id: None,
            repo_id: None,
            repo_full_name: Some("octocat/demo".to_string()),
            work_item_ref: Some("#5".to_string()),
            work_item_title: Some("Fix search".to_string()),
            stage: Some("analysis".to_string()),
        })
        .unwrap();

    let (state, _rx) = AppState::new(orch, store, paths, ServerConfig::default());
    let app = build_router(state);

    // Health includes unread_notifications count
    let health_resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/health")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(health_resp.status(), StatusCode::OK);
    let health_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(health_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(health_val["counts"]["unread_notifications"], 2);

    // List notifications with kind filter
    let list_resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/notifications?kind=blocker_raised")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(list_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(list_val["notifications"].as_array().unwrap().len(), 1);
    assert_eq!(list_val["notifications"][0]["id"], n2.id);
    assert_eq!(list_val["unread_count"], 2);

    // Mark single read
    let read_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/notifications/{}/read", n1.id))
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(read_resp.status(), StatusCode::OK);
    let read_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(read_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(read_val["unread_count"], 1);
    assert!(!read_val["notification"]["read_at"].is_null());

    // Mark all read
    let read_all_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/notifications/read-all")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(read_all_resp.status(), StatusCode::OK);
    let read_all_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(read_all_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(read_all_val["unread_count"], 0);

    // Clear read-only notifications removes both read items
    let clear_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/notifications/clear")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "read_only": true }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(clear_resp.status(), StatusCode::OK);
    let clear_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(clear_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(clear_val["deleted_count"], 2);

    // Notification settings PUT & preserve when PUT /settings/general omits notifications
    let put_notif_resp = send_req(
        &app,
        Request::builder()
            .method(Method::PUT)
            .uri("/api/v1/settings/notifications")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "system_notifications_enabled": true,
                    "on_new_issue": true,
                    "on_blocker": true,
                    "on_completed": false
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(put_notif_resp.status(), StatusCode::OK);

    let put_gen_resp = send_req(
        &app,
        Request::builder()
            .method(Method::PUT)
            .uri("/api/v1/settings/general")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "max_concurrency": 5 }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(put_gen_resp.status(), StatusCode::OK);
    let gen_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(put_gen_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(gen_val["max_concurrency"], 5);
    assert_eq!(
        gen_val["notifications"]["system_notifications_enabled"],
        true
    );
    assert_eq!(gen_val["notifications"]["on_completed"], false);
}

#[tokio::test]
async fn wait_external_endpoint_and_health_counts_work() {
    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    );
    let (state, _rx) = AppState::new(orch, store, paths, ServerConfig::default());
    let app = build_router(state.clone());
    let repo = state
        .store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "demo".to_string(),
            github_url: None,
            local_repo_path: "/tmp/demo".to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: true,
            poll_interval_secs: 60,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            initial_sync_mode: flowbench_core::InitialSyncMode::ImportAll,
            delivery_policy: flowbench_core::DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();
    let (wi, _) = state
        .store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id,
                external_number: 18,
                title: "Export timeout".to_string(),
                body: "Body".to_string(),
                author: "qa".to_string(),
                assignees: vec![],
                labels: vec![],
                html_url: "https://github.com/octocat/demo/issues/18".to_string(),
                source_state: "open".to_string(),
                source_updated_at: "2026-12-29T06:00:00Z".to_string(),
            },
            WorkItemStatus::PausedForDecision,
            "blocked",
        )
        .unwrap();

    let encoded = wi.id.replace('#', "%23");
    let resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/work-items/{encoded}/wait-external"))
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "note": "等待 QA 复测", "post_comment": false }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let wi_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(wi_val["status"], "waiting_external");
    assert_eq!(wi_val["waiting_external_note"], "等待 QA 复测");

    // Second call on already waiting_external returns 409 Conflict
    let resp2 = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/work-items/{encoded}/wait-external"))
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::CONFLICT);

    // A handover can only be confirmed for tasks that are to be handed over
    let hand_over = || {
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/work-items/{encoded}/complete-handover"))
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap()
    };
    let refused = send_req(&app, hand_over()).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);

    // Health endpoint exposes waiting_external count without inflating paused_for_decision
    let health_resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/health")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(health_resp.status(), StatusCode::OK);
    let health_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(health_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(health_val["counts"]["paused_for_decision"], 0);
    assert_eq!(health_val["counts"]["waiting_external"], 1);
}

#[tokio::test]
async fn work_item_responses_report_workspace_cleanup_state() {
    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    );
    let (state, _rx) =
        AppState::new(orch, store.clone(), paths.clone(), ServerConfig::default());
    let app = build_router(state);

    let repo = store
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
    let (wi, _) = store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id,
                external_number: 7,
                title: "Workspace state".to_string(),
                body: "Body".to_string(),
                author: "octocat".to_string(),
                assignees: vec![],
                labels: vec![],
                html_url: "https://github.com/octocat/demo/issues/7".to_string(),
                source_state: "open".to_string(),
                source_updated_at: Utc::now().to_rfc3339(),
            },
            WorkItemStatus::Completed,
            "已完成",
        )
        .unwrap();

    // The list and the detail must always agree.
    let workspace = async || {
        let get = async |uri: String| -> Value {
            let resp = send_req(
                &app,
                Request::builder()
                    .method(Method::GET)
                    .uri(uri)
                    .header(header::HOST, "127.0.0.1:1024")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap();
            serde_json::from_slice(&bytes).unwrap()
        };
        let list = get("/api/v1/work-items".to_string()).await;
        let detail = get(format!("/api/v1/work-items/{}", wi.id.replace('#', "%23"))).await;
        let state = list["work_items"][0]["workspace"].clone();
        assert_eq!(detail["work_item"]["workspace"], state);
        state
    };

    assert_eq!(
        workspace().await,
        json!({ "worktree": "not_created", "branch": "not_created", "files": "not_created" })
    );

    let worktree = dir.path().join("wt-7");
    let artifacts = paths.work_item_artifacts_dir(&wi.id);
    fs::create_dir_all(&worktree).unwrap();
    fs::create_dir_all(&artifacts).unwrap();
    store
        .update_work_item_worktree(
            &wi.id,
            &worktree.to_string_lossy(),
            "flowbench/issue-7",
            Some("abc"),
            None,
        )
        .unwrap();
    store
        .update_stage_run_session("run", &wi.id, &AgentKind::Claude, "sid", "claude")
        .unwrap();
    assert_eq!(
        workspace().await,
        json!({ "worktree": "present", "branch": "present", "files": "present" })
    );

    // Only the list carries stage timings; the detail has the runs themselves.
    let list = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/work-items")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let bytes = axum::body::to_bytes(list.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let list: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(list["work_items"][0]["stage_timings"], json!([]));

    // Deleted by hand: the record still points at it.
    fs::remove_dir_all(&worktree).unwrap();
    assert_eq!(workspace().await["worktree"], "missing");

    // Cleanup that had to keep the branch, e.g. because it is not merged yet.
    fs::remove_dir_all(&artifacts).unwrap();
    store
        .clear_work_item_workspace_refs(&wi.id, true, false, None)
        .unwrap();
    assert_eq!(
        workspace().await,
        json!({ "worktree": "cleaned", "branch": "present", "files": "cleaned" })
    );
}

#[tokio::test]
async fn archive_and_unarchive_endpoints_filter_console_list_and_enforce_completed_guard() {
    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    );
    let (state, _rx) = AppState::new(orch, store.clone(), paths, ServerConfig::default());
    let app = build_router(state);

    let repo = store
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

    let (running_wi, _) = store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id.clone(),
                external_number: 201,
                title: "Active issue".to_string(),
                body: "Body".to_string(),
                author: "octocat".to_string(),
                assignees: vec![],
                labels: vec![],
                html_url: "https://github.com/octocat/demo/issues/201".to_string(),
                source_state: "open".to_string(),
                source_updated_at: Utc::now().to_rfc3339(),
            },
            WorkItemStatus::Implementing,
            "编码中",
        )
        .unwrap();
    let (completed_wi, _) = store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id.clone(),
                external_number: 202,
                title: "Completed issue".to_string(),
                body: "Body".to_string(),
                author: "octocat".to_string(),
                assignees: vec![],
                labels: vec![],
                html_url: "https://github.com/octocat/demo/issues/202".to_string(),
                source_state: "open".to_string(),
                source_updated_at: Utc::now().to_rfc3339(),
            },
            WorkItemStatus::Completed,
            "已完成",
        )
        .unwrap();
    let (delivered_wi, _) = store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id,
                external_number: 203,
                title: "Delivered PR issue".to_string(),
                body: "Body".to_string(),
                author: "octocat".to_string(),
                assignees: vec![],
                labels: vec![],
                html_url: "https://github.com/octocat/demo/issues/203".to_string(),
                source_state: "open".to_string(),
                source_updated_at: Utc::now().to_rfc3339(),
            },
            WorkItemStatus::Delivered,
            "已交付 PR",
        )
        .unwrap();

    // 1. Attempting to archive an active/running item returns 409 Conflict
    let running_encoded = running_wi.id.replace('#', "%23");
    let resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/work-items/{running_encoded}/archive"))
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    // 2. Archiving completed item succeeds
    let completed_encoded = completed_wi.id.replace('#', "%23");
    let resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/work-items/{completed_encoded}/archive"))
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let archived_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(archived_val["archived_at"].as_str().is_some());

    // 3. Default console list excludes archived item and exposes archived_count = 1
    let list_resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/work-items")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(list_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(list_val["work_items"].as_array().unwrap().len(), 2);
    assert_eq!(list_val["archived_count"], 1);
    assert!(
        !list_val["work_items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["id"] == completed_wi.id)
    );

    // 4. archived=only returns only the archived item
    let only_resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/work-items?archived=only")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(only_resp.status(), StatusCode::OK);
    let only_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(only_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(only_val["work_items"].as_array().unwrap().len(), 1);
    assert_eq!(only_val["work_items"][0]["id"], completed_wi.id);

    // 5. Batch archive handles mixed active + delivered items cleanly
    let batch_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/work-items/batch-archive")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "ids": [running_wi.id, delivered_wi.id] }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(batch_resp.status(), StatusCode::OK);
    let batch_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(batch_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(batch_val["archived_ids"], json!([delivered_wi.id]));
    assert_eq!(batch_val["skipped_ids"], json!([running_wi.id]));

    // 6. Health counts distinguish active total=1 and archived=2
    let health_resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/health")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(health_resp.status(), StatusCode::OK);
    let health_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(health_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(health_val["counts"]["total"], 1);
    assert_eq!(health_val["counts"]["archived"], 2);

    // 7. Single unarchive & batch unarchive restore tasks to console list
    let unarchive_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/work-items/{completed_encoded}/unarchive"))
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(unarchive_resp.status(), StatusCode::OK);
    let unarchived_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(unarchive_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(unarchived_val["archived_at"].is_null());

    let batch_unarchive_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/work-items/batch-unarchive")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "ids": [delivered_wi.id] }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(batch_unarchive_resp.status(), StatusCode::OK);

    let final_list_resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/work-items")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let final_list_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(final_list_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(final_list_val["work_items"].as_array().unwrap().len(), 3);
    assert_eq!(final_list_val["archived_count"], 0);
}

#[tokio::test]
async fn upload_and_serve_image_and_validate_trigger_issue_number() {
    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    );
    let (state, _rx) = AppState::new(orch, store, paths, ServerConfig::default());
    let app = build_router(state);

    // 1. Valid PNG upload succeeds and can be fetched back by URL.
    let png_bytes: Vec<u8> = vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
        b'D', b'R',
    ];
    let upload_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/uploads/images")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "image/png")
            .header("x-filename", "%E6%8A%A5%E9%94%99%E6%88%AA%E5%9B%BE.png")
            .body(Body::from(png_bytes.clone()))
            .unwrap(),
    )
    .await;
    assert_eq!(upload_resp.status(), StatusCode::OK);
    let uploaded: Value = serde_json::from_slice(
        &axum::body::to_bytes(upload_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(uploaded["filename"], "报错截图.png");
    assert_eq!(uploaded["mime_type"], "image/png");
    assert_eq!(uploaded["size_bytes"], png_bytes.len());
    let url = uploaded["url"].as_str().unwrap();
    let disk_path = uploaded["path"].as_str().unwrap();
    assert!(url.starts_with("/api/v1/uploads/"));
    assert!(Path::new(disk_path).is_file());

    let fetch_resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri(url)
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(fetch_resp.status(), StatusCode::OK);
    assert_eq!(
        fetch_resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "image/png"
    );
    assert_eq!(
        fetch_resp
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .unwrap(),
        "nosniff"
    );
    let fetched_bytes = axum::body::to_bytes(fetch_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(fetched_bytes.as_ref(), png_bytes.as_slice());

    // 2. Reject SVG / non-image payloads and empty bodies.
    let svg_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/uploads/images")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "image/svg+xml")
            .body(Body::from("<svg onload=alert(1)></svg>"))
            .unwrap(),
    )
    .await;
    assert_eq!(svg_resp.status(), StatusCode::BAD_REQUEST);

    let empty_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/uploads/images")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(empty_resp.status(), StatusCode::BAD_REQUEST);

    // 3. Reject invalid filename / traversal on GET.
    let bad_get = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/uploads/..secret.png")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(bad_get.status(), StatusCode::BAD_REQUEST);

    // 4. Reject non-positive issue numbers in trigger endpoint.
    let zero_issue_resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/work-items/trigger")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "repo": "r1", "issue_number": 0 }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(zero_issue_resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn service_autostart_endpoint_toggles_without_stopping_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    );

    let service_file = dir
        .path()
        .join("LaunchAgents")
        .join("dev.flowbench.flowbenchd.plist");
    let (state, _rx) = AppState::new(orch, store, paths, ServerConfig::default());
    let state = state.with_service_file_override(service_file.clone());
    let app = build_router(state);

    // Initially disabled.
    let resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/service/autostart")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let initial: Value =
        serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(initial["autostart_enabled"], false);
    assert_eq!(initial["installed"], false);
    assert!(!service_file.exists());

    // Enable autostart via API: writes service file and keeps server responsive.
    let resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/service/autostart")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "enabled": true }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let enabled: Value =
        serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(enabled["autostart_enabled"], true);
    assert_eq!(enabled["installed"], true);
    assert!(service_file.exists());

    // Disable autostart via API: removes service file without stopping the running daemon.
    let resp = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/v1/service/autostart")
            .header(header::HOST, "127.0.0.1:1024")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "enabled": false }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let disabled: Value =
        serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(disabled["autostart_enabled"], false);
    assert_eq!(disabled["installed"], false);
    assert!(!service_file.exists());

    // Subsequent health and status requests keep working normally.
    let health = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/health")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(health.status(), StatusCode::OK);

    let after = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/service/autostart")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(after.status(), StatusCode::OK);
    let after_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(after.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(after_json["autostart_enabled"], false);
}

#[tokio::test]
async fn agent_cooldowns_api_lists_clears_and_exposes_health_counts() {
    use chrono::Duration as ChronoDuration;
    use flowbench_core::{AgentKind, CooldownScope};

    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    );

    let future = Utc::now() + ChronoDuration::hours(2);
    store
        .upsert_agent_cooldown(
            &AgentKind::Claude,
            CooldownScope::Agent,
            Some("claude-opus-5-6"),
            "You've hit your 5-hour limit",
            future,
            true,
            None,
        )
        .unwrap();
    store
        .upsert_agent_cooldown(
            &AgentKind::Agy,
            CooldownScope::Model,
            Some("gemini-4-neon"),
            "HTTP 429 RESOURCE_EXHAUSTED",
            future,
            false,
            None,
        )
        .unwrap();

    let (state, _rx) = AppState::new(orch, store, paths, ServerConfig::default());
    let app = build_router(state);

    let list_resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/agents/cooldowns")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(list_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(list_json["cooldowns"].as_array().unwrap().len(), 2);

    let health_resp = send_req(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/api/v1/health")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(health_resp.status(), StatusCode::OK);
    let health_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(health_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(health_json["counts"]["active_cooldowns"], 2);
    assert_eq!(health_json["counts"]["waiting_quota"], 0);

    // Clear one cooldown by encoded key (`claude:*` -> `claude%3A*`)
    let del_one = send_req(
        &app,
        Request::builder()
            .method(Method::DELETE)
            .uri("/api/v1/agents/cooldowns/claude%3A*")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(del_one.status(), StatusCode::OK);
    let del_one_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(del_one.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(del_one_json["cleared"], true);
    assert_eq!(del_one_json["cooldowns"].as_array().unwrap().len(), 1);

    // Clear all remaining cooldowns
    let del_all = send_req(
        &app,
        Request::builder()
            .method(Method::DELETE)
            .uri("/api/v1/agents/cooldowns")
            .header(header::HOST, "127.0.0.1:1024")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(del_all.status(), StatusCode::OK);
    let del_all_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(del_all.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(del_all_json["cleared_count"], 1);
    assert_eq!(del_all_json["cooldowns"].as_array().unwrap().len(), 0);
}
