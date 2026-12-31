use flowbench_core::*;
use serde_json::json;

use chrono::Utc;

use flowbench_core::{
    BlockerCategory, BlockerOption, BlockerSeverity, BlockerStatus, EffortRiskLevel,
    ResumeTarget,
};

#[test]
fn renders_all_stages_with_guardrails_and_user_decisions() {
    let templates = PromptTemplates::default();
    let blocker = DecisionBlocker {
        id: "01TEST".to_string(),
        work_item_id: "repo#1".to_string(),
        stage_run_id: None,
        stage: "analysis".to_string(),
        local_key: "blk-1".to_string(),
        category: BlockerCategory::Architecture,
        severity: BlockerSeverity::Blocking,
        title: "Retry policy timeout bound".to_string(),
        brief: String::new(),
        context: "src/retry.rs:88 keeps 30s ceiling".to_string(),
        impact: "Caller SLA".to_string(),
        resume_target: ResumeTarget::NextStageWithDecision,
        options: vec![BlockerOption {
            id: "opt-a".to_string(),
            label: "Option A: keep 30s bound".to_string(),
            effect: String::new(),
            description: "Exponential backoff inside 30s".to_string(),
            pros: vec!["Backwards compatible".to_string()],
            cons: vec!["Fails past 30s".to_string()],
            effort: EffortRiskLevel::Low,
            risk: EffortRiskLevel::Low,
            external_assist: Some(ExternalAssist {
                party: "平台后端".to_string(),
                request: "放宽网关超时".to_string(),
                evidence: String::new(),
                done_when: "网关超时不低于 30s".to_string(),
                closes_task: false,
            }),
        }],
        recommended_option_id: Some("opt-a".to_string()),
        recommendation_reason: Some("Minimal blast radius".to_string()),
        status: BlockerStatus::Resolved,
        selected_option_id: Some("opt-a".to_string()),
        custom_instruction: Some("Add unit test for 429 jitter".to_string()),
        resolved_at: Some(Utc::now()),
        created_at: Utc::now(),
    };

    let decisions_md = format_user_decisions_markdown(&[blocker]);
    assert!(decisions_md.contains("Option A: keep 30s bound"));
    assert!(decisions_md.contains("Add unit test for 429 jitter"));
    assert!(decisions_md.contains("**依赖外部协助**: 平台后端"));
    assert!(decisions_md.contains("放宽网关超时"));
    assert!(decisions_md.contains("网关超时不低于 30s"));

    let ctx = PromptRenderContext {
        issue: IssueContext {
            source_kind: SOURCE_KIND_GITHUB_ISSUE.to_string(),
            display_ref: "#42".to_string(),
            is_problem: false,
            number: 42,
            title: "Auto retry on 429".to_string(),
            body: "Please retry transient failures.".to_string(),
            author: "octocat".to_string(),
            assignees: vec!["octocat".to_string()],
            labels: vec!["bug".to_string()],
            url: "https://github.com/octocat/demo/issues/42".to_string(),
            comments: String::new(),
            attachments: vec![],
        },
        repo: RepoContext {
            full_name: "octocat/demo".to_string(),
            default_branch: "main".to_string(),
            local_path: "/tmp/demo".to_string(),
            conventions_summary: "Use rustfmt".to_string(),
            commit_conventions: String::new(),
            commit_conventions_source: String::new(),
        },
        workspace: WorkspaceContext {
            worktree_path: "/tmp/wt/issue-42".to_string(),
            branch_name: "flowbench/issue-42-auto-retry".to_string(),
            progress_file: "/tmp/wt/issue-42/.flowbench/runs/r1/progress.json".to_string(),
            artifact_dir: "/tmp/artifacts/r1".to_string(),
        },
        handoff: HandoffContext {
            analysis: "{\"summary\":\"root cause\"}".to_string(),
            plan: "{\"plan_summary\":\"plan\"}".to_string(),
            implement: "{\"summary\":\"impl\"}".to_string(),
            last_verify_failure: String::new(),
            user_decisions: decisions_md,
        },
        policy: PolicyContext {
            allow_code_edits: true,
            allow_git_commit: true,
            max_fix_loops: 2,
            current_fix_loop: 0,
            auto_resolve_low_risk: false,
            fix_summary_limit: 100,
            squash_commits: true,
        },
        integration: IntegrationContext {
            strategy: "rebase".to_string(),
            target_branch: "main".to_string(),
            target_ref: "origin/main".to_string(),
            had_conflicts: true,
            conflict_files: vec!["src/retry.rs".to_string()],
            git_status_summary: "UU src/retry.rs".to_string(),
            push_default_branch: false,
            squashed_commit_count: 3,
            squashed_commit_subjects: vec![
                "feat: add retry".to_string(),
                "fix: handle 429".to_string(),
                "test: cover backoff".to_string(),
            ],
            single_commit: true,
        },
    };

    for stage in StageKind::ALL_WITH_INTEGRATE {
        let rendered = render_stage_prompt(&templates, stage, None, &ctx).unwrap();
        assert!(rendered.contains("FlowBench Autonomous Stage Contract"));
        assert!(rendered.contains("用户已拍板的卡点决策"));
        assert!(rendered.contains("Option A: keep 30s bound"));
        assert!(rendered.contains("[FLOWBENCH_PROGRESS]"));
        assert!(rendered.contains("/tmp/wt/issue-42"));
    }

    let integrate_rendered =
        render_stage_prompt(&templates, StageKind::Integrate, None, &ctx).unwrap();
    assert!(integrate_rendered.contains("src/retry.rs"));
    assert!(integrate_rendered.contains("git rebase --continue"));
    assert!(integrate_rendered.contains("已将本分支原有的 3 个提交压缩为 1 个提交"));
    assert!(integrate_rendered.contains("feat: add retry；fix: handle 429；test: cover backoff"));
    assert!(integrate_rendered.contains("git commit --amend"));

    // Legacy PromptTemplates JSON without `integrate` deserializes with default template
    let mut tmpl_val = serde_json::to_value(&templates).unwrap();
    tmpl_val.as_object_mut().unwrap().remove("integrate");
    let legacy_parsed: PromptTemplates = serde_json::from_value(tmpl_val).unwrap();
    assert_eq!(legacy_parsed.integrate, DEFAULT_INTEGRATE_PROMPT);

    // Verify problem description rendering omits GitHub Issue references & Closes #N guidance
    let problem_ctx = PromptRenderContext {
        issue: IssueContext {
            source_kind: crate::models::SOURCE_KIND_PROBLEM.to_string(),
            display_ref: "P-1".to_string(),
            is_problem: true,
            number: 1,
            title: "登录接口偶发 500".to_string(),
            body: "并发刷新 token 时报空指针".to_string(),
            author: "local".to_string(),
            assignees: vec![],
            labels: vec!["bug".to_string()],
            url: String::new(),
            comments: String::new(),
            attachments: vec![".flowbench/attachments/01_login.png".to_string()],
        },
        ..ctx
    };
    let analysis_rendered =
        render_stage_prompt(&templates, StageKind::Analysis, None, &problem_ctx).unwrap();
    assert!(analysis_rendered.contains("问题描述（P-1）"));
    assert!(analysis_rendered.contains(".flowbench/attachments/01_login.png"));
    assert!(!analysis_rendered.contains("Issue #1"));
    assert!(!analysis_rendered.contains("链接:"));

    let verify_rendered =
        render_stage_prompt(&templates, StageKind::Verify, None, &problem_ctx).unwrap();
    assert!(verify_rendered.contains("问题描述 P-1"));
    assert!(verify_rendered.contains("请勿在 PR 标题或正文中写入 `Closes #...`"));

    // Verify ReadOnly guardrail appears only when allow_code_edits is false
    assert!(!analysis_rendered.contains("只读阶段（ReadOnly）"));
    let mut ro_ctx = problem_ctx.clone();
    ro_ctx.policy.allow_code_edits = false;
    let ro_rendered =
        render_stage_prompt(&templates, StageKind::Analysis, None, &ro_ctx).unwrap();
    assert!(ro_rendered.contains("只读阶段（ReadOnly）"));
}

