use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use chrono::{FixedOffset, TimeZone, Utc};
use flowbench_core::{
    AgentKind, BlockerCategory, BlockerDecisionInput, BlockerOption, BlockerSeverity, BlockerSpec,
    CreateProblemRequest, CreateRepositoryRequest, DEFAULT_ORPHAN_UPLOAD_GRACE_PERIOD,
    DeliveryPolicy, EffortRiskLevel, ExternalAssist, FlowBenchPaths, InitialSyncMode, Notification, NotificationKind,
    PermissionMode, PipelineConfig, PipelineStageConfig, ResumeTarget, SessionStrategy,
    StageAgentSpec, StageKind, StageRunStatus, SubmitDecisionsRequest, ThinkingLevel,
    WaitExternalRequest, WorkItem, WorkItemStatus, build_stored_image_name, new_id,
};
use flowbench_git::ensure_worktree_for_source;
use flowbench_github::GitHubClient;
use flowbench_orchestrator::{
    DeliverAction, DeliverRequest, ORPHAN_UPLOAD_GC_HOUR, ORPHAN_UPLOAD_GC_MINUTE, Orchestrator,
    OrchestratorError, next_daily_run_at,
};
use flowbench_store::{NewStageRun, NotificationFilter, Store, StoreError, UpsertIssueInput};
use flowbench_testkit::git::create_temp_git_repo;
use flowbench_testkit::scripts::{test_pipeline_with_fake_agent, write_fake_agent_script};
use serde_json::json;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use tokio::process::Command;

async fn wait_for_status(
    store: &Store,
    work_item_id: &str,
    expected: WorkItemStatus,
    timeout_secs: u64,
) -> WorkItem {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        let item = store.get_work_item(work_item_id).unwrap();
        if item.status == expected {
            return item;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {} to reach {:?}; current status={:?}, summary={}, runs={:?}, blockers={:?}",
            work_item_id,
            expected,
            item.status,
            item.status_summary,
            store.list_stage_runs(work_item_id).unwrap_or_default(),
            store.list_blockers(work_item_id, false).unwrap_or_default()
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

#[tokio::test]
async fn blocker_pauses_issue_while_other_runs_parallel_and_decision_resumes_to_completion() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("fb-home");
    let paths = FlowBenchPaths::resolve(Some(&home));
    paths.ensure_dirs().unwrap();

    let local_repo = create_temp_git_repo(dir.path()).await;
    let fake_agent = dir.path().join("fake-agent.sh");
    write_fake_agent_script(&fake_agent);

    let store = Store::open(&paths.db_file).unwrap();
    store
        .set_pipeline_config(&test_pipeline_with_fake_agent(&fake_agent))
        .unwrap();
    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "demo".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: false, // disable remote polling in local integration test
            poll_interval_secs: 60,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            initial_sync_mode: InitialSyncMode::ImportAll,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let orch = Orchestrator::new(
        store.clone(),
        paths,
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_secs(1));
    orch.start_background_loops().await;

    let mk_issue = |num: i64, title: &str| UpsertIssueInput {
        repo_id: repo.id.clone(),
        external_number: num,
        title: title.to_string(),
        body: format!("Fix issue #{num}"),
        author: "octocat".to_string(),
        assignees: vec!["octocat".to_string()],
        labels: vec!["bug".to_string()],
        html_url: format!("https://github.com/octocat/demo/issues/{num}"),
        source_state: "open".to_string(),
        source_updated_at: Utc::now().to_rfc3339(),
    };

    // Enqueue 2 independent issues concurrently
    let wi1 = orch
        .enqueue_issue(mk_issue(1, "Ambiguous retry issue"))
        .await
        .unwrap();
    let wi2 = orch
        .enqueue_issue(mk_issue(2, "Clear independent issue"))
        .await
        .unwrap();

    // Issue #1 MUST pause at Analysis with open blocker (Plan must NOT run!)
    let paused1 = wait_for_status(&store, &wi1.id, WorkItemStatus::PausedForDecision, 20).await;
    assert_eq!(paused1.open_blocker_count, 1);
    assert!(paused1.latest_resume_command.is_some());
    let runs1 = store.list_stage_runs(&wi1.id).unwrap();
    assert_eq!(runs1.len(), 1);
    assert_eq!(runs1[0].stage, StageKind::Analysis);
    assert_eq!(runs1[0].status, StageRunStatus::PausedWithBlockers);

    // Meanwhile Issue #2 MUST run independently in parallel to awaiting_approval!
    let done2 = wait_for_status(&store, &wi2.id, WorkItemStatus::AwaitingApproval, 25).await;
    assert_eq!(done2.overall_progress, 100);
    let diff2 = orch.get_work_item_diff(&wi2.id).await.unwrap();
    assert!(diff2.diff_text.contains("+fixed issue #2"));

    // Verify manual pause & resume on Issue #1 (paused_for_decision) are strictly REJECTED with Conflict!
    assert!(matches!(
        orch.pause_work_item(&wi1.id).await,
        Err(OrchestratorError::Conflict(_))
    ));
    assert!(matches!(
        orch.resume_work_item(&wi1.id).await,
        Err(OrchestratorError::Conflict(_))
    ));

    // Enqueue Issue #3 (sleeps in Analysis) to verify single/batch pause, resume, skip-decision, and cancel
    let wi3 = orch
        .enqueue_issue(mk_issue(3, "Long running issue"))
        .await
        .unwrap();
    let _ = wait_for_status(&store, &wi3.id, WorkItemStatus::Analyzing, 15).await;
    // Wait briefly for session_id capture
    tokio::time::sleep(Duration::from_millis(300)).await;

    let paused_all = orch.pause_all().await.unwrap();
    assert!(paused_all.scheduler_paused);
    assert!(paused_all.affected_ids.contains(&wi3.id));
    assert!(paused_all.skipped_decision_ids.contains(&wi1.id));
    assert_eq!(
        store.get_work_item(&wi1.id).unwrap().status,
        WorkItemStatus::PausedForDecision
    );
    assert_eq!(
        store.get_work_item(&wi3.id).unwrap().status,
        WorkItemStatus::PausedByUser
    );

    let resumed_all = orch.resume_all().await.unwrap();
    assert!(!resumed_all.scheduler_paused);
    assert!(resumed_all.affected_ids.contains(&wi3.id));
    assert!(resumed_all.skipped_decision_ids.contains(&wi1.id));
    assert_eq!(
        store.get_work_item(&wi1.id).unwrap().status,
        WorkItemStatus::PausedForDecision
    );

    // Cancel Issue #3 and assert ALL records, stage_runs, and resume_command remain intact!
    let cancelled3 = orch.cancel_work_item(&wi3.id).await.unwrap();
    assert_eq!(cancelled3.status, WorkItemStatus::Cancelled);
    assert!(cancelled3.latest_resume_command.is_some());
    assert!(!store.list_stage_runs(&wi3.id).unwrap().is_empty());

    // Submit decision for Issue #1 -> automatically executes Plan -> Implement -> Verify -> AwaitingApproval!
    let blockers1 = store.list_blockers(&wi1.id, true).unwrap();
    assert_eq!(blockers1.len(), 1);
    assert_eq!(blockers1[0].options.len(), 2);
    assert_eq!(blockers1[0].recommended_option_id.as_deref(), Some("opt-a"));

    orch.submit_decisions(
        &wi1.id,
        SubmitDecisionsRequest {
            decisions: vec![BlockerDecisionInput {
                blocker_id: blockers1[0].id.clone(),
                selected_option_id: Some("opt-a".to_string()),
                custom_instruction: Some("Please keep 30s bound strict.".to_string()),
            }],
            resume_target_override: None,
        },
    )
    .await
    .unwrap();

    let done1 = wait_for_status(&store, &wi1.id, WorkItemStatus::AwaitingApproval, 25).await;
    assert_eq!(done1.open_blocker_count, 0);
    assert_eq!(done1.overall_progress, 100);
    let diff1 = orch.get_work_item_diff(&wi1.id).await.unwrap();
    assert!(diff1.diff_text.contains("+fixed issue #1"));
    assert!(done1.latest_resume_command.is_some());

    // Issue #4 verifies automatic Verify -> request_changes -> Implement fix-loop -> Verify approve!
    let wi4 = orch
        .enqueue_issue(mk_issue(4, "Fix loop verification issue"))
        .await
        .unwrap();
    let done4 = wait_for_status(&store, &wi4.id, WorkItemStatus::AwaitingApproval, 25).await;
    assert_eq!(done4.fix_loop_count, 1);
    let runs4 = store.list_stage_runs(&wi4.id).unwrap();
    assert_eq!(
        runs4
            .iter()
            .filter(|r| r.stage == StageKind::Implement)
            .count(),
        2
    );
    assert_eq!(
        runs4
            .iter()
            .filter(|r| r.stage == StageKind::Verify)
            .count(),
        2
    );

    // Giving up on Issue #4: its unmerged work is only removed when explicitly forced, and the
    // task itself stays so that it is not picked up again.
    orch.cancel_work_item(&wi4.id).await.unwrap();
    let wt4 = done4.worktree_path.clone().unwrap();
    let branch4 = done4.branch_name.clone().unwrap();
    assert!(matches!(
        orch.cleanup_work_item(&wi4.id, false).await,
        Err(OrchestratorError::Conflict(_))
    ));
    assert!(Path::new(&wt4).exists());

    let discarded4 = orch.cleanup_work_item(&wi4.id, true).await.unwrap();
    assert!(discarded4.worktree_removed);
    assert!(discarded4.branch_deleted);
    assert!(!Path::new(&wt4).exists());
    let branches4 = Command::new("git")
        .args(["branch", "--list", &branch4])
        .current_dir(&local_repo)
        .output()
        .await
        .unwrap();
    assert!(branches4.status.success() && branches4.stdout.is_empty());
    let kept4 = store.get_work_item(&wi4.id).unwrap();
    assert_eq!(kept4.status, WorkItemStatus::Cancelled);
    assert!(kept4.worktree_path.is_none());
    assert_eq!(store.list_stage_runs(&wi4.id).unwrap().len(), runs4.len());
}

#[tokio::test]
async fn problem_description_runs_full_pipeline_independently_of_github_issues() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("fb-home");
    let paths = FlowBenchPaths::resolve(Some(&home));
    paths.ensure_dirs().unwrap();

    let local_repo = create_temp_git_repo(dir.path()).await;
    let fake_agent = dir.path().join("fake-problem-agent.sh");
    let script = r###"#!/bin/sh
set -e
PROMPT=$(cat)
STAGE="$FLOWBENCH_STAGE"
KIND="$FLOWBENCH_SOURCE_KIND"
NUM="$FLOWBENCH_ISSUE_NUMBER"
if [ "$KIND" != "problem" ]; then
  echo "expected FLOWBENCH_SOURCE_KIND=problem, got $KIND" >&2
  exit 3
fi
SID="problem-sid-${NUM}-${STAGE}-$$"
printf '{"type":"thread.started","thread_id":"%s"}\n' "$SID"
printf '[FLOWBENCH_PROGRESS] {"percent": 50, "step": "处理问题描述 %s", "detail": "P-%s"}\n' "$STAGE" "$NUM"

case "$STAGE" in
  analysis)
printf "%s" "$PROMPT" | grep -q "问题描述（P-${NUM}）" || { echo "missing problem prompt header" >&2; exit 4; }
cat <<'EOF'
{"type":"result","structured_output":{"decision":"proceed","category":"bug","priority":"p1","confidence":0.95,"summary":"Analyzed problem description","root_cause":"Missing handling in app.txt","affected_files":["app.txt"],"reproduction_steps":[],"risks_and_edge_cases":[],"recommended_approach":"Patch app.txt","blockers":[]},"usage":{"input_tokens":80,"output_tokens":30},"total_cost_usd":0.01}
EOF
;;
  plan)
cat <<'EOF'
{"type":"result","structured_output":{"plan_summary":"Patch app.txt","file_changes":[{"path":"app.txt","action":"modify","purpose":"fix problem"}],"test_plan":[{"case_name":"verify","test_file":"app.txt","expected":"patched"}],"verification_commands":["cat app.txt"],"rollback_and_risk_notes":[],"blockers":[]},"usage":{"input_tokens":90,"output_tokens":40},"total_cost_usd":0.01}
EOF
;;
  implement)
echo "fixed problem P-${NUM}" >> app.txt
git add app.txt
git commit -m "fix: resolve problem P-${NUM}" >/dev/null 2>&1
SHA=$(git rev-parse HEAD)
cat <<EOF
{"type":"result","structured_output":{"status":"completed","summary":"Implemented fix for P-${NUM}","changed_files":["app.txt"],"tests_added_or_updated":["check_app"],"commands_executed":[{"command":"cat app.txt","exit_code":0,"summary":"ok"}],"commit_sha":"${SHA}","notes_for_reviewer":"ready","blockers":[]},"usage":{"input_tokens":150,"output_tokens":60},"total_cost_usd":0.02}
EOF
;;
  verify)
