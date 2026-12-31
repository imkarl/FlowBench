use chrono::Utc;
use flowbench_core::{
    AgentKind, BlockerCategory, BlockerOption, BlockerSeverity, BlockerSpec, BlockerStatus,
    CheckpointKind, CheckpointSource, CreateRepositoryRequest, DeliveryPolicy, InitialSyncMode,
    IntegrationStrategy, NotificationKind, NotificationSeverity, PermissionMode, PipelineConfig,
    Repository, ResumeTarget, StageKind, StageRunStatus, ThinkingLevel, UpdateRepositoryRequest,
    WorkItem, WorkItemIntegration, WorkItemStatus,
};
use flowbench_store::{
    ArchivedFilter, CreateProblemInput, NewNotification, NewStageRun, NotificationFilter, Store,
    StoreError, UpsertIssueInput, WorkItemFilter,
};
use rusqlite::Connection;

use flowbench_core::EffortRiskLevel;

fn sample_repo(store: &Store) -> Repository {
    store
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
            initial_sync_mode: InitialSyncMode::ImportAll,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: None,
            commit_conventions: None,
        })
        .unwrap()
}

fn upsert_issue(store: &Store, repo_id: &str, num: i64) -> WorkItem {
    store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo_id.to_string(),
                external_number: num,
                title: format!("Issue #{num}"),
                body: "Body".to_string(),
                author: "octocat".to_string(),
                assignees: vec!["octocat".to_string()],
                labels: vec!["bug".to_string()],
                html_url: format!("https://github.com/octocat/demo/issues/{num}"),
                source_state: "open".to_string(),
                source_updated_at: Utc::now().to_rfc3339(),
            },
            WorkItemStatus::Queued,
            "Queued",
        )
        .unwrap()
        .0
}

#[test]
fn wal_mode_is_enabled_on_file_db() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fb.sqlite")).unwrap();
    assert_eq!(store.journal_mode().unwrap().to_lowercase(), "wal");
}

#[test]
fn pause_resume_cancel_and_decision_guards_work() {
    let store = Store::open_in_memory().unwrap();
    let repo = sample_repo(&store);
    let item1 = upsert_issue(&store, &repo.id, 1);
    let item2 = upsert_issue(&store, &repo.id, 2);

    // Move item1 to paused_for_decision with an open blocker
    store
        .update_work_item_state(
            &item1.id,
            WorkItemStatus::PausedForDecision,
            Some("analysis"),
            25,
            "Waiting for decision",
        )
        .unwrap();
    let blockers = store
        .create_blockers(
            &item1.id,
            None,
            "analysis",
            &[BlockerSpec {
                id: "blk-1".to_string(),
                category: BlockerCategory::Ambiguity,
                severity: BlockerSeverity::Blocking,
                title: "Choose retry bound".to_string(),
                brief: "How long may retries take?".to_string(),
                context: "Ambiguous".to_string(),
                impact: "SLA".to_string(),
                resume_target: ResumeTarget::NextStageWithDecision,
                recommended_option_id: Some("opt-a".to_string()),
                recommendation_reason: Some("Safe".to_string()),
                options: vec![BlockerOption {
                    id: "opt-a".to_string(),
                    label: "Option A".to_string(),
                    effect: "Fails after 30s, as today".to_string(),
                    description: "Keep 30s".to_string(),
                    pros: vec!["Safe".to_string()],
                    cons: vec!["Short".to_string()],
                    effort: EffortRiskLevel::Low,
                    risk: EffortRiskLevel::Low,
                    external_assist: None,
                }],
                allow_custom_input: true,
            }],
        )
        .unwrap();
    assert_eq!(blockers.len(), 1);
    assert_eq!(blockers[0].brief, "How long may retries take?");
    assert_eq!(blockers[0].options[0].effect, "Fails after 30s, as today");
    assert_eq!(
        store.get_work_item(&item1.id).unwrap().open_blocker_count,
        1
    );

    // Manual pause/resume on paused_for_decision MUST fail with Conflict
    assert!(matches!(
        store.mark_work_item_paused_by_user(&item1.id),
        Err(StoreError::Conflict(_))
    ));
    assert!(matches!(
        store.mark_work_item_resumed_by_user(&item1.id),
        Err(StoreError::Conflict(_))
    ));

    // pause_all pauses item2, sets scheduler_paused, and skips item1
    let paused = store.pause_all_work_items().unwrap();
    assert!(paused.scheduler_paused);
    assert_eq!(paused.affected_ids, vec![item2.id.clone()]);
    assert_eq!(paused.skipped_decision_ids, vec![item1.id.clone()]);
    assert_eq!(
        store.get_work_item(&item1.id).unwrap().status,
        WorkItemStatus::PausedForDecision
    );
    assert_eq!(
        store.get_work_item(&item2.id).unwrap().status,
        WorkItemStatus::PausedByUser
    );

    // resume_all resumes item2 and skips item1
    let resumed = store.resume_all_work_items().unwrap();
    assert!(!resumed.scheduler_paused);
    assert_eq!(resumed.affected_ids, vec![item2.id.clone()]);
    assert_eq!(resumed.skipped_decision_ids, vec![item1.id.clone()]);
    assert_eq!(
        store.get_work_item(&item1.id).unwrap().status,
        WorkItemStatus::PausedForDecision
    );
    assert_eq!(
        store.get_work_item(&item2.id).unwrap().status,
        WorkItemStatus::Queued
    );

    // Cancel item2 keeps the record and prevents re-enqueue on subsequent poll upsert
    store.mark_work_item_cancelled(&item2.id).unwrap();
    let (after_poll, created_new) = store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id.clone(),
                external_number: 2,
                title: "Issue #2 updated title".to_string(),
                body: "Updated".to_string(),
                author: "octocat".to_string(),
                assignees: vec![],
                labels: vec![],
                html_url: "https://github.com/octocat/demo/issues/2".to_string(),
                source_state: "open".to_string(),
                source_updated_at: Utc::now().to_rfc3339(),
            },
            WorkItemStatus::Queued,
            "Queued",
        )
        .unwrap();
    assert!(!created_new);
    assert_eq!(after_poll.status, WorkItemStatus::Cancelled);
    assert_eq!(after_poll.title, "Issue #2 updated title");
}