#[test]
fn filters_synthetic_runtime_and_gate_blockers_without_custom_notes() {
    let mk = |local_key: &str,
              selected: Option<&str>,
              custom: Option<&str>,
              context: &str| DecisionBlocker {
        id: format!("id-{local_key}"),
        work_item_id: "repo#12".to_string(),
        stage_run_id: None,
        stage: "analysis".to_string(),
        local_key: local_key.to_string(),
        category: BlockerCategory::Environment,
        severity: BlockerSeverity::Blocking,
        title: "Triage & Analysis 阶段执行异常".to_string(),
        brief: String::new(),
        context: context.to_string(),
        impact: "已暂停".to_string(),
        resume_target: ResumeTarget::CurrentStageRerun,
        options: vec![BlockerOption {
            id: "opt-rerun".to_string(),
            label: "方案 A：重跑当前阶段".to_string(),
            effect: String::new(),
            description: "重跑".to_string(),
            pros: vec![],
            cons: vec![],
            effort: EffortRiskLevel::Low,
            risk: EffortRiskLevel::Low,
            external_assist: None,
        }],
        recommended_option_id: Some("opt-rerun".to_string()),
        recommendation_reason: None,
        status: BlockerStatus::Resolved,
        selected_option_id: selected.map(str::to_string),
        custom_instruction: custom.map(str::to_string),
        resolved_at: Some(Utc::now()),
        created_at: Utc::now(),
    };

    // Pure runtime / prepare retry blockers and rubber-stamp gate approvals produce empty output
    let noise_only = vec![
        mk(
            "blk-runtime-analysis",
            Some("opt-rerun"),
            None,
            "Agent 工具权限被拒绝（Bash）",
        ),
        mk("blk-prepare-env", Some("opt-retry"), Some("   "), "git err"),
        mk("blk-gate-analysis", Some("opt-approve"), None, "门禁通过"),
    ];
    assert_eq!(format_user_decisions_markdown(&noise_only), "");

    // When user supplies a custom_instruction on a runtime retry blocker, keep ONLY the note
    // and omit the stale runtime error trace; keep real domain blockers in full.
    let mixed = vec![
        mk(
            "blk-runtime-analysis",
            Some("opt-rerun"),
            None,
            "Agent exited with code 1",
        ),
        mk(
            "blk-runtime-analysis",
            Some("opt-rerun"),
            Some("优先排查退出登录后的会话状态同步"),
            "Agent 工具权限被拒绝（Bash）",
        ),
        mk(
            "blk-product-ux",
            Some("opt-home"),
            None,
            "退出登录后跳转首页还是显示未登录页",
        ),
    ];
    let md = format_user_decisions_markdown(&mixed);
    assert!(md.contains("优先排查退出登录后的会话状态同步"), "{md}");
    assert!(!md.contains("Agent exited with code 1"), "{md}");
    assert!(!md.contains("Agent 工具权限被拒绝"), "{md}");
    assert!(md.contains("blk-product-ux"), "{md}");
    assert!(md.contains("退出登录后跳转首页还是显示未登录页"), "{md}");
    assert!(md.contains("### 决策 1 [blk-runtime-analysis]"), "{md}");
    assert!(md.contains("### 决策 2 [blk-product-ux]"), "{md}");
}