printf "%s" "$PROMPT" | grep -q "请勿在 PR 标题或正文中写入" || { echo "missing problem verify guard" >&2; exit 5; }
cat <<EOF
{"type":"result","structured_output":{"verdict":"approve","summary":"Verified fix for P-${NUM}","checks":[{"name":"smoke","command":"cat app.txt","passed":true,"output_excerpt":"ok"}],"blocking_issues":[],"non_blocking_notes":[],"draft_pr":{"title":"fix: handle timeout on login","body_markdown":"## Summary\nFixed timeout"},"draft_issue_reply_markdown":null,"blockers":[]},"usage":{"input_tokens":100,"output_tokens":40},"total_cost_usd":0.01}
EOF
;;
esac
"###;
    fs::write(&fake_agent, script).unwrap();
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&fake_agent).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_agent, perms).unwrap();
    }

    let store = Store::open(&paths.db_file).unwrap();
    store
        .set_pipeline_config(&test_pipeline_with_fake_agent(&fake_agent))
        .unwrap();
    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "demo".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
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

    let orch = Orchestrator::new(
        store.clone(),
        paths,
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_secs(1));
    orch.start_background_loops().await;

    // Blank description is rejected
    assert!(matches!(
        orch.enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: None,
            description: "   ".to_string(),
            labels: vec![],
            author: None,
        })
        .await,
        Err(OrchestratorError::BadRequest(_))
    ));

    // Enqueue problem without explicit title -> auto-derived from first line
    let item = orch
        .enqueue_problem(CreateProblemRequest {
            repo: "octocat/demo".to_string(),
            title: None,
            description: "## Fix login timeout\nWhen token expires, login hangs forever."
                .to_string(),
            labels: vec![" bug ".to_string(), "auth".to_string(), "bug".to_string()],
            author: None,
        })
        .await
        .unwrap();
    assert!(item.is_problem());
    assert_eq!(item.title, "Fix login timeout");
    assert_eq!(item.external_number, 1);
    assert_eq!(item.display_ref(), "P-1");
    assert_eq!(item.labels, vec!["bug".to_string(), "auth".to_string()]);
    assert!(item.html_url.is_empty());

    let done = wait_for_status(&store, &item.id, WorkItemStatus::AwaitingApproval, 25).await;
    assert_eq!(done.overall_progress, 100);
    assert_eq!(
        done.branch_name.as_deref(),
        Some("flowbench/problem-1-fix-login-timeout")
    );
    assert!(
        done.worktree_path
            .as_deref()
            .unwrap_or("")
            .ends_with("problem-1")
    );

    let diff = orch.get_work_item_diff(&item.id).await.unwrap();
    assert!(diff.diff_text.contains("+fixed problem P-1"));

    // CommentOnly on a problem item MUST be rejected (no GitHub issue exists!)
    assert!(matches!(
        orch.deliver_work_item(
            &item.id,
            DeliverRequest {
                action: DeliverAction::CommentOnly,
                pr_title: None,
                pr_body: None,
                comment_body: Some("hello".to_string()),
                review_feedback: None,
                push_default_branch: false,
                squash_commits: None,
            }
        )
        .await,
        Err(OrchestratorError::BadRequest(_))
    ));

    // ArchiveLocal completes cleanly
    let archived = orch
        .deliver_work_item(
            &item.id,
            DeliverRequest {
                action: DeliverAction::ArchiveLocal,
                pr_title: None,
                pr_body: None,
                comment_body: None,
                review_feedback: None,
                push_default_branch: false,
                squash_commits: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(archived.status, WorkItemStatus::Completed);

    // Single delete cleans up DB row, worktree directory, and artifacts directory
    let wt_to_clean = done.worktree_path.clone().unwrap();
    let art_dir = orch.paths().artifacts_dir.join(item.id.replace('#', "_"));
    assert!(Path::new(&wt_to_clean).exists());
    assert!(art_dir.exists());

    let deleted_single = orch.delete_work_item(&item.id).await.unwrap();
    assert_eq!(deleted_single.id, item.id);
    assert!(matches!(
        store.get_work_item(&item.id),
        Err(StoreError::NotFound(_))
    ));
    assert!(!Path::new(&wt_to_clean).exists());
    assert!(!art_dir.exists());

    // Batch delete removes multiple items and reports missing IDs
    store.set_scheduler_paused(true).unwrap();
    let p2 = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Batch item A".to_string()),
            description: "Desc A".to_string(),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();
    let p3 = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Batch item B".to_string()),
            description: "Desc B".to_string(),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();
    let p4 = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Keep item C".to_string()),
            description: "Desc C".to_string(),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();

    let batch = orch
        .delete_work_items(&[p2.id.clone(), p3.id.clone(), "missing#1".to_string()])
        .await
        .unwrap();
    assert_eq!(batch.deleted_ids, vec![p2.id.clone(), p3.id.clone()]);
    assert_eq!(batch.not_found_ids, vec!["missing#1".to_string()]);
    assert!(store.get_work_item(&p2.id).is_err());
    assert!(store.get_work_item(&p3.id).is_err());
    assert_eq!(store.get_work_item(&p4.id).unwrap().id, p4.id);
}

#[tokio::test]
async fn rebase_with_conflict_agent_reject_back_to_implement_and_local_land_flow() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let bare = dir.path().join("origin.git");
    let fake_agent = dir.path().join("fake-agent.sh");
    write_fake_agent_script(&fake_agent);

    let paths = FlowBenchPaths {
        home_dir: dir.path().join("fb-home"),
        config_file: dir.path().join("fb-home/config.toml"),
        db_file: dir.path().join("fb-home/flowbench.db"),
        worktrees_dir: dir.path().join("fb-home/worktrees"),
        artifacts_dir: dir.path().join("fb-home/artifacts"),
        logs_dir: dir.path().join("fb-home/logs"),
    };
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    store
        .set_pipeline_config(&test_pipeline_with_fake_agent(&fake_agent))
        .unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "integrate-demo".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: true,
            poll_interval_secs: 300,
            issue_filter_query: "is:issue state:open".to_string(),
            initial_sync_mode: InitialSyncMode::NewOnly,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let orch = Orchestrator::new(
        store.clone(),
        paths,
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_secs(1));
    orch.start_background_loops().await;

    // Issue #5 reaches AwaitingApproval cleanly
    let wi5 = orch
        .enqueue_issue(UpsertIssueInput {
            repo_id: repo.id.clone(),
            external_number: 5,
            title: "Rebase conflict flow".to_string(),
            body: "Test rebase check + reject -> implement -> land".to_string(),
            author: "octocat".to_string(),
            assignees: vec!["octocat".to_string()],
            labels: vec!["bug".to_string()],
            html_url: "https://github.com/octocat/integrate-demo/issues/5".to_string(),
            source_state: "open".to_string(),
            source_updated_at: Utc::now().to_rfc3339(),
        })
        .await
        .unwrap();
    let ready = wait_for_status(&store, &wi5.id, WorkItemStatus::AwaitingApproval, 30).await;
    assert!(ready.worktree_path.is_some());

    // Advance local main + origin/main on conflicting app.txt so Rebase hits a conflict
    fs::write(local_repo.join("app.txt"), "hello\nupstream main edit\n").unwrap();
    let run_git_cmd = |cwd: &Path, args: &[&str]| {
        let cwd = cwd.to_path_buf();
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        async move {
            let out = Command::new("git")
                .args(&args)
                .current_dir(&cwd)
                .output()
                .await
                .unwrap();
            assert!(out.status.success(), "git {:?} failed", args);
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }
    };
    run_git_cmd(&local_repo, &["add", "app.txt"]).await;
    run_git_cmd(&local_repo, &["commit", "-m", "feat: upstream conflict"]).await;
    let main_before = run_git_cmd(&local_repo, &["rev-parse", "main"]).await;
    run_git_cmd(&local_repo, &["push", "origin", "main"]).await;

    // Trigger RebaseToDefault (default push_default_branch = false)
    orch.deliver_work_item(
        &wi5.id,
        DeliverRequest {
            action: DeliverAction::RebaseToDefault,
            pr_title: None,
            pr_body: None,
            comment_body: None,
            review_feedback: None,
            push_default_branch: false,
            squash_commits: None,
        },
    )
    .await
    .unwrap();

    // First Integrate run rejects intentionally -> MUST pause with blocker and NOT touch main!
    let rejected = wait_for_status(&store, &wi5.id, WorkItemStatus::PausedForDecision, 30).await;
    assert_eq!(rejected.current_stage.as_deref(), Some("integrate"));
    assert_eq!(
        run_git_cmd(&local_repo, &["rev-parse", "main"]).await,
        main_before,
        "main branch MUST remain untouched on verification failure"
    );

    let open_blks = store.list_blockers(&wi5.id, true).unwrap();
    assert_eq!(open_blks.len(), 1);
    assert!(open_blks[0].context.contains("Post-rebase test regression"));

    // User clicks Option A: one-click send back to Implement with rejection context!
    orch.submit_decisions(
        &wi5.id,
        SubmitDecisionsRequest {
            decisions: vec![BlockerDecisionInput {
                blocker_id: open_blks[0].id.clone(),
                selected_option_id: Some("opt-back-to-implement".to_string()),
                custom_instruction: None,
            }],
            resume_target_override: None,
        },
    )
    .await
    .unwrap();

    // Implement -> Verify runs cleanly back to AwaitingApproval
    let ready_again = wait_for_status(&store, &wi5.id, WorkItemStatus::AwaitingApproval, 30).await;
    assert_eq!(ready_again.status, WorkItemStatus::AwaitingApproval);

    // User triggers RebaseToDefault again (local-only, push_default_branch = false)
    orch.deliver_work_item(
        &wi5.id,
        DeliverRequest {
            action: DeliverAction::RebaseToDefault,
            pr_title: None,
            pr_body: None,
            comment_body: None,
            review_feedback: None,
            push_default_branch: false,
            squash_commits: None,
        },
    )
    .await
    .unwrap();

    // Second Integrate run resolves conflict & approves -> lands onto local main WITHOUT pushing origin!
    let completed = wait_for_status(&store, &wi5.id, WorkItemStatus::Completed, 30).await;
    assert!(completed.status_summary.contains("未自动推送远端"));
    let main_after = run_git_cmd(&local_repo, &["rev-parse", "main"]).await;
    assert_ne!(main_after, main_before);
    let main_content = fs::read_to_string(local_repo.join("app.txt")).unwrap();
    assert!(main_content.contains("upstream main edit"));
    assert!(main_content.contains("fixed issue #5"));
    // origin/main MUST NOT have been pushed when push_default_branch = false
    assert_eq!(run_git_cmd(&bare, &["rev-parse", "main"]).await, main_before);

    // Because auto_cleanup_after_merge defaults to true, manual RebaseToDefault MUST have
    // cleaned up worktree, local task branch, temp artifact dir, and empty repo worktree dir!
    assert!(completed.worktree_path.is_none());
    assert!(completed.branch_name.is_none());
    assert!(!Path::new(ready.worktree_path.as_deref().unwrap()).exists());
    assert!(
        !orch
            .paths()
            .artifacts_dir
            .join(wi5.id.replace('#', "_"))
            .exists()
    );
    let branch_check = Command::new("git")
        .args([
            "show-ref",
            "--verify",
            &format!("refs/heads/{}", ready.branch_name.as_deref().unwrap()),
        ])
        .current_dir(&local_repo)
        .output()
        .await
        .unwrap();
    assert!(
        !branch_check.status.success(),
        "task branch MUST be deleted after landing"
    );
    let integ_after = store.get_work_item_integration(&wi5.id).unwrap().unwrap();
    assert!(integ_after.cleaned_at.is_some());
    assert!(integ_after.cleanup_summary.is_some());

    // Even after worktree cleanup, get_work_item_diff falls back cleanly to commit-range diff!
    let post_clean_diff = orch.get_work_item_diff(&wi5.id).await.unwrap();
    assert!(post_clean_diff.diff_text.contains("fixed issue #5"));

    // The listed commits are the rebased ones on main, without the upstream commit below them.
    let landed = orch.get_work_item_commits(&wi5.id).await.unwrap();
    assert_eq!(landed.merged_into.as_deref(), Some("main"));
    assert_eq!(landed.commits[0].sha, main_after);
    assert!(landed.commits.iter().all(|c| c.sha != main_before));
    assert!(landed.commits.iter().all(|c| c.subject != "feat: upstream conflict"));

    // Rewriting main gives the commit a new hash, which is the one to show from then on.
    run_git_cmd(&local_repo, &["commit", "--amend", "-m", &landed.commits[0].subject, "-m", "Rewritten"]).await;
    let rewritten_head = run_git_cmd(&local_repo, &["rev-parse", "main"]).await;
    assert_ne!(rewritten_head, main_after);
    let rewritten = orch.get_work_item_commits(&wi5.id).await.unwrap();
    assert_eq!(rewritten.merged_into.as_deref(), Some("main"));
    assert_eq!(rewritten.commits.len(), landed.commits.len());
    assert_eq!(rewritten.commits[0].sha, rewritten_head);

    // Without a counterpart the hashes from landing are kept, and not claimed to be on main.
    run_git_cmd(&local_repo, &["reset", "--hard", &main_before]).await;
    let dropped = orch.get_work_item_commits(&wi5.id).await.unwrap();
    assert_eq!(dropped.merged_into, None);
    assert_eq!(dropped.commits, landed.commits);
}

#[tokio::test]
async fn auto_rebase_auto_merge_and_external_manual_merge_cleanup_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let bare = dir.path().join("origin.git");
    let fake_agent = dir.path().join("fake-agent.sh");
    write_fake_agent_script(&fake_agent);

    let paths = FlowBenchPaths::resolve(Some(&dir.path().join("fb-home")));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();

    let mut cfg = test_pipeline_with_fake_agent(&fake_agent);
    cfg.integration_policy = flowbench_core::IntegrationPolicy {
        auto_mode: flowbench_core::AutoIntegrationMode::Rebase,
        auto_push_default_branch: false,
        auto_cleanup_after_merge: true,
        squash_commits: true,
    };
    store.set_pipeline_config(&cfg).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "auto-integrate".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 300,
            issue_filter_query: "is:issue state:open".to_string(),
            initial_sync_mode: InitialSyncMode::NewOnly,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_secs(1));
    orch.start_background_loops().await;

    let run_git_cmd = |cwd: &Path, args: &[&str]| {
        let cwd = cwd.to_path_buf();
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        async move {
            let out = Command::new("git")
                .args(&args)
                .current_dir(&cwd)
                .output()
                .await
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }
    };

    let bare_before = run_git_cmd(&bare, &["rev-parse", "main"]).await;

    // 1. Auto-Rebase (local only, auto_cleanup_after_merge = true)
    let wi10 = orch
        .enqueue_issue(UpsertIssueInput {
            repo_id: repo.id.clone(),
            external_number: 10,
            title: "Auto rebase task".to_string(),
            body: "Should auto rebase and cleanup".to_string(),
            author: "octocat".to_string(),
            assignees: vec![],
            labels: vec![],
            html_url: "https://github.com/octocat/auto-integrate/issues/10".to_string(),
            source_state: "open".to_string(),
            source_updated_at: Utc::now().to_rfc3339(),
        })
        .await
        .unwrap();

    let done10 = wait_for_status(&store, &wi10.id, WorkItemStatus::Completed, 30).await;
    assert!(done10.worktree_path.is_none());
    assert!(done10.branch_name.is_none());
    assert!(fs::read_to_string(local_repo.join("app.txt")).unwrap().contains("fixed issue #10"));
    assert_eq!(run_git_cmd(&bare, &["rev-parse", "main"]).await, bare_before);
    assert!(
        !paths
            .worktrees_dir
            .join("octocat-auto-integrate")
            .join("issue-10")
            .exists()
    );
    assert!(!paths.artifacts_dir.join(wi10.id.replace('#', "_")).exists());
    let branches10 = run_git_cmd(&local_repo, &["branch", "--list", "flowbench/issue-10*"]).await;
    assert!(branches10.is_empty(), "expected branch deleted, got: {branches10}");

    // Follow-up operations AFTER local auto-rebase + auto-cleanup:
    // 1a. Push task branch to origin directly from main repo commit SHA (no worktree / local branch needed!)
    let pushed_branch_10 = orch
        .deliver_work_item(
            &wi10.id,
            DeliverRequest {
                action: DeliverAction::PushBranch,
                pr_title: None,
                pr_body: None,
                comment_body: None,
                review_feedback: None,
                push_default_branch: false,
                squash_commits: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(pushed_branch_10.status, WorkItemStatus::Completed);
    let expected_branch_10 = "flowbench/issue-10-auto-rebase-task";
    let main_sha_10 = run_git_cmd(&local_repo, &["rev-parse", "main"]).await;
    assert_eq!(
        run_git_cmd(&bare, &["rev-parse", &format!("refs/heads/{expected_branch_10}")]).await,
        main_sha_10
    );
    // Local branch MUST STILL NOT be recreated!
    assert!(
        run_git_cmd(&local_repo, &["branch", "--list", "flowbench/issue-10*"])
            .await
            .is_empty()
    );

    // 1b. Push default branch to origin on demand later
    let pushed_default_10 = orch
        .deliver_work_item(
            &wi10.id,
            DeliverRequest {
                action: DeliverAction::PushDefaultBranch,
                pr_title: None,
                pr_body: None,
                comment_body: None,
                review_feedback: None,
                push_default_branch: true,
                squash_commits: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(pushed_default_10.status, WorkItemStatus::Completed);
    assert_eq!(run_git_cmd(&bare, &["rev-parse", "main"]).await, main_sha_10);
    assert!(
        store
            .get_work_item_integration(&wi10.id)
            .unwrap()
            .unwrap()
            .push_default_branch
    );
    // Once origin/main already has the commit, attempting to open a PR against main returns a clear 409 Conflict
    assert!(matches!(
        orch.deliver_work_item(
            &wi10.id,
            DeliverRequest {
                action: DeliverAction::PushDraftPr,
                pr_title: Some("fix: #10".to_string()),
                pr_body: Some("body".to_string()),
                comment_body: None,
                review_feedback: None,
                push_default_branch: false,
                squash_commits: None,
            },
        )
        .await,
        Err(OrchestratorError::Conflict(_))
    ));

    // 2. Auto-Merge with push_default_branch = true AND auto_cleanup_after_merge = false
    //    -> verifies merge commit lands + pushes origin, retains workspace, and on-demand cleanup works!
    cfg.integration_policy = flowbench_core::IntegrationPolicy {
        auto_mode: flowbench_core::AutoIntegrationMode::Merge,
        auto_push_default_branch: true,
        auto_cleanup_after_merge: false,
        squash_commits: true,
    };
    store.set_pipeline_config(&cfg).unwrap();

    let wi11 = orch
        .enqueue_issue(UpsertIssueInput {
            repo_id: repo.id.clone(),
            external_number: 11,
            title: "Auto merge push task".to_string(),
            body: "Should auto merge and push".to_string(),
            author: "octocat".to_string(),
            assignees: vec![],
            labels: vec![],
            html_url: "https://github.com/octocat/auto-integrate/issues/11".to_string(),
            source_state: "open".to_string(),
            source_updated_at: Utc::now().to_rfc3339(),
        })
        .await
        .unwrap();

    let done11 = wait_for_status(&store, &wi11.id, WorkItemStatus::Completed, 30).await;
    assert!(done11.status_summary.contains("已推送至 origin/main"));
    let main_sha_11 = run_git_cmd(&local_repo, &["rev-parse", "main"]).await;
    assert_eq!(run_git_cmd(&bare, &["rev-parse", "main"]).await, main_sha_11);
    assert!(done11.worktree_path.is_some());
    assert!(done11.branch_name.is_some());
    let wt11_path = done11.worktree_path.clone().unwrap();
    assert!(Path::new(&wt11_path).exists());

    let commits11 = orch.get_work_item_commits(&wi11.id).await.unwrap();
    assert_eq!(commits11.merged_into.as_deref(), Some("main"));
    assert!(!commits11.commits.is_empty());

    // On-demand cleanup_work_item cleans up worktree, branch, and temp artifacts
    let clean11 = orch.cleanup_work_item(&wi11.id, false).await.unwrap();
    assert!(clean11.worktree_removed);
    assert!(clean11.branch_deleted);
    assert!(!clean11.temp_dirs_removed.is_empty());
    assert!(!Path::new(&wt11_path).exists());
    assert!(!paths.artifacts_dir.join(wi11.id.replace('#', "_")).exists());

    // 3. Manual mode + external git merge in terminal -> reconciler detects & auto-cleans!
    cfg.integration_policy = flowbench_core::IntegrationPolicy {
        auto_mode: flowbench_core::AutoIntegrationMode::Manual,
        auto_push_default_branch: false,
        auto_cleanup_after_merge: true,
        squash_commits: true,
    };
    store.set_pipeline_config(&cfg).unwrap();

    let wi12 = orch
        .enqueue_issue(UpsertIssueInput {
            repo_id: repo.id.clone(),
            external_number: 12,
            title: "Manual terminal merge task".to_string(),
            body: "User merges externally".to_string(),
            author: "octocat".to_string(),
            assignees: vec![],
            labels: vec![],
            html_url: "https://github.com/octocat/auto-integrate/issues/12".to_string(),
            source_state: "open".to_string(),
            source_updated_at: Utc::now().to_rfc3339(),
        })
        .await
        .unwrap();

    let awaiting12 =
        wait_for_status(&store, &wi12.id, WorkItemStatus::AwaitingApproval, 30).await;
    let wt12_path = awaiting12.worktree_path.clone().unwrap();
    let br12 = awaiting12.branch_name.clone().unwrap();
    assert!(Path::new(&wt12_path).exists());

    let pending12 = orch.get_work_item_commits(&wi12.id).await.unwrap();
    assert_eq!(pending12.merged_into, None);
    assert_eq!(
        pending12.commits[0].sha,
        run_git_cmd(&local_repo, &["rev-parse", &br12]).await
    );

    // Before merging, reconciler MUST NOT touch wi12
    let none_reconciled = orch.reconcile_manually_merged_work_items().await.unwrap();
    assert!(none_reconciled.is_empty());
    assert!(Path::new(&wt12_path).exists());

    // User manually merges wi12's branch into local main via git CLI
    run_git_cmd(&local_repo, &["merge", "--no-ff", "--no-edit", &br12]).await;

    // Reconciler detects the external merge, marks Completed, and cleans up everything!
    let reconciled = orch.reconcile_manually_merged_work_items().await.unwrap();
    assert_eq!(reconciled.len(), 1);
    assert_eq!(reconciled[0].work_item_id, wi12.id);
    assert!(reconciled[0].worktree_removed);
    assert!(reconciled[0].branch_deleted);
    assert!(!reconciled[0].temp_dirs_removed.is_empty());

    // Same commits after the merge and with the branch gone, now found on main
    let merged12 = orch.get_work_item_commits(&wi12.id).await.unwrap();
    assert_eq!(merged12.merged_into.as_deref(), Some("main"));
    assert_eq!(merged12.commits, pending12.commits);

    let final12 = store.get_work_item(&wi12.id).unwrap();
    assert_eq!(final12.status, WorkItemStatus::Completed);
    assert!(final12.worktree_path.is_none());
    assert!(final12.branch_name.is_none());
    assert!(!Path::new(&wt12_path).exists());
    assert!(!paths.artifacts_dir.join(wi12.id.replace('#', "_")).exists());
    let branches12 = run_git_cmd(&local_repo, &["branch", "--list", "flowbench/issue-12*"]).await;
    assert!(branches12.is_empty(), "expected branch deleted, got: {branches12}");
}

fn write_fake_agy_auto_finalize_script(path: &Path) {
    let script = r#"#!/bin/sh
set -e
RESUME_SID=""
PROMPT_ARG=""
while [ "$#" -gt 0 ]; do
  case "$1" in
--resume)
  RESUME_SID="$2"
  shift 2
  ;;
--print)
  PROMPT_ARG="$2"
  shift 2
  ;;
*)
  shift
  ;;
  esac
done

STAGE="$FLOWBENCH_STAGE"
ISSUE="$FLOWBENCH_ISSUE_NUMBER"
SID="${RESUME_SID:-agy-conv-${ISSUE}}"
printf '{"event":"init","conversation_id":"%s","init":{"model":"gemini-4-neon"}}\n' "$SID"

case "$STAGE" in
  analysis)
cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"analysis complete","structured_output":{"decision":"proceed","category":"bug","priority":"p3","confidence":0.98,"summary":"Root cause found","root_cause":"Missing pin","affected_files":["app.txt"],"reproduction_steps":[],"risks_and_edge_cases":[],"recommended_approach":"Patch app.txt","blockers":[]},"usage":{"input_tokens":100,"output_tokens":30}}}
EOF
;;
  plan)
cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"plan complete","structured_output":{"plan_summary":"Patch app.txt cleanly","file_changes":[{"path":"app.txt","action":"modify","purpose":"fix"}],"test_plan":[{"case_name":"check","test_file":"app.txt","expected":"ok"}],"verification_commands":["cat app.txt"],"rollback_and_risk_notes":[],"blockers":[]},"usage":{"input_tokens":120,"output_tokens":40}}}
EOF
;;
  implement)