#[test]
fn creates_problem_work_items_with_isolated_sequence_and_coexists_with_issues() {
    let store = Store::open_in_memory().unwrap();
    let repo = sample_repo(&store);
    let gh_issue = upsert_issue(&store, &repo.id, 1);
    assert!(gh_issue.is_github_issue());
    assert_eq!(gh_issue.display_ref(), "#1");

    let p1 = store
        .create_problem_work_item(
            CreateProblemInput {
                repo_id: repo.id.clone(),
                title: "Fix login timeout".to_string(),
                body: "Login hangs when token expires".to_string(),
                author: "local".to_string(),
                labels: vec!["bug".to_string()],
            },
            WorkItemStatus::Queued,
            "已提交问题描述",
        )
        .unwrap();
    assert!(p1.is_problem());
    assert_eq!(p1.external_number, 1);
    assert_eq!(p1.display_ref(), "P-1");
    assert_eq!(p1.id, format!("{}#problem-1", repo.id));
    assert!(p1.html_url.is_empty());

    let p2 = store
        .create_problem_work_item(
            CreateProblemInput {
                repo_id: repo.id.clone(),
                title: "Add export CSV".to_string(),
                body: "Users need CSV export".to_string(),
                author: "local".to_string(),
                labels: vec![],
            },
            WorkItemStatus::Queued,
            "已提交问题描述",
        )
        .unwrap();
    assert_eq!(p2.external_number, 2);
    assert_eq!(p2.display_ref(), "P-2");

    // Search by P-1 or body keyword finds p1 cleanly
    let found = store
        .list_work_items(&WorkItemFilter {
            search: Some("P-1".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, p1.id);

    // GitHub issue #1 remains intact
    assert_eq!(store.get_work_item(&gh_issue.id).unwrap().title, "Issue #1");
}

#[test]
fn deletes_single_and_batch_work_items_with_cascading_children() {
    let store = Store::open_in_memory().unwrap();
    let repo = sample_repo(&store);
    let item1 = upsert_issue(&store, &repo.id, 1);
    let item2 = upsert_issue(&store, &repo.id, 2);
    let item3 = upsert_issue(&store, &repo.id, 3);

    // Attach child rows to item1 to confirm ON DELETE CASCADE
    let _ = store
        .create_stage_run(NewStageRun {
            id: "run-1".to_string(),
            work_item_id: item1.id.clone(),
            stage: StageKind::Analysis,
            attempt: 1,
            agent_kind: AgentKind::Claude,
            model: Some("sonnet".to_string()),
            thinking_level: ThinkingLevel::High,
            permission_mode: PermissionMode::ReadOnly,
            cli_command_redacted: "claude".to_string(),
            artifact_dir: "/tmp/art".to_string(),
        })
        .unwrap();
    let _ = store
        .add_checkpoint(
            &item1.id,
            Some("run-1"),
            CheckpointSource::Orchestrator,
            CheckpointKind::Milestone,
            Some(20),
            "Started",
            None,
        )
        .unwrap();

    let deleted1 = store.delete_work_item(&item1.id).unwrap();
    assert_eq!(deleted1.id, item1.id);
    assert!(matches!(
        store.get_work_item(&item1.id),
        Err(StoreError::NotFound(_))
    ));
    assert!(store.list_stage_runs(&item1.id).unwrap().is_empty());
    assert!(store.list_checkpoints(&item1.id).unwrap().is_empty());

    // Batch delete handles deduplication and missing IDs gracefully
    let (deleted_batch, not_found) = store
        .delete_work_items(&[
            item2.id.clone(),
            item2.id.clone(),
            "missing#999".to_string(),
        ])
        .unwrap();
    assert_eq!(deleted_batch.len(), 1);
    assert_eq!(deleted_batch[0].id, item2.id);
    assert_eq!(not_found, vec!["missing#999".to_string()]);
    assert!(matches!(
        store.get_work_item(&item2.id),
        Err(StoreError::NotFound(_))
    ));

    // Unselected item3 remains untouched
    assert_eq!(store.get_work_item(&item3.id).unwrap().id, item3.id);
}

#[test]
fn migrates_legacy_integration_table_and_tracks_workspace_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy.sqlite");
    {
        // Simulate an older DB before cleaned_at/cleanup_summary columns existed
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE work_item_integrations (
                work_item_id TEXT PRIMARY KEY,
                strategy TEXT NOT NULL,
                target_branch TEXT NOT NULL,
                push_default_branch INTEGER NOT NULL DEFAULT 0,
                target_base_sha TEXT,
                had_conflicts INTEGER NOT NULL DEFAULT 0,
                conflict_files_json TEXT NOT NULL DEFAULT '[]',
                verified_head_sha TEXT,
                last_error TEXT,
                updated_at TEXT NOT NULL
            );",
        )
        .unwrap();
    }

    let store = Store::open(&db_path).unwrap();
    let repo = sample_repo(&store);
    let item = upsert_issue(&store, &repo.id, 77);
    store
        .update_work_item_worktree(&item.id, "/tmp/wt/issue-77", "flowbench/issue-77", Some("aaa"), Some("bbb"))
        .unwrap();

    let integ = WorkItemIntegration {
        work_item_id: item.id.clone(),
        strategy: IntegrationStrategy::Rebase,
        target_branch: "main".to_string(),
        push_default_branch: false,
        squash_commits: true,
        target_base_sha: Some("aaa".to_string()),
        had_conflicts: false,
        conflict_files: vec![],
        verified_head_sha: Some("bbb".to_string()),
        last_error: None,
        cleaned_at: None,
        cleanup_summary: None,
        updated_at: Utc::now(),
    };
    store.upsert_work_item_integration(&integ).unwrap();
    store
        .mark_work_item_integration_cleaned(&item.id, "已清理 Worktree 与分支")
        .unwrap();

    let loaded = store.get_work_item_integration(&item.id).unwrap().unwrap();
    assert!(loaded.squash_commits);
    assert!(loaded.cleaned_at.is_some());
    assert_eq!(
        loaded.cleanup_summary.as_deref(),
        Some("已清理 Worktree 与分支")
    );

    let mut no_squash = loaded;
    no_squash.squash_commits = false;
    store.upsert_work_item_integration(&no_squash).unwrap();
    assert!(!store.get_work_item_integration(&item.id).unwrap().unwrap().squash_commits);

    let cleared = store
        .clear_work_item_workspace_refs(&item.id, true, true, Some("已完成并自动清理"))
        .unwrap();
    assert!(cleared.worktree_path.is_none());
    assert!(cleared.branch_name.is_none());
    assert_eq!(cleared.status_summary, "已完成并自动清理");
}