#[test]
fn all_stage_output_json_schemas_define_items_and_properties() {
    fn assert_valid_schema(val: &serde_json::Value, path: &str) {
        let Some(obj) = val.as_object() else {
            panic!("schema node at {path} is not an object");
        };
        let types: Vec<&str> = match obj.get("type") {
            Some(serde_json::Value::String(s)) => vec![s.as_str()],
            Some(serde_json::Value::Array(arr)) => {
                arr.iter().filter_map(serde_json::Value::as_str).collect()
            }
            _ => vec![],
        };
        if types.contains(&"array") {
            let items = obj
                .get("items")
                .unwrap_or_else(|| panic!("array schema at {path} is missing `items`"));
            assert_valid_schema(items, &format!("{path}.items"));
        }
        if types.contains(&"object") {
            let props = obj
                .get("properties")
                .and_then(serde_json::Value::as_object)
                .unwrap_or_else(|| panic!("object schema at {path} is missing `properties`"));
            assert!(
                !props.is_empty(),
                "object schema at {path} has empty `properties`"
            );
            if let Some(req) = obj.get("required").and_then(serde_json::Value::as_array) {
                for r in req {
                    let key = r.as_str().expect("required entry must be string");
                    assert!(
                        props.contains_key(key),
                        "required field `{key}` missing from properties at {path}"
                    );
                }
            }
            for (k, v) in props {
                assert_valid_schema(v, &format!("{path}.properties.{k}"));
            }
        }
    }

    for stage in StageKind::ALL_WITH_INTEGRATE {
        let schema = stage_output_json_schema(stage, 100);
        assert_valid_schema(&schema, stage.as_str());

        // Asked for by the schema as well, so customized prompt templates still produce them.
        let blocker = &schema["properties"]["blockers"]["items"];
        let option = &blocker["properties"]["options"]["items"];
        for (node, field) in [(blocker, "brief"), (option, "effect")] {
            assert!(
                node["required"].as_array().unwrap().contains(&json!(field)),
                "{stage:?} does not require {field}"
            );
            assert!(node["properties"][field]["description"].is_string());
        }
    }
}

