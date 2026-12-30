//! Shared test fixtures, git helpers, and fake agent scripts for FlowBench integration tests.
//!
//! This crate is intended exclusively for `[dev-dependencies]` so test scaffolding stays
//! completely out of production binaries.

pub mod fixtures {
    use flowbench_core::{
        CreateRepositoryRequest, DEFAULT_ISSUE_FILTER_QUERY, DeliveryPolicy, InitialSyncMode,
    };

    /// Builds a `CreateRepositoryRequest` with sensible defaults for local tests.
    pub fn repo_request(
        owner: impl Into<String>,
        name: impl Into<String>,
        local_repo_path: impl Into<String>,
    ) -> CreateRepositoryRequest {
        CreateRepositoryRequest {
            owner: owner.into(),
            name: name.into(),
            github_url: None,
            local_repo_path: local_repo_path.into(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 60,
            issue_filter_query: DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            initial_sync_mode: InitialSyncMode::ImportAll,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        }
    }
}

pub mod git {
    use std::fs;
    use std::path::{Path, PathBuf};

    use anyhow::{Context, Result, anyhow};
    use tokio::process::Command;

    pub async fn run_git(cwd: &Path, args: &[&str]) -> Result<String> {
        let out = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .await
            .with_context(|| format!("failed to invoke git {:?} in {}", args, cwd.display()))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            return Err(anyhow!(
                "git {} failed (code {:?}): {} {}",
                args.join(" "),
                out.status.code(),
                stderr,
                stdout
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub async fn git_succeeds(cwd: &Path, args: &[&str]) -> bool {
        Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .await
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    pub async fn run_git_non_interactive(cwd: &Path, args: &[&str]) -> Result<std::process::Output> {
        Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .await
            .with_context(|| format!("failed to invoke git {:?} in {}", args, cwd.display()))
    }

    /// Creates a bare `origin.git` and a cloned `local-repo` seeded with `app.txt` on `main`.
    pub async fn create_temp_git_repo(dir: &Path) -> PathBuf {
        let bare = dir.join("origin.git");
        let work = dir.join("local-repo");
        fs::create_dir_all(&bare).unwrap();
        run_git(&bare, &["init", "--bare", "-b", "main"])
            .await
            .unwrap();
        run_git(
            dir,
            &["clone", bare.to_str().unwrap(), work.to_str().unwrap()],
        )
        .await
        .unwrap();
        run_git(&work, &["config", "user.name", "FlowBench"])
            .await
            .unwrap();
        run_git(&work, &["config", "user.email", "fb@local"])
            .await
            .unwrap();
        fs::write(work.join("app.txt"), "v1\n").unwrap();
        run_git(&work, &["add", "."]).await.unwrap();
        run_git(&work, &["commit", "-m", "chore: init"])
            .await
            .unwrap();
        run_git(&work, &["push", "-u", "origin", "main"])
            .await
            .unwrap();
        work
    }
}

pub mod scripts {
    use std::fs;
    use std::path::Path;

    use flowbench_core::{
        AgentKind, BlockerPolicy, IntegrationPolicy, PermissionMode, PipelineConfig,
        PipelineStageConfig, SessionStrategy, StageAgentSpec, ThinkingLevel,
        WorktreeBootstrapConfig,
    };

    /// Writes a shell script and marks it executable (`0755`) on Unix platforms.
    pub fn write_executable_script(path: &Path, content: &str) {
        fs::write(path, content).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms).unwrap();
        }
    }

    /// Writes the standard multi-stage fake Codex agent script used in orchestrator tests.
    pub fn write_fake_agent_script(path: &Path) {
        let script = r#"#!/bin/sh
set -e
PROMPT=$(cat)
STAGE="$FLOWBENCH_STAGE"
ISSUE="$FLOWBENCH_ISSUE_NUMBER"
SID="fake-sid-${ISSUE}-${STAGE}-$$"
printf '{"type":"thread.started","thread_id":"%s"}\n' "$SID"
printf '[FLOWBENCH_PROGRESS] {"percent": 30, "step": "开始处理 %s", "detail": "issue #%s"}\n' "$STAGE" "$ISSUE"

if [ -n "$FLOWBENCH_PROGRESS_FILE" ]; then
  printf '{"percent": 60, "step": "L3 进度上报 %s", "detail": "ok"}\n' "$STAGE" > "$FLOWBENCH_PROGRESS_FILE"
fi

if [ "$ISSUE" = "3" ] && [ "$STAGE" = "analysis" ]; then
  trap 'exit 0' TERM
  sleep 20 &
  wait $!
fi

if [ "$ISSUE" = "1" ] && [ "$STAGE" = "analysis" ]; then
  if ! printf "%s" "$PROMPT" | grep -q "Option A: keep 30s bound"; then
    cat <<'EOF'
{"type":"result","structured_output":{"decision":"paused_with_blockers","category":"ambiguity","priority":"p1","confidence":0.9,"summary":"Retry timeout policy requires decision","root_cause":"src/retry.rs has 30s hard ceiling","affected_files":["app.txt"],"reproduction_steps":[],"risks_and_edge_cases":[],"recommended_approach":"Keep 30s bound","blockers":[{"id":"blk-1","category":"ambiguity","severity":"blocking","title":"Retry backoff timeout bound","context":"app.txt lacks timeout policy","impact":"Affects caller SLA","resume_target":"next_stage_with_decision","recommended_option_id":"opt-a","recommendation_reason":"Minimal risk and 100% compatible","allow_custom_input":true,"options":[{"id":"opt-a","label":"Option A: keep 30s bound","description":"Truncated exponential backoff within 30s","pros":["Backwards compatible","Small diff"],"cons":["Fails after 30s"],"effort":"low","risk":"low"},{"id":"opt-b","label":"Option B: extend to 60s","description":"Configurable 60s retry window","pros":["Higher resilience"],"cons":["Potential SLA break"],"effort":"high","risk":"medium"}]}]},"usage":{"input_tokens":100,"output_tokens":50},"total_cost_usd":0.01}
EOF
    exit 0
  fi
fi

case "$STAGE" in
  analysis)
    cat <<'EOF'
{"type":"result","structured_output":{"decision":"proceed","category":"bug","priority":"p1","confidence":0.95,"summary":"Root cause identified","root_cause":"Missing line in app.txt","affected_files":["app.txt"],"reproduction_steps":[],"risks_and_edge_cases":[],"recommended_approach":"Update app.txt","blockers":[]},"usage":{"input_tokens":100,"output_tokens":40},"total_cost_usd":0.01}
EOF
    ;;
  plan)
    if [ "$ISSUE" = "1" ]; then
      printf "%s" "$PROMPT" | grep -q "Option A: keep 30s bound" || { echo "missing user decision in plan prompt" >&2; exit 2; }
    fi
    cat <<'EOF'
{"type":"result","structured_output":{"plan_summary":"Update app.txt cleanly","file_changes":[{"path":"app.txt","action":"modify","purpose":"apply fix"}],"test_plan":[{"case_name":"verify file","test_file":"app.txt","expected":"updated"}],"verification_commands":["cat app.txt"],"rollback_and_risk_notes":[],"blockers":[]},"usage":{"input_tokens":120,"output_tokens":50},"total_cost_usd":0.01}
EOF
    ;;
  implement)
    echo "fixed issue #${ISSUE}" >> app.txt
    git add app.txt
    git commit -m "fix: resolve issue #${ISSUE}" >/dev/null 2>&1
    SHA=$(git rev-parse HEAD)
    cat <<EOF
{"type":"result","structured_output":{"status":"completed","summary":"Implemented fix for #${ISSUE}","changed_files":["app.txt"],"tests_added_or_updated":["check_app"],"commands_executed":[{"command":"cat app.txt","exit_code":0,"summary":"ok"}],"commit_sha":"${SHA}","notes_for_reviewer":"ready","blockers":[]},"usage":{"input_tokens":200,"output_tokens":80},"total_cost_usd":0.02}
EOF
    ;;
  verify)
    if [ "$ISSUE" = "4" ] && ! grep -q "fixloop-seen" .flowbench/fixloop_marker 2>/dev/null; then
      echo "fixloop-seen" > .flowbench/fixloop_marker
      cat <<'EOF'
{"type":"result","structured_output":{"verdict":"request_changes","summary":"Need edge case test","checks":[{"name":"smoke","command":"cat app.txt","passed":false,"output_excerpt":"missing edge case"}],"blocking_issues":[{"severity":"high","file":"app.txt","line":2,"issue":"missing edge case","suggestion":"add second commit"}],"non_blocking_notes":[],"draft_pr":null,"draft_issue_reply_markdown":null,"blockers":[]},"usage":{"input_tokens":110,"output_tokens":40},"total_cost_usd":0.01}
EOF
      exit 0
    fi
    cat <<EOF
{"type":"result","structured_output":{"verdict":"approve","summary":"All checks passed for #${ISSUE}","checks":[{"name":"smoke","command":"cat app.txt","passed":true,"output_excerpt":"ok"}],"blocking_issues":[],"non_blocking_notes":[],"draft_pr":{"title":"fix: resolve issue #${ISSUE}","body_markdown":"Closes #${ISSUE}"},"draft_issue_reply_markdown":"Fixed in PR","blockers":[]},"usage":{"input_tokens":150,"output_tokens":60},"total_cost_usd":0.01}
EOF
    ;;
  integrate)
    # If issue #5 hits first integrate attempt, fail verification intentionally to test blocker -> implement loop
    if [ "$ISSUE" = "5" ] && ! grep -q "integrate-rejected-once" .flowbench/integrate_marker 2>/dev/null; then
      echo "integrate-rejected-once" > .flowbench/integrate_marker
      cat <<'EOF'
{"type":"result","structured_output":{"verdict":"reject","summary":"Post-rebase test regression detected","conflicts_resolved":[],"checks":[{"name":"post_rebase_test","command":"cargo test","passed":false,"output_excerpt":"assertion failed after rebase"}],"blocking_issues":[{"severity":"high","file":"app.txt","line":1,"issue":"Conflict regression in app.txt","suggestion":"Keep both upstream and fix lines"}],"blockers":[]},"usage":{"input_tokens":130,"output_tokens":45},"total_cost_usd":0.01}
EOF
      exit 0
    fi
    # Resolve any in-progress rebase conflict automatically (Option A)
    if [ -d "$(git rev-parse --git-path rebase-merge)" ] || [ -d "$(git rev-parse --git-path rebase-apply)" ]; then
      printf "hello\nupstream main edit\nfixed issue #%s\n" "$ISSUE" > app.txt
      git add app.txt
      GIT_EDITOR=true git rebase --continue >/dev/null 2>&1
    fi
    cat <<EOF
{"type":"result","structured_output":{"verdict":"approve","summary":"Rebase/Merge check passed for #${ISSUE}","conflicts_resolved":[{"file":"app.txt","resolution":"Kept upstream and issue lines"}],"checks":[{"name":"post_integrate_smoke","command":"cat app.txt","passed":true,"output_excerpt":"clean"}],"blocking_issues":[],"blockers":[]},"usage":{"input_tokens":140,"output_tokens":50},"total_cost_usd":0.01}
EOF
    ;;