if [ "${FLOWBENCH_AUTO_FINALIZE:-0}" = "1" ]; then
  # Record auto-finalize call count and assert resume session + prompt guidance
  COUNT_FILE=".flowbench/auto_finalize_count"
  CNT=0
  if [ -f "$COUNT_FILE" ]; then
    CNT=$(cat "$COUNT_FILE")
  fi
  CNT=$((CNT + 1))
  printf "%s" "$CNT" > "$COUNT_FILE"

  [ -n "$RESUME_SID" ] || { echo "expected --resume on auto-finalize" >&2; exit 3; }
  printf "%s" "$PROMPT_ARG" | grep -q "Auto-Finalize" || { echo "missing Auto-Finalize prompt" >&2; exit 4; }
  printf "%s" "$PROMPT_ARG" | grep -q "Implementation Plan" || { echo "missing stale Plan mismatch diagnostic" >&2; exit 5; }

  if [ "$ISSUE" = "41" ]; then
    # Simulate real blocker discovered when finalizing
    cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"found blocker","structured_output":{"status":"blocked","summary":"Real API compatibility blocker","changed_files":[],"blockers":[{"id":"blk-real-api","category":"breaking_change","severity":"blocking","title":"Public signature break","context":"app.txt requires signature decision","impact":"External callers","resume_target":"current_stage_rerun","recommended_option_id":"opt-keep","recommendation_reason":"Safe default","allow_custom_input":true,"options":[{"id":"opt-keep","label":"Keep signature","description":"Preserve API","pros":["Compatible"],"cons":["Extra shim"],"effort":"low","risk":"low"},{"id":"opt-break","label":"Break signature","description":"Clean API","pros":["Clean"],"cons":["Breaking"],"effort":"medium","risk":"high"}]}]},"usage":{"input_tokens":40,"output_tokens":25}}}
EOF
    exit 0
  fi

  if [ "$ISSUE" = "42" ]; then
    # Simulate finalize still failing to emit valid Implement JSON
    cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"still plain text without json","structured_output":{"plan_summary":"still stale plan","file_changes":[],"test_plan":[],"verification_commands":[],"blockers":[]},"usage":{"input_tokens":35,"output_tokens":15}}}
EOF
    exit 0
  fi

  # Issue 40: clean recovery without re-committing
  SHA=$(git rev-parse HEAD)
  cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"finalized","structured_output":{"status":"completed","summary":"Recovered implement handoff for #${ISSUE}","changed_files":["app.txt"],"tests_added_or_updated":["check_app"],"commands_executed":[{"command":"cat app.txt","exit_code":0,"summary":"ok"}],"commit_sha":"${SHA}","notes_for_reviewer":"ready","blockers":[]},"usage":{"input_tokens":50,"output_tokens":20}}}
EOF
  exit 0
fi

# Initial Implement run: actually edits & commits cleanly, then reproduces stale Plan JSON leak:
# emits only 100% progress in response and leaks stale Plan JSON in result.structured_output.
echo "fixed issue #${ISSUE}" >> app.txt
git add app.txt
git commit -m "fix: resolve issue #${ISSUE}" >/dev/null 2>&1
cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"[FLOWBENCH_PROGRESS] {\"percent\": 100, \"step\": \"完成实现与提交\", \"detail\": \"已提交修复\"}\n","structured_output":{"plan_summary":"Patch app.txt cleanly","file_changes":[{"path":"app.txt","action":"modify","purpose":"fix"}],"test_plan":[{"case_name":"check","test_file":"app.txt","expected":"ok"}],"verification_commands":["cat app.txt"],"rollback_and_risk_notes":[],"blockers":[]},"usage":{"input_tokens":200,"output_tokens":80}}}
EOF
;;
  verify)
cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"verify complete","structured_output":{"verdict":"approve","summary":"Verified #${ISSUE}","checks":[{"name":"smoke","command":"cat app.txt","passed":true,"output_excerpt":"ok"}],"blocking_issues":[],"non_blocking_notes":[],"draft_pr":{"title":"fix: resolve #${ISSUE}","body_markdown":"Closes #${ISSUE}"},"draft_issue_reply_markdown":"Fixed","blockers":[]},"usage":{"input_tokens":150,"output_tokens":60}}}
EOF
;;
esac
"#;
    fs::write(path, script).unwrap();
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }
}

fn test_agy_pipeline(script: &Path) -> PipelineConfig {
    let mk = |perm: PermissionMode, strategy: SessionStrategy| PipelineStageConfig {
        enabled: true,
        spec: StageAgentSpec {
            agent: AgentKind::Agy,
            binary_override: Some(script.to_path_buf()),
            model: Some("gemini-4-neon".to_string()),
            thinking_level: ThinkingLevel::High,
            permission_mode: perm,
            session_strategy: strategy,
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
        analysis: mk(PermissionMode::AutoApprove, SessionStrategy::Fresh),
        plan: mk(
            PermissionMode::AutoApprove,
            SessionStrategy::ContinuePreviousIfSameAgent,
        ),
        implement: mk(
            PermissionMode::AutoApprove,
            SessionStrategy::ContinuePreviousIfSameAgent,
        ),
        verify: mk(
            PermissionMode::AutoApprove,
            SessionStrategy::ContinuePreviousIfSameAgent,
        ),
        integrate: mk(
            PermissionMode::AutoApprove,
            SessionStrategy::ContinuePreviousIfSameAgent,
        ),
        max_fix_loops: 2,
        allow_git_commit: true,
        post_worktree_create_hook: None,
        worktree_bootstrap: flowbench_core::WorktreeBootstrapConfig::default(),
        integration_policy: flowbench_core::IntegrationPolicy::default(),
        blocker_policy: flowbench_core::BlockerPolicy::default(),
        import_enrich: None,
        import_enrich_fallbacks: vec![],
    }
}

#[tokio::test]
async fn auto_finalize_recovers_stale_plan_leak_and_preserves_blockers_or_escalates_once() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let fake_agy = dir.path().join("fake_agy_finalize.sh");
    write_fake_agy_auto_finalize_script(&fake_agy);

    let fb_home = dir.path().join("fb-home");
    let paths = FlowBenchPaths::resolve(Some(&fb_home));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    store.set_pipeline_config(&test_agy_pipeline(&fake_agy)).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "auto-finalize".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            poll_interval_secs: 300,
            initial_sync_mode: InitialSyncMode::ManualPick,
            enabled: false,
            pipeline_override: None,
            delivery_policy: DeliveryPolicy::default(),
            commit_conventions: None,
        })
        .unwrap();

    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_secs(1));
    orch.start_background_loops().await;

    // Case 1 (#40): Implement omits JSON & leaks stale Plan JSON -> Auto-Finalize recovers
    // cleanly without user intervention and advances through Verify -> AwaitingApproval!
    let wi40 = orch
        .enqueue_issue(UpsertIssueInput {
            repo_id: repo.id.clone(),
            external_number: 40,
            title: "Toolbar alignment shifts on toggle".to_string(),
            body: "Reproduce stale plan leak".to_string(),
            author: "octocat".to_string(),
            assignees: vec![],
            labels: vec!["bug".to_string()],
            html_url: "https://github.com/octocat/auto-finalize/issues/40".to_string(),
            source_state: "open".to_string(),
            source_updated_at: Utc::now().to_rfc3339(),
        })
        .await
        .unwrap();

    let awaiting40 =
        wait_for_status(&store, &wi40.id, WorkItemStatus::AwaitingApproval, 30).await;
    assert_eq!(awaiting40.open_blocker_count, 0);
    assert!(store.list_blockers(&wi40.id, false).unwrap().is_empty());

    let runs40 = store.list_stage_runs(&wi40.id).unwrap();
    let impl_run = runs40
        .iter()
        .find(|r| r.stage == StageKind::Implement)
        .expect("implement run should exist");
    assert_eq!(impl_run.status, StageRunStatus::Succeeded);
    assert_eq!(impl_run.input_tokens, 250); // 200 main + 50 finalize
    assert_eq!(impl_run.output_tokens, 100); // 80 main + 20 finalize
    let impl_handoff = impl_run.handoff_json.as_ref().unwrap();
    assert_eq!(impl_handoff["status"], "completed");
    assert_eq!(
        impl_handoff["summary"],
        "Recovered implement handoff for #40"
    );
    // Combined logs in artifact_dir must include the finalize turn events
    let combined_events =
        fs::read_to_string(Path::new(&impl_run.artifact_dir).join("run_events.jsonl")).unwrap();
    assert!(combined_events.contains("Recovered implement handoff for #40"));

    let cps40 = store.list_checkpoints(&wi40.id).unwrap();
    assert!(
        cps40
            .iter()
            .any(|c| c.title.contains("正在自动补齐收尾输出")),
        "expected auto-finalize start checkpoint"
    );
    assert!(
        cps40
            .iter()
            .any(|c| c.title.contains("已自动补齐终态结构化输出")),
        "expected auto-finalize success checkpoint"
    );

    // Case 2 (#41): Auto-Finalize surfaces a real domain blocker -> MUST pause with that
    // exact domain blocker rather than skipping or synthesizing a runtime blocker!
    let wi41 = orch
        .enqueue_issue(UpsertIssueInput {
            repo_id: repo.id.clone(),
            external_number: 41,
            title: "Real blocker discovered on finalize".to_string(),
            body: "Needs human decision".to_string(),
            author: "octocat".to_string(),
            assignees: vec![],
            labels: vec![],
            html_url: "https://github.com/octocat/auto-finalize/issues/41".to_string(),
            source_state: "open".to_string(),
            source_updated_at: Utc::now().to_rfc3339(),
        })
        .await
        .unwrap();

    let paused41 =
        wait_for_status(&store, &wi41.id, WorkItemStatus::PausedForDecision, 30).await;
    assert_eq!(paused41.open_blocker_count, 1);
    let blks41 = store.list_blockers(&wi41.id, true).unwrap();
    assert_eq!(blks41.len(), 1);
    assert_eq!(blks41[0].local_key, "blk-real-api");
    assert_eq!(blks41[0].title, "Public signature break");

    // Case 3 (#42): Auto-Finalize ALSO fails to produce valid Implement JSON -> runs at most
    // ONCE and escalates to blk-runtime-implement with full diagnostics.
    let wi42 = orch
        .enqueue_issue(UpsertIssueInput {
            repo_id: repo.id.clone(),
            external_number: 42,
            title: "Persistent invalid output escalates once".to_string(),
            body: "Fails auto-finalize too".to_string(),
            author: "octocat".to_string(),
            assignees: vec![],
            labels: vec![],
            html_url: "https://github.com/octocat/auto-finalize/issues/42".to_string(),
            source_state: "open".to_string(),
            source_updated_at: Utc::now().to_rfc3339(),
        })
        .await
        .unwrap();

    let paused42 =
        wait_for_status(&store, &wi42.id, WorkItemStatus::PausedForDecision, 30).await;
    assert_eq!(paused42.open_blocker_count, 1);
    let blks42 = store.list_blockers(&wi42.id, true).unwrap();
    assert_eq!(blks42.len(), 1);
    assert_eq!(blks42[0].local_key, "blk-runtime-implement");
    assert!(
        blks42[0].context.contains("Implementation Plan"),
        "{}",
        blks42[0].context
    );
    assert!(
        blks42[0].context.contains("已自动复用会话尝试补齐 1 次仍失败"),
        "{}",
        blks42[0].context
    );
    let wt42 = paused42.worktree_path.as_deref().unwrap();
    let count42 = fs::read_to_string(Path::new(wt42).join(".flowbench/auto_finalize_count"))
        .unwrap();
    assert_eq!(count42.trim(), "1", "auto-finalize must run at most once");
}

#[tokio::test]
async fn three_tier_landing_in_orchestrator_auto_lands_disjoint_and_overlap_and_blocks_real_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let run_git_cmd = |cwd: &Path, args: &[&str]| {
        let cwd = cwd.to_path_buf();
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        async move {
            let out = Command::new("git")
                .args(&args)
                .current_dir(&cwd)
                .output()
                .await
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }
    };

    // Seed multi-line app.txt + unrelated.txt so non-conflicting & conflicting overlaps can be tested
    let base_app: String = (1..=12).map(|i| format!("line {i}\n")).collect();
    fs::write(local_repo.join("app.txt"), &base_app).unwrap();
    fs::write(local_repo.join("unrelated.txt"), "u0\n").unwrap();
    run_git_cmd(&local_repo, &["add", "."]).await;
    run_git_cmd(&local_repo, &["commit", "-m", "chore: seed app and unrelated"]).await;
    run_git_cmd(&local_repo, &["push", "origin", "main"]).await;

    let fake_agent = dir.path().join("fake_agent_land.sh");
    write_fake_agent_script(&fake_agent);

    let fb_home = dir.path().join("fb-home");
    let paths = FlowBenchPaths::resolve(Some(&fb_home));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let mut cfg = test_pipeline_with_fake_agent(&fake_agent);
    cfg.integration_policy = flowbench_core::IntegrationPolicy {
        auto_mode: flowbench_core::AutoIntegrationMode::Manual,
        auto_push_default_branch: false,
        auto_cleanup_after_merge: true,
        squash_commits: true,
    };
    store.set_pipeline_config(&cfg).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "tier-land".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 60,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            initial_sync_mode: InitialSyncMode::ManualPick,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_secs(1));
    orch.start_background_loops().await;

    let mk_issue = |num: i64, title: &str| UpsertIssueInput {
        repo_id: repo.id.clone(),
        external_number: num,
        title: title.to_string(),
        body: format!("Issue #{num}"),
        author: "octocat".to_string(),
        assignees: vec![],
        labels: vec![],
        html_url: format!("https://github.com/octocat/tier-land/issues/{num}"),
        source_state: "open".to_string(),
        source_updated_at: Utc::now().to_rfc3339(),
    };

    // 1. Tier 1: Unrelated dirty file in main repo MUST NOT block landing!
    let wi21 = orch
        .enqueue_issue(mk_issue(21, "Disjoint dirty main repo"))
        .await
        .unwrap();
    wait_for_status(&store, &wi21.id, WorkItemStatus::AwaitingApproval, 30).await;

    fs::write(local_repo.join("unrelated.txt"), "user active edit in IDE\n").unwrap();
    orch.deliver_work_item(
        &wi21.id,
        DeliverRequest {
            action: DeliverAction::RebaseToDefault,
            pr_title: None,
            pr_body: None,
            comment_body: None,
            review_feedback: None,
            push_default_branch: false,
            squash_commits: None,
        },
    )
    .await
    .unwrap();

    let done21 = wait_for_status(&store, &wi21.id, WorkItemStatus::Completed, 30).await;
    assert_eq!(done21.open_blocker_count, 0);
    assert_eq!(
        fs::read_to_string(local_repo.join("unrelated.txt")).unwrap(),
        "user active edit in IDE\n"
    );
    assert!(
        fs::read_to_string(local_repo.join("app.txt"))
            .unwrap()
            .contains("fixed issue #21")
    );

    // 2. Tier 2: Non-conflicting edit at top of app.txt (while #22 appends at bottom of app.txt)
    // MUST auto-merge cleanly AND keep unrelated.txt untouched!
    let wi22 = orch
        .enqueue_issue(mk_issue(22, "Non-conflicting overlapping app.txt"))
        .await
        .unwrap();
    wait_for_status(&store, &wi22.id, WorkItemStatus::AwaitingApproval, 30).await;

    let cur_app = fs::read_to_string(local_repo.join("app.txt")).unwrap();
    let top_edited = cur_app.replacen("line 1\n", "line 1 local user tweak\n", 1);
    fs::write(local_repo.join("app.txt"), &top_edited).unwrap();

    orch.deliver_work_item(
        &wi22.id,
        DeliverRequest {
            action: DeliverAction::RebaseToDefault,
            pr_title: None,
            pr_body: None,
            comment_body: None,
            review_feedback: None,
            push_default_branch: false,
            squash_commits: None,
        },
    )
    .await
    .unwrap();

    let done22 = wait_for_status(&store, &wi22.id, WorkItemStatus::Completed, 30).await;
    assert_eq!(done22.open_blocker_count, 0);
    assert!(
        done22.status_summary.contains("已自动无冲突合并 1 个主仓重叠文件（app.txt）"),
        "{}",
        done22.status_summary
    );
    let after22 = fs::read_to_string(local_repo.join("app.txt")).unwrap();
    assert!(after22.contains("line 1 local user tweak"));
    assert!(after22.contains("fixed issue #22"));
    assert_eq!(
        fs::read_to_string(local_repo.join("unrelated.txt")).unwrap(),
        "user active edit in IDE\n"
    );

    // 3. Tier 3: Conflicting edit on bottom of app.txt (same region as #23 append) MUST pause
    // cleanly, list ONLY app.txt (not unrelated.txt), leave app.txt intact, and land upon retry!
    let wi23 = orch
        .enqueue_issue(mk_issue(23, "Conflicting overlapping app.txt"))
        .await
        .unwrap();
    wait_for_status(&store, &wi23.id, WorkItemStatus::AwaitingApproval, 30).await;

    let conflict_app = format!("{after22}local conflicting tail line\n");
    fs::write(local_repo.join("app.txt"), &conflict_app).unwrap();

    orch.deliver_work_item(
        &wi23.id,
        DeliverRequest {
            action: DeliverAction::RebaseToDefault,
            pr_title: None,
            pr_body: None,
            comment_body: None,
            review_feedback: None,
            push_default_branch: false,
            squash_commits: None,
        },
    )
    .await
    .unwrap();

    let paused23 =
        wait_for_status(&store, &wi23.id, WorkItemStatus::PausedForDecision, 30).await;
    assert_eq!(paused23.open_blocker_count, 1);
    let blks23 = store.list_blockers(&wi23.id, true).unwrap();
    assert_eq!(blks23.len(), 1);
    assert_eq!(blks23[0].local_key, "blk-integrate-ops-land-dirty");
    assert!(blks23[0].context.contains("app.txt"), "{}", blks23[0].context);
    assert!(
        !blks23[0].context.contains("unrelated.txt"),
        "{}",
        blks23[0].context
    );
    assert_eq!(
        fs::read_to_string(local_repo.join("app.txt")).unwrap(),
        conflict_app
    );

    // User cleans ONLY conflicting app.txt (keeping unrelated.txt dirty!) and clicks retry land
    run_git_cmd(&local_repo, &["checkout", "--", "app.txt"]).await;
    orch.submit_decisions(
        &wi23.id,
        SubmitDecisionsRequest {
            decisions: vec![BlockerDecisionInput {
                blocker_id: blks23[0].id.clone(),
                selected_option_id: Some("opt-retry-land".to_string()),
                custom_instruction: None,
            }],
            resume_target_override: None,
        },
    )
    .await
    .unwrap();

    let done23 = wait_for_status(&store, &wi23.id, WorkItemStatus::Completed, 30).await;
    assert_eq!(done23.open_blocker_count, 0);
    assert!(
        fs::read_to_string(local_repo.join("app.txt"))
            .unwrap()
            .contains("fixed issue #23")
    );
    assert_eq!(
        fs::read_to_string(local_repo.join("unrelated.txt")).unwrap(),
        "user active edit in IDE\n"
    );
}

#[tokio::test]
async fn auto_rebase_retries_up_to_five_times_on_default_branch_moved_and_pauses_on_conflict_or_cap() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let fake_agent = dir.path().join("fake_agent_branch_moved.sh");

    let script = format!(
        r#"#!/bin/sh
set -e
cat >/dev/null
STAGE="$FLOWBENCH_STAGE"
ISSUE="$FLOWBENCH_ISSUE_NUMBER"
MAIN_REPO="{main_repo}"
SID="fake-bm-${{ISSUE}}-${{STAGE}}-$$"
printf '{{"type":"thread.started","thread_id":"%s"}}\n' "$SID"

case "$STAGE" in
  analysis)
cat <<'EOF'
{{"type":"result","structured_output":{{"decision":"proceed","category":"bug","priority":"p2","confidence":0.95,"summary":"ok","root_cause":"ok","affected_files":["app.txt"],"reproduction_steps":[],"risks_and_edge_cases":[],"recommended_approach":"patch app.txt","blockers":[]}},"usage":{{"input_tokens":50,"output_tokens":20}},"total_cost_usd":0.01}}
EOF
;;
  plan)