#[test]
fn validates_stage_handoffs_and_rejects_cross_stage_leaks() {
    let analysis = json!({
        "decision": "proceed",
        "category": "bug",
        "priority": "p2",
        "summary": "root cause found",
        "root_cause": "anchor moves on text change",
        "affected_files": ["src/dropdown_menu.rs"],
        "blockers": []
    });
    let plan = json!({
        "plan_summary": "pin anchor while open",
        "file_changes": [{"path": "src/dropdown_menu.rs", "action": "modify", "purpose": "pin"}],
        "test_plan": [{"case_name": "stays put", "test_file": "tests/dropdown_menu_test.rs", "expected": "ok"}],
        "verification_commands": ["cargo test"],
        "blockers": []
    });
    let implement = json!({
        "status": "completed",
        "summary": "implemented pin and tests",
        "changed_files": ["src/dropdown_menu.rs"],
        "blockers": []
    });
    let verify = json!({
        "verdict": "approve",
        "summary": "all tests passed",
        "checks": [{"name": "tests", "command": "cargo test", "passed": true, "output_excerpt": "ok"}],
        "blocking_issues": [],
        "blockers": []
    });
    let integrate = json!({
        "verdict": "approve",
        "summary": "rebased cleanly",
        "conflicts_resolved": [],
        "checks": [{"name": "tests", "command": "cargo test", "passed": true, "output_excerpt": "ok"}],
        "blocking_issues": [],
        "blockers": []
    });

    let samples = [
        (StageKind::Analysis, &analysis),
        (StageKind::Plan, &plan),
        (StageKind::Implement, &implement),
        (StageKind::Verify, &verify),
        (StageKind::Integrate, &integrate),
    ];

    for (expected_stage, sample) in samples {
        assert!(
            validate_stage_handoff(expected_stage, sample),
            "expected {:?} sample to validate",
            expected_stage
        );
        for (other_stage, _) in samples {
            if other_stage != expected_stage {
                assert!(
                    !validate_stage_handoff(other_stage, sample),
                    "expected {:?} sample to be REJECTED for {:?}",
                    expected_stage,
                    other_stage
                );
            }
        }
    }

    // Cross-stage mismatch description identifies leaked Plan JSON in Implement stage
    let mismatch = describe_stage_handoff_mismatch(StageKind::Implement, &plan);
    assert!(mismatch.contains("Implementation Plan"), "{mismatch}");
    assert!(mismatch.contains("Implement"), "{mismatch}");

    // Invalid enum values and wrong field types are rejected
    let bad_implement = json!({
        "status": "unknown_state",
        "summary": "oops",
        "changed_files": ["a.rs"],
        "blockers": []
    });
    assert!(!validate_stage_handoff(StageKind::Implement, &bad_implement));

    let bad_verify_verdict = json!({
        "verdict": "reject",
        "summary": "wrong enum for verify",
        "checks": [],
        "blocking_issues": [],
        "blockers": []
    });
    assert!(!validate_stage_handoff(StageKind::Verify, &bad_verify_verdict));

    // Guardrails explicitly forbid standalone progress turns
    assert!(DEFAULT_GLOBAL_GUARDRAILS.contains("严禁仅为汇报进度而结束当前回复轮次"));
    assert!(DEFAULT_GLOBAL_GUARDRAILS.contains("最终 `100%` 进度必须与符合本阶段 JSON Schema"));

    // Auto-finalize prompt embeds stage schema and mismatch note
    let fin_prompt = render_auto_finalize_prompt(StageKind::Implement, Some(&mismatch), 60);
    assert!(fin_prompt.contains("Auto-Finalize"), "{fin_prompt}");
    assert!(fin_prompt.contains("changed_files"), "{fin_prompt}");
    assert!(fin_prompt.contains("60 字以内"), "{fin_prompt}");
    assert!(fin_prompt.contains("manual_verification_steps"), "{fin_prompt}");
    assert!(fin_prompt.contains("不要重复修改代码"), "{fin_prompt}");
    assert!(fin_prompt.contains("Implementation Plan"), "{fin_prompt}");
}