esac
"#;
        write_executable_script(path, script);
    }

    /// Builds a `PipelineConfig` with every stage wired to the given fake agent script.
    pub fn test_pipeline_with_fake_agent(script: &Path) -> PipelineConfig {
        let mk = |perm: PermissionMode| PipelineStageConfig {
            enabled: true,
            spec: StageAgentSpec {
                agent: AgentKind::Codex,
                binary_override: Some(script.to_path_buf()),
                model: Some("gpt-5.4".to_string()),
                thinking_level: ThinkingLevel::High,
                permission_mode: perm,
                session_strategy: SessionStrategy::Fresh,
                timeout_secs: 60,
                max_budget_usd: None,
                extra_args: vec![],
                custom_command_template: None,
            },
            fallback_specs: vec![],
            require_approval_gate: false,
            prompt_override: None,
        };
        PipelineConfig {
            analysis: mk(PermissionMode::ReadOnly),
            plan: mk(PermissionMode::ReadOnly),
            implement: mk(PermissionMode::WorkspaceWrite),
            verify: mk(PermissionMode::ReadOnly),
            integrate: mk(PermissionMode::WorkspaceWrite),
            max_fix_loops: 2,
            allow_git_commit: true,
            post_worktree_create_hook: None,
            worktree_bootstrap: WorktreeBootstrapConfig::default(),
            integration_policy: IntegrationPolicy::default(),
            blocker_policy: BlockerPolicy::default(),
            import_enrich: None,
            import_enrich_fallbacks: vec![],
        }
    }
}