cat <<'EOF'
{{"type":"result","structured_output":{{"plan_summary":"patch app.txt","file_changes":[{{"path":"app.txt","action":"modify","purpose":"fix"}}],"test_plan":[{{"case_name":"check","test_file":"app.txt","expected":"ok"}}],"verification_commands":["cat app.txt"],"rollback_and_risk_notes":[],"blockers":[]}},"usage":{{"input_tokens":50,"output_tokens":20}},"total_cost_usd":0.01}}
EOF
;;
  implement)
echo "fixed issue #${{ISSUE}}" >> app.txt
git add app.txt
git commit -m "fix: resolve issue #${{ISSUE}}" >/dev/null 2>&1
SHA=$(git rev-parse HEAD)
cat <<EOF
{{"type":"result","structured_output":{{"status":"completed","summary":"implemented #${{ISSUE}}","changed_files":["app.txt"],"tests_added_or_updated":[],"commands_executed":[],"commit_sha":"${{SHA}}","notes_for_reviewer":"ok","blockers":[]}},"usage":{{"input_tokens":80,"output_tokens":30}},"total_cost_usd":0.01}}
EOF
;;
  verify)
cat <<EOF
{{"type":"result","structured_output":{{"verdict":"approve","summary":"verified #${{ISSUE}}","checks":[{{"name":"smoke","command":"cat app.txt","passed":true,"output_excerpt":"ok"}}],"blocking_issues":[],"non_blocking_notes":[],"draft_pr":{{"title":"fix: #${{ISSUE}}","body_markdown":"Closes #${{ISSUE}}"}},"draft_issue_reply_markdown":"ok","blockers":[]}},"usage":{{"input_tokens":60,"output_tokens":25}},"total_cost_usd":0.01}}
EOF
;;
  integrate)
# Resolve any in-progress rebase conflict when explicitly invoked by user decision
if [ -d "$(git rev-parse --git-path rebase-merge)" ] || [ -d "$(git rev-parse --git-path rebase-apply)" ]; then
  printf "v1\nupstream conflict edit #33\nfixed issue #%s\n" "$ISSUE" > app.txt
  git add app.txt
  GIT_EDITOR=true git rebase --continue >/dev/null 2>&1
fi

CNT_FILE=".flowbench/integrate_attempt_count"
CNT=0
if [ -f "$CNT_FILE" ]; then
  CNT=$(cat "$CNT_FILE")
fi
CNT=$((CNT + 1))
printf "%s" "$CNT" > "$CNT_FILE"

# Issue #31: advance main with disjoint commits 5 times (attempts 1..5); attempt 6 succeeds!
if [ "$ISSUE" = "31" ] && [ "$CNT" -le 5 ]; then
  printf "disjoint-%s\n" "$CNT" > "$MAIN_REPO/upstream_31_${{CNT}}.txt"
  git -C "$MAIN_REPO" add "upstream_31_${{CNT}}.txt"
  git -C "$MAIN_REPO" commit -m "chore: upstream disjoint #31-${{CNT}}" >/dev/null 2>&1
fi

# Issue #32: advance main on EVERY attempt (attempts 1..6) -> hits 5/5 auto-retry cap!
if [ "$ISSUE" = "32" ] && [ "$CNT" -le 6 ]; then
  printf "disjoint-%s\n" "$CNT" > "$MAIN_REPO/upstream_32_${{CNT}}.txt"
  git -C "$MAIN_REPO" add "upstream_32_${{CNT}}.txt"
  git -C "$MAIN_REPO" commit -m "chore: upstream disjoint #32-${{CNT}}" >/dev/null 2>&1
fi

# Issue #33: on attempt 1, advance main with a CONFLICTING edit to app.txt!
if [ "$ISSUE" = "33" ] && [ "$CNT" -eq 1 ]; then
  printf "v1\nupstream conflict edit #33\n" > "$MAIN_REPO/app.txt"
  git -C "$MAIN_REPO" add app.txt
  git -C "$MAIN_REPO" commit -m "chore: conflicting edit on app.txt" >/dev/null 2>&1
fi

cat <<EOF
{{"type":"result","structured_output":{{"verdict":"approve","summary":"integrate ok #${{ISSUE}} attempt ${{CNT}}","conflicts_resolved":[],"checks":[{{"name":"smoke","command":"cat app.txt","passed":true,"output_excerpt":"ok"}}],"blocking_issues":[],"blockers":[]}},"usage":{{"input_tokens":60,"output_tokens":20}},"total_cost_usd":0.01}}
EOF
;;
esac
"#,
        main_repo = local_repo.to_string_lossy()
    );
    fs::write(&fake_agent, script).unwrap();
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&fake_agent).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_agent, perms).unwrap();
    }

    let fb_home = dir.path().join("fb-home");
    let paths = FlowBenchPaths::resolve(Some(&fb_home));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let mut cfg = test_pipeline_with_fake_agent(&fake_agent);
    cfg.integration_policy = flowbench_core::IntegrationPolicy {
        auto_mode: flowbench_core::AutoIntegrationMode::Manual,
        auto_push_default_branch: false,
        auto_cleanup_after_merge: true,
        squash_commits: true,
    };
    store.set_pipeline_config(&cfg).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "auto-rebase-retry".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 60,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            initial_sync_mode: InitialSyncMode::ManualPick,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_secs(1));
    orch.start_background_loops().await;

    let mk_issue = |num: i64, title: &str| UpsertIssueInput {
        repo_id: repo.id.clone(),
        external_number: num,
        title: title.to_string(),
        body: format!("Issue #{num}"),
        author: "octocat".to_string(),
        assignees: vec![],
        labels: vec![],
        html_url: format!("https://github.com/octocat/auto-rebase-retry/issues/{num}"),
        source_state: "open".to_string(),
        source_updated_at: Utc::now().to_rfc3339(),
    };

    // 1. Issue #31: 5 consecutive disjoint moves on main -> auto re-rebases 5 times and
    // lands automatically to Completed with ZERO human blockers!
    let wi31 = orch
        .enqueue_issue(mk_issue(31, "Auto retry 5 disjoint main moves"))
        .await
        .unwrap();
    wait_for_status(&store, &wi31.id, WorkItemStatus::AwaitingApproval, 30).await;
    orch.deliver_work_item(
        &wi31.id,
        DeliverRequest {
            action: DeliverAction::RebaseToDefault,
            pr_title: None,
            pr_body: None,
            comment_body: None,
            review_feedback: None,
            push_default_branch: false,
            squash_commits: None,
        },
    )
    .await
    .unwrap();

    let done31 = wait_for_status(&store, &wi31.id, WorkItemStatus::Completed, 45).await;
    assert_eq!(done31.open_blocker_count, 0);
    assert!(store.list_blockers(&wi31.id, false).unwrap().is_empty());
    let integrate_runs_31: Vec<_> = store
        .list_stage_runs(&wi31.id)
        .unwrap()
        .into_iter()
        .filter(|r| r.stage == StageKind::Integrate)
        .collect();
    assert_eq!(integrate_runs_31.len(), 6); // 1 initial + 5 auto retries
    assert!(
        fs::read_to_string(local_repo.join("app.txt"))
            .unwrap()
            .contains("fixed issue #31")
    );
    assert!(local_repo.join("upstream_31_5.txt").exists());

    // 2. Issue #32: 6 consecutive disjoint moves on main -> exhausts 5/5 auto retries and
    // pauses cleanly with blk-integrate-ops-branch-moved!
    let wi32 = orch
        .enqueue_issue(mk_issue(32, "Exceed 5 auto retry cap"))
        .await
        .unwrap();
    wait_for_status(&store, &wi32.id, WorkItemStatus::AwaitingApproval, 30).await;
    orch.deliver_work_item(
        &wi32.id,
        DeliverRequest {
            action: DeliverAction::RebaseToDefault,
            pr_title: None,
            pr_body: None,
            comment_body: None,
            review_feedback: None,
            push_default_branch: false,
            squash_commits: None,
        },
    )
    .await
    .unwrap();

    let paused32 =
        wait_for_status(&store, &wi32.id, WorkItemStatus::PausedForDecision, 45).await;
    assert_eq!(paused32.open_blocker_count, 1);
    let blks32 = store.list_blockers(&wi32.id, true).unwrap();
    assert_eq!(blks32.len(), 1);
    assert_eq!(blks32[0].local_key, "blk-integrate-ops-branch-moved");
    assert!(blks32[0].context.contains("5/5"), "{}", blks32[0].context);
    let integrate_runs_32: Vec<_> = store
        .list_stage_runs(&wi32.id)
        .unwrap()
        .into_iter()
        .filter(|r| r.stage == StageKind::Integrate)
        .collect();
    assert_eq!(integrate_runs_32.len(), 6); // 1 initial + 5 auto retries before pausing

    // 3. Issue #33: Conflicting move on main during attempt 1 -> automatic re-rebase #1 hits
    // real conflict on app.txt and MUST pause IMMEDIATELY (only 1 integrate agent run!) with
    // blk-integrate-ops-branch-moved-conflict; user opt-rerun-integrate then resolves & lands!
    let wi33 = orch
        .enqueue_issue(mk_issue(33, "Pause immediately on real conflict during auto rebase"))
        .await
        .unwrap();
    wait_for_status(&store, &wi33.id, WorkItemStatus::AwaitingApproval, 30).await;
    orch.deliver_work_item(
        &wi33.id,
        DeliverRequest {
            action: DeliverAction::RebaseToDefault,
            pr_title: None,
            pr_body: None,
            comment_body: None,
            review_feedback: None,
            push_default_branch: false,
            squash_commits: None,
        },
    )
    .await
    .unwrap();

    let paused33 =
        wait_for_status(&store, &wi33.id, WorkItemStatus::PausedForDecision, 30).await;
    assert_eq!(paused33.open_blocker_count, 1);
    let blks33 = store.list_blockers(&wi33.id, true).unwrap();
    assert_eq!(blks33.len(), 1);
    assert_eq!(
        blks33[0].local_key,
        "blk-integrate-ops-branch-moved-conflict"
    );
    assert!(blks33[0].context.contains("app.txt"), "{}", blks33[0].context);
    assert!(blks33[0].context.contains("1/5"), "{}", blks33[0].context);
    let integrate_runs_33_before: Vec<_> = store
        .list_stage_runs(&wi33.id)
        .unwrap()
        .into_iter()
        .filter(|r| r.stage == StageKind::Integrate)
        .collect();
    assert_eq!(
        integrate_runs_33_before.len(),
        1,
        "must pause immediately on conflict without silently running Agent"
    );

    // User approves Agent conflict resolution -> resolves conflict, verifies, and lands!
    orch.submit_decisions(
        &wi33.id,
        SubmitDecisionsRequest {
            decisions: vec![BlockerDecisionInput {
                blocker_id: blks33[0].id.clone(),
                selected_option_id: Some("opt-rerun-integrate".to_string()),
                custom_instruction: None,
            }],
            resume_target_override: None,
        },
    )
    .await
    .unwrap();

    let done33 = wait_for_status(&store, &wi33.id, WorkItemStatus::Completed, 30).await;
    assert_eq!(done33.open_blocker_count, 0);
    let final_app_33 = fs::read_to_string(local_repo.join("app.txt")).unwrap();
    assert!(final_app_33.contains("upstream conflict edit #33"));
    assert!(final_app_33.contains("fixed issue #33"));
}

#[tokio::test]
async fn emits_notifications_and_respects_system_notification_settings_and_sse_presence() {
    use flowbench_core::{
        CreateRepositoryRequest, DeliveryPolicy, GeneralSettings, NotificationSettings,
    };
    use flowbench_store::NotificationFilter;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let poll_issues = Arc::new(Mutex::new(vec![json!({
        "number": 88,
        "title": "Poll discovered issue #88",
        "body": "Body",
        "state": "open",
        "html_url": "https://github.com/octocat/demo/issues/88",
        "created_at": "2026-12-29T00:00:00Z",
        "updated_at": "2026-12-29T00:00:00Z",
        "user": { "login": "octocat" },
        "labels": [{ "name": "bug" }],
        "assignees": [{ "login": "octocat" }]
    })]));
    let poll_issues_srv = poll_issues.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            let items = poll_issues_srv.lock().unwrap().clone();
            let body = json!({
                "total_count": items.len(),
                "items": items,
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("fb-home");
    let paths = FlowBenchPaths::resolve(Some(&home));
    paths.ensure_dirs().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let fake_agent = dir.path().join("fake-agent.sh");
    write_fake_agent_script(&fake_agent);

    let store = Store::open(&paths.db_file).unwrap();
    store
        .set_pipeline_config(&test_pipeline_with_fake_agent(&fake_agent))
        .unwrap();

    let desktop_calls: Arc<Mutex<Vec<Notification>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_ref = desktop_calls.clone();
    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new(format!("http://{addr}")),
    )
    .with_grace_period(Duration::from_secs(1))
    .with_desktop_notifier(move |n| {
        calls_ref.lock().unwrap().push(n.clone());
    });

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "demo".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 60,
            issue_filter_query: "is:issue state:open".to_string(),
            initial_sync_mode: InitialSyncMode::ImportAll,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    // 1. Default settings (system_notifications_enabled = false): poll persists NewIssue
    //    notification + emits SSE event, but does NOT fire desktop fallback.
    let mut rx = orch.subscribe_events();
    let summary = orch.poll_repository(&repo.id).await.unwrap();
    assert_eq!(summary.enqueued_ids.len(), 1);
    let wi_id = summary.enqueued_ids[0].clone();

    let mut saw_notif_event = false;
    while let Ok(ev) = rx.try_recv() {
        if ev.event_type == "notification_created" && ev.work_item_id.as_deref() == Some(&wi_id)
        {
            assert_eq!(ev.payload["kind"], "new_issue");
            saw_notif_event = true;
        }
    }
    assert!(saw_notif_event, "expected notification_created SSE event");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        desktop_calls.lock().unwrap().is_empty(),
        "desktop notifier must not fire when system notifications are disabled"
    );

    let stored = store
        .list_notifications(&NotificationFilter::default())
        .unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].kind, NotificationKind::NewIssue);
    assert_eq!(stored[0].repo_full_name.as_deref(), Some("octocat/demo"));
    assert_eq!(stored[0].work_item_ref.as_deref(), Some("#88"));

    // Keep #88 out of the pipeline queue so subsequent assertions only observe #1 and #89.
    orch.cancel_work_item(&wi_id).await.unwrap();

    // 2. Enable system notifications with on_blocker = true, on_completed = false, and NO SSE client:
    //    real blocker raised during pipeline execution fires desktop fallback.
    store
        .set_general_settings(&GeneralSettings {
            notifications: NotificationSettings {
                system_notifications_enabled: true,
                on_new_issue: true,
                on_blocker: true,
                on_completed: false,
            },
            ..Default::default()
        })
        .unwrap();

    orch.start_background_loops().await;
    let wi_blocker = orch
        .enqueue_issue(UpsertIssueInput {
            repo_id: repo.id.clone(),
            external_number: 1,
            title: "Retry timeout policy decision".to_string(),
            body: "Needs user decision".to_string(),
            author: "octocat".to_string(),
            assignees: vec!["octocat".to_string()],
            labels: vec!["bug".to_string()],
            html_url: "https://github.com/octocat/demo/issues/1".to_string(),
            source_state: "open".to_string(),
            source_updated_at: Utc::now().to_rfc3339(),
        })
        .await
        .unwrap();
    wait_for_status(&store, &wi_blocker.id, WorkItemStatus::PausedForDecision, 25).await;

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(desktop_calls.lock().unwrap().len(), 1);
    assert_eq!(
        desktop_calls.lock().unwrap()[0].kind,
        NotificationKind::BlockerRaised
    );

    // 3. When an SSE client IS connected, desktop fallback is suppressed (browser handles it),
    //    even though `on_new_issue = true`.
    store.set_scheduler_paused(true).unwrap();
    let sse_guard = orch.register_sse_client();
    assert_eq!(orch.sse_client_count(), 1);
    poll_issues.lock().unwrap().push(json!({
        "number": 89,
        "title": "Poll discovered issue #89",
        "body": "Body",
        "state": "open",
        "html_url": "https://github.com/octocat/demo/issues/89",
        "created_at": "2026-12-29T00:05:00Z",
        "updated_at": "2026-12-29T00:05:00Z",
        "user": { "login": "octocat" },
        "labels": [{ "name": "bug" }],
        "assignees": [{ "login": "octocat" }]
    }));
    let summary2 = orch.poll_repository(&repo.id).await.unwrap();
    assert_eq!(summary2.enqueued_ids.len(), 1);
    let wi_89_id = summary2.enqueued_ids[0].clone();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        desktop_calls.lock().unwrap().len(),
        1,
        "desktop fallback must be suppressed while a Web SSE client is connected"
    );
    drop(sse_guard);
    assert_eq!(orch.sse_client_count(), 0);

    // 4. With on_completed = false, completing #89 stores TaskCompleted in Notification Center
    //    but does not trigger desktop notification.
    store.set_scheduler_paused(false).unwrap();
    wait_for_status(&store, &wi_89_id, WorkItemStatus::AwaitingApproval, 30).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(desktop_calls.lock().unwrap().len(), 1);
    let all_notifs = store
        .list_notifications(&NotificationFilter::default())
        .unwrap();
    assert!(
        all_notifs
            .iter()
            .any(|n| n.kind == NotificationKind::TaskCompleted && n.work_item_id.as_deref() == Some(&wi_89_id)),
        "expected TaskCompleted notification for #89"
    );
    assert_eq!(store.count_unread_notifications().unwrap(), 4);

    server_handle.abort();
}

#[tokio::test]
async fn auto_continue_recovers_mid_stage_premature_exit_with_uncommitted_changes() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let fake_agy = dir.path().join("fake_agy_continue.sh");

    let script = r#"#!/usr/bin/env bash
set -euo pipefail
RESUME_SID=""
PROMPT_ARG=""
while [ $# -gt 0 ]; do
  case "$1" in
--resume) RESUME_SID="$2"; shift 2 ;;
--print) PROMPT_ARG="$2"; shift 2 ;;
--output-format|--model|--effort|--mode|--json-schema) shift 2 ;;
--dangerously-skip-permissions) shift ;;
*) shift ;;
  esac
done

STAGE="${FLOWBENCH_STAGE:-analysis}"
ISSUE="${FLOWBENCH_ISSUE_NUMBER:-52}"
SID="${RESUME_SID:-agy-conv-${ISSUE}}"
printf '{"event":"init","conversation_id":"%s","init":{"model":"gemini-4-neon"}}\n' "$SID"

case "$STAGE" in
  analysis)
cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"ok","structured_output":{"decision":"proceed","category":"bug","priority":"p3","confidence":0.95,"summary":"ok","root_cause":"missing controls","affected_files":["app.txt"],"reproduction_steps":[],"risks_and_edge_cases":[],"recommended_approach":"add controls","blockers":[]},"usage":{"input_tokens":100,"output_tokens":30}}}
EOF
;;
  plan)
cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"ok","structured_output":{"plan_summary":"update app.txt","file_changes":[{"path":"app.txt","action":"modify","purpose":"controls"}],"test_plan":[],"verification_commands":["cat app.txt"],"rollback_and_risk_notes":[],"blockers":[]},"usage":{"input_tokens":100,"output_tokens":30}}}
EOF
;;
  implement)