#[test]
fn implement_and_verify_prompts_render_commit_conventions_and_issue_reference_policy() {
    let templates = PromptTemplates::default();
    let base_ctx = PromptRenderContext {
        issue: IssueContext {
            source_kind: SOURCE_KIND_GITHUB_ISSUE.to_string(),
            display_ref: "#42".to_string(),
            is_problem: false,
            number: 42,
            title: "Fix token refresh".to_string(),
            body: "Race condition".to_string(),
            author: "octocat".to_string(),
            assignees: vec![],
            labels: vec!["bug".to_string()],
            url: "https://github.com/octocat/demo/issues/42".to_string(),
            comments: String::new(),
            attachments: vec![],
        },
        repo: RepoContext {
            full_name: "octocat/demo".to_string(),
            default_branch: "main".to_string(),
            local_path: "/tmp/demo".to_string(),
            conventions_summary: "Run cargo test".to_string(),
            commit_conventions: String::new(),
            commit_conventions_source: String::new(),
        },
        workspace: WorkspaceContext {
            worktree_path: "/tmp/wt/issue-42".to_string(),
            branch_name: "flowbench/issue-42-fix-token-refresh".to_string(),
            progress_file: "/tmp/wt/issue-42/.flowbench/runs/r1/progress.json".to_string(),
            artifact_dir: "/tmp/artifacts/r1".to_string(),
        },
        handoff: HandoffContext::default(),
        policy: PolicyContext {
            allow_code_edits: true,
            allow_git_commit: true,
            max_fix_loops: 2,
            current_fix_loop: 0,
            auto_resolve_low_risk: false,
            fix_summary_limit: 100,
            squash_commits: true,
        },
        integration: IntegrationContext::default(),
    };

    // 1. GitHub Issue without repo commit conventions -> fallback to Conventional Commits + #42
    let impl_default =
        render_stage_prompt(&templates, StageKind::Implement, None, &base_ctx).unwrap();
    assert!(impl_default.contains("## 仓库工程规范摘要"), "{impl_default}");
    assert!(impl_default.contains("Run cargo test"), "{impl_default}");
    assert!(impl_default.contains("## Git Commit 提交规范"), "{impl_default}");
    assert!(impl_default.contains("Conventional Commits"), "{impl_default}");
    assert!(impl_default.contains("单 Commit 约束"), "{impl_default}");
    assert!(impl_default.contains("git commit --amend"), "{impl_default}");
    assert!(impl_default.contains("关联当前 Issue 编号 `#42`"), "{impl_default}");
    assert!(impl_default.contains("(#42)"), "{impl_default}");

    let mut multi_commit_ctx = base_ctx.clone();
    multi_commit_ctx.policy.squash_commits = false;
    let impl_multi =
        render_stage_prompt(&templates, StageKind::Implement, None, &multi_commit_ctx).unwrap();
    assert!(!impl_multi.contains("单 Commit 约束"), "{impl_multi}");

    let verify_default =
        render_stage_prompt(&templates, StageKind::Verify, None, &base_ctx).unwrap();
    assert!(verify_default.contains("git log main..HEAD"), "{verify_default}");
    assert!(verify_default.contains("关联 `#42`"), "{verify_default}");
    assert!(!verify_default.contains("- Commit 提交规范约束:"), "{verify_default}");

    // 2. GitHub Issue WITH explicit repo-detected commit conventions -> prioritizes repo rules
    let mut with_repo_rules = base_ctx.clone();
    let (detected_text, detected_src) = resolve_commit_conventions(
        None,
        "### AGENTS.md\n## Git Commits\n- Use [修复] prefix in Chinese.",
        Some("Global fallback rule"),
    );
    assert_eq!(detected_src, COMMIT_CONVENTIONS_SOURCE_REPO_DETECTED);
    with_repo_rules.repo.commit_conventions = detected_text;
    with_repo_rules.repo.commit_conventions_source = detected_src;
    let impl_repo =
        render_stage_prompt(&templates, StageKind::Implement, None, &with_repo_rules).unwrap();
    assert!(impl_repo.contains("系统检测到以下仓库提交规范相关内容"), "{impl_repo}");
    assert!(impl_repo.contains("Use [修复] prefix in Chinese."), "{impl_repo}");
    assert!(impl_repo.contains("Global fallback rule"), "{impl_repo}");

    let verify_repo =
        render_stage_prompt(&templates, StageKind::Verify, None, &with_repo_rules).unwrap();
    assert!(verify_repo.contains("Commit 提交规范约束"), "{verify_repo}");
    assert!(verify_repo.contains("Use [修复] prefix in Chinese."), "{verify_repo}");

    // 2b. Per-repository Web override has highest precedence over repo-detected and global default
    let mut with_repo_override = base_ctx.clone();
    let (ov_text, ov_src) = resolve_commit_conventions(
        Some("必须使用中文单行提交，末尾附 (#issue)"),
        "### .commitlintrc.json\n{\"extends\":[\"@commitlint/config-conventional\"]}",
        Some("Global default ignored when repo override is set"),
    );
    assert_eq!(ov_src, COMMIT_CONVENTIONS_SOURCE_REPO_OVERRIDE);
    assert!(ov_text.contains("必须使用中文单行提交"));
    assert!(ov_text.contains(".commitlintrc.json"));
    assert!(!ov_text.contains("Global default ignored"));
    with_repo_override.repo.commit_conventions = ov_text;
    with_repo_override.repo.commit_conventions_source = ov_src;
    let impl_override =
        render_stage_prompt(&templates, StageKind::Implement, None, &with_repo_override)
            .unwrap();
    assert!(
        impl_override.contains("严格遵循当前仓库独立 Commit 提交规范（最高优先级）"),
        "{impl_override}"
    );
    assert!(impl_override.contains("必须使用中文单行提交"), "{impl_override}");

    // 2c. Global default applies when neither repo override nor repo-detected conventions exist
    let mut with_global_default = base_ctx.clone();
    let (gd_text, gd_src) = resolve_commit_conventions(
        Some("   "),
        "",
        Some("默认使用英文 Conventional Commits，footer 写 Refs #issue"),
    );
    assert_eq!(gd_src, COMMIT_CONVENTIONS_SOURCE_GLOBAL_DEFAULT);
    with_global_default.repo.commit_conventions = gd_text;
    with_global_default.repo.commit_conventions_source = gd_src;
    let impl_global =
        render_stage_prompt(&templates, StageKind::Implement, None, &with_global_default)
            .unwrap();
    assert!(
        impl_global.contains("仓库未定义 commit 规范时，严格遵循以下全局默认提交规范"),
        "{impl_global}"
    );
    assert!(
        impl_global.contains("默认使用英文 Conventional Commits"),
        "{impl_global}"
    );

    // 3. Problem task (non-GitHub Issue) -> MUST warn against referencing #1 / Closes #1
    let mut problem_ctx = base_ctx.clone();
    problem_ctx.issue.source_kind = crate::models::SOURCE_KIND_PROBLEM.to_string();
    problem_ctx.issue.display_ref = "P-1".to_string();
    problem_ctx.issue.is_problem = true;
    problem_ctx.issue.number = 1;
    let impl_problem =
        render_stage_prompt(&templates, StageKind::Implement, None, &problem_ctx).unwrap();
    assert!(impl_problem.contains("并非 GitHub Issue"), "{impl_problem}");
    assert!(impl_problem.contains("请勿在 commit 中写入 `#1`"), "{impl_problem}");
    assert!(!impl_problem.contains("关联当前 Issue 编号"), "{impl_problem}");

    let verify_problem =
        render_stage_prompt(&templates, StageKind::Verify, None, &problem_ctx).unwrap();
    assert!(verify_problem.contains("不写入无关的 GitHub Issue `#1` 引用"), "{verify_problem}");

    // 4. allow_git_commit = false -> omits Git Commit section and commit audit instructions
    let mut no_commit_ctx = base_ctx;
    no_commit_ctx.policy.allow_git_commit = false;
    let impl_no_commit =
        render_stage_prompt(&templates, StageKind::Implement, None, &no_commit_ctx).unwrap();
    assert!(!impl_no_commit.contains("## Git Commit 提交规范"), "{impl_no_commit}");
    assert!(impl_no_commit.contains("保留改动在工作区暂不提交"), "{impl_no_commit}");

    let verify_no_commit =
        render_stage_prompt(&templates, StageKind::Verify, None, &no_commit_ctx).unwrap();
    assert!(!verify_no_commit.contains("git log main..HEAD"), "{verify_no_commit}");
}

