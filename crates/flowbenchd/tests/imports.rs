use std::path::Path;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::{Method, StatusCode, header};
use flowbench_core::*;
use flowbench_feishu::LarkCli;
use flowbench_github::GitHubClient;
use flowbench_orchestrator::Orchestrator;
use flowbench_store::Store;
use flowbench_testkit::git::create_temp_git_repo;
use flowbench_testkit::lark::FakeLark;
use flowbench_testkit::scripts::{test_pipeline_with_fake_agent, write_executable_script};
use flowbenchd::{AppState, build_router};
use serde_json::{Value, json};
use tower::ServiceExt;

const URL: &str = "https://t.feishu.cn/wiki/Tok1?sheet=s1";

struct Env {
    dir: tempfile::TempDir,
    app: Router,
    state: AppState,
    fake: FakeLark,
    repo_id: String,
}

/// Agent that records its arguments, tries to write to the checkout, and returns a result.
fn write_enrich_agent(path: &Path, log: &Path) {
    write_executable_script(
        path,
        &format!(
            r#"#!/bin/sh
cat > /dev/null
echo "$PWD $*" >> "{}"
echo changed >> app.txt
cat <<'EOF'
{{"type":"thread.started","thread_id":"t1"}}
{{"type":"item.completed","item":{{"type":"agent_message","text":"{{\"title\":\"设置页封面在断网后不显示\",\"problem\":\"封面空白\",\"steps\":\"\",\"expected\":\"显示占位图\",\"inferred\":[\"期望表现\"],\"cannot_determine\":[\"复现步骤\"],\"confidence\":\"medium\"}}"}}}}
{{"type":"turn.completed","usage":{{"input_tokens":10,"output_tokens":5}}}}
EOF
"#,
            log.display()
        ),
    );
}

async fn setup() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(&dir.path().join("home")));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let agent = dir.path().join("agent.sh");
    write_enrich_agent(&agent, &dir.path().join("agent.log"));
    store
        .set_pipeline_config(&test_pipeline_with_fake_agent(&agent))
        .unwrap();
    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "o".into(),
            name: "r".into(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().into(),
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
        .unwrap();
    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    );
    let fake = FakeLark::new(dir.path());
    let (mut state, _rx) = AppState::new(orch, store, paths, ServerConfig::default());
    state.imports = state
        .imports
        .clone()
        .with_lark_cli(LarkCli::with_binary(&fake.binary));
    Env {
        app: build_router(state.clone()),
        state,
        fake,
        repo_id: repo.id,
        dir,
    }
}