if [ "${FLOWBENCH_AUTO_FINALIZE:-0}" = "1" ]; then
  # Must enter continue mode (not lightweight finalize_only) and guide commit + remaining tests!
  [ "${FLOWBENCH_AUTO_FINALIZE_MODE:-}" = "continue" ] || { echo "expected continue mode, got ${FLOWBENCH_AUTO_FINALIZE_MODE:-}" >&2; exit 3; }
  # No pipe: under pipefail, grep -q quitting early can fail the writer with SIGPIPE.
  grep -q "FlowBench Auto-Continue" <<<"$PROMPT_ARG" || { echo "missing Auto-Continue prompt" >&2; exit 4; }
  grep -q "85%" <<<"$PROMPT_ARG" || { echo "missing 85% progress context" >&2; exit 5; }
  grep -q "app.txt" <<<"$PROMPT_ARG" || { echo "missing uncommitted file app.txt" >&2; exit 6; }

  git add app.txt
  git commit -m "feat: add pagination prev/next controls (#${ISSUE})" >/dev/null 2>&1
  SHA=$(git rev-parse HEAD)
  cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"continued and committed","structured_output":{"status":"completed","summary":"Finished tests and committed #${ISSUE}","changed_files":["app.txt"],"tests_added_or_updated":["pagination_test"],"commands_executed":[{"command":"cat app.txt","exit_code":0,"summary":"ok"}],"commit_sha":"${SHA}","notes_for_reviewer":"ready","blockers":[]},"usage":{"input_tokens":60,"output_tokens":25}}}
EOF
  exit 0
fi

# Initial Implement run stops mid-stage: edits code WITHOUT committing, emits 85% progress marker
# with no follow-up tool call, and leaks stale Plan JSON.
echo "pagination controls #${ISSUE}" >> app.txt
cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"[FLOWBENCH_PROGRESS] {\"percent\": 85, \"step\": \"执行定向单测与架构检查\", \"detail\": \"准备运行定向测试\"}\n","structured_output":{"plan_summary":"update app.txt","file_changes":[{"path":"app.txt","action":"modify","purpose":"controls"}],"test_plan":[],"verification_commands":["cat app.txt"],"rollback_and_risk_notes":[],"blockers":[]},"usage":{"input_tokens":180,"output_tokens":70}}}
EOF
;;
  verify)
cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"verified","structured_output":{"verdict":"approve","summary":"Verified #${ISSUE}","checks":[{"name":"smoke","command":"cat app.txt","passed":true,"output_excerpt":"ok"}],"blocking_issues":[],"non_blocking_notes":[],"draft_pr":{"title":"feat: pagination controls (#${ISSUE})","body_markdown":"Closes #${ISSUE}"},"draft_issue_reply_markdown":"Done","blockers":[]},"usage":{"input_tokens":90,"output_tokens":40}}}
EOF
;;
esac
"#;
    fs::write(&fake_agy, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&fake_agy).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_agy, perms).unwrap();
    }

    let fb_home = dir.path().join("fb-home");
    let paths = FlowBenchPaths::resolve(Some(&fb_home));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    store.set_pipeline_config(&test_agy_pipeline(&fake_agy)).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "auto-continue".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            poll_interval_secs: 300,
            initial_sync_mode: InitialSyncMode::ManualPick,
            enabled: false,
            pipeline_override: None,
            delivery_policy: DeliveryPolicy::default(),
            commit_conventions: None,
        })
        .unwrap();

    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_secs(1));
    orch.start_background_loops().await;

    let wi = orch
        .enqueue_issue(UpsertIssueInput {
            repo_id: repo.id.clone(),
            external_number: 52,
            title: "Pagination prev/next controls".to_string(),
            body: "Add controls".to_string(),
            author: "octocat".to_string(),
            assignees: vec![],
            labels: vec!["bug".to_string()],
            html_url: "https://github.com/octocat/auto-continue/issues/52".to_string(),
            source_state: "open".to_string(),
            source_updated_at: Utc::now().to_rfc3339(),
        })
        .await
        .unwrap();

    let awaiting = wait_for_status(&store, &wi.id, WorkItemStatus::AwaitingApproval, 30).await;
    assert_eq!(awaiting.open_blocker_count, 0);
    let cps = store.list_checkpoints(&wi.id).unwrap();
    assert!(
        cps.iter().any(|c| c.title.contains("检测到阶段中途提前断轮")),
        "expected auto-continue checkpoint"
    );
    assert!(
        cps.iter().any(|c| c.title.contains("已自动续跑并完成终态结构化输出")),
        "expected auto-continue done checkpoint"
    );
}

#[tokio::test]
async fn auto_resolve_low_risk_advances_eligible_ambiguity_and_pauses_mixed_blockers() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let fake_agy = dir.path().join("fake_agy_autoresolve.sh");

    let script = r#"#!/usr/bin/env bash
set -euo pipefail
PROMPT_ARG=""
while [ $# -gt 0 ]; do
  case "$1" in
--print) PROMPT_ARG="$2"; shift 2 ;;
--resume|--output-format|--model|--effort|--mode|--json-schema) shift 2 ;;
--dangerously-skip-permissions) shift ;;
*) shift ;;
  esac
done

STAGE="${FLOWBENCH_STAGE:-analysis}"
ISSUE="${FLOWBENCH_ISSUE_NUMBER:-53}"
SID="agy-conv-${ISSUE}"
printf '{"event":"init","conversation_id":"%s","init":{"model":"gemini-4-neon"}}\n' "$SID"

case "$STAGE" in
  analysis)
if [ "$ISSUE" = "53" ]; then
  # Eligible low-risk ambiguity confirmation blocker
  cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"analysis with low-risk blocker","structured_output":{"decision":"paused_with_blockers","category":"bug","priority":"p3","confidence":0.95,"summary":"Layout alignment","root_cause":"Variable right width","affected_files":["app.txt"],"reproduction_steps":[],"risks_and_edge_cases":[],"recommended_approach":"Header row timestamp","blockers":[{"id":"inbox-layout","category":"ambiguity","severity":"confirmation_required","title":"确认通知行右侧排版方案","context":"src/ui/NotificationRow.tsx","impact":"列表弹窗对齐","resume_target":"next_stage_with_decision","recommended_option_id":"full_width_header_row","recommendation_reason":"保留时间右对齐并保持全部标签页对齐一致","allow_custom_input":true,"options":[{"id":"full_width_header_row","label":"方案 A：顶部通栏右对齐时间","description":"首行通栏","pros":["对齐一致"],"cons":["行高略增"],"effort":"low","risk":"low"},{"id":"inline_left","label":"方案 B：时间左移内联","description":"左移","pros":["紧凑"],"cons":["英文易截断"],"effort":"low","risk":"low"}]}]},"usage":{"input_tokens":100,"output_tokens":40}}}
EOF
else
  # Mixed batch (missing_info blocking + low-risk ambiguity) -> MUST pause!
  cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"mixed blockers","structured_output":{"decision":"paused_with_blockers","category":"bug","priority":"p1","confidence":0.85,"summary":"Need QA confirmation","root_cause":"Unknown","affected_files":["app.txt"],"reproduction_steps":[],"risks_and_edge_cases":[],"recommended_approach":"Wait for QA","blockers":[{"id":"qa-missing","category":"missing_info","severity":"blocking","title":"缺少 QA 复测确认","context":"等待回复","impact":"无法定性","resume_target":"current_stage_rerun","recommended_option_id":"wait-qa","recommendation_reason":"先拿复测证据","allow_custom_input":true,"options":[{"id":"wait-qa","label":"等待 QA 复测","description":"等待","pros":["零风险"],"cons":["需等待"],"effort":"low","risk":"low"}]},{"id":"ui-hint","category":"ambiguity","severity":"confirmation_required","title":"补充 UI 文案提示","context":"src/ui/SettingsPanel.tsx","impact":"文案","resume_target":"next_stage_with_decision","recommended_option_id":"add-copy","recommendation_reason":"清晰说明","allow_custom_input":true,"options":[{"id":"add-copy","label":"加文案","description":"文案","pros":["清晰"],"cons":["维护多语言"],"effort":"low","risk":"low"}]}]},"usage":{"input_tokens":100,"output_tokens":40}}}
EOF
fi
;;
  plan)
# Plan stage MUST receive the auto-resolved decision in {{handoff.user_decisions}}!
# No pipe: under pipefail, grep -q quitting early can fail the writer with SIGPIPE.
grep -q "full_width_header_row" <<<"$PROMPT_ARG" || { echo "missing auto-resolved option in Plan prompt" >&2; exit 7; }
grep -q "FlowBench 自动抉择" <<<"$PROMPT_ARG" || { echo "missing auto-resolve marker in Plan prompt" >&2; exit 8; }
cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"plan ok","structured_output":{"plan_summary":"Implement header row layout","file_changes":[{"path":"app.txt","action":"modify","purpose":"layout"}],"test_plan":[],"verification_commands":["cat app.txt"],"rollback_and_risk_notes":[],"blockers":[]},"usage":{"input_tokens":80,"output_tokens":30}}}
EOF
;;
  implement)
echo "header row layout #${ISSUE}" >> app.txt
git add app.txt
git commit -m "fix(ui): align inbox row right column (#${ISSUE})" >/dev/null 2>&1
SHA=$(git rev-parse HEAD)
cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"impl ok","structured_output":{"status":"completed","summary":"Implemented layout","changed_files":["app.txt"],"tests_added_or_updated":[],"commands_executed":[{"command":"cat app.txt","exit_code":0,"summary":"ok"}],"commit_sha":"${SHA}","notes_for_reviewer":"ok","blockers":[]},"usage":{"input_tokens":90,"output_tokens":30}}}
EOF
;;
  verify)
cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"verify ok","structured_output":{"verdict":"approve","summary":"Verified","checks":[{"name":"smoke","command":"cat app.txt","passed":true,"output_excerpt":"ok"}],"blocking_issues":[],"non_blocking_notes":[],"draft_pr":{"title":"fix(ui): align inbox (#${ISSUE})","body_markdown":"Closes #${ISSUE}"},"draft_issue_reply_markdown":"Fixed","blockers":[]},"usage":{"input_tokens":80,"output_tokens":30}}}
EOF
;;
esac
"#;
    fs::write(&fake_agy, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&fake_agy).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_agy, perms).unwrap();
    }

    let fb_home = dir.path().join("fb-home");
    let paths = FlowBenchPaths::resolve(Some(&fb_home));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    let mut cfg = test_agy_pipeline(&fake_agy);
    cfg.blocker_policy.auto_resolve_low_risk = true;
    store.set_pipeline_config(&cfg).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "auto-resolve".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            poll_interval_secs: 300,
            initial_sync_mode: InitialSyncMode::ManualPick,
            enabled: false,
            pipeline_override: None,
            delivery_policy: DeliveryPolicy::default(),
            commit_conventions: None,
        })
        .unwrap();

    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_secs(1));
    orch.start_background_loops().await;

    // #53: auto-resolves low-risk ambiguity blocker and finishes through AwaitingApproval!
    let wi53 = orch
        .enqueue_issue(UpsertIssueInput {
            repo_id: repo.id.clone(),
            external_number: 53,
            title: "List row alignment".to_string(),
            body: "Screenshots".to_string(),
            author: "octocat".to_string(),
            assignees: vec![],
            labels: vec!["bug".to_string()],
            html_url: "https://github.com/octocat/auto-resolve/issues/53".to_string(),
            source_state: "open".to_string(),
            source_updated_at: Utc::now().to_rfc3339(),
        })
        .await
        .unwrap();

    let awaiting53 =
        wait_for_status(&store, &wi53.id, WorkItemStatus::AwaitingApproval, 30).await;
    assert_eq!(awaiting53.open_blocker_count, 0);
    let blks53 = store.list_blockers(&wi53.id, false).unwrap();
    assert_eq!(blks53.len(), 1);
    assert_eq!(blks53[0].status, flowbench_core::BlockerStatus::Resolved);
    assert_eq!(
        blks53[0].selected_option_id.as_deref(),
        Some("full_width_header_row")
    );
    assert!(
        blks53[0]
            .custom_instruction
            .as_deref()
            .unwrap_or("")
            .starts_with("[FlowBench 自动抉择]")
    );
    let cps53 = store.list_checkpoints(&wi53.id).unwrap();
    assert!(
        cps53.iter().any(|c| c.title.contains("已自动采纳 1 项低风险推荐方案")),
        "expected auto-resolve checkpoint"
    );

    // #18: mixed blockers (missing_info blocking + low-risk ambiguity) MUST still pause!
    let wi18 = orch
        .enqueue_issue(UpsertIssueInput {
            repo_id: repo.id.clone(),
            external_number: 18,
            title: "Export timeout".to_string(),
            body: "Needs QA".to_string(),
            author: "octocat".to_string(),
            assignees: vec![],
            labels: vec!["bug".to_string()],
            html_url: "https://github.com/octocat/auto-resolve/issues/18".to_string(),
            source_state: "open".to_string(),
            source_updated_at: Utc::now().to_rfc3339(),
        })
        .await
        .unwrap();

    let paused18 =
        wait_for_status(&store, &wi18.id, WorkItemStatus::PausedForDecision, 30).await;
    assert_eq!(paused18.open_blocker_count, 2);
}

#[tokio::test]
async fn wait_external_posts_comment_without_self_wakeup_and_wakes_on_new_external_reply() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let issue_updated_at = Arc::new(Mutex::new("2026-12-29T06:00:00Z".to_string()));
    let posted_comments = Arc::new(Mutex::new(Vec::<String>::new()));
    let updated_ref = issue_updated_at.clone();
    let comments_ref = posted_comments.clone();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
            let first_line = req_str.lines().next().unwrap_or("");
            let is_post_comment = first_line.starts_with("POST ")
                && first_line.contains("/issues/18/comments");
            let is_get_issue =
                first_line.starts_with("GET ") && first_line.contains("/repos/octocat/demo/issues/18");

            let resp_body = if is_post_comment {
                // Simulate GitHub advancing issue updated_at when FlowBench posts its own follow-up comment
                *updated_ref.lock().unwrap() = "2026-12-29T06:05:00Z".to_string();
                comments_ref.lock().unwrap().push(req_str.clone());
                json!({
                    "id": 9001,
                    "html_url": "https://github.com/octocat/demo/issues/18#issuecomment-9001",
                    "created_at": "2026-12-29T06:05:00Z",
                    "updated_at": "2026-12-29T06:05:00Z"
                })
                .to_string()
            } else if is_get_issue {
                let ts = updated_ref.lock().unwrap().clone();
                json!({
                    "number": 18,
                    "title": "Export timeout issue",
                    "body": "Body",
                    "html_url": "https://github.com/octocat/demo/issues/18",
                    "state": "open",
                    "created_at": "2026-12-28T00:00:00Z",
                    "updated_at": ts,
                    "user": { "login": "qa" },
                    "labels": [{ "name": "bug" }],
                    "assignees": [{ "login": "octocat" }]
                })
                .to_string()
            } else {
                let ts = updated_ref.lock().unwrap().clone();
                json!({
                    "total_count": 1,
                    "items": [{
                        "number": 18,
                        "title": "Export timeout issue",
                        "body": "Body",
                        "html_url": "https://github.com/octocat/demo/issues/18",
                        "state": "open",
                        "created_at": "2026-12-28T00:00:00Z",
                        "updated_at": ts,
                        "user": { "login": "qa" },
                        "labels": [{ "name": "bug" }],
                        "assignees": [{ "login": "octocat" }]
                    }]
                })
                .to_string()
            };

            let status_line = if is_post_comment {
                "HTTP/1.1 201 Created"
            } else {
                "HTTP/1.1 200 OK"
            };
            let resp = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    store
        .set_general_settings(&flowbench_core::GeneralSettings {
            github_pat: Some("ghp_test_token".to_string()),
            ..Default::default()
        })
        .unwrap();

    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new(format!("http://{addr}")),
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
            issue_filter_query: "is:issue state:open".to_string(),
            initial_sync_mode: InitialSyncMode::ImportAll,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let (item, _) = store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id.clone(),
                external_number: 18,
                title: "Export timeout issue".to_string(),
                body: "Body".to_string(),
                author: "qa".to_string(),
                assignees: vec!["octocat".to_string()],
                labels: vec!["bug".to_string()],
                html_url: "https://github.com/octocat/demo/issues/18".to_string(),
                source_state: "open".to_string(),
                source_updated_at: "2026-12-29T06:00:00Z".to_string(),
            },
            WorkItemStatus::Queued,
            "queued",
        )
        .unwrap();

    store
        .create_blockers(
            &item.id,
            None,
            "analysis",
            &[BlockerSpec {
                id: "qa-missing".to_string(),
                category: BlockerCategory::MissingInfo,
                severity: BlockerSeverity::Blocking,
                title: "等待 QA 复测".to_string(),
                brief: String::new(),
                context: "需要新包日志".to_string(),
                impact: "无法定性".to_string(),
                resume_target: ResumeTarget::CurrentStageRerun,
                recommended_option_id: None,
                recommendation_reason: None,
                options: vec![],
                allow_custom_input: true,
            }],
        )
        .unwrap();
    store
        .update_work_item_state(
            &item.id,
            WorkItemStatus::PausedForDecision,
            Some("analysis"),
            25,
            "分析遇到卡点",
        )
        .unwrap();

    // 1. Defer to waiting_external WITH posting a follow-up comment
    let waiting = orch
        .wait_external_work_item(
            &item.id,
            WaitExternalRequest {
                note: Some("等待 QA 使用最新构建复测导出超时".to_string()),
                comment_body: Some("请使用最新构建复测并回传错误日志".to_string()),
                post_comment: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(waiting.status, WorkItemStatus::WaitingExternal);
    assert_eq!(waiting.open_blocker_count, 0);
    assert_eq!(
        waiting.waiting_external_baseline_updated_at.as_deref(),
        Some("2026-12-29T06:05:00Z")
    );
    assert_eq!(posted_comments.lock().unwrap().len(), 1);

    // 2. Immediate poll MUST NOT self-wake on our own comment timestamp!
    let poll1 = orch.poll_repository(&repo.id).await.unwrap();
    assert!(poll1.woken_ids.is_empty());
    assert_eq!(
        store.get_work_item(&item.id).unwrap().status,
        WorkItemStatus::WaitingExternal
    );

    // 3. External QA replies later -> updated_at advances -> poll auto-wakes task to Queued!
    *issue_updated_at.lock().unwrap() = "2026-12-29T06:30:00Z".to_string();
    let poll2 = orch.poll_repository(&repo.id).await.unwrap();
    assert_eq!(poll2.woken_ids, vec![item.id.clone()]);
    let woken = store.get_work_item(&item.id).unwrap();
    assert_eq!(woken.status, WorkItemStatus::Queued);
    assert_eq!(woken.current_stage.as_deref(), Some("analysis"));
    assert!(woken.waiting_external_since.is_none());

    server_handle.abort();
}

#[tokio::test]
async fn restart_recovery_auto_resumes_interrupted_tasks_without_touching_manual_pauses() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let fake_agy = dir.path().join("fake_agy_restart.sh");
    let slow_flag = dir.path().join("slow_plan_903");
    fs::write(&slow_flag, "1").unwrap();

    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
STAGE="${{FLOWBENCH_STAGE:-analysis}}"
ISSUE="${{FLOWBENCH_ISSUE_NUMBER:-900}}"
SID="agy-restart-${{ISSUE}}"
printf '{{"event":"init","conversation_id":"%s","init":{{"model":"gemini-4-neon"}}}}\n' "$SID"
printf "%s\n" "$STAGE" >> ".flowbench/stages_executed.log"

case "$STAGE" in
  analysis)