/// A stand-in for `lark-cli` that answers from files.
pub mod lark {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::scripts::write_executable_script;

    pub const PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
    ];

    /// Fixture directory of the fake CLI. Responses can be replaced between calls.
    pub struct FakeLark {
        pub binary: PathBuf,
        dir: PathBuf,
    }

    impl FakeLark {
        /// One sheet `s1` named `验收-v1`: a complete row (3) with a picture, a vague row (4), a
        /// screenshot-only row (5), and a row for somebody else (6).
        pub fn new(dir: &Path) -> Self {
            let dir = dir.join("fake-lark");
            fs::create_dir_all(&dir).unwrap();
            let fake = Self {
                binary: dir.join("lark-cli"),
                dir: dir.clone(),
            };
            fs::write(dir.join("image.bin"), PNG).unwrap();
            fake.set(
                "status",
                r#"{"identities":{"bot":{"available":true},"user":{"available":true,"userName":"测试用户"}}}"#,
            );
            fake.set(
                "workbook",
                r#"{"ok":true,"data":{"token":"DocTok1","title":"问题记录","revision":11,"sheets":[
                    {"sheet_id":"s1","sheet_name":"验收-v1","resource_type":"sheet","row_count":6,"column_count":5},
                    {"sheet_id":"b1","sheet_name":"多维表格","resource_type":"bitable","row_count":0,"column_count":0}]}}"#,
            );
            fake.set(
                "cells",
                r#"{"ok":true,"data":{"has_more":false,"revision":11,"ranges":[{"truncated":false,
                    "col_indices":["A","B","C","D","E"],"row_indices":[1,2,3,4,5,6],"cells":[
                    [{"value":"问题描述"},{"value":"复现步骤"},{"value":"截图或录屏"},{"value":"期望表现"},{"value":"指派给"}],
                    [{},{},{},{},{}],
                    [{"value":"断网后点击重试，列表一直为空"},{"value":"1. 断网\n2. 重试"},{"rich_text":[{"type":"embed-image","image_token":"imgA","image_width":10,"image_height":20,"text":""}]},{"value":"恢复列表"},{"value":"@甲\n@乙","rich_text":[{"type":"mention","text":"@甲"},{"type":"text","text":"\n"},{"type":"mention","text":"@乙"}]}],
                    [{"value":"设置页"},{},{"value":"a.mp4","rich_text":[{"type":"attachment","attachment_token":"vid1","mime_type":"video/mp4","text":"a.mp4"}]},{},{"value":"@甲","rich_text":[{"type":"mention","text":"@甲"}]}],
                    [{},{},{"rich_text":[{"type":"embed-image","image_token":"imgB","text":""}]},{},{"value":"@甲","rich_text":[{"type":"mention","text":"@甲"}]}],
                    [{"value":"别人负责的另一个问题描述"},{"value":"步骤"},{},{"value":"期望"},{"value":"@丙","rich_text":[{"type":"mention","text":"@丙"}]}]
                    ]}]}}"#,
            );
            fake.set("info", r#"{"ok":true,"data":{"merged_cells":[]}}"#);
            fake.set("floats", r#"{"ok":true,"data":{"sheets":[]}}"#);
            fake.set("download", r#"{"ok":true,"data":{}}"#);
            fake.set("replace", r#"{"ok":true,"data":{}}"#);
            let d = dir.display();
            write_executable_script(
                &fake.binary,
                &format!(
                    r#"#!/bin/sh
echo "$*" >> "{d}/calls.log"
reply() {{ if grep -q '"ok": *false' "$1"; then cat "$1" >&2; exit 1; fi; cat "$1"; }}
case "$1 $2" in
  "--version "*) echo "lark-cli version 1.0.98" ;;
  "auth status") cat "{d}/status" ;;
  "sheets +workbook-info") reply "{d}/workbook" ;;
  "sheets +cells-get")
    range=""; prev=""
    for a in "$@"; do [ "$prev" = "--range" ] && range="$a"; prev="$a"; done
    if [ -f "{d}/cells-$range" ]; then reply "{d}/cells-$range"; else reply "{d}/cells"; fi ;;
  "sheets +cells-replace")
    range=""; find=""; to=""; prev=""
    for a in "$@"; do
      case "$prev" in --range) range="$a" ;; --find) find="$a" ;; --replacement) to="$a" ;; esac
      prev="$a"
    done
    grep -q '"ok": *false' "{d}/replace" || {{
      sed "s/\"value\":\"$find\"/\"value\":\"$to\"/" "{d}/cells-$range" > "{d}/next"
      mv "{d}/next" "{d}/cells-$range"
      sed "s/\"at\":\"$range\",\"value\":\"$find\"/\"at\":\"$range\",\"value\":\"$to\"/" "{d}/cells" > "{d}/next"
      mv "{d}/next" "{d}/cells"
      if [ -f "{d}/cells-after-replace" ]; then mv "{d}/cells-after-replace" "{d}/cells"; fi
    }}
    reply "{d}/replace" ;;
  "sheets +sheet-info") reply "{d}/info" ;;
  "sheets +float-image-list") reply "{d}/floats" ;;
  "docs +media-download")
    grep -q '"ok": *false' "{d}/download" || cp "{d}/image.bin" ./image.png
    reply "{d}/download" ;;
  *) echo "unexpected command: $*" >&2; exit 64 ;;
esac
"#
                ),
            );
            fake
        }

        /// Replaces a response: `status`, `workbook`, `cells`, `cells-<range>`, `info`, `floats`,
        /// `download`, or `replace`. Replacing works on `cells-<range>` of the single cell
        /// and on cells of `cells` marked with `"at":"<range>"`; `cells-after-replace` then takes the
        /// place of `cells`, as if others had edited the sheet at that moment.
        pub fn set(&self, name: &str, json: &str) {
            fs::write(self.dir.join(name), json).unwrap();
        }

        pub fn deny(&self, name: &str) {
            self.set(
                name,
                r#"{"ok": false, "error":{"type":"authorization","subtype":"permission_denied","message":"denied"}}"#,
            );
        }

        pub fn calls(&self) -> Vec<String> {
            fs::read_to_string(self.dir.join("calls.log"))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }
    }
}
