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
    assert_eq!(item.title, "【问题记录】断网后点击重试，列表一直为空");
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
        assert_eq!(row["duplicate"]["kind"], "imported");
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
    assert_eq!(item.title, "【问题记录】设置页封面在断网后不显示");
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

/// Whole-sheet response with a status column F. Rows are (number, problem, status); the steps and
/// expected result follow the problem after `|`, or are those of the imported row.
fn status_sheet(revision: i64, header: &str, rows: &[(u32, &str, &str)]) -> String {
    let mut numbers = vec![1];
    let mut cells = vec![json!([
        {"value": "问题描述"}, {"value": "复现步骤"}, {}, {"value": "期望表现"}, {"value": "指派给"}, {"value": header}
    ])];
    for (number, texts, status) in rows {
        numbers.push(*number);
        let texts: Vec<&str> = texts.split('|').collect();
        cells.push(json!([
            {"value": texts[0]}, {"value": texts.get(1).unwrap_or(&"步骤")}, {},
            {"value": texts.get(2).unwrap_or(&"期望")}, {},
            {"at": format!("F{number}:F{number}"), "value": status}
        ]));
    }
    json!({"ok": true, "data": {"has_more": false, "revision": revision, "ranges": [{
        "col_indices": ["A", "B", "C", "D", "E", "F"], "row_indices": numbers, "cells": cells
    }]}})
    .to_string()
}

const TITLE: &str = "断网后点击重试，列表一直为空";

impl Env {
    fn show_sheet(&self, header: &str, rows: &[(u32, &str, &str)]) {
        self.fake.set("cells", &status_sheet(11, header, rows));
        for (row, _, status) in rows {
            self.show_cell(11, *row, status);
        }
    }

    fn show_cell(&self, revision: i64, row: u32, status: &str) {
        self.fake.set(
            &format!("cells-F{row}:F{row}"),
            &format!(
                r#"{{"ok":true,"data":{{"revision":{revision},"ranges":[{{"col_indices":["F"],"row_indices":[{row}],"cells":[[{{"value":"{status}"}}]]}}]}}}}"#
            ),
        );
    }

    /// Imports row 3 of a sheet with a status column as a paused task.
    async fn import_with_status(&self, status_column: Value) -> String {
        self.fake.set(
            "workbook",
            r#"{"ok":true,"data":{"token":"DocTok1","title":"问题记录","revision":11,"sheets":[
                {"sheet_id":"s1","sheet_name":"验收","resource_type":"sheet","row_count":6,"column_count":6}]}}"#,
        );
        self.show_sheet("状态", &[(3, TITLE, "待认领")]);
        let created = self
            .ok(
                Method::POST,
                "/imports",
                json!({"url": URL, "repo": self.repo_id}),
            )
            .await;
        let id = created["session"]["id"].as_str().unwrap();
        let preview = self
            .ok(
                Method::GET,
                &format!("/imports/{id}/sheets/s1"),
                Value::Null,
            )
            .await;
        let mut config = preview["suggested"].clone();
        assert_eq!(config["status_column"], 5, "suggested from the header");
        config["status_column"] = status_column;
        self.ok(
            Method::PUT,
            &format!("/imports/{id}/config"),
            json!({"configs": [config], "start_mode": "paused"}),
        )
        .await;
        self.ok(Method::POST, &format!("/imports/{id}/scan"), Value::Null)
            .await;
        let (status, done) = self.commit(id).await;
        assert_eq!(status, StatusCode::OK, "{done}");
        done["created_ids"][0].as_str().unwrap().to_string()
    }

    async fn enter(&self, item: &str, status: WorkItemStatus) {
        self.state
            .store
            .update_work_item_state(item, status, None, 0, "s")
            .unwrap();
        self.state.imports.sync_sheet_statuses().await;
    }

    async fn sheet_status(&self, item: &str) -> Value {
        let path = format!("/work-items/{}", item.replace('#', "%23"));
        self.ok(Method::GET, &path, Value::Null).await["sheet_status"].clone()
    }

    fn writes(&self) -> Vec<String> {
        self.fake
            .calls()
            .into_iter()
            .filter(|c| !c.contains("-get") && !c.contains("-info") && !c.contains("-list"))
            .collect()
    }
}