cat <<EOF
{{"event":"result","result":{{"conversation_id":"${{SID}}","status":"SUCCESS","response":"ok","structured_output":{{"decision":"proceed","category":"bug","priority":"p2","confidence":0.95,"summary":"ok","root_cause":"root","affected_files":["app.txt"],"reproduction_steps":[],"risks_and_edge_cases":[],"recommended_approach":"patch","blockers":[]}},"usage":{{"input_tokens":50,"output_tokens":20}}}}}}
EOF
;;
  plan)
if [ "$ISSUE" = "903" ] && [ -f "{slow_flag}" ]; then
  rm -f "{slow_flag}"
  sleep 30
fi
cat <<EOF
{{"event":"result","result":{{"conversation_id":"${{SID}}","status":"SUCCESS","response":"ok","structured_output":{{"plan_summary":"patch app.txt","file_changes":[{{"path":"app.txt","action":"modify","purpose":"fix"}}],"test_plan":[],"verification_commands":["cat app.txt"],"rollback_and_risk_notes":[],"blockers":[]}},"usage":{{"input_tokens":50,"output_tokens":20}}}}}}
EOF
;;
  implement)
echo "fixed #${{ISSUE}}" >> app.txt
git add app.txt
git commit -m "fix: resolve #${{ISSUE}}" >/dev/null 2>&1 || true
SHA=$(git rev-parse HEAD)
cat <<EOF
{{"event":"result","result":{{"conversation_id":"${{SID}}","status":"SUCCESS","response":"ok","structured_output":{{"status":"completed","summary":"done #${{ISSUE}}","changed_files":["app.txt"],"tests_added_or_updated":[],"commands_executed":[{{"command":"cat app.txt","exit_code":0,"summary":"ok"}}],"commit_sha":"${{SHA}}","notes_for_reviewer":"ok","blockers":[]}},"usage":{{"input_tokens":60,"output_tokens":25}}}}}}
EOF
;;
  verify)
cat <<EOF
{{"event":"result","result":{{"conversation_id":"${{SID}}","status":"SUCCESS","response":"ok","structured_output":{{"verdict":"approve","summary":"verified #${{ISSUE}}","checks":[{{"name":"smoke","command":"cat app.txt","passed":true,"output_excerpt":"ok"}}],"blocking_issues":[],"non_blocking_notes":[],"draft_pr":{{"title":"fix: #${{ISSUE}}","body_markdown":"Closes #${{ISSUE}}"}},"draft_issue_reply_markdown":"Fixed","blockers":[]}},"usage":{{"input_tokens":50,"output_tokens":20}}}}}}
EOF
;;
esac
"#,
        slow_flag = slow_flag.display()
    );
    fs::write(&fake_agy, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&fake_agy).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_agy, perms).unwrap();
    }

    let fb_home = dir.path().join("fb-home");
    let paths = FlowBenchPaths::resolve(Some(&fb_home));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    store.set_pipeline_config(&test_agy_pipeline(&fake_agy)).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "restart-demo".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            poll_interval_secs: 300,
            initial_sync_mode: InitialSyncMode::ManualPick,
            enabled: false,
            pipeline_override: None,
            delivery_policy: DeliveryPolicy::default(),
            commit_conventions: None,
        })
        .unwrap();

    // 1. Graceful shutdown test (#903): starts running Plan, daemon shuts down cleanly.
    let orch1 = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_millis(300));
    orch1.start_background_loops().await;

    let wi903 = orch1
        .enqueue_issue(UpsertIssueInput {
            repo_id: repo.id.clone(),
            external_number: 903,
            title: "Graceful restart mid-plan".to_string(),
            body: "Body".to_string(),
            author: "octocat".to_string(),
            assignees: vec![],
            labels: vec![],
            html_url: "https://github.com/octocat/restart-demo/issues/903".to_string(),
            source_state: "open".to_string(),
            source_updated_at: Utc::now().to_rfc3339(),
        })
        .await
        .unwrap();

    let _ = wait_for_status(&store, &wi903.id, WorkItemStatus::Planning, 20).await;
    // Wait until the slow Plan run has actually started and removed the flag
    for _ in 0..40 {
        if !slow_flag.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    orch1.graceful_shutdown(Duration::from_secs(4)).await;

    let after_shutdown = store.get_work_item(&wi903.id).unwrap();
    assert_eq!(after_shutdown.status, WorkItemStatus::Queued);
    assert_eq!(after_shutdown.current_stage.as_deref(), Some("plan"));
    let runs903_before = store.list_stage_runs(&wi903.id).unwrap();
    assert!(
        runs903_before
            .iter()
            .any(|r| r.stage == StageKind::Plan && r.status == StageRunStatus::Interrupted),
        "expected Plan stage run to be closed as Interrupted, got {:?}",
        runs903_before
    );

    // 2. Manual user pause (#901): MUST stay PausedByUser across restart!
    let (wi901, _) = store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id.clone(),
                external_number: 901,
                title: "Manually paused item".to_string(),
                body: "Body".to_string(),
                author: "octocat".to_string(),
                assignees: vec![],
                labels: vec![],
                html_url: "https://github.com/octocat/restart-demo/issues/901".to_string(),
                source_state: "open".to_string(),
                source_updated_at: Utc::now().to_rfc3339(),
            },
            WorkItemStatus::Queued,
            "queued",
        )
        .unwrap();
    store.mark_work_item_paused_by_user(&wi901.id).unwrap();

    // 3. Hard-crash / SIGKILL simulation (#902): left in Implementing with an active running StageRun!
    let (wi902, _) = store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id.clone(),
                external_number: 902,
                title: "Hard-crashed mid-implement".to_string(),
                body: "Body".to_string(),
                author: "octocat".to_string(),
                assignees: vec![],
                labels: vec![],
                html_url: "https://github.com/octocat/restart-demo/issues/902".to_string(),
                source_state: "open".to_string(),
                source_updated_at: Utc::now().to_rfc3339(),
            },
            WorkItemStatus::Implementing,
            "编码实现中",
        )
        .unwrap();
    store
        .update_work_item_state(
            &wi902.id,
            WorkItemStatus::Implementing,
            Some("implement"),
            55,
            "编码实现中",
        )
        .unwrap();
    let orphan_run = store
        .create_stage_run(NewStageRun {
            id: new_id(),
            work_item_id: wi902.id.clone(),
            stage: StageKind::Implement,
            attempt: 1,
            agent_kind: AgentKind::Agy,
            model: Some("gemini-4-neon".to_string()),
            thinking_level: ThinkingLevel::High,
            permission_mode: PermissionMode::AutoApprove,
            cli_command_redacted: "agy ...".to_string(),
            artifact_dir: dir.path().join("orphan-art").to_string_lossy().to_string(),
        })
        .unwrap();

    // 4. Start a fresh daemon (orch2) on the same SQLite DB -> auto-recovers #902 & #903, leaves #901 paused!
    let orch2 = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_millis(300));
    orch2.start_background_loops().await;

    let done902 = wait_for_status(&store, &wi902.id, WorkItemStatus::AwaitingApproval, 30).await;
    let done903 = wait_for_status(&store, &wi903.id, WorkItemStatus::AwaitingApproval, 30).await;

    // #901 MUST remain manually paused
    assert_eq!(
        store.get_work_item(&wi901.id).unwrap().status,
        WorkItemStatus::PausedByUser
    );

    // #902 orphaned StageRun was closed as Interrupted and resumed from Implement (never re-ran Analysis/Plan!)
    assert_eq!(
        store.get_stage_run(&orphan_run.id).unwrap().status,
        StageRunStatus::Interrupted
    );
    let log902 = fs::read_to_string(
        Path::new(done902.worktree_path.as_deref().unwrap())
            .join(".flowbench/stages_executed.log"),
    )
    .unwrap();
    let stages902: Vec<&str> = log902.lines().collect();
    assert_eq!(stages902, vec!["implement", "verify"]);

    // #903 resumed directly from Plan (Analysis ran only once before shutdown!)
    let log903 = fs::read_to_string(
        Path::new(done903.worktree_path.as_deref().unwrap())
            .join(".flowbench/stages_executed.log"),
    )
    .unwrap();
    let stages903: Vec<&str> = log903.lines().collect();
    assert_eq!(stages903, vec!["analysis", "plan", "plan", "implement", "verify"]);
}

#[tokio::test]
async fn delete_work_item_stages_immediately_cleans_branch_and_trash_in_background_and_sweeps_on_startup() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;

    let paths = FlowBenchPaths {
        home_dir: dir.path().join("fb-home"),
        config_file: dir.path().join("fb-home/config.toml"),
        db_file: dir.path().join("fb-home/flowbench.db"),
        worktrees_dir: dir.path().join("fb-home/worktrees"),
        artifacts_dir: dir.path().join("fb-home/artifacts"),
        logs_dir: dir.path().join("fb-home/logs"),
    };
    paths.ensure_dirs().unwrap();

    // Plant leftover trash directories to verify startup sweep cleans them
    let stale_wt_trash = paths.worktrees_dir.join(".trash/stale-wt");
    let stale_art_trash = paths.artifacts_dir.join(".trash/stale-art");
    fs::create_dir_all(&stale_wt_trash).unwrap();
    fs::write(stale_wt_trash.join("leftover.txt"), "old").unwrap();
    fs::create_dir_all(&stale_art_trash).unwrap();
    fs::write(stale_art_trash.join("old.log"), "old").unwrap();

    let store = Store::open(&paths.db_file).unwrap();
    store.set_scheduler_paused(true).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "fast-delete-demo".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 300,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            initial_sync_mode: InitialSyncMode::ImportAll,
            delivery_policy: flowbench_core::DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    );
    orch.start_background_loops().await;

    // Startup sweep removes leftover `.trash` entries asynchronously
    for _ in 0..100 {
        if !stale_wt_trash.exists() && !stale_art_trash.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!stale_wt_trash.exists());
    assert!(!stale_art_trash.exists());

    // Create a real worktree + artifact directory for a paused item
    let item = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Fast delete target".to_string()),
            description: "Verify staged async cleanup".to_string(),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();
    let wt_root = paths.worktrees_dir.join("octocat-fast-delete-demo");
    let wt_info = ensure_worktree_for_source(
        &local_repo,
        "main",
        &wt_root,
        &item.source_kind,
        item.external_number,
        &item.title,
        None,
        &flowbench_core::WorktreeBootstrapConfig::default(),
    )
    .await
    .unwrap();
    store
        .update_work_item_worktree(
            &item.id,
            &wt_info.worktree_path.to_string_lossy(),
            &wt_info.branch_name,
            Some(&wt_info.base_commit_sha),
            Some(&wt_info.head_commit_sha),
        )
        .unwrap();
    let art_dir = paths.artifacts_dir.join(item.id.replace('#', "_"));
    fs::create_dir_all(&art_dir).unwrap();
    fs::write(art_dir.join("raw_stdout.ndjson"), "log\n").unwrap();

    let deleted = orch.delete_work_item(&item.id).await.unwrap();
    assert_eq!(deleted.id, item.id);
    // Original paths disappear immediately upon return via atomic staging rename!
    assert!(!wt_info.worktree_path.exists());
    assert!(!art_dir.exists());

    // Background task finishes removing `.trash`, empty repo worktree parent, and local branch
    let branch_ref = format!("refs/heads/{}", wt_info.branch_name);
    let mut branch_gone = false;
    for _ in 0..150 {
        let out = tokio::process::Command::new("git")
            .args(["show-ref", "--verify", &branch_ref])
            .current_dir(&local_repo)
            .output()
            .await
            .unwrap();
        if !out.status.success()
            && !paths.worktrees_dir.join(".trash").exists()
            && !paths.artifacts_dir.join(".trash").exists()
        {
            branch_gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        branch_gone,
        "background delete cleanup did not finish removing branch and .trash"
    );
}

#[tokio::test]
async fn delete_work_item_and_batch_delete_reclaim_unreferenced_uploads_only() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let paths = FlowBenchPaths::resolve(Some(&dir.path().join("Application Support/FlowBench")));
    paths.ensure_dirs().unwrap();

    let store = Store::open(&paths.db_file).unwrap();
    store.set_scheduler_paused(true).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "upload-reclaim-demo".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 300,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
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

    let uploads = paths.uploads_dir();
    let tiny_png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];

    let img_only_a = build_stored_image_name(Some("only-a.png"), "png");
    let img_shared_active = build_stored_image_name(Some("shared-active.png"), "png");
    let img_shared_archived = build_stored_image_name(Some("shared-archived.png"), "png");
    let img_batch_shared = build_stored_image_name(Some("batch-shared.png"), "png");

    for name in [
        &img_only_a,
        &img_shared_active,
        &img_shared_archived,
        &img_batch_shared,
    ] {
        fs::write(uploads.join(name), tiny_png).unwrap();
    }

    let only_a_abs = fs::canonicalize(uploads.join(&img_only_a)).unwrap();
    let batch_abs = fs::canonicalize(uploads.join(&img_batch_shared)).unwrap();

    let task_a = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Task A".to_string()),
            description: format!(
                "![a](<{}>)\n![shared-active](/api/v1/uploads/{})\n![shared-archived](/api/v1/uploads/{})",
                only_a_abs.display(),
                img_shared_active,
                img_shared_archived,
            ),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();

    let task_b = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Task B".to_string()),
            description: format!("Still needs ![shared-active](/api/v1/uploads/{img_shared_active})"),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();

    let task_c = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Task C (archived)".to_string()),
            description: format!(
                "Archived task keeps ![shared-archived](/api/v1/uploads/{img_shared_archived})"
            ),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();
    store
        .update_work_item_delivery(&task_c.id, WorkItemStatus::Completed, None, None, "done")
        .unwrap();
    store.mark_work_item_archived(&task_c.id).unwrap();

    let task_d = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Task D".to_string()),
            description: format!("![batch](<{}>)", batch_abs.display()),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();
    let task_e = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Task E".to_string()),
            description: format!("![batch](/api/v1/uploads/{img_batch_shared})"),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();

    // 1. Deleting Task A removes only its exclusive image while keeping images still referenced
    //    by active Task B and archived Task C.
    orch.delete_work_item(&task_a.id).await.unwrap();
    for _ in 0..100 {
        if !uploads.join(&img_only_a).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        !uploads.join(&img_only_a).exists(),
        "exclusive image of deleted task should be reclaimed"
    );
    assert!(
        uploads.join(&img_shared_active).exists(),
        "image still referenced by active Task B must be kept"
    );
    assert!(
        uploads.join(&img_shared_archived).exists(),
        "image still referenced by archived Task C must be kept"
    );

    // 2. Deleting Task B now frees `img_shared_active`.
    orch.delete_work_item(&task_b.id).await.unwrap();
    for _ in 0..100 {
        if !uploads.join(&img_shared_active).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!uploads.join(&img_shared_active).exists());

    // 3. Batch-deleting Task D and Task E together frees their mutually shared image.
    orch.delete_work_items(&[task_d.id.clone(), task_e.id.clone()])
        .await
        .unwrap();
    for _ in 0..100 {
        if !uploads.join(&img_batch_shared).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!uploads.join(&img_batch_shared).exists());
    assert!(uploads.join(&img_shared_archived).exists());
}

#[tokio::test]
async fn gc_orphan_uploads_reaps_only_old_unreferenced_uploads_and_respects_grace_period() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let paths = FlowBenchPaths::resolve(Some(&dir.path().join("fb-home")));
    paths.ensure_dirs().unwrap();

    let store = Store::open(&paths.db_file).unwrap();
    store.set_scheduler_paused(true).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "upload-gc-demo".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 300,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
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

    let uploads = paths.uploads_dir();
    let tiny_png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 9, 8, 7, 6];
    let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 60 * 60);

    let old_orphan = build_stored_image_name(Some("old-orphan.png"), "png");
    let recent_orphan = build_stored_image_name(Some("recent-orphan.png"), "png");
    let old_active_ref = build_stored_image_name(Some("old-active.png"), "png");
    let old_archived_ref = build_stored_image_name(Some("old-archived.png"), "png");

    for name in [&old_orphan, &old_active_ref, &old_archived_ref] {
        let p = uploads.join(name);
        fs::write(&p, tiny_png).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(two_hours_ago)
            .unwrap();
    }
    fs::write(uploads.join(&recent_orphan), tiny_png).unwrap();

    // Non-upload entries that GC must never remove.
    let ds_store = uploads.join(".DS_Store");
    fs::write(&ds_store, b"meta").unwrap();
    let custom_subdir = uploads.join("custom-dir");
    fs::create_dir_all(&custom_subdir).unwrap();
    let outside_secret = dir.path().join("outside-secret.png");
    fs::write(&outside_secret, tiny_png).unwrap();
    #[cfg(unix)]
    let symlink_name = {
        let name = build_stored_image_name(Some("symlink.png"), "png");
        std::os::unix::fs::symlink(&outside_secret, uploads.join(&name)).unwrap();
        name
    };

    let active_abs = fs::canonicalize(uploads.join(&old_active_ref)).unwrap();
    orch.enqueue_problem(CreateProblemRequest {
        repo: repo.id.clone(),
        title: Some("Active with old image".to_string()),
        description: format!("![active](<{}>)", active_abs.display()),
        labels: vec![],
        author: None,
    })
    .await
    .unwrap();

    let archived_item = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Archived with old image".to_string()),
            description: format!("![archived](/api/v1/uploads/{old_archived_ref})"),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();
    store
        .update_work_item_delivery(
            &archived_item.id,
            WorkItemStatus::Completed,
            None,
            None,
            "done",
        )
        .unwrap();
    store.mark_work_item_archived(&archived_item.id).unwrap();

    // Run GC with default 1-hour grace period.
    let report = orch
        .gc_orphan_uploads(DEFAULT_ORPHAN_UPLOAD_GRACE_PERIOD)
        .await
        .unwrap();
    assert!(report.errors.is_empty(), "unexpected errors: {:?}", report.errors);
    assert_eq!(report.scanned_files, 4);
    assert_eq!(report.referenced_files, 2);
    assert_eq!(report.skipped_recent_files, 1);
    assert_eq!(report.deleted_files, vec![old_orphan.clone()]);
    assert_eq!(report.reclaimed_bytes, tiny_png.len() as u64);
    #[cfg(unix)]
    assert_eq!(report.skipped_non_upload_entries, 3);
    #[cfg(not(unix))]
    assert_eq!(report.skipped_non_upload_entries, 2);

    assert!(!uploads.join(&old_orphan).exists());
    assert!(uploads.join(&recent_orphan).exists());
    assert!(uploads.join(&old_active_ref).exists());
    assert!(uploads.join(&old_archived_ref).exists());
    assert!(ds_store.exists());
    assert!(custom_subdir.is_dir());
    assert!(outside_secret.exists());
    #[cfg(unix)]
    assert!(uploads.join(&symlink_name).symlink_metadata().is_ok());

    // Running GC with zero grace period reaps the remaining recent orphan too.
    let immediate = orch.gc_orphan_uploads(Duration::ZERO).await.unwrap();
    assert_eq!(immediate.deleted_files, vec![recent_orphan.clone()]);
    assert!(!uploads.join(&recent_orphan).exists());
    assert!(uploads.join(&old_active_ref).exists());
    assert!(uploads.join(&old_archived_ref).exists());
}

