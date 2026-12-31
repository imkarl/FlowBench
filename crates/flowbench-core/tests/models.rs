use flowbench_core::*;

#[test]
fn paused_for_decision_forbids_manual_pause_and_resume() {
    let status = WorkItemStatus::PausedForDecision;
    assert!(status.can_manual_pause().is_err());
    assert!(status.can_manual_resume().is_err());
    assert!(status.can_cancel());
}

#[test]
fn paused_by_user_allows_resume_and_cancel() {
    let status = WorkItemStatus::PausedByUser;
    assert!(status.can_manual_pause().is_err());
    assert!(status.can_manual_resume().is_ok());
    assert!(status.can_cancel());
}

#[test]
fn weighted_progress_normalizes_correctly() {
    let cfg = PipelineConfig::default();
    // Preparing 5 + Analysis 20 + Plan 15 + Implement 40 + Verify 20 = 100
    assert_eq!(compute_overall_progress(&cfg, true, &[], None, 0), 5);
    assert_eq!(
        compute_overall_progress(
            &cfg,
            true,
            &[StageKind::Analysis],
            Some(StageKind::Plan),
            50
        ),
        33 // 5 + 20 + 7.5 = 32.5 -> 33
    );
    assert_eq!(
        compute_overall_progress(&cfg, true, &StageKind::ALL, None, 100),
        100
    );
}

#[test]
fn effective_proxy_prefers_per_agent_override_over_global_default() {
    let mut settings = GeneralSettings {
        agent_proxy: ProxyConfig {
            mode: ProxyMode::System,
            ..Default::default()
        },
        ..Default::default()
    };
    settings.agent_proxy_overrides.insert(
        "opencode".to_string(),
        ProxyConfig {
            mode: ProxyMode::Direct,
            ..Default::default()
        },
    );
    settings.agent_proxy_overrides.insert(
        "claude".to_string(),
        ProxyConfig {
            mode: ProxyMode::Custom,
            http_proxy: Some("http://127.0.0.1:8888".to_string()),
            ..Default::default()
        },
    );

    assert!(settings.validate_proxies().is_ok());
    assert_eq!(
        settings.effective_proxy_for_agent(&AgentKind::Codex).mode,
        ProxyMode::System
    );
    assert_eq!(
        settings
            .effective_proxy_for_agent(&AgentKind::Opencode)
            .mode,
        ProxyMode::Direct
    );
    assert_eq!(
        settings
            .effective_proxy_for_agent(&AgentKind::Claude)
            .http_proxy
            .as_deref(),
        Some("http://127.0.0.1:8888")
    );
}

#[test]
fn legacy_pipeline_config_without_worktree_bootstrap_deserializes_with_defaults() {
    let mut value = serde_json::to_value(PipelineConfig::default()).unwrap();
    let obj = value.as_object_mut().unwrap();
    obj.remove("worktree_bootstrap");
    obj.remove("integrate");
    obj.remove("integration_policy");

    let parsed: PipelineConfig = serde_json::from_value(value).unwrap();
    assert!(parsed.worktree_bootstrap.auto_hydrate);
    assert!(parsed.worktree_bootstrap.respect_worktreeinclude);
    assert!(parsed.worktree_bootstrap.sync_rules.is_empty());
    assert!(parsed.worktree_bootstrap.exclude_names.is_empty());
    assert!(parsed.integrate.enabled);
    assert_eq!(parsed.integrate.spec.permission_mode, PermissionMode::WorkspaceWrite);
    assert_eq!(parsed.integration_policy.auto_mode, AutoIntegrationMode::Manual);
    assert!(!parsed.integration_policy.auto_push_default_branch);
    assert!(parsed.integration_policy.auto_cleanup_after_merge);
    assert!(parsed.integration_policy.squash_commits);
    assert_eq!(
        compute_overall_progress(&parsed, true, &StageKind::ALL, Some(StageKind::Integrate), 50),
        95
    );
}

#[test]
fn integration_policy_roundtrips_auto_modes_and_cleanup_toggle() {
    let policy = IntegrationPolicy {
        auto_mode: AutoIntegrationMode::Rebase,
        auto_push_default_branch: true,
        auto_cleanup_after_merge: false,
        squash_commits: false,
    };
    let json = serde_json::to_string(&policy).unwrap();
    assert!(json.contains("\"rebase\""));
    let back: IntegrationPolicy = serde_json::from_str(&json).unwrap();
    assert_eq!(back, policy);

    // Legacy JSON without `squash_commits` defaults to true
    let legacy: IntegrationPolicy = serde_json::from_str(
        r#"{"auto_mode":"rebase","auto_push_default_branch":false,"auto_cleanup_after_merge":true}"#,
    )
    .unwrap();
    assert!(legacy.squash_commits);
    assert_eq!(
        back.auto_mode.integration_strategy(),
        Some(IntegrationStrategy::Rebase)
    );
    assert_eq!(
        AutoIntegrationMode::Merge.integration_strategy(),
        Some(IntegrationStrategy::Merge)
    );
    assert_eq!(AutoIntegrationMode::Manual.integration_strategy(), None);
}