#[test]
fn dismissed_blockers_are_excluded_and_auto_continue_prompt_guides_remaining_work() {
    let dismissed = DecisionBlocker {
        id: "01DISMISSED".to_string(),
        work_item_id: "repo#18".to_string(),
        stage_run_id: None,
        stage: "analysis".to_string(),
        local_key: "qa-repro-missing".to_string(),
        category: BlockerCategory::MissingInfo,
        severity: BlockerSeverity::Blocking,
        title: "缺少 QA 复测".to_string(),
        brief: String::new(),
        context: "等待 QA 回复".to_string(),
        impact: "无法定性".to_string(),
        resume_target: ResumeTarget::CurrentStageRerun,
        options: vec![],
        recommended_option_id: None,
        recommendation_reason: None,
        status: BlockerStatus::Dismissed,
        selected_option_id: None,
        custom_instruction: Some("已挂起等待外部回复：等 QA 复测".to_string()),
        resolved_at: Some(Utc::now()),
        created_at: Utc::now(),
    };
    assert_eq!(format_user_decisions_markdown(&[dismissed]), "");

    let cont = render_auto_continue_prompt(
        StageKind::Implement,
        Some("输出 JSON 实际匹配 Implementation Plan 阶段"),
        Some(85),
        Some("执行定向单测与架构检查"),
        &[
            "src/media/viewer.rs".to_string(),
            "locales/en.json".to_string(),
        ],
        true,
        100,
    );
    assert!(cont.contains("FlowBench Auto-Continue"), "{cont}");
    assert!(cont.contains("85%"), "{cont}");
    assert!(cont.contains("执行定向单测与架构检查"), "{cont}");
    assert!(cont.contains("viewer.rs"), "{cont}");
    assert!(cont.contains("git commit"), "{cont}");
    assert!(cont.contains("不要重复已完成的代码修改"), "{cont}");

    let templates = PromptTemplates::default();
    let mut ctx = PromptRenderContext::default();
    ctx.policy.auto_resolve_low_risk = true;
    let rendered = render_stage_prompt(&templates, StageKind::Analysis, None, &ctx).unwrap();
    assert!(rendered.contains("低风险自动推进已开启"), "{rendered}");
    assert!(rendered.contains("不抛前提未成立的假想卡点"), "{rendered}");
}