#[test]
fn next_daily_run_at_computes_5am_schedule_accurately() {
    let tz = FixedOffset::east_opt(8 * 3600).unwrap();

    // Before 05:00 -> same day 05:00:00
    let before = tz.with_ymd_and_hms(2026, 12, 29, 4, 59, 59).unwrap();
    assert_eq!(
        next_daily_run_at(before, ORPHAN_UPLOAD_GC_HOUR, ORPHAN_UPLOAD_GC_MINUTE),
        tz.with_ymd_and_hms(2026, 12, 29, 5, 0, 0).unwrap()
    );

    // Exactly 05:00:00 -> next day 05:00:00 (must not double-fire)
    let exact = tz.with_ymd_and_hms(2026, 12, 29, 5, 0, 0).unwrap();
    assert_eq!(
        next_daily_run_at(exact, ORPHAN_UPLOAD_GC_HOUR, ORPHAN_UPLOAD_GC_MINUTE),
        tz.with_ymd_and_hms(2026, 12, 30, 5, 0, 0).unwrap()
    );

    // Evening 21:32:18 -> next day 05:00:00
    let evening = tz.with_ymd_and_hms(2026, 12, 29, 21, 32, 18).unwrap();
    assert_eq!(
        next_daily_run_at(evening, ORPHAN_UPLOAD_GC_HOUR, ORPHAN_UPLOAD_GC_MINUTE),
        tz.with_ymd_and_hms(2026, 12, 30, 5, 0, 0).unwrap()
    );

    // Year rollover Dec 31 23:59:59 -> Jan 1 05:00:00 next year
    let year_end = tz.with_ymd_and_hms(2026, 12, 31, 23, 59, 59).unwrap();
    assert_eq!(
        next_daily_run_at(year_end, ORPHAN_UPLOAD_GC_HOUR, ORPHAN_UPLOAD_GC_MINUTE),
        tz.with_ymd_and_hms(2027, 1, 1, 5, 0, 0).unwrap()
    );
}

#[tokio::test]
async fn implement_mid_stage_three_agent_rate_limit_failover_preserves_session_handoff_and_worktree_edits()
{
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let fb_home = dir.path().join("fb-home");
    let paths = FlowBenchPaths::resolve(Some(&fb_home));
    paths.ensure_dirs().unwrap();

    let call_log = dir.path().join("agent_calls.log");
    let prompt_log_2 = dir.path().join("prompt_agent2.txt");
    let prompt_log_3 = dir.path().join("prompt_agent3.txt");
    let future_reset = (Utc::now() + chrono::Duration::hours(2)).timestamp();

    // Agent #1 (Claude): does partial Implement work (writes file + emits progress/tool_use),
    // then hits Claude 5-hour rate limit!
    let agent1_script = dir.path().join("agent1_claude_rl.sh");
    flowbench_testkit::scripts::write_executable_script(
        &agent1_script,
        &format!(
            r#"#!/bin/sh
cat > /dev/null
echo "agent1:$FLOWBENCH_STAGE" >> "{call_log}"
if [ "$FLOWBENCH_STAGE" = "implement" ]; then
  echo "partial-from-claude" > partial_from_claude.txt
  printf '%s\n' '{{"type":"system","subtype":"init","session_id":"claude-s1"}}'
  printf '%s\n' '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"[FLOWBENCH_PROGRESS] {{\"percent\": 40, \"step\": \"写入核心文件\"}}\n已完成 partial_from_claude.txt 的首阶段代码实现，下一步需要补充 Codex 部分的校验与提交。"}},{{"type":"tool_use","name":"Write","input":{{"file_path":"partial_from_claude.txt"}}}}]}}}}'
  printf '%s\n' '{{"type":"rate_limit_event","rate_limit_info":{{"status":"rejected","resetsAt":{future_reset},"rateLimitType":"five_hour"}}}}'
  printf '%s\n' '{{"type":"result","is_error":true,"api_error_status":429,"api_error":"usage_limit_reached","api_error_type":"rate_limit_error","result":"You'\''ve hit your 5-hour limit · resets 6am (Asia/Singapore)"}}'
  exit 1
fi
printf '%s\n' '{{"type":"result","session_id":"claude-ok","structured_output":{{"decision":"proceed","category":"bug","priority":"p1","confidence":0.95,"summary":"ok","root_cause":"rc","affected_files":["app.txt"],"reproduction_steps":[],"risks_and_edge_cases":[],"recommended_approach":"fix","blockers":[]}}}}'
"#,
            call_log = call_log.display(),
            future_reset = future_reset
        ),
    );

    // Agent #2 (Codex): verifies Claude's partial edit & handoff prompt exist, writes a second
    // file, emits progress, then hits Codex usage limit!
    let agent2_script = dir.path().join("agent2_codex_rl.sh");
    flowbench_testkit::scripts::write_executable_script(
        &agent2_script,
        &format!(
            r#"#!/bin/sh
PROMPT=$(cat)
printf '%s' "$PROMPT" > "{prompt_log_2}"
echo "agent2:$FLOWBENCH_STAGE" >> "{call_log}"
if [ ! -f partial_from_claude.txt ]; then
  echo "missing partial_from_claude.txt" >&2
  exit 2
fi
echo "partial-from-codex" > partial_from_codex.txt
printf '%s\n' '{{"type":"thread.started","thread_id":"codex-t2"}}'
printf '%s\n' '{{"type":"item.completed","item":{{"type":"agent_message","text":"[FLOWBENCH_PROGRESS] {{\"percent\": 75, \"step\": \"接力补充第二部分\"}}\n已核对 partial_from_claude.txt 并新增 partial_from_codex.txt，准备运行测试。"}}}}'
printf '%s\n' '{{"type":"item.completed","item":{{"type":"file_change","changes":[{{"kind":"add","path":"partial_from_codex.txt"}}]}}}}'
printf '%s\n' '{{"type":"turn.failed","error":{{"code":429,"message":"HTTP 429 usage_limit_reached: try again in 30 minutes"}}}}'
exit 1
"#,
            prompt_log_2 = prompt_log_2.display(),
            call_log = call_log.display()
        ),
    );

    // Agent #3 (Agy): receives prompt via `--print <prompt>`, verifies BOTH earlier partial files
    // exist in the worktree, finishes cleanly and returns valid Implement JSON!
    let agent3_script = dir.path().join("agent3_agy_ok.sh");
    flowbench_testkit::scripts::write_executable_script(
        &agent3_script,
        &format!(
            r#"#!/bin/sh
PROMPT=""
while [ $# -gt 0 ]; do
  if [ "$1" = "--print" ]; then
    shift
    PROMPT="$1"
  fi
  shift
done
printf '%s' "$PROMPT" > "{prompt_log_3}"
echo "agent3:$FLOWBENCH_STAGE" >> "{call_log}"
if [ ! -f partial_from_claude.txt ] || [ ! -f partial_from_codex.txt ]; then
  echo "missing prior worktree edits" >&2
  exit 2
fi
echo "finished-by-agy" > finished_by_agy.txt
git add partial_from_claude.txt partial_from_codex.txt finished_by_agy.txt
git commit -q -m "feat: complete 3-agent handoff"
printf '%s\n' '{{"event":"result","result":{{"conversation_id":"agy-c3","status":"SUCCESS","response":"done","structured_output":{{"status":"completed","summary":"completed after 3-agent relay","changed_files":["partial_from_claude.txt","partial_from_codex.txt","finished_by_agy.txt"],"commits":["feat: complete 3-agent handoff"],"tests_run":[],"blockers":[]}}}}}}'
"#,
            prompt_log_3 = prompt_log_3.display(),
            call_log = call_log.display()
        ),
    );

    let store = Store::open(&paths.db_file).unwrap();
    let mut pipeline = test_pipeline_with_fake_agent(&agent1_script);
    pipeline.analysis.enabled = false;
    pipeline.plan.enabled = false;
    pipeline.verify.enabled = false;
    pipeline.implement.spec = StageAgentSpec {
        agent: AgentKind::Claude,
        binary_override: Some(agent1_script.clone()),
        model: Some("claude-opus-5-6".to_string()),
        thinking_level: ThinkingLevel::High,
        permission_mode: PermissionMode::WorkspaceWrite,
        session_strategy: SessionStrategy::Fresh,
        timeout_secs: 60,
        max_budget_usd: None,
        extra_args: vec![],
        custom_command_template: None,
    };
    pipeline.implement.fallback_specs = vec![
        StageAgentSpec {
            agent: AgentKind::Codex,
            binary_override: Some(agent2_script.clone()),
            model: Some("gpt-5.4".to_string()),
            thinking_level: ThinkingLevel::High,
            permission_mode: PermissionMode::WorkspaceWrite,
            session_strategy: SessionStrategy::Fresh,
            timeout_secs: 60,
            max_budget_usd: None,
            extra_args: vec![],
            custom_command_template: None,
        },
        StageAgentSpec {
            agent: AgentKind::Agy,
            binary_override: Some(agent3_script.clone()),
            model: Some("gemini-4-neon".to_string()),
            thinking_level: ThinkingLevel::High,
            permission_mode: PermissionMode::WorkspaceWrite,
            session_strategy: SessionStrategy::Fresh,
            timeout_secs: 60,
            max_budget_usd: None,
            extra_args: vec![],
            custom_command_template: None,
        },
    ];
    store.set_pipeline_config(&pipeline).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "acme".into(),
            name: "relay".into(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().into(),
            default_branch: "main".into(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 60,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.into(),
            initial_sync_mode: InitialSyncMode::ImportAll,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let orch = Orchestrator::new(store.clone(), paths.clone(), GitHubClient::new("http://127.0.0.1:9"));
    let item = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Three-agent relay test".into()),
            description: "Verify 3-agent failover with mid-stage handoff".into(),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();

    orch.dispatch_pending().await;
    let done = wait_for_status(&store, &item.id, WorkItemStatus::AwaitingApproval, 15).await;
    assert_eq!(done.status, WorkItemStatus::AwaitingApproval);

    // All 3 agents ran in order
    let calls = fs::read_to_string(&call_log).unwrap();
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        vec!["agent1:implement", "agent2:implement", "agent3:implement"]
    );

    // Agent #2 prompt included Agent #1's handoff transcript and partial file in git status
    let p2 = fs::read_to_string(&prompt_log_2).unwrap();
    assert!(p2.contains("FlowBench 跨 Agent 限额接力上下文"), "{p2}");
    assert!(p2.contains("handoff_transcript.md"), "{p2}");
    assert!(p2.contains("partial_from_claude.txt"), "{p2}");

    // Agent #3 prompt included BOTH Agent #1 and Agent #2's handoff transcripts + worktree files
    let p3 = fs::read_to_string(&prompt_log_3).unwrap();
    assert!(p3.contains("partial_from_claude.txt"), "{p3}");
    assert!(p3.contains("partial_from_codex.txt"), "{p3}");
    assert!(p3.matches("handoff_transcript.md").count() >= 2, "{p3}");

    // Stage runs reflect 2 rate-limited failures followed by 1 success
    let runs = store.list_stage_runs(&item.id).unwrap();
    assert_eq!(runs.len(), 3);
    assert!(runs[0].rate_limited);
    assert_eq!(runs[0].agent_kind, AgentKind::Claude);
    assert!(runs[1].rate_limited);
    assert_eq!(runs[1].agent_kind, AgentKind::Codex);
    assert!(!runs[2].rate_limited);
    assert_eq!(runs[2].agent_kind, AgentKind::Agy);
    assert_eq!(runs[2].status, StageRunStatus::Succeeded);

    // Both Agent #1 and Agent #2 are recorded in active cooldowns
    let cooldowns = store.list_active_agent_cooldowns(Utc::now()).unwrap();
    assert_eq!(cooldowns.len(), 2);
}

#[tokio::test]
async fn non_rate_limit_failure_never_triggers_agent_failover() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let fb_home = dir.path().join("fb-home");
    let paths = FlowBenchPaths::resolve(Some(&fb_home));
    paths.ensure_dirs().unwrap();

    let call_log = dir.path().join("calls.log");
    let agent1_crash = dir.path().join("agent1_crash.sh");
    flowbench_testkit::scripts::write_executable_script(
        &agent1_crash,
        &format!(
            r#"#!/bin/sh
cat > /dev/null
echo "agent1" >> "{call_log}"
echo "unexpected syntax error in project" >&2
exit 1
"#,
            call_log = call_log.display()
        ),
    );
    let agent2_unused = dir.path().join("agent2_unused.sh");
    flowbench_testkit::scripts::write_executable_script(
        &agent2_unused,
        &format!(
            r#"#!/bin/sh
echo "agent2" >> "{call_log}"
exit 0
"#,
            call_log = call_log.display()
        ),
    );

    let store = Store::open(&paths.db_file).unwrap();
    let mut pipeline = test_pipeline_with_fake_agent(&agent1_crash);
    pipeline.plan.enabled = false;
    pipeline.implement.enabled = false;
    pipeline.verify.enabled = false;
    pipeline.analysis.fallback_specs = vec![StageAgentSpec {
        agent: AgentKind::Claude,
        binary_override: Some(agent2_unused),
        model: Some("claude-sonnet-5-6".into()),
        thinking_level: ThinkingLevel::High,
        permission_mode: PermissionMode::ReadOnly,
        session_strategy: SessionStrategy::Fresh,
        timeout_secs: 60,
        max_budget_usd: None,
        extra_args: vec![],
        custom_command_template: None,
    }];
    store.set_pipeline_config(&pipeline).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "acme".into(),
            name: "no-failover".into(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().into(),
            default_branch: "main".into(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 60,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.into(),
            initial_sync_mode: InitialSyncMode::ImportAll,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let orch = Orchestrator::new(store.clone(), paths.clone(), GitHubClient::new("http://127.0.0.1:9"));
    let item = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Non-rate-limit crash".into()),
            description: "Should pause for decision without switching agent".into(),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();

    orch.dispatch_pending().await;
    let paused = wait_for_status(&store, &item.id, WorkItemStatus::PausedForDecision, 10).await;
    assert_eq!(paused.status, WorkItemStatus::PausedForDecision);

    let calls = fs::read_to_string(&call_log).unwrap();
    assert_eq!(calls.lines().collect::<Vec<_>>(), vec!["agent1"]);
    assert!(store.list_active_agent_cooldowns(Utc::now()).unwrap().is_empty());
}

#[tokio::test]
async fn all_candidates_rate_limited_enters_waiting_quota_and_auto_wakes_when_cooldown_expires() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let fb_home = dir.path().join("fb-home");
    let paths = FlowBenchPaths::resolve(Some(&fb_home));
    paths.ensure_dirs().unwrap();

    let marker = dir.path().join("agent1_succeeded_after_wait");
    // Fails with a 2-second rate limit on first invocation, succeeds on second!
    let agent1_script = dir.path().join("agent1_short_rl.sh");
    flowbench_testkit::scripts::write_executable_script(
        &agent1_script,
        &format!(
            r#"#!/bin/sh
cat > /dev/null
if [ ! -f "{marker}" ]; then
  touch "{marker}"
  RESET_TS=$(( $(date +%s) + 2 ))
  printf '%s\n' "{{\"type\":\"rate_limit_event\",\"rate_limit_info\":{{\"status\":\"rejected\",\"resetsAt\":$RESET_TS,\"rateLimitType\":\"five_hour\"}}}}"
  printf '%s\n' '{{"type":"result","is_error":true,"api_error_status":429,"api_error":"usage_limit_reached","result":"You'\''ve hit your 5-hour limit"}}'
  exit 1
fi
printf '%s\n' '{{"type":"result","session_id":"claude-recovered","structured_output":{{"decision":"proceed","category":"bug","priority":"p1","confidence":0.95,"summary":"recovered after wait","root_cause":"rc","affected_files":["app.txt"],"reproduction_steps":[],"risks_and_edge_cases":[],"recommended_approach":"fix","blockers":[]}}}}'
"#,
            marker = marker.display()
        ),
    );

    let agent2_script = dir.path().join("agent2_also_rl.sh");
    flowbench_testkit::scripts::write_executable_script(
        &agent2_script,
        r#"#!/bin/sh
cat > /dev/null
printf '%s\n' '{"type":"turn.failed","error":{"code":429,"message":"HTTP 429 rate_limit_exceeded: retry after 600s"}}'
exit 1
"#,
    );

    let store = Store::open(&paths.db_file).unwrap();
    let mut pipeline = test_pipeline_with_fake_agent(&agent1_script);
    pipeline.plan.enabled = false;
    pipeline.implement.enabled = false;
    pipeline.verify.enabled = false;
    pipeline.analysis.spec.agent = AgentKind::Claude;
    pipeline.analysis.spec.model = Some("claude-opus-5-6".into());
    pipeline.analysis.fallback_specs = vec![StageAgentSpec {
        agent: AgentKind::Codex,
        binary_override: Some(agent2_script),
        model: Some("gpt-5.4".into()),
        thinking_level: ThinkingLevel::High,
        permission_mode: PermissionMode::ReadOnly,
        session_strategy: SessionStrategy::Fresh,
        timeout_secs: 60,
        max_budget_usd: None,
        extra_args: vec![],
        custom_command_template: None,
    }];
    store.set_pipeline_config(&pipeline).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "acme".into(),
            name: "auto-wake".into(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().into(),
            default_branch: "main".into(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 60,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.into(),
            initial_sync_mode: InitialSyncMode::ImportAll,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let orch = Orchestrator::new(store.clone(), paths.clone(), GitHubClient::new("http://127.0.0.1:9"));
    let item = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Waiting quota auto wakeup".into()),
            description: "Should enter waiting_quota then auto-wake when reset arrives".into(),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();

    orch.dispatch_pending().await;
    let waiting = wait_for_status(&store, &item.id, WorkItemStatus::WaitingQuota, 10).await;
    assert_eq!(waiting.status, WorkItemStatus::WaitingQuota);
    assert!(waiting.quota_wait_until.is_some());

    // Wait for the 2-second cooldown to expire, then run dispatcher tick -> automatically wakes & finishes!
    tokio::time::sleep(Duration::from_secs(3)).await;
    orch.dispatch_pending().await;
    let done = wait_for_status(&store, &item.id, WorkItemStatus::AwaitingApproval, 10).await;
    assert_eq!(done.status, WorkItemStatus::AwaitingApproval);
    assert!(done.quota_wait_until.is_none());
}

#[tokio::test]
async fn auto_rebase_squashes_multi_commit_task_and_integrate_timeout_recommends_rerun() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let paths = FlowBenchPaths::resolve(Some(&dir.path().join("fb-home")));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();

    let marker_dir = dir.path().join("markers");
    fs::create_dir_all(&marker_dir).unwrap();
    let script_path = dir.path().join("multi-commit-agent.sh");
    let script = format!(
        r#"#!/bin/sh
set -e
PROMPT="$(cat)"
MARKERS="{markers}"

case "$FLOWBENCH_STAGE" in
  analysis)
    printf '%s\n' '{{"type":"result","structured_output":{{"decision":"proceed","category":"bug","priority":"p1","summary":"analysis","root_cause":"root","affected_files":["app.txt"],"acceptance_criteria":["ok"],"blockers":[]}},"usage":{{"input_tokens":50,"output_tokens":20}},"total_cost_usd":0.01}}'
    ;;
  plan)
    printf '%s\n' '{{"type":"result","structured_output":{{"plan_summary":"plan","file_changes":[{{"path":"app.txt","action":"modify","summary":"edit"}}],"test_plan":[],"verification_commands":["cat app.txt"],"rollback_and_risk_notes":[],"blockers":[]}},"usage":{{"input_tokens":50,"output_tokens":20}},"total_cost_usd":0.01}}'
    ;;
  implement)
    printf "%s" "$PROMPT" | grep -q "单 Commit 约束" || {{ echo "missing single-commit instruction in implement prompt" >&2; exit 3; }}
    # Intentionally create a separate commit each time to test the integration squash safeguard
    if [ ! -f "$MARKERS/impl-round-1" ]; then
      touch "$MARKERS/impl-round-1"
      echo "primary impl" >> app.txt
      git add app.txt
      git commit -q -m "fix(downloads): primary single commit message"
    else
      echo "fix loop patch" >> app.txt
      git add app.txt
      git commit -q -m "fix(downloads): follow-up patch from verify"
    fi
    SHA="$(git rev-parse HEAD)"
    printf '%s\n' "{{\"type\":\"result\",\"structured_output\":{{\"status\":\"completed\",\"summary\":\"implemented\",\"changed_files\":[\"app.txt\"],\"tests_added_or_updated\":[],\"commands_executed\":[],\"commit_sha\":\"$SHA\",\"notes_for_reviewer\":\"ok\",\"blockers\":[]}},\"usage\":{{\"input_tokens\":80,\"output_tokens\":30}},\"total_cost_usd\":0.01}}"
    ;;
  verify)
    if [ ! -f "$MARKERS/verify-requested-changes" ]; then
      touch "$MARKERS/verify-requested-changes"
      printf '%s\n' '{{"type":"result","structured_output":{{"verdict":"request_changes","summary":"Need edge case","checks":[{{"name":"smoke","command":"cat app.txt","passed":false,"output_excerpt":"missing"}}],"blocking_issues":[{{"severity":"high","file":"app.txt","line":1,"issue":"missing edge case","suggestion":"add second line"}}],"non_blocking_notes":[],"draft_pr":null,"draft_issue_reply_markdown":null,"blockers":[]}},"usage":{{"input_tokens":50,"output_tokens":20}},"total_cost_usd":0.01}}'
    else
      printf '%s\n' '{{"type":"result","structured_output":{{"verdict":"approve","summary":"looks good","checks":[{{"name":"smoke","command":"cat app.txt","passed":true,"output_excerpt":"ok"}}],"blocking_issues":[],"non_blocking_notes":[],"draft_pr":null,"draft_issue_reply_markdown":null,"blockers":[]}},"usage":{{"input_tokens":50,"output_tokens":20}},"total_cost_usd":0.01}}'
    fi
    ;;
  integrate)
    if [ ! -f "$MARKERS/integrate-timed-out-once" ]; then
      printf "%s" "$PROMPT" | grep -q "已将本分支原有的 2 个提交压缩为 1 个提交" || {{ echo "missing squash context in integrate prompt" >&2; exit 4; }}
      touch "$MARKERS/integrate-timed-out-once"
      sleep 6
    fi
    # Simulate an Integrate agent unexpectedly creating an extra tweak commit on top of the squashed commit
    echo "integrate tweak" >> app.txt
    git add app.txt
    git commit -q -m "chore: extra integrate tweak"
    printf '%s\n' '{{"type":"result","structured_output":{{"verdict":"approve","summary":"integrated cleanly","conflicts_resolved":[],"checks":[{{"name":"smoke","command":"cat app.txt","passed":true,"output_excerpt":"ok"}}],"blocking_issues":[],"blockers":[]}},"usage":{{"input_tokens":50,"output_tokens":20}},"total_cost_usd":0.01}}'
    ;;