#[test]
fn worktree_sync_rule_roundtrips_modes_and_default_mode() {
    let parsed: WorktreeSyncRule = serde_json::from_str(r#"{"path": ".env.local"}"#).unwrap();
    assert_eq!(parsed.mode, WorktreeSyncMode::CopyCow);

    let cfg = WorktreeBootstrapConfig {
        auto_hydrate: false,
        respect_worktreeinclude: true,
        sync_rules: vec![
            WorktreeSyncRule {
                path: "Vendor".to_string(),
                mode: WorktreeSyncMode::ShallowSymlink,
            },
            WorktreeSyncRule {
                path: "Vendor/runtime".to_string(),
                mode: WorktreeSyncMode::CopyCow,
            },
        ],
        exclude_names: vec!["scratch".to_string()],
    };
    let json = serde_json::to_string(&cfg).unwrap();
    assert!(json.contains("\"shallow_symlink\""));
    assert!(json.contains("\"copy_cow\""));
    let back: WorktreeBootstrapConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(back, cfg);
}

#[test]
fn update_repository_request_distinguishes_omitted_null_and_present_nullable_fields() {
    let omitted: UpdateRepositoryRequest = serde_json::from_str(r#"{"default_branch":"dev"}"#).unwrap();
    assert_eq!(omitted.default_branch.as_deref(), Some("dev"));
    assert!(omitted.worktree_root.is_none());
    assert!(omitted.pipeline_override.is_none());

    let cleared: UpdateRepositoryRequest =
        serde_json::from_str(r#"{"worktree_root":null,"pipeline_override":null}"#).unwrap();
    assert_eq!(cleared.worktree_root, Some(None));
    assert!(matches!(cleared.pipeline_override, Some(None)));

    let set: UpdateRepositoryRequest = serde_json::from_str(
        r#"{"owner":"acme","name":"app","worktree_root":"/tmp/wt"}"#,
    )
    .unwrap();
    assert_eq!(set.owner.as_deref(), Some("acme"));
    assert_eq!(set.name.as_deref(), Some("app"));
    assert_eq!(set.worktree_root, Some(Some("/tmp/wt".to_string())));
    assert!(set.pipeline_override.is_none());
}

#[test]
fn notification_settings_default_and_filtering_work() {
    let legacy: GeneralSettings = serde_json::from_str(r#"{"max_concurrency": 4}"#).unwrap();
    assert!(!legacy.notifications.system_notifications_enabled);
    assert!(legacy.notifications.on_new_issue);
    assert!(legacy.notifications.on_blocker);
    assert!(legacy.notifications.on_completed);
    assert!(!legacy
        .notifications
        .should_send_system_notification(NotificationKind::NewIssue));

    let enabled = NotificationSettings {
        system_notifications_enabled: true,
        on_new_issue: true,
        on_blocker: false,
        on_completed: true,
    };
    assert!(enabled.should_send_system_notification(NotificationKind::NewIssue));
    assert!(!enabled.should_send_system_notification(NotificationKind::BlockerRaised));
    assert!(enabled.should_send_system_notification(NotificationKind::TaskCompleted));
}

#[test]
fn blocker_policy_and_auto_resolve_guardrails_enforce_strict_safety() {
    let mut legacy = serde_json::to_value(PipelineConfig::default()).unwrap();
    legacy.as_object_mut().unwrap().remove("blocker_policy");
    let parsed: PipelineConfig = serde_json::from_value(legacy).unwrap();
    assert!(!parsed.blocker_policy.auto_resolve_low_risk);

    let eligible = BlockerSpec {
        id: "inbox-layout".to_string(),
        category: BlockerCategory::Ambiguity,
        severity: BlockerSeverity::ConfirmationRequired,
        title: "Choose trailing timestamp layout".to_string(),
        brief: String::new(),
        context: "src/ui/NotificationRow.tsx".to_string(),
        impact: "Popover row alignment".to_string(),
        resume_target: ResumeTarget::NextStageWithDecision,
        recommended_option_id: Some("opt-a".to_string()),
        recommendation_reason: Some("Keeps all tabs aligned cleanly".to_string()),
        options: vec![
            BlockerOption {
                id: "opt-a".to_string(),
                label: "Header row timestamp".to_string(),
                effect: String::new(),
                description: "Top header row".to_string(),
                pros: vec!["Consistent".to_string()],
                cons: vec!["Slightly taller".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-b".to_string(),
                label: "Inline left timestamp".to_string(),
                effect: String::new(),
                description: "Inline".to_string(),
                pros: vec!["Compact".to_string()],
                cons: vec!["Truncates English".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    };

    // Eligible in Analysis / Plan / Implement, forbidden in Verify / Integrate
    assert_eq!(
        evaluate_auto_resolvable_blocker(&eligible, StageKind::Analysis).map(|o| o.id.as_str()),
        Some("opt-a")
    );
    assert!(evaluate_auto_resolvable_blocker(&eligible, StageKind::Plan).is_some());
    assert!(evaluate_auto_resolvable_blocker(&eligible, StageKind::Implement).is_some());
    assert!(evaluate_auto_resolvable_blocker(&eligible, StageKind::Verify).is_none());
    assert!(evaluate_auto_resolvable_blocker(&eligible, StageKind::Integrate).is_none());

    // Blocking / missing_info / architecture / current_stage_rerun / medium risk MUST be rejected
    let mut missing_info = eligible.clone();
    missing_info.category = BlockerCategory::MissingInfo;
    assert!(evaluate_auto_resolvable_blocker(&missing_info, StageKind::Analysis).is_none());

    let mut blocking_sev = eligible.clone();
    blocking_sev.severity = BlockerSeverity::Blocking;
    assert!(evaluate_auto_resolvable_blocker(&blocking_sev, StageKind::Analysis).is_none());

    let mut rerun_target = eligible.clone();
    rerun_target.resume_target = ResumeTarget::CurrentStageRerun;
    assert!(evaluate_auto_resolvable_blocker(&rerun_target, StageKind::Analysis).is_none());

    let mut med_risk = eligible.clone();
    med_risk.options[0].risk = EffortRiskLevel::Medium;
    assert!(evaluate_auto_resolvable_blocker(&med_risk, StageKind::Analysis).is_none());

    let mut needs_help = eligible.clone();
    needs_help.options[0].external_assist = Some(ExternalAssist {
        party: "社区后端".to_string(),
        request: "补齐 Mac 归属".to_string(),
        ..Default::default()
    });
    assert!(evaluate_auto_resolvable_blocker(&needs_help, StageKind::Analysis).is_none());

    let mut synth = eligible.clone();
    synth.id = "blk-runtime-analysis".to_string();
    assert!(evaluate_auto_resolvable_blocker(&synth, StageKind::Analysis).is_none());

    // Mixed batch (missing_info + low-risk ambiguity) MUST NOT partially auto-resolve
    assert!(plan_auto_resolved_blockers(&[missing_info, eligible.clone()], StageKind::Analysis).is_none());
    assert_eq!(
        plan_auto_resolved_blockers(&[eligible], StageKind::Analysis).map(|v| v.len()),
        Some(1)
    );
}

#[test]
fn waiting_external_status_guards_behave_safely() {
    let st = WorkItemStatus::WaitingExternal;
    assert!(st.is_waiting_external());
    assert!(!st.is_running());
    assert!(!st.is_paused_for_decision());
    assert!(!st.is_pausable());
    assert!(st.can_manual_pause().is_err());
    assert!(st.can_manual_resume().is_ok());
    assert!(st.can_cancel());
    assert!(!st.can_archive());
    assert_eq!(WorkItemStatus::from_db_str(st.as_str()), st);
}

#[test]
fn archive_guard_only_allows_finished_statuses() {
    assert!(WorkItemStatus::Completed.can_archive());
    assert!(WorkItemStatus::Delivered.can_archive());

    let external = WorkItemStatus::ExternalHandling;
    assert!(!external.can_archive(), "it still has to be handed over");
    assert!(external.can_cancel());
    assert!(external.can_manual_resume().is_err());
    assert_eq!(WorkItemStatus::from_db_str(external.as_str()), external);
    let handed_over = WorkItemStatus::HandedOver;
    assert!(handed_over.can_archive());
    assert!(!handed_over.can_cancel());
    assert_eq!(WorkItemStatus::from_db_str(handed_over.as_str()), handed_over);

    for non_archivable in [
        WorkItemStatus::Queued,
        WorkItemStatus::Preparing,
        WorkItemStatus::Analyzing,
        WorkItemStatus::Planning,
        WorkItemStatus::Implementing,
        WorkItemStatus::Verifying,
        WorkItemStatus::Integrating,
        WorkItemStatus::PausedByUser,
        WorkItemStatus::PausedForDecision,
        WorkItemStatus::WaitingExternal,
        WorkItemStatus::AwaitingApproval,
        WorkItemStatus::Failed,
        WorkItemStatus::Cancelled,
    ] {
        assert!(
            !non_archivable.can_archive(),
            "expected {:?} not to be archivable",
            non_archivable
        );
    }
}

#[test]
fn external_assist_without_a_request_is_ignored() {
    let parse = |assist: serde_json::Value| -> Option<ExternalAssist> {
        let mut option = serde_json::json!({ "id": "a", "label": "A" });
        if !assist.is_null() {
            option["external_assist"] = assist;
        }
        serde_json::from_value::<BlockerOption>(option)
            .unwrap()
            .external_assist
    };
    assert_eq!(parse(serde_json::Value::Null), None);
    assert_eq!(parse(serde_json::json!({})), None);
    assert_eq!(parse(serde_json::json!({ "party": "后端", "request": " " })), None);
    let assist = parse(serde_json::json!({ "party": "后端", "request": "补字段" })).unwrap();
    assert_eq!(assist.party, "后端");
    assert_eq!(assist.done_when, "");

    let explicit_null: BlockerOption = serde_json::from_value(
        serde_json::json!({ "id": "a", "label": "A", "external_assist": null }),
    )
    .unwrap();
    assert!(explicit_null.external_assist.is_none());
}