#[tokio::test]
async fn the_sheet_follows_a_task_from_start_to_completion() {
    let env = setup().await;
    let item = env.import_with_status(json!(5)).await;
    env.state.imports.sync_sheet_statuses().await;
    assert!(env.writes().is_empty(), "importing changes nothing");
    assert_eq!(env.sheet_status(&item).await["phase"], Value::Null);

    env.enter(&item, WorkItemStatus::Preparing).await;
    env.enter(&item, WorkItemStatus::Analyzing).await;
    let writes = env.writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert!(
        writes[0].contains("--range F3:F3 --find 待认领 --replacement 开发中"),
        "{writes:?}"
    );
    let status = env.sheet_status(&item).await;
    assert_eq!(status["result"]["outcome"], "updated", "{status}");
    assert_eq!(status["result"]["message"], "F3：「待认领」→「开发中」");
    assert_eq!(status["pending"], false);

    env.enter(&item, WorkItemStatus::Completed).await;
    let writes = env.writes();
    assert_eq!(writes.len(), 2, "{writes:?}");
    assert!(
        writes[1].contains("--range F3:F3 --find 开发中 --replacement 待验收"),
        "{writes:?}"
    );
}

#[tokio::test]
async fn unexpected_values_and_rows_are_left_alone() {
    let env = setup().await;
    let item = env.import_with_status(json!(5)).await;
    let outcome = async |message: &str, kind: &str| {
        env.enter(&item, WorkItemStatus::Completed).await;
        env.enter(&item, WorkItemStatus::Preparing).await;
        let result = env.sheet_status(&item).await["result"].clone();
        assert_eq!(result["outcome"], kind, "{result}");
        let text = result["message"].as_str().unwrap();
        assert!(text.contains(message), "{text}");
        assert!(env.writes().is_empty(), "{:?}", env.writes());
    };

    for value in ["验收通过", "设计如此", "", "待认领/开发中"] {
        env.show_sheet("状态", &[(3, TITLE, value)]);
        outcome("没有修改", "skipped").await;
    }
    env.show_sheet("优先级", &[(3, TITLE, "待认领")]);
    outcome("表头已从「状态」变为「优先级」", "skipped").await;
    env.show_sheet("状态", &[(3, "完全不同的另一个问题|步骤|其他期望", "待认领")]);
    outcome("没有问题描述与导入时一致的行", "skipped").await;
    // The original row number does not settle a conflict.
    env.show_sheet(
        "状态",
        &[(3, "断网后点击重试，列表一直为空|a", "待认领"), (5, "断网后点击重试，列表一直为空|b", "待认领")],
    );
    outcome("第 3、5 行的问题描述都与导入时一致", "skipped").await;
    env.show_sheet("状态", &[(4, "甲", "待认领"), (6, "乙", "待认领")]);
    outcome("第 4、6 行的复现步骤和期望表现都与导入时一致", "skipped").await;

    env.show_sheet("状态", &[(3, TITLE, "待认领")]);
    env.fake.set(
        "info",
        r#"{"ok":true,"data":{"merged_cells":[{"range":"F3:F4"}]}}"#,
    );
    outcome("合并单元格", "skipped").await;
    env.fake
        .set("info", r#"{"ok":true,"data":{"merged_cells":[]}}"#);
    // Every read of the cell is newer than the sheet the row was found in.
    env.show_cell(12, 3, "待认领");
    outcome("频繁编辑", "failed").await;
}

#[tokio::test]
async fn a_moved_or_edited_row_is_updated_where_it_is_now() {
    for (rows, note) in [
        (
            // The complete match wins over the row now standing at the old number.
            [(3, "断网后点击重试，列表一直为空|别的步骤", "待认领"), (4, TITLE, "验收未通过")],
            "F4（导入时在第 3 行）",
        ),
        (
            [(3, "新问题|x|y", "待认领"), (4, "断网后点击重试，列表一直为空|补充后的步骤", "验收未通过")],
            "F4（导入时在第 3 行；按问题描述匹配，复现步骤或期望表现有改动）",
        ),
        (
            [(3, "新问题|x|y", "待认领"), (4, "改写后的问题描述", "验收未通过")],
            "F4（导入时在第 3 行；按复现步骤和期望表现匹配，问题描述有改动）",
        ),
    ] {
        let env = setup().await;
        let item = env.import_with_status(json!(5)).await;
        env.show_sheet("状态", &rows);
        env.enter(&item, WorkItemStatus::Preparing).await;
        let writes = env.writes();
        assert_eq!(writes.len(), 1, "{writes:?}");
        assert!(writes[0].contains("--range F4:F4 --find 验收未通过 --replacement 开发中"));
        let result = env.sheet_status(&item).await["result"].clone();
        assert_eq!(result["outcome"], "updated", "{result}");
        assert_eq!(
            result["message"],
            format!("{note}：「验收未通过」→「开发中」")
        );
    }
}

#[tokio::test]
async fn rows_shifting_during_the_write_are_noticed() {
    let env = setup().await;
    let item = env.import_with_status(json!(5)).await;
    // A row is inserted right before the write, so the new row receives the value.
    env.fake.set(
        "cells-after-replace",
        &status_sheet(12, "状态", &[(3, "新问题|x|y", "开发中"), (4, TITLE, "待认领")]),
    );
    env.enter(&item, WorkItemStatus::Preparing).await;
    let status = env.sheet_status(&item).await;
    assert_eq!(status["result"]["outcome"], "failed", "{status}");
    assert_eq!(status["pending"], false, "a person has to look first");
    let message = status["result"]["message"].as_str().unwrap();
    assert!(message.contains("可能改错了行：F3 现在是「开发中」"), "{message}");
    assert!(message.contains("现在在第 4 行"), "{message}");
    assert_eq!(env.writes().len(), 1);

    // A row inserted right after the write moves the changed row along.
    let env = setup().await;
    let item = env.import_with_status(json!(5)).await;
    env.fake.set(
        "cells-after-replace",
        &status_sheet(12, "状态", &[(3, "新问题|x|y", "待认领"), (4, TITLE, "开发中")]),
    );
    env.enter(&item, WorkItemStatus::Preparing).await;
    let status = env.sheet_status(&item).await;
    assert_eq!(status["result"]["outcome"], "updated", "{status}");
}

#[tokio::test]
async fn a_refused_update_is_explained_and_can_be_retried() {
    let env = setup().await;
    let item = env.import_with_status(json!(5)).await;
    env.fake.deny("replace");
    env.enter(&item, WorkItemStatus::Preparing).await;
    let status = env.sheet_status(&item).await;
    assert_eq!(status["result"]["outcome"], "failed");
    assert_eq!(status["pending"], true);
    let message = status["result"]["message"].as_str().unwrap();
    assert!(message.contains("没有编辑该文档的权限"), "{message}");

    env.fake.set("replace", r#"{"ok":true,"data":{}}"#);
    let path = format!(
        "/work-items/{}/sheet-status/retry",
        item.replace('#', "%23")
    );
    env.ok(Method::POST, &path, Value::Null).await;
    env.state.imports.sync_sheet_statuses().await;
    assert_eq!(
        env.sheet_status(&item).await["result"]["outcome"],
        "updated"
    );
}

#[tokio::test]
async fn without_a_status_column_the_sheet_is_never_touched() {
    let env = setup().await;
    let item = env.import_with_status(Value::Null).await;
    let before = env.fake.calls().len();
    env.enter(&item, WorkItemStatus::Preparing).await;
    env.enter(&item, WorkItemStatus::Completed).await;
    assert_eq!(env.fake.calls().len(), before);
    assert_eq!(env.sheet_status(&item).await, Value::Null);
}

#[tokio::test]
async fn moved_and_edited_rows_are_compared_by_content() {
    let env = setup().await;
    env.import_with_status(Value::Null).await;

    // The imported row moved down, a new problem took its place, and two rows were derived from it.
    env.show_sheet(
        "状态",
        &[
            (3, "全新的问题，和之前导入的无关|别的步骤|别的期望", ""),
            (4, TITLE, "待认领"),
            (5, &format!("{TITLE}|新步骤"), ""),
            (6, &format!("{TITLE}|另一个新步骤"), ""),
        ],
    );
    let created = env
        .ok(
            Method::POST,
            "/imports",
            json!({"url": URL, "repo": env.repo_id}),
        )
        .await;
    let id = created["session"]["id"].as_str().unwrap();
    let preview = env
        .ok(
            Method::GET,
            &format!("/imports/{id}/sheets/s1"),
            Value::Null,
        )
        .await;
    env.ok(
        Method::PUT,
        &format!("/imports/{id}/config"),
        json!({"configs": [preview["suggested"]], "start_mode": "paused"}),
    )
    .await;
    let detail = env
        .ok(Method::POST, &format!("/imports/{id}/scan"), Value::Null)
        .await;
    let rows = detail["rows"].as_array().unwrap();
    let seen: Vec<_> = rows
        .iter()
        .map(|r| (r["duplicate"]["kind"].as_str(), r["skipped"] == true))
        .collect();
    assert_eq!(
        seen,
        [
            (None, false),
            (Some("imported"), true),
            (Some("same_problem"), true),
            (Some("same_problem"), false),
        ]
    );
    // Checking again before the import comes to the same result.
    let (status, done) = env.commit(id).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["created_ids"].as_array().unwrap().len(), 2);
}