esac
"#,
        markers = marker_dir.display()
    );
    flowbench_testkit::scripts::write_executable_script(&script_path, &script);

    let mut cfg = test_pipeline_with_fake_agent(&script_path);
    cfg.integrate.spec.timeout_secs = 2;
    cfg.integration_policy = flowbench_core::IntegrationPolicy {
        auto_mode: flowbench_core::AutoIntegrationMode::Rebase,
        auto_push_default_branch: false,
        auto_cleanup_after_merge: true,
        squash_commits: true,
    };
    store.set_pipeline_config(&cfg).unwrap();

    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "acme".into(),
            name: "single-commit-demo".into(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().into(),
            default_branch: "main".into(),
            worktree_root: None,
            enabled: false,
            poll_interval_secs: 300,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.into(),
            initial_sync_mode: InitialSyncMode::NewOnly,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let main_before = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "main"])
            .current_dir(&local_repo)
            .output()
            .await
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_secs(1));
    orch.start_background_loops().await;

    let item = orch
        .enqueue_problem(CreateProblemRequest {
            repo: repo.id.clone(),
            title: Some("Ensure single commit landing".into()),
            description: "Should collapse fix-loop commits and recommend rerun on integrate timeout".into(),
            labels: vec![],
            author: None,
        })
        .await
        .unwrap();

    // First Integrate attempt times out -> MUST raise runtime blocker recommending opt-rerun-integrate!
    let paused = wait_for_status(&store, &item.id, WorkItemStatus::PausedForDecision, 30).await;
    assert_eq!(paused.current_stage.as_deref(), Some("integrate"));
    let blockers = store.list_blockers(&item.id, true).unwrap();
    assert_eq!(blockers.len(), 1);
    assert_eq!(blockers[0].local_key, "blk-integrate-ops-runtime-1");
    assert_eq!(
        blockers[0].recommended_option_id.as_deref(),
        Some("opt-rerun-integrate")
    );

    // Raise Integrate timeout and submit recommended option -> reruns Integrate directly without back-to-implement
    cfg.integrate.spec.timeout_secs = 30;
    store.set_pipeline_config(&cfg).unwrap();
    orch.submit_decisions(
        &item.id,
        SubmitDecisionsRequest {
            decisions: vec![BlockerDecisionInput {
                blocker_id: blockers[0].id.clone(),
                selected_option_id: Some("opt-rerun-integrate".to_string()),
                custom_instruction: None,
            }],
            resume_target_override: None,
        },
    )
    .await
    .unwrap();

    let done = wait_for_status(&store, &item.id, WorkItemStatus::Completed, 30).await;
    assert_eq!(done.status, WorkItemStatus::Completed);

    // Implement MUST only have run twice (initial + verify fix-loop), NOT a 3rd time!
    let impl_runs: Vec<_> = store
        .list_stage_runs(&item.id)
        .unwrap()
        .into_iter()
        .filter(|r| r.stage == StageKind::Implement)
        .collect();
    assert_eq!(impl_runs.len(), 2);

    // main MUST have strictly ONE commit above main_before containing ALL edits!
    let count_out = String::from_utf8(
        Command::new("git")
            .args(["rev-list", "--count", &format!("{main_before}..main")])
            .current_dir(&local_repo)
            .output()
            .await
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(count_out.trim(), "1");

    let commits = orch.get_work_item_commits(&item.id).await.unwrap();
    assert_eq!(commits.merged_into.as_deref(), Some("main"));
    assert_eq!(commits.commits.len(), 1);
    assert_eq!(
        commits.commits[0].subject,
        "fix(downloads): primary single commit message"
    );

    let app_txt = fs::read_to_string(local_repo.join("app.txt")).unwrap();
    assert!(app_txt.contains("primary impl"), "{app_txt}");
    assert!(app_txt.contains("fix loop patch"), "{app_txt}");
    assert!(app_txt.contains("integrate tweak"), "{app_txt}");
}

#[tokio::test]
async fn picking_an_option_that_needs_outside_help_waits_unless_told_to_go_on() {
    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    // No background loops: tasks stay where the decision puts them.
    let orch = Orchestrator::new(
        store.clone(),
        paths,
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
            issue_filter_query: "is:issue state:open".to_string(),
            initial_sync_mode: InitialSyncMode::ImportAll,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap();

    let option = |id: &str, external_assist: Option<ExternalAssist>| BlockerOption {
        id: id.to_string(),
        label: format!("方案 {id}"),
        effect: String::new(),
        description: String::new(),
        pros: vec![],
        cons: vec![],
        effort: EffortRiskLevel::Medium,
        risk: EffortRiskLevel::Low,
        external_assist,
    };
    let blocked_item = |number: i64| {
        let (item, _) = store
            .upsert_discovered_issue(
                UpsertIssueInput {
                    repo_id: repo.id.clone(),
                    external_number: number,
                    title: "官方帖被过滤".to_string(),
                    body: "Body".to_string(),
                    author: "qa".to_string(),
                    assignees: vec![],
                    labels: vec![],
                    html_url: format!("https://github.com/octocat/demo/issues/{number}"),
                    source_state: "open".to_string(),
                    source_updated_at: "2026-12-29T06:00:00Z".to_string(),
                },
                WorkItemStatus::Queued,
                "queued",
            )
            .unwrap();
        let blockers = store
            .create_blockers(
                &item.id,
                None,
                "analysis",
                &[BlockerSpec {
                    id: "attribution".to_string(),
                    category: BlockerCategory::Architecture,
                    severity: BlockerSeverity::Blocking,
                    title: "官方帖缺少 Mac 归属".to_string(),
                    brief: String::new(),
                    context: String::new(),
                    impact: String::new(),
                    resume_target: ResumeTarget::NextStageWithDecision,
                    recommended_option_id: Some("backend".to_string()),
                    recommendation_reason: None,
                    options: vec![
                        option(
                            "backend",
                            Some(ExternalAssist {
                                party: "社区后端".to_string(),
                                request: "补齐 Mac 归属".to_string(),
                                ..Default::default()
                            }),
                        ),
                        option("client", None),
                    ],
                    allow_custom_input: true,
                }],
            )
            .unwrap();
        store
            .update_work_item_state(
                &item.id,
                WorkItemStatus::PausedForDecision,
                Some("analysis"),
                25,
                "分析遇到卡点",
            )
            .unwrap();
        (item.id, blockers[0].id.clone())
    };
    let pick = |blocker_id: &str, option: &str, go_on: Option<ResumeTarget>| {
        SubmitDecisionsRequest {
            decisions: vec![BlockerDecisionInput {
                blocker_id: blocker_id.to_string(),
                selected_option_id: Some(option.to_string()),
                custom_instruction: None,
            }],
            resume_target_override: go_on,
        }
    };

    // The decision is kept and the task waits, although the blocker asked for the next stage.
    let (id, blocker) = blocked_item(1);
    let waiting = orch
        .submit_decisions(&id, pick(&blocker, "backend", None))
        .await
        .unwrap();
    assert_eq!(waiting.status, WorkItemStatus::WaitingExternal);
    assert_eq!(
        waiting.waiting_external_note.as_deref(),
        Some("社区后端：官方帖缺少 Mac 归属")
    );
    let kept = &store.list_blockers(&id, false).unwrap()[0];
    assert_eq!(kept.status.as_str(), "resolved");
    assert_eq!(kept.selected_option_id.as_deref(), Some("backend"));

    // The reply restarts the stage that asked, with both the decision and the reply.
    let resumed = orch
        .retry_work_item(&id, None, Some("后端已补齐归属".to_string()))
        .await
        .unwrap();
    assert_eq!(resumed.status, WorkItemStatus::Queued);
    assert_eq!(resumed.current_stage.as_deref(), Some("analysis"));
    let handed_over =
        flowbench_core::format_user_decisions_markdown(&store.list_blockers(&id, false).unwrap());
    assert!(handed_over.contains("补齐 Mac 归属"), "{handed_over}");
    assert!(handed_over.contains("后端已补齐归属"), "{handed_over}");

    // Naming where to continue goes on without waiting, and says so to the next stage.
    let (id, blocker) = blocked_item(2);
    let going_on = orch
        .submit_decisions(
            &id,
            pick(&blocker, "backend", Some(ResumeTarget::NextStageWithDecision)),
        )
        .await
        .unwrap();
    assert_eq!(going_on.status, WorkItemStatus::Queued);
    assert_eq!(going_on.current_stage.as_deref(), Some("plan"));
    assert_eq!(
        store.list_blockers(&id, false).unwrap()[0]
            .custom_instruction
            .as_deref(),
        Some("不等待外部协助，直接继续")
    );

    // Options that need nobody else go on as before.
    let (id, blocker) = blocked_item(3);
    let independent = orch
        .submit_decisions(&id, pick(&blocker, "client", None))
        .await
        .unwrap();
    assert_eq!(independent.status, WorkItemStatus::Queued);
    assert_eq!(independent.current_stage.as_deref(), Some("plan"));
}

#[tokio::test]
async fn problems_outside_the_repository_wait_for_the_handover_or_ask_when_unsure() {
    let dir = tempfile::tempdir().unwrap();
    let local_repo = create_temp_git_repo(dir.path()).await;
    let fake_agy = dir.path().join("fake_agy_out_of_scope.sh");
    // #1 says everything that has to be forwarded, #2 leaves out the evidence.
    let script = r#"#!/usr/bin/env bash
set -euo pipefail
PROMPT_ARG=""
while [ $# -gt 0 ]; do
  case "$1" in
    --print) PROMPT_ARG="$2"; shift 2 ;;
    *) shift ;;
  esac
done
SID="agy-conv-${FLOWBENCH_ISSUE_NUMBER}"
printf '{"event":"init","conversation_id":"%s","init":{"model":"gemini-4-neon"}}\n' "$SID"
case "$FLOWBENCH_STAGE" in
  analysis)
    EVIDENCE="后台发布页没有展示端选项"
    [ "$FLOWBENCH_ISSUE_NUMBER" = "2" ] && EVIDENCE=""
    cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"ok","structured_output":{"decision":"out_of_scope","category":"feature","priority":"p2","confidence":0.95,"summary":"问题在社区后台","root_cause":"本仓库没有后台代码","affected_files":[],"external_handling":{"party":"社区后台团队","request":"发布页增加展示端选择","evidence":"${EVIDENCE}","done_when":"发布时可以选择展示端"},"blockers":[]},"usage":{"input_tokens":10,"output_tokens":10}}}
EOF
    ;;
  plan)
    grep -q "opt-continue" <<<"$PROMPT_ARG" || { echo "missing decision in Plan prompt" >&2; exit 7; }
    cat <<EOF
{"event":"result","result":{"conversation_id":"${SID}","status":"SUCCESS","response":"ok","structured_output":{"plan_summary":"plan","file_changes":[],"test_plan":[],"verification_commands":[],"blockers":[{"id":"from-plan","category":"missing_info","severity":"blocking","title":"规划卡点","context":"c","impact":"i","options":[]}]},"usage":{"input_tokens":10,"output_tokens":10}}}
EOF
    ;;
esac
"#;
    fs::write(&fake_agy, script).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&fake_agy, fs::Permissions::from_mode(0o755)).unwrap();

    let paths = FlowBenchPaths::resolve(Some(&dir.path().join("fb-home")));
    paths.ensure_dirs().unwrap();
    let store = Store::open(&paths.db_file).unwrap();
    store.set_pipeline_config(&test_agy_pipeline(&fake_agy)).unwrap();
    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "out-of-scope".to_string(),
            github_url: None,
            local_repo_path: local_repo.to_string_lossy().to_string(),
            default_branch: "main".to_string(),
            worktree_root: None,
            issue_filter_query: flowbench_core::DEFAULT_ISSUE_FILTER_QUERY.to_string(),
            poll_interval_secs: 300,
            initial_sync_mode: InitialSyncMode::ManualPick,
            enabled: false,
            pipeline_override: None,
            delivery_policy: DeliveryPolicy::default(),
            commit_conventions: None,
        })
        .unwrap();
    let orch = Orchestrator::new(
        store.clone(),
        paths.clone(),
        GitHubClient::new("http://127.0.0.1:9"),
    )
    .with_grace_period(Duration::from_secs(1));
    orch.start_background_loops().await;

    let issue = |number: i64| UpsertIssueInput {
        repo_id: repo.id.clone(),
        external_number: number,
        title: "后台发布未区分展示端".to_string(),
        body: "Body".to_string(),
        author: "qa".to_string(),
        assignees: vec![],
        labels: vec![],
        html_url: format!("https://github.com/octocat/out-of-scope/issues/{number}"),
        source_state: "open".to_string(),
        source_updated_at: Utc::now().to_rfc3339(),
    };
    let pick = |blocker_id: &str, option: &str| SubmitDecisionsRequest {
        decisions: vec![BlockerDecisionInput {
            blocker_id: blocker_id.to_string(),
            selected_option_id: Some(option.to_string()),
            custom_instruction: None,
        }],
        resume_target_override: None,
    };

    // Nothing to decide: the task stops after the analysis and the user is told whom to contact.
    let id = orch.enqueue_issue(issue(1)).await.unwrap().id;
    let stopped = wait_for_status(&store, &id, WorkItemStatus::ExternalHandling, 30).await;
    assert!(stopped.status_summary.contains("社区后台团队"), "{}", stopped.status_summary);
    assert!(store.list_blockers(&id, false).unwrap().is_empty());
    assert_eq!(store.list_stage_runs(&id).unwrap().len(), 1);
    let notified = |id: &str| {
        store
            .list_notifications(&NotificationFilter {
                limit: 50,
                ..Default::default()
            })
            .unwrap()
            .iter()
            .any(|n| n.work_item_id.as_deref() == Some(id) && n.title.contains("需外部处理"))
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !notified(&id) {
        assert!(tokio::time::Instant::now() < deadline, "no notification");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Processing it again means the first conclusion was not accepted, so this time it asks.
    orch.retry_work_item(&id, None, None).await.unwrap();
    wait_for_status(&store, &id, WorkItemStatus::PausedForDecision, 30).await;
    let blocker = store.list_blockers(&id, true).unwrap().remove(0);
    let stopped = orch
        .submit_decisions(&id, pick(&blocker.id, "opt-external"))
        .await
        .unwrap();
    assert_eq!(stopped.status, WorkItemStatus::ExternalHandling);

    // It is finished only once the user confirms the handover, and that happens once.
    let archived = orch.archive_work_items(std::slice::from_ref(&id)).await.unwrap();
    assert_eq!(archived.skipped_ids, [id.clone()]);
    let done = orch.complete_handover(&id).await.unwrap();
    assert_eq!(done.status, WorkItemStatus::HandedOver);
    assert!(done.status_summary.contains("社区后台团队"), "{}", done.status_summary);
    assert!(matches!(
        orch.complete_handover(&id).await,
        Err(OrchestratorError::Conflict(_))
    ));

    // Cleaning up an untouched branch must not turn it into a completed fix.
    let _ = orch.cleanup_work_item(&id, false).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while let Err(err) = orch.cleanup_work_item(&id, true).await {
        assert!(tokio::time::Instant::now() < deadline, "{err}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let archived = orch.archive_work_items(std::slice::from_ref(&id)).await.unwrap();
    assert_eq!(archived.archived_ids, [id.clone()]);
    assert_eq!(
        store.get_work_item(&id).unwrap().status,
        WorkItemStatus::HandedOver
    );

    // Without evidence there is nothing ready to forward, and the user may keep the task here.
    let id = orch.enqueue_issue(issue(2)).await.unwrap().id;
    wait_for_status(&store, &id, WorkItemStatus::PausedForDecision, 30).await;
    let blocker = store.list_blockers(&id, true).unwrap().remove(0);
    assert_eq!(blocker.local_key, "blk-external-handling");
    orch.submit_decisions(&id, pick(&blocker.id, "opt-continue"))
        .await
        .unwrap();
    let paused = wait_for_status(&store, &id, WorkItemStatus::PausedForDecision, 30).await;
    assert_eq!(paused.current_stage.as_deref(), Some("plan"));
}