#[test]
fn updates_repository_fields_clears_nullable_fields_and_enforces_uniqueness() {
    let store = Store::open_in_memory().unwrap();
    let repo = store
        .create_repository(CreateRepositoryRequest {
            owner: "octocat".to_string(),
            name: "demo".to_string(),
            github_url: None,
            local_repo_path: "/tmp/demo".to_string(),
            default_branch: "main".to_string(),
            worktree_root: Some("/tmp/wt-custom".to_string()),
            enabled: true,
            poll_interval_secs: 60,
            issue_filter_query: "is:issue state:open".to_string(),
            initial_sync_mode: InitialSyncMode::NewOnly,
            delivery_policy: DeliveryPolicy::default(),
            pipeline_override: Some(PipelineConfig::default()),
            commit_conventions: Some("  使用 [修复] 前缀并附 (#issue)  ".to_string()),
        })
        .unwrap();
    assert_eq!(
        repo.commit_conventions.as_deref(),
        Some("使用 [修复] 前缀并附 (#issue)")
    );
    let other = store
        .create_repository(CreateRepositoryRequest {
            owner: "acme".to_string(),
            name: "existing".to_string(),
            github_url: None,
            local_repo_path: "/tmp/existing".to_string(),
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
    store
        .update_repository_poll_state(&repo.id, Some("W/\"etag-1\""), true)
        .unwrap();

    // Update identity, paths, polling, and clear worktree_root while preserving pipeline_override
    let updated = store
        .update_repository(
            &repo.id,
            UpdateRepositoryRequest {
                owner: Some(" new-org ".to_string()),
                name: Some(" renamed-repo ".to_string()),
                local_repo_path: Some(" /tmp/renamed ".to_string()),
                default_branch: Some(" develop ".to_string()),
                worktree_root: Some(None),
                enabled: Some(false),
                poll_interval_secs: Some(5), // clamped to >= 10
                issue_filter_query: Some("is:issue label:bug".to_string()),
                initial_sync_mode: Some(InitialSyncMode::ImportAll),
                delivery_policy: Some(DeliveryPolicy {
                    auto_push: true,
                    auto_draft_pr: true,
                    auto_comment_analysis: false,
                }),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(updated.owner, "new-org");
    assert_eq!(updated.name, "renamed-repo");
    assert_eq!(updated.github_url, "https://github.com/new-org/renamed-repo");
    assert_eq!(updated.local_repo_path, "/tmp/renamed");
    assert_eq!(updated.default_branch, "develop");
    assert!(updated.worktree_root.is_none());
    assert!(!updated.enabled);
    assert_eq!(updated.poll_interval_secs, 10);
    assert_eq!(updated.issue_filter_query, "is:issue label:bug");
    assert_eq!(updated.initial_sync_mode, InitialSyncMode::ImportAll);
    assert!(updated.delivery_policy.auto_draft_pr);
    assert!(updated.last_etag.is_none());
    assert!(updated.pipeline_override.is_some());
    assert_eq!(
        updated.commit_conventions.as_deref(),
        Some("使用 [修复] 前缀并附 (#issue)")
    );

    // Explicitly updating and clearing commit_conventions works independently of pipeline_override
    let updated_commit = store
        .update_repository(
            &repo.id,
            UpdateRepositoryRequest {
                commit_conventions: Some(Some("  feat(scope): summary (#issue)  ".to_string())),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        updated_commit.commit_conventions.as_deref(),
        Some("feat(scope): summary (#issue)")
    );
    assert!(updated_commit.pipeline_override.is_some());

    let cleared_commit = store
        .update_repository(
            &repo.id,
            UpdateRepositoryRequest {
                commit_conventions: Some(None),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(cleared_commit.commit_conventions.is_none());
    assert!(cleared_commit.pipeline_override.is_some());

    // Explicitly clearing pipeline_override succeeds
    let cleared_override = store
        .update_repository(
            &repo.id,
            UpdateRepositoryRequest {
                pipeline_override: Some(None),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(cleared_override.pipeline_override.is_none());

    // Renaming to conflict with another repository returns Conflict
    let conflict = store.update_repository(
        &repo.id,
        UpdateRepositoryRequest {
            owner: Some(other.owner.clone()),
            name: Some(other.name.clone()),
            ..Default::default()
        },
    );
    assert!(matches!(conflict, Err(StoreError::Conflict(_))));

    // Blank required fields are rejected
    assert!(matches!(
        store.update_repository(
            &repo.id,
            UpdateRepositoryRequest {
                owner: Some("   ".to_string()),
                ..Default::default()
            }
        ),
        Err(StoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        store.update_repository(
            &repo.id,
            UpdateRepositoryRequest {
                default_branch: Some(" ".to_string()),
                ..Default::default()
            }
        ),
        Err(StoreError::InvalidArgument(_))
    ));
}

#[test]
fn notifications_crud_filtering_read_state_and_cascade_delete_work() {
    let store = Store::open_in_memory().unwrap();
    let repo = sample_repo(&store);
    let item1 = upsert_issue(&store, &repo.id, 10);
    let item2 = upsert_issue(&store, &repo.id, 11);

    let n1 = store
        .create_notification(NewNotification {
            kind: NotificationKind::NewIssue,
            severity: NotificationSeverity::Info,
            title: "发现新 Issue 任务 · #10".to_string(),
            body: "Issue #10".to_string(),
            work_item_id: Some(item1.id.clone()),
            repo_id: Some(repo.id.clone()),
            repo_full_name: Some(repo.full_name()),
            work_item_ref: Some("#10".to_string()),
            work_item_title: Some(item1.title.clone()),
            stage: None,
        })
        .unwrap();
    let n2 = store
        .create_notification(NewNotification {
            kind: NotificationKind::BlockerRaised,
            severity: NotificationSeverity::Warning,
            title: "任务遇到卡点 · #10".to_string(),
            body: "需要确认方案".to_string(),
            work_item_id: Some(item1.id.clone()),
            repo_id: Some(repo.id.clone()),
            repo_full_name: Some(repo.full_name()),
            work_item_ref: Some("#10".to_string()),
            work_item_title: Some(item1.title.clone()),
            stage: Some("analysis".to_string()),
        })
        .unwrap();
    let n3 = store
        .create_notification(NewNotification {
            kind: NotificationKind::TaskCompleted,
            severity: NotificationSeverity::Success,
            title: "任务处理完成 · #11".to_string(),
            body: "等待审批交付".to_string(),
            work_item_id: Some(item2.id.clone()),
            repo_id: Some(repo.id.clone()),
            repo_full_name: Some(repo.full_name()),
            work_item_ref: Some("#11".to_string()),
            work_item_title: Some(item2.title.clone()),
            stage: Some("deliver".to_string()),
        })
        .unwrap();

    assert_eq!(store.count_unread_notifications().unwrap(), 3);

    // Filter by kind
    let blockers = store
        .list_notifications(&NotificationFilter {
            kind: Some(NotificationKind::BlockerRaised),
            unread_only: false,
            limit: 50,
        })
        .unwrap();
    assert_eq!(blockers.len(), 1);
    assert_eq!(blockers[0].id, n2.id);

    // Mark single read & unread
    let read_n1 = store.mark_notification_read(&n1.id).unwrap();
    assert!(read_n1.read_at.is_some());
    assert_eq!(store.count_unread_notifications().unwrap(), 2);

    let unread_list = store
        .list_notifications(&NotificationFilter {
            kind: None,
            unread_only: true,
            limit: 50,
        })
        .unwrap();
    assert_eq!(unread_list.len(), 2);

    let unread_n1 = store.mark_notification_unread(&n1.id).unwrap();
    assert!(unread_n1.read_at.is_none());
    assert_eq!(store.count_unread_notifications().unwrap(), 3);

    // Mark all read filtered by kind
    let marked = store
        .mark_all_notifications_read(Some(NotificationKind::NewIssue))
        .unwrap();
    assert_eq!(marked, 1);
    assert_eq!(store.count_unread_notifications().unwrap(), 2);

    // Clear read-only deletes only n1
    let cleared_read = store.clear_notifications(true).unwrap();
    assert_eq!(cleared_read, 1);
    assert!(matches!(
        store.get_notification(&n1.id),
        Err(StoreError::NotFound(_))
    ));

    // Deleting item1 cascades and removes n2, leaving n3
    store.delete_work_item(&item1.id).unwrap();
    let remaining = store
        .list_notifications(&NotificationFilter::default())
        .unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, n3.id);

    // Mark all read & clear all
    assert_eq!(store.mark_all_notifications_read(None).unwrap(), 1);
    assert_eq!(store.count_unread_notifications().unwrap(), 0);
    assert_eq!(store.clear_notifications(false).unwrap(), 1);
    assert!(
        store
            .list_notifications(&NotificationFilter::default())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn waiting_external_dismisses_open_blockers_survives_resume_all_and_resumes_individually() {
    let store = Store::open_in_memory().unwrap();
    let repo = sample_repo(&store);
    let item = upsert_issue(&store, &repo.id, 82);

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
                context: "缺少新包日志".to_string(),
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
            "检出卡点",
        )
        .unwrap();

    let waiting = store
        .mark_work_item_waiting_external(
            &item.id,
            Some("analysis"),
            "等待 QA 使用最新构建复测",
            "2026-12-29T06:00:00Z",
            "已挂起等待外部回复",
        )
        .unwrap();
    assert_eq!(waiting.status, WorkItemStatus::WaitingExternal);
    assert_eq!(waiting.open_blocker_count, 0);
    assert!(waiting.waiting_external_since.is_some());
    assert_eq!(
        waiting.waiting_external_note.as_deref(),
        Some("等待 QA 使用最新构建复测")
    );
    assert_eq!(
        waiting.waiting_external_baseline_updated_at.as_deref(),
        Some("2026-12-29T06:00:00Z")
    );
    let all_blockers = store.list_blockers(&item.id, false).unwrap();
    assert_eq!(all_blockers.len(), 1);
    assert_eq!(all_blockers[0].status, BlockerStatus::Dismissed);

    let waiting_list = store.list_waiting_external_github_items(&repo.id).unwrap();
    assert_eq!(waiting_list.len(), 1);
    assert_eq!(waiting_list[0].id, item.id);

    // Global resume_all MUST NOT accidentally wake waiting_external items!
    let batch = store.resume_all_work_items().unwrap();
    assert!(batch.affected_ids.is_empty());
    assert_eq!(
        store.get_work_item(&item.id).unwrap().status,
        WorkItemStatus::WaitingExternal
    );

    // Single-item manual resume DOES wake waiting_external and clears waiting metadata
    let resumed = store.mark_work_item_resumed_by_user(&item.id).unwrap();
    assert_eq!(resumed.status, WorkItemStatus::Queued);
    assert_eq!(resumed.current_stage.as_deref(), Some("analysis"));
    assert!(resumed.waiting_external_since.is_none());
    assert!(resumed.waiting_external_note.is_none());
    assert!(resumed.waiting_external_baseline_updated_at.is_none());
}

#[test]
fn requeue_interrupted_work_item_closes_running_stage_run_and_keeps_manual_pause_distinct() {
    let store = Store::open_in_memory().unwrap();
    let repo = sample_repo(&store);
    let running_item = upsert_issue(&store, &repo.id, 901);
    let manual_item = upsert_issue(&store, &repo.id, 902);

    store
        .update_work_item_state(
            &running_item.id,
            WorkItemStatus::Implementing,
            Some("implement"),
            55,
            "编码实现中",
        )
        .unwrap();
    let run = store
        .create_stage_run(NewStageRun {
            id: "run-901".to_string(),
            work_item_id: running_item.id.clone(),
            stage: StageKind::Implement,
            attempt: 1,
            agent_kind: AgentKind::Agy,
            model: Some("gemini-4-neon".to_string()),
            thinking_level: ThinkingLevel::High,
            permission_mode: PermissionMode::AutoApprove,
            cli_command_redacted: "agy ...".to_string(),
            artifact_dir: "/tmp/art-901".to_string(),
        })
        .unwrap();
    assert_eq!(run.status, StageRunStatus::Running);

    store
        .mark_work_item_paused_by_user(&manual_item.id)
        .unwrap();

    // Manually paused item is strictly rejected by restart-recovery requeue
    assert!(matches!(
        store.requeue_interrupted_work_item(&manual_item.id, false),
        Err(StoreError::Conflict(_))
    ));

    // Running item interrupted by restart is requeued at its interrupted stage (NOT paused_by_user)
    let recovered = store
        .requeue_interrupted_work_item(&running_item.id, false)
        .unwrap();
    assert_eq!(recovered.status, WorkItemStatus::Queued);
    assert_eq!(recovered.current_stage.as_deref(), Some("implement"));
    assert_eq!(recovered.paused_from_stage.as_deref(), Some("implement"));
    assert!(recovered.paused_at.is_none());

    let updated_run = store.get_stage_run(&run.id).unwrap();
    assert_eq!(updated_run.status, StageRunStatus::Interrupted);
    assert!(updated_run.finished_at.is_some());
}

#[test]
fn archives_and_unarchives_completed_items_with_filtering_guards_and_legacy_migration() {
    // 1. Legacy database without archived_at column migrates cleanly
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy-archive.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE work_items (
                id TEXT PRIMARY KEY,
                source_kind TEXT NOT NULL DEFAULT 'github_issue',
                repo_id TEXT NOT NULL,
                external_number INTEGER NOT NULL,
                title TEXT NOT NULL,
                body TEXT NOT NULL,
                author TEXT NOT NULL,
                assignees_json TEXT NOT NULL DEFAULT '[]',
                labels_json TEXT NOT NULL DEFAULT '[]',
                html_url TEXT NOT NULL,
                source_state TEXT NOT NULL,
                source_updated_at TEXT NOT NULL,
                status TEXT NOT NULL,
                current_stage TEXT,
                paused_from_stage TEXT,
                paused_at TEXT,
                cancelled_at TEXT,
                overall_progress INTEGER NOT NULL DEFAULT 0,
                status_summary TEXT NOT NULL DEFAULT '',
                open_blocker_count INTEGER NOT NULL DEFAULT 0,
                worktree_path TEXT,
                branch_name TEXT,
                base_commit_sha TEXT,
                head_commit_sha TEXT,
                fix_loop_count INTEGER NOT NULL DEFAULT 0,
                pr_url TEXT,
                pr_number INTEGER,
                latest_agent TEXT,
                latest_session_id TEXT,
                latest_resume_command TEXT,
                total_input_tokens INTEGER NOT NULL DEFAULT 0,
                total_output_tokens INTEGER NOT NULL DEFAULT 0,
                total_cost_usd REAL NOT NULL DEFAULT 0.0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );",
        )
        .unwrap();
    }
    let store = Store::open(&db_path).unwrap();
    let repo = sample_repo(&store);

    let active_item = upsert_issue(&store, &repo.id, 101);
    let completed_item = upsert_issue(&store, &repo.id, 102);
    let delivered_item = upsert_issue(&store, &repo.id, 103);

    store
        .update_work_item_state(
            &completed_item.id,
            WorkItemStatus::Completed,
            Some("integrate"),
            100,
            "已完成合入",
        )
        .unwrap();
    store
        .update_work_item_delivery(
            &delivered_item.id,
            WorkItemStatus::Delivered,
            Some("https://github.com/octocat/demo/pull/103"),
            Some(103),
            "已创建 PR",
        )
        .unwrap();

    // 2. Archiving a non-completed item fails with Conflict
    assert!(matches!(
        store.mark_work_item_archived(&active_item.id),
        Err(StoreError::Conflict(_))
    ));

    // 3. Archiving a completed item sets archived_at and hides it from default list
    let archived = store.mark_work_item_archived(&completed_item.id).unwrap();
    assert!(archived.is_archived());
    assert_eq!(archived.status, WorkItemStatus::Completed);
    assert_eq!(store.count_archived_work_items().unwrap(), 1);

    let console_items = store.list_work_items(&WorkItemFilter::default()).unwrap();
    assert_eq!(console_items.len(), 2);
    assert!(!console_items.iter().any(|i| i.id == completed_item.id));

    let archived_only = store
        .list_work_items(&WorkItemFilter {
            archived: ArchivedFilter::Only,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(archived_only.len(), 1);
    assert_eq!(archived_only[0].id, completed_item.id);

    let all_items = store
        .list_work_items(&WorkItemFilter {
            archived: ArchivedFilter::All,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(all_items.len(), 3);

    // 4. Subsequent GitHub poll metadata sync preserves archived_at
    let (polled, created_new) = store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id.clone(),
                external_number: 102,
                title: "Issue #102 updated title".to_string(),
                body: "Updated".to_string(),
                author: "octocat".to_string(),
                assignees: vec![],
                labels: vec![],
                html_url: "https://github.com/octocat/demo/issues/102".to_string(),
                source_state: "closed".to_string(),
                source_updated_at: Utc::now().to_rfc3339(),
            },
            WorkItemStatus::Queued,
            "Queued",
        )
        .unwrap();
    assert!(!created_new);
    assert!(polled.is_archived());
    assert_eq!(polled.title, "Issue #102 updated title");

    // 5. Batch archive skips non-completed / already-archived items and archives delivered_item
    let (batch_archived, skipped, not_found) = store
        .archive_work_items(&[
            active_item.id.clone(),
            completed_item.id.clone(),
            delivered_item.id.clone(),
            "missing#404".to_string(),
        ])
        .unwrap();
    assert_eq!(batch_archived.len(), 1);
    assert_eq!(batch_archived[0].id, delivered_item.id);
    assert_eq!(skipped, vec![active_item.id.clone(), completed_item.id.clone()]);
    assert_eq!(not_found, vec!["missing#404".to_string()]);
    assert_eq!(store.count_archived_work_items().unwrap(), 2);

    // 6. Unarchiving returns item to console list with original status intact
    let unarchived = store.mark_work_item_unarchived(&delivered_item.id).unwrap();
    assert!(!unarchived.is_archived());
    assert_eq!(unarchived.status, WorkItemStatus::Delivered);
    assert_eq!(store.count_archived_work_items().unwrap(), 1);

    // 7. Retrying an archived item automatically clears archived_at
    let retried = store
        .mark_work_item_retry(&completed_item.id, Some("implement"), "重新处理")
        .unwrap();
    assert!(!retried.is_archived());
    assert_eq!(retried.status, WorkItemStatus::Queued);
    assert_eq!(store.count_archived_work_items().unwrap(), 0);
}

#[test]
fn list_all_work_item_bodies_includes_active_and_archived_and_excludes_empty_or_deleted() {
    let store = Store::open_in_memory().unwrap();
    let repo = sample_repo(&store);

    let active = store
        .create_problem_work_item(
            CreateProblemInput {
                repo_id: repo.id.clone(),
                title: "Active".to_string(),
                body: "![a](/api/v1/uploads/01A_active.png)".to_string(),
                author: "local".to_string(),
                labels: vec![],
            },
            WorkItemStatus::Queued,
            "Queued",
        )
        .unwrap();
    let archived = store
        .create_problem_work_item(
            CreateProblemInput {
                repo_id: repo.id.clone(),
                title: "Archived".to_string(),
                body: "![b](/api/v1/uploads/01B_archived.png)".to_string(),
                author: "local".to_string(),
                labels: vec![],
            },
            WorkItemStatus::Queued,
            "Queued",
        )
        .unwrap();
    store
        .update_work_item_delivery(&archived.id, WorkItemStatus::Completed, None, None, "done")
        .unwrap();
    store.mark_work_item_archived(&archived.id).unwrap();

    let (empty, _) = store
        .upsert_discovered_issue(
            UpsertIssueInput {
                repo_id: repo.id.clone(),
                external_number: 999,
                title: "Empty body issue".to_string(),
                body: String::new(),
                author: "octocat".to_string(),
                assignees: vec![],
                labels: vec![],
                html_url: "https://github.com/octocat/demo/issues/999".to_string(),
                source_state: "open".to_string(),
                source_updated_at: Utc::now().to_rfc3339(),
            },
            WorkItemStatus::Queued,
            "Queued",
        )
        .unwrap();

    let bodies = store.list_all_work_item_bodies().unwrap();
    assert_eq!(bodies.len(), 2);
    assert!(bodies.contains(&active.body));
    assert!(bodies.contains(&archived.body));

    store.delete_work_item(&active.id).unwrap();
    store.delete_work_item(&empty.id).unwrap();
    let remaining = store.list_all_work_item_bodies().unwrap();
    assert_eq!(remaining, vec![archived.body]);
}

#[test]
fn agent_cooldowns_and_waiting_quota_lifecycle_persist_cleanly() {
    use chrono::Duration as ChronoDuration;
    use flowbench_core::{CooldownScope, SessionStrategy, StageAgentSpec};

    let store = Store::open_in_memory().unwrap();
    let repo = sample_repo(&store);
    let item = upsert_issue(&store, &repo.id, 777);

    let now = Utc::now();
    let future_exact = now + ChronoDuration::hours(2);
    let future_model = now + ChronoDuration::minutes(15);

    // Account-wide Claude cooldown matches any Claude model
    let claude_cd = store
        .upsert_agent_cooldown(
            &AgentKind::Claude,
            CooldownScope::Agent,
            Some("claude-opus-5-6"),
            "You've hit your 5-hour limit",
            future_exact,
            true,
            Some(&item.id),
        )
        .unwrap();
    assert_eq!(claude_cd.key, "claude:*");
    assert!(claude_cd.model.is_none());

    // Model-scoped Agy cooldown matches only gemini-4-neon, NOT gemini-4-carbon
    let agy_cd = store
        .upsert_agent_cooldown(
            &AgentKind::Agy,
            CooldownScope::Model,
            Some("gemini-4-neon"),
            "HTTP 429 RESOURCE_EXHAUSTED",
            future_model,
            false,
            Some(&item.id),
        )
        .unwrap();
    assert_eq!(agy_cd.key, "agy:gemini-4-neon");

    let mk_spec = |agent: AgentKind, model: Option<&str>| StageAgentSpec {
        agent,
        binary_override: None,
        model: model.map(str::to_string),
        thinking_level: ThinkingLevel::High,
        permission_mode: PermissionMode::ReadOnly,
        session_strategy: SessionStrategy::Fresh,
        timeout_secs: 600,
        max_budget_usd: None,
        extra_args: vec![],
        custom_command_template: None,
    };

    assert!(claude_cd.matches_spec(&mk_spec(AgentKind::Claude, Some("claude-sonnet-5-6"))));
    assert!(!claude_cd.matches_spec(&mk_spec(AgentKind::Codex, None)));
    assert!(agy_cd.matches_spec(&mk_spec(AgentKind::Agy, Some("gemini-4-neon"))));
    assert!(!agy_cd.matches_spec(&mk_spec(AgentKind::Agy, Some("gemini-4-carbon"))));

    let active = store.list_active_agent_cooldowns(now).unwrap();
    assert_eq!(active.len(), 2);

    // WaitingQuota transitions preserve stage and wake cleanly
    let waiting = store
        .mark_work_item_waiting_quota(
            &item.id,
            Some("implement"),
            55,
            future_model,
            "所有候选均已限额",
        )
        .unwrap();
    assert_eq!(waiting.status, WorkItemStatus::WaitingQuota);
    assert_eq!(waiting.current_stage.as_deref(), Some("implement"));
    assert!(waiting.quota_wait_until.is_some());

    let waiting_list = store.list_waiting_quota_work_items().unwrap();
    assert_eq!(waiting_list.len(), 1);
    assert_eq!(waiting_list[0].id, item.id);

    let woken = store
        .wake_waiting_quota_work_item(&item.id, "冷却已解除")
        .unwrap()
        .expect("should wake waiting_quota item");
    assert_eq!(woken.status, WorkItemStatus::Queued);
    assert_eq!(woken.current_stage.as_deref(), Some("implement"));
    assert!(woken.quota_wait_until.is_none());

    // Prune after reset expires both cooldowns
    let pruned = store
        .prune_expired_agent_cooldowns(future_exact + ChronoDuration::seconds(1))
        .unwrap();
    assert_eq!(pruned, 2);
    assert!(store.list_active_agent_cooldowns(now).unwrap().is_empty());
}

#[test]
fn migrates_legacy_blockers_without_a_brief() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy-blockers.sqlite");
    let item_id = {
        let store = Store::open(&db_path).unwrap();
        let repo = sample_repo(&store);
        upsert_issue(&store, &repo.id, 88).id
    };
    {
        // Simulate a DB from before the brief column, holding an option without an effect
        let conn = Connection::open(&db_path).unwrap();
        conn.execute("ALTER TABLE decision_blockers DROP COLUMN brief", [])
            .unwrap();
        conn.execute(
            "INSERT INTO decision_blockers (
                id, work_item_id, stage, local_key, category, severity, title, context, impact,
                options_json, created_at
             ) VALUES ('b1', ?1, 'analysis', 'blk-1', 'ambiguity', 'blocking', 'Old', 'Evidence', '',
                '[{\"id\":\"opt-a\",\"label\":\"A\",\"description\":\"Keep\"}]', '2026-12-01T00:00:00Z')",
            [&item_id],
        )
        .unwrap();
    }

    for _ in 0..2 {
        let store = Store::open(&db_path).unwrap();
        let blockers = store.list_blockers(&item_id, true).unwrap();
        assert_eq!(blockers.len(), 1);
        assert_eq!(blockers[0].brief, "");
        assert_eq!(blockers[0].context, "Evidence");
        assert_eq!(blockers[0].options[0].effect, "");
        assert_eq!(blockers[0].options[0].description, "Keep");
    }
}

#[test]
fn stage_timings_add_up_all_runs_of_a_stage_per_work_item() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("timings.sqlite");
    let store = Store::open(&db_path).unwrap();
    let repo = sample_repo(&store);
    let item = upsert_issue(&store, &repo.id, 1);
    let other = upsert_issue(&store, &repo.id, 2);
    let idle = upsert_issue(&store, &repo.id, 3);

    let conn = Connection::open(&db_path).unwrap();
    let add_run = |id: &str, work_item_id: &str, stage, attempt, start: &str, end: Option<&str>| {
        store
            .create_stage_run(NewStageRun {
                id: id.to_string(),
                work_item_id: work_item_id.to_string(),
                stage,
                attempt,
                agent_kind: AgentKind::Claude,
                model: None,
                thinking_level: ThinkingLevel::High,
                permission_mode: PermissionMode::ReadOnly,
                cli_command_redacted: "claude".to_string(),
                artifact_dir: "/tmp/art".to_string(),
            })
            .unwrap();
        conn.execute(
            "UPDATE stage_runs SET started_at = ?2, finished_at = ?3 WHERE id = ?1",
            rusqlite::params![id, start, end],
        )
        .unwrap();
    };
    let (t0, t1) = ("2026-12-28T00:00:00+00:00", "2026-12-28T00:01:30+00:00");
    let (t2, t3) = ("2026-12-28T00:10:00+00:00", "2026-12-28T00:10:05.500+00:00");
    let t4 = "2026-12-28T00:20:00+00:00";
    add_run("a1", &item.id, StageKind::Analysis, 1, t0, Some(t1));
    add_run("i1", &item.id, StageKind::Implement, 1, t1, Some(t2));
    add_run("a2", &item.id, StageKind::Analysis, 2, t2, Some(t3));
    add_run("i2", &item.id, StageKind::Implement, 2, t4, None);
    add_run("o1", &other.id, StageKind::Analysis, 1, t0, Some(t1));

    let timings = store.list_stage_timings(&[&item.id, &idle.id]).unwrap();
    assert_eq!(timings.len(), 1, "only requested items that ran");
    let [analysis, implement] = timings[&item.id].as_slice() else {
        panic!("expected two stages: {timings:?}");
    };
    assert_eq!(analysis.stage, StageKind::Analysis);
    assert_eq!((analysis.runs, analysis.finished_ms), (2, 95_500));
    assert!(analysis.running_since.is_none());
    assert_eq!(implement.stage, StageKind::Implement);
    assert_eq!((implement.runs, implement.finished_ms), (2, 510_000));
    assert_eq!(implement.running_since.unwrap().to_rfc3339(), t4);

    assert!(store.list_stage_timings(&[]).unwrap().is_empty());
}