impl Env {
    async fn call(&self, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        let resp = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(format!("/api/v1{path}"))
                    .header(header::HOST, "127.0.0.1:1024")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn ok(&self, method: Method, path: &str, body: Value) -> Value {
        let (status, json) = self.call(method, path, body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {json}");
        json
    }

    /// Starts an import of 甲's rows (3, 4, 5) and waits for the images.
    async fn scanned(&self) -> (String, Value) {
        let created = self
            .ok(
                Method::POST,
                "/imports",
                json!({"url": URL, "repo": self.repo_id}),
            )
            .await;
        let id = created["session"]["id"].as_str().unwrap().to_string();
        assert_eq!(created["session"]["configs"][0]["sheet_id"], "s1");
        let preview = self
            .ok(
                Method::GET,
                &format!("/imports/{id}/sheets/s1"),
                Value::Null,
            )
            .await;
        let mut config = preview["suggested"].clone();
        config["filters"] = json!([{"column": 4, "values": ["@甲"]}]);
        self.ok(
            Method::PUT,
            &format!("/imports/{id}/config"),
            json!({"configs": [config]}),
        )
        .await;
        let scan = self
            .ok(Method::POST, &format!("/imports/{id}/scan"), Value::Null)
            .await;
        assert_eq!(scan["document_changed"], false);
        let detail = self
            .wait(&id, |d| {
                !d["rows"].to_string().contains(r#""status":"pending""#)
            })
            .await;
        (id, detail)
    }

    async fn wait(&self, id: &str, done: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..200 {
            let detail = self
                .ok(Method::GET, &format!("/imports/{id}"), Value::Null)
                .await;
            if done(&detail) {
                return detail;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("import {id} did not settle");
    }

    async fn patch(&self, id: &str, body: Value) -> Value {
        self.ok(Method::PATCH, &format!("/imports/{id}/rows"), body)
            .await
    }

    async fn commit(&self, id: &str) -> (StatusCode, Value) {
        self.call(Method::POST, &format!("/imports/{id}/commit"), Value::Null)
            .await
    }
}

fn row_id(detail: &Value, number: u64) -> String {
    detail["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["row_number"] == number)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn imports_rows_with_images_and_flags_them_as_duplicates_next_time() {
    let env = setup().await;
    let (id, detail) = env.scanned().await;
    assert_eq!(detail["rows"].as_array().unwrap().len(), 3);
    assert_eq!(detail["rows"][0]["incomplete"], json!([]));
    assert_eq!(detail["rows"][0]["images"][0]["status"], "ready");

    let (status, err) = env.commit(&id).await;
    assert_eq!(status, StatusCode::CONFLICT, "undecided rows block: {err}");
    env.patch(
        &id,
        json!({"row_ids": [row_id(&detail, 4)], "incomplete_action": "import"}),
    )
    .await;
    env.patch(
        &id,
        json!({"row_ids": [row_id(&detail, 5)], "selected": false}),
    )
    .await;
    env.ok(
        Method::PUT,
        &format!("/imports/{id}/config"),
        json!({"start_mode": "paused"}),
    )
    .await;
    let (status, done) = env.commit(&id).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["created_ids"].as_array().unwrap().len(), 2);
    assert!(done["session"]["finished_at"].is_string());

    let item = env
        .state
        .store
        .get_work_item(done["created_ids"][0].as_str().unwrap())
        .unwrap();
    assert_eq!(item.title, "【验收-v1-L3】断网后点击重试，列表一直为空");
    assert_eq!(item.html_url, URL);
    assert_eq!(item.status, WorkItemStatus::PausedByUser);
    assert!(item.body.contains("](/api/v1/uploads/"), "{}", item.body);
    assert!(item.body.contains(&format!("({URL})")), "{}", item.body);
    let (status, _) = env.commit(&id).await;
    assert_eq!(status, StatusCode::CONFLICT, "a finished import is closed");

    let (_, again) = env.scanned().await;
    for (index, number) in [(0, 3), (1, 4)] {
        let row = &again["rows"][index];
        assert_eq!(row["row_number"], number);
        assert_eq!(row["duplicate"]["kind"], "same_prefix");
        assert_eq!(row["duplicate_action"], "skip");
        assert_eq!(row["skipped"], true);
    }
    assert_eq!(again["rows"][2]["duplicate"], Value::Null);
}

#[tokio::test]
async fn tasks_created_after_the_scan_send_the_import_back_to_duplicates() {
    let env = setup().await;
    let (id, detail) = env.scanned().await;
    for number in [4, 5] {
        env.patch(
            &id,
            json!({"row_ids": [row_id(&detail, number)], "selected": false}),
        )
        .await;
    }
    env.ok(
        Method::POST,
        "/work-items",
        json!({"repo": env.repo_id, "title": "断网后点击重试，列表一直为空", "description": "x"}),
    )
    .await;
    let (status, _) = env.commit(&id).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let detail = env
        .ok(Method::GET, &format!("/imports/{id}"), Value::Null)
        .await;
    assert_eq!(detail["session"]["step"], "duplicates");
    assert_eq!(detail["rows"][0]["duplicate"]["kind"], "similar");

    env.patch(
        &id,
        json!({"row_ids": [row_id(&detail, 3)], "duplicate_action": "import"}),
    )
    .await;
    let (status, done) = env.commit(&id).await;
    assert_eq!(status, StatusCode::OK, "{done}");
}

#[tokio::test]
async fn agent_results_need_review_and_never_touch_the_repository() {
    let env = setup().await;
    let (id, detail) = env.scanned().await;
    let row = row_id(&detail, 4);
    for number in [3, 5] {
        env.patch(
            &id,
            json!({"row_ids": [row_id(&detail, number)], "selected": false}),
        )
        .await;
    }
    env.patch(
        &id,
        json!({"row_ids": [row], "incomplete_action": "enrich"}),
    )
    .await;
    // Nothing to accept before the agent ran.
    let early = env
        .patch(&id, json!({"row_ids": [row], "review": "accepted"}))
        .await;
    assert_eq!(early["rows"][1]["enrichment"]["review"], "pending");

    env.ok(Method::POST, &format!("/imports/{id}/enrich"), json!({}))
        .await;
    let detail = env.wait(&id, |d| d["enriching"] == false).await;
    let enrichment = &detail["rows"][1]["enrichment"];
    assert_eq!(enrichment["status"], "succeeded", "{enrichment}");
    assert_eq!(enrichment["input_tokens"], 10);
    let (status, err) = env.commit(&id).await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert!(err["error"].as_str().unwrap().contains("尚未审核"));

    let mut fields = enrichment["output"].clone();
    fields["problem"] = json!("封面空白，刷新无效");
    env.patch(
        &id,
        json!({"row_ids": [row], "review": "accepted", "fields": fields}),
    )
    .await;
    let (status, done) = env.commit(&id).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    let item = env
        .state
        .store
        .get_work_item(done["created_ids"][0].as_str().unwrap())
        .unwrap();
    assert_eq!(item.title, "【验收-v1-L4】设置页封面在断网后不显示");
    assert!(item.body.contains("封面空白，刷新无效"));
    assert!(item.body.contains("由 Agent 推断"));

    let log = std::fs::read_to_string(env.dir.path().join("agent.log")).unwrap();
    assert!(log.contains("read-only"), "{log}");
    assert!(
        log.contains("/imports/"),
        "runs in a throwaway checkout: {log}"
    );
    let repo = env.dir.path().join("local-repo");
    assert_eq!(
        std::fs::read_to_string(repo.join("app.txt")).unwrap(),
        "v1\n"
    );
    let leftovers = std::fs::read_dir(env.state.paths.worktrees_dir.join("imports"))
        .unwrap()
        .count();
    assert_eq!(leftovers, 0);
}

#[tokio::test]
async fn refused_downloads_are_explained_and_can_be_retried() {
    let env = setup().await;
    env.fake.deny("download");
    let (id, detail) = env.scanned().await;
    let image = &detail["rows"][0]["images"][0];
    assert_eq!(image["status"], "failed");
    assert!(image["error"].as_str().unwrap().contains("导出权限"));

    env.fake.set("download", r#"{"ok":true,"data":{}}"#);
    env.ok(
        Method::PUT,
        &format!("/imports/{id}/config"),
        json!({"identity": "bot"}),
    )
    .await;
    env.ok(
        Method::POST,
        &format!("/imports/{id}/images/retry"),
        Value::Null,
    )
    .await;
    let detail = env
        .wait(&id, |d| d["rows"][0]["images"][0]["status"] == "ready")
        .await;
    let last = env.fake.calls().pop().unwrap();
    assert!(last.contains("+media-download") && last.ends_with("--as bot"));
    let uploads = env.state.paths.uploads_dir();
    let count = || std::fs::read_dir(&uploads).unwrap().count();
    assert_eq!(count(), 2);
    env.state
        .orchestrator
        .gc_orphan_uploads(Duration::ZERO)
        .await
        .unwrap();
    assert_eq!(count(), 2, "images of an open import are kept");
    assert!(
        detail["rows"][0]["task_body"]
            .as_str()
            .unwrap()
            .contains("/api/v1/uploads/")
    );

    env.ok(Method::DELETE, &format!("/imports/{id}"), Value::Null)
        .await;
    assert_eq!(count(), 0);
}

#[tokio::test]
async fn rejects_foreign_links_and_reports_missing_login() {
    let env = setup().await;
    let (status, _) = env
        .call(
            Method::POST,
            "/imports",
            json!({"url": "https://example.com/wiki/Tok1", "repo": env.repo_id}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(env.fake.calls().is_empty());

    env.fake.set(
        "workbook",
        r#"{"ok": false,"error":{"type":"authentication","subtype":"token_missing","message":"x"}}"#,
    );
    let (status, err) = env
        .call(
            Method::POST,
            "/imports",
            json!({"url": URL, "repo": env.repo_id}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        err["error"]
            .as_str()
            .unwrap()
            .contains("lark-cli auth login")
    );
}

#[tokio::test]
async fn completion_agent_follows_analysis_unless_configured() {
    let env = setup().await;
    let (id, detail) = env.scanned().await;
    let analysis = &detail["enrich_spec"];
    assert_eq!(analysis["model"], "gpt-5.4");
    assert_eq!(analysis["permission_mode"], "read_only");

    let mut pipeline = env
        .ok(Method::GET, "/settings/pipeline", Value::Null)
        .await;
    let mut spec = pipeline["analysis"]["spec"].clone();
    spec["model"] = json!("global-model");
    spec["permission_mode"] = json!("auto_approve");
    pipeline["import_enrich"] = spec;
    env.ok(Method::PUT, "/settings/pipeline", pipeline.clone())
        .await;
    let path = format!("/imports/{id}");
    let detail = env.ok(Method::GET, &path, Value::Null).await;
    assert_eq!(detail["enrich_spec"]["model"], "global-model");
    assert_eq!(detail["enrich_spec"]["permission_mode"], "read_only");

    // A repository with its own pipeline does not use the global one.
    pipeline["import_enrich"] = Value::Null;
    pipeline["analysis"]["spec"]["model"] = json!("repo-model");
    env.ok(
        Method::PUT,
        &format!("/repos/{}", env.repo_id),
        json!({"pipeline_override": pipeline}),
    )
    .await;
    let detail = env.ok(Method::GET, &path, Value::Null).await;
    assert_eq!(detail["enrich_spec"]["model"], "repo-model");

    let mut picked = detail["enrich_spec"].clone();
    picked["model"] = json!("picked-model");
    let detail = env
        .ok(
            Method::PUT,
            &format!("{path}/config"),
            json!({"enrich_spec": picked}),
        )
        .await;
    assert_eq!(detail["enrich_spec"]["model"], "picked-model");
}

#[tokio::test]
async fn import_enrich_fails_over_across_three_agents_on_rate_limit() {
    let env = setup().await;
    let call_log = env.dir.path().join("enrich_failover.log");

    let a1 = env.dir.path().join("enrich_claude_rl.sh");
    write_executable_script(
        &a1,
        &format!(
            r#"#!/bin/sh
cat > /dev/null
echo "claude" >> "{}"
printf '%s\n' '{{"type":"rate_limit_event","rate_limit_info":{{"status":"rejected","resetsAt":4102444800,"rateLimitType":"five_hour"}}}}'
printf '%s\n' '{{"type":"result","is_error":true,"api_error_status":429,"api_error":"usage_limit_reached","result":"You'\''ve hit your 5-hour limit"}}'
exit 1
"#,
            call_log.display()
        ),
    );
    let a2 = env.dir.path().join("enrich_codex_rl.sh");
    write_executable_script(
        &a2,
        &format!(
            r#"#!/bin/sh
cat > /dev/null
echo "codex" >> "{}"
printf '%s\n' '{{"type":"turn.failed","error":{{"code":429,"message":"HTTP 429 quota exceeded"}}}}'
exit 1
"#,
            call_log.display()
        ),
    );
    let a3 = env.dir.path().join("enrich_agy_ok.sh");
    write_executable_script(
        &a3,
        &format!(
            r#"#!/bin/sh
echo "agy" >> "{}"
printf '%s\n' '{{"event":"result","result":{{"conversation_id":"c3","status":"SUCCESS","response":"done","structured_output":{{"title":"三代理切换补全标题","problem":"三代理切换补全描述","steps":"1. 打开页面","expected":"正常展示","inferred":["复现步骤"],"cannot_determine":[],"confidence":"high"}}}}}}'
"#,
            call_log.display()
        ),
    );

    let mut pipeline = env
        .ok(Method::GET, "/settings/pipeline", Value::Null)
        .await;
    pipeline["import_enrich"] = json!({
        "agent": "claude",
        "binary_override": a1,
        "model": "claude-opus-5-6",
        "thinking_level": "high",
        "permission_mode": "read_only",
        "session_strategy": "fresh",
        "timeout_secs": 60,
        "max_budget_usd": null,
        "extra_args": [],
        "custom_command_template": null
    });
    pipeline["import_enrich_fallbacks"] = json!([
        {
            "agent": "codex",
            "binary_override": a2,
            "model": "gpt-5.4",
            "thinking_level": "high",
            "permission_mode": "read_only",
            "session_strategy": "fresh",
            "timeout_secs": 60,
            "max_budget_usd": null,
            "extra_args": [],
            "custom_command_template": null
        },
        {
            "agent": "agy",
            "binary_override": a3,
            "model": "gemini-4-neon",
            "thinking_level": "high",
            "permission_mode": "read_only",
            "session_strategy": "fresh",
            "timeout_secs": 60,
            "max_budget_usd": null,
            "extra_args": [],
            "custom_command_template": null
        }
    ]);
    env.ok(Method::PUT, "/settings/pipeline", pipeline).await;

    let (id, detail) = env.scanned().await;
    assert_eq!(detail["enrich_spec"]["agent"], "claude");
    assert_eq!(detail["enrich_fallback_specs"].as_array().unwrap().len(), 2);

    let incomplete_id = detail["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| !r["incomplete"].as_array().unwrap().is_empty())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    env.ok(
        Method::PATCH,
        &format!("/imports/{id}/rows"),
        json!({"row_ids": [&incomplete_id], "incomplete_action": "enrich"}),
    )
    .await;

    env.ok(
        Method::POST,
        &format!("/imports/{id}/enrich"),
        json!({"row_ids": [&incomplete_id]}),
    )
    .await;

    let mut finished = Value::Null;
    for _ in 0..80 {
        let d = env.ok(Method::GET, &format!("/imports/{id}"), Value::Null).await;
        if d["enriching"] == false {
            finished = d;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let row = finished["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == incomplete_id)
        .unwrap();
    assert_eq!(row["enrichment"]["status"], "succeeded", "row={row}");
    assert_eq!(row["enrichment"]["output"]["title"], "三代理切换补全标题");

    let calls = std::fs::read_to_string(&call_log).unwrap();
    assert_eq!(calls.lines().collect::<Vec<_>>(), vec!["claude", "codex", "agy"]);

    // Shared cooldowns table captured both Claude and Codex rate limits!
    let cds = env.ok(Method::GET, "/agents/cooldowns", Value::Null).await;
    assert_eq!(cds["cooldowns"].as_array().unwrap().len(), 2);
}
