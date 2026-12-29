use std::collections::HashMap;
use std::fs;
use std::time::Duration;

use flowbench_agent::{
    AgentRunOptions, CommandBuildInput, RunOutcomeKind, RunnerNotification, StopReason,
    build_agent_command, run_agent_process,
};
use flowbench_core::{AgentKind, ProxyConfig, StageKind};
use tokio::sync::{mpsc, watch};

use flowbench_core::{PermissionMode, SessionStrategy, StageAgentSpec, ThinkingLevel};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn graceful_process_group_termination_preserves_session_id() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake_agent.sh");
    fs::write(
        &script,
        "#!/bin/sh\n\
         echo '{\"type\":\"thread.started\",\"thread_id\":\"thr-graceful-99\"}'\n\
         echo '[FLOWBENCH_PROGRESS] {\"percent\": 30, \"step\": \"分析中\"}'\n\
         trap 'echo \"{\\\"type\\\":\\\"status\\\",\\\"detail\\\":\\\"flushed\\\"}\"; exit 0' TERM\n\
         sleep 30 &\n\
         wait $!\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
    }

    let worktree = dir.path().join("wt");
    let artifact = dir.path().join("art");
    fs::create_dir_all(&worktree).unwrap();
    fs::create_dir_all(&artifact).unwrap();

    let built = build_agent_command(&CommandBuildInput {
        spec: StageAgentSpec {
            agent: AgentKind::Codex,
            binary_override: Some(script),
            model: None,
            thinking_level: ThinkingLevel::Default,
            permission_mode: PermissionMode::ReadOnly,
            session_strategy: SessionStrategy::Fresh,
            timeout_secs: 60,
            max_budget_usd: None,
            extra_args: vec![],
            custom_command_template: None,
        },
        worktree_path: worktree.clone(),
        artifact_dir: artifact.clone(),
        prompt_text: "test prompt".to_string(),
        schema_json: None,
        previous_session_id: None,
        global_binary_overrides: HashMap::new(),
        attachment_paths: vec![],
    });

    let (stop_tx, stop_rx) = watch::channel(StopReason::None);
    let (notify_tx, mut notify_rx) = mpsc::unbounded_channel();

    let run_handle = tokio::spawn(run_agent_process(
        AgentRunOptions {
            agent: AgentKind::Codex,
            expected_stage: None,
            output_matcher: None,
            command: built,
            prompt_text: "test prompt".to_string(),
            schema_json: None,
            timeout: Duration::from_secs(30),
            grace_period: Duration::from_secs(2),
            extra_env: HashMap::new(),
            proxy: ProxyConfig::default(),
        },
        stop_rx,
        notify_tx,
    ));

    // Wait until session_id is captured in real time, then trigger PausedByUser
    let mut captured_sid = None;
    while let Some(ev) = notify_rx.recv().await {
        if let RunnerNotification::SessionCaptured { session_id, .. } = ev {
            captured_sid = Some(session_id);
            stop_tx.send(StopReason::PausedByUser).unwrap();
            break;
        }
    }

    let res = run_handle.await.unwrap().unwrap();
    assert_eq!(captured_sid.as_deref(), Some("thr-graceful-99"));
    assert_eq!(res.outcome, RunOutcomeKind::PausedByUser);
    assert_eq!(res.session_id.as_deref(), Some("thr-graceful-99"));
    assert!(
        res.resume_command
            .as_deref()
            .unwrap()
            .contains("codex resume 'thr-graceful-99'")
    );
    assert!(artifact.join("raw_stdout.ndjson").exists());
    assert!(artifact.join("run_events.jsonl").exists());
}

#[tokio::test]
async fn custom_and_direct_proxy_env_vars_reach_agent_subprocess() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("env_echo.sh");
    fs::write(
        &script,
        "#!/bin/sh\n\
         cat >/dev/null\n\
         printf '{\"type\":\"result\",\"structured_output\":{\"status\":\"completed\",\"summary\":\"HTTPS=%s ALL=%s NO=%s\",\"changed_files\":[],\"blockers\":[]}}\\n' \"$HTTPS_PROXY\" \"$ALL_PROXY\" \"$NO_PROXY\"\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
    }

    let worktree = dir.path().join("wt");
    let artifact = dir.path().join("art");
    fs::create_dir_all(&worktree).unwrap();
    fs::create_dir_all(&artifact).unwrap();

    let built = build_agent_command(&CommandBuildInput {
        spec: StageAgentSpec {
            agent: AgentKind::Codex,
            binary_override: Some(script),
            model: None,
            thinking_level: ThinkingLevel::Default,
            permission_mode: PermissionMode::ReadOnly,
            session_strategy: SessionStrategy::Fresh,
            timeout_secs: 30,
            max_budget_usd: None,
            extra_args: vec![],
            custom_command_template: None,
        },
        worktree_path: worktree,
        artifact_dir: artifact,
        prompt_text: "hi".to_string(),
        schema_json: None,
        previous_session_id: None,
        global_binary_overrides: HashMap::new(),
        attachment_paths: vec![],
    });

    let (_stop_tx, stop_rx) = watch::channel(StopReason::None);
    let (notify_tx, _notify_rx) = mpsc::unbounded_channel();
    let res = run_agent_process(
        AgentRunOptions {
            agent: AgentKind::Codex,
            expected_stage: None,
            output_matcher: None,
            command: built.clone(),
            prompt_text: "hi".to_string(),
            schema_json: None,
            timeout: Duration::from_secs(15),
            grace_period: Duration::from_secs(1),
            extra_env: HashMap::new(),
            proxy: ProxyConfig {
                mode: flowbench_core::ProxyMode::Custom,
                http_proxy: Some("http://127.0.0.1:7890".to_string()),
                https_proxy: None,
                all_proxy: Some("socks5://127.0.0.1:7891".to_string()),
                no_proxy: Some("corp.local".to_string()),
            },
        },
        stop_rx.clone(),
        notify_tx.clone(),
    )
    .await
    .unwrap();

    let summary = res
        .structured_output
        .unwrap()
        .get("summary")
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();
    assert!(summary.contains("HTTPS=http://127.0.0.1:7890"), "{summary}");
    assert!(summary.contains("ALL=socks5://127.0.0.1:7891"), "{summary}");
    assert!(summary.contains("corp.local"), "{summary}");
    assert!(summary.contains("127.0.0.1"), "{summary}");

    // Direct mode clears proxy env vars completely
    let res_direct = run_agent_process(
        AgentRunOptions {
            agent: AgentKind::Codex,
            expected_stage: None,
            output_matcher: None,
            command: built,
            prompt_text: "hi".to_string(),
            schema_json: None,
            timeout: Duration::from_secs(15),
            grace_period: Duration::from_secs(1),
            extra_env: HashMap::new(),
            proxy: ProxyConfig {
                mode: flowbench_core::ProxyMode::Direct,
                ..Default::default()
            },
        },
        stop_rx,
        notify_tx,
    )
    .await
    .unwrap();
    let summary_direct = res_direct
        .structured_output
        .unwrap()
        .get("summary")
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(summary_direct, "HTTPS= ALL= NO=");
}

#[tokio::test]
async fn agy_exit_zero_with_denied_actions_and_no_handoff_is_marked_failed() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake_agy_denied.sh");
    fs::write(
        &script,
        "#!/bin/sh\n\
         echo '{\"event\":\"init\",\"conversation_id\":\"conv-denied-1\",\"init\":{\"model\":\"gemini-4-neon\"}}'\n\
         echo '{\"event\":\"step_update\",\"step_update\":{\"conversation_id\":\"conv-denied-1\",\"step_index\":3,\"state\":\"ERROR\",\"step_type\":\"tool\",\"tool_name\":\"run_command\",\"tool_info\":{\"name\":\"run_command\",\"error\":{\"type\":\"TOOL_ERROR\",\"message\":\"permission check failed for unsandboxed \\\"find App\\\": user denied permission to run command\"}}}}'\n\
         echo '{\"event\":\"result\",\"result\":{\"conversation_id\":\"conv-denied-1\",\"status\":\"SUCCESS\",\"response\":\"[FLOWBENCH_PROGRESS] {\\\"percent\\\": 15, \\\"step\\\": \\\"分析\\\"}\",\"num_turns\":1,\"denied_actions\":[{\"action\":\"command\",\"display_name\":\"Bash\"}]}}'\n\
         exit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
    }

    let worktree = dir.path().join("wt");
    let artifact = dir.path().join("art");
    fs::create_dir_all(&worktree).unwrap();
    fs::create_dir_all(&artifact).unwrap();

    let built = build_agent_command(&CommandBuildInput {
        spec: StageAgentSpec {
            agent: AgentKind::Agy,
            binary_override: Some(script),
            model: Some("gemini-4-neon".to_string()),
            thinking_level: ThinkingLevel::Xhigh,
            permission_mode: PermissionMode::ReadOnly,
            session_strategy: SessionStrategy::Fresh,
            timeout_secs: 30,
            max_budget_usd: None,
            extra_args: vec![],
            custom_command_template: None,
        },
        worktree_path: worktree,
        artifact_dir: artifact,
        prompt_text: "analyze".to_string(),
        schema_json: None,
        previous_session_id: None,
        global_binary_overrides: HashMap::new(),
        attachment_paths: vec![],
    });

    let (_stop_tx, stop_rx) = watch::channel(StopReason::None);
    let (notify_tx, _notify_rx) = mpsc::unbounded_channel();
    let res = run_agent_process(
        AgentRunOptions {
            agent: AgentKind::Agy,
            expected_stage: None,
            output_matcher: None,
            command: built,
            prompt_text: "analyze".to_string(),
            schema_json: None,
            timeout: Duration::from_secs(15),
            grace_period: Duration::from_secs(1),
            extra_env: HashMap::new(),
            proxy: ProxyConfig::default(),
        },
        stop_rx,
        notify_tx,
    )
    .await
    .unwrap();

    assert_eq!(res.outcome, RunOutcomeKind::Failed);
    assert!(res.diagnostics.has_permission_denial());
    let err = res.error_message.as_deref().unwrap();
    assert!(err.contains("Bash (command)"), "{err}");
    assert!(err.contains("permission check failed"), "{err}");
    assert!(err.contains("--sandbox"), "{err}");
}

#[tokio::test]
async fn claude_nonzero_exit_with_empty_stderr_surfaces_stdout_api_error() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake_claude_403.sh");
    fs::write(
        &script,
        "#!/bin/sh\n\
         cat >/dev/null\n\
         echo '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"cld-403\"}'\n\
         echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":true,\"api_error_status\":403,\"api_error\":\"network_edge_blocked\",\"result\":\"API Error: Request blocked before it reached Anthropic API (HTTP 403)\"}'\n\
         exit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
    }

    let worktree = dir.path().join("wt");
    let artifact = dir.path().join("art");
    fs::create_dir_all(&worktree).unwrap();
    fs::create_dir_all(&artifact).unwrap();

    let built = build_agent_command(&CommandBuildInput {
        spec: StageAgentSpec {
            agent: AgentKind::Claude,
            binary_override: Some(script),
            model: Some("sonnet".to_string()),
            thinking_level: ThinkingLevel::High,
            permission_mode: PermissionMode::ReadOnly,
            session_strategy: SessionStrategy::Fresh,
            timeout_secs: 30,
            max_budget_usd: None,
            extra_args: vec![],
            custom_command_template: None,
        },
        worktree_path: worktree,
        artifact_dir: artifact,
        prompt_text: "analyze".to_string(),
        schema_json: None,
        previous_session_id: None,
        global_binary_overrides: HashMap::new(),
        attachment_paths: vec![],
    });

    let (_stop_tx, stop_rx) = watch::channel(StopReason::None);
    let (notify_tx, _notify_rx) = mpsc::unbounded_channel();
    let res = run_agent_process(
        AgentRunOptions {
            agent: AgentKind::Claude,
            expected_stage: None,
            output_matcher: None,
            command: built,
            prompt_text: "analyze".to_string(),
            schema_json: None,
            timeout: Duration::from_secs(15),
            grace_period: Duration::from_secs(1),
            extra_env: HashMap::new(),
            proxy: ProxyConfig::default(),
        },
        stop_rx,
        notify_tx,
    )
    .await
    .unwrap();

    assert_eq!(res.outcome, RunOutcomeKind::Failed);
    let err = res.error_message.as_deref().unwrap();
    assert!(err.contains("Agent exited with code 1"), "{err}");
    assert!(err.contains("HTTP 403"), "{err}");
    assert!(res.stderr_excerpt.is_empty());
}

#[tokio::test]
async fn agy_exit_zero_with_denied_action_but_valid_handoff_still_completes() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake_agy_recovered.sh");
    fs::write(
        &script,
        "#!/bin/sh\n\
         echo '{\"event\":\"init\",\"conversation_id\":\"conv-ok-1\",\"init\":{\"model\":\"gemini-4-neon\"}}'\n\
         echo '{\"event\":\"result\",\"result\":{\"conversation_id\":\"conv-ok-1\",\"status\":\"SUCCESS\",\"response\":\"{\\\"decision\\\":\\\"proceed\\\",\\\"summary\\\":\\\"analyzed via read tools\\\",\\\"blockers\\\":[]}\",\"denied_actions\":[{\"action\":\"command\",\"display_name\":\"Bash\"}]}}'\n\
         exit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
    }

    let worktree = dir.path().join("wt");
    let artifact = dir.path().join("art");
    fs::create_dir_all(&worktree).unwrap();
    fs::create_dir_all(&artifact).unwrap();

    let built = build_agent_command(&CommandBuildInput {
        spec: StageAgentSpec {
            agent: AgentKind::Agy,
            binary_override: Some(script),
            model: Some("gemini-4-neon".to_string()),
            thinking_level: ThinkingLevel::Xhigh,
            permission_mode: PermissionMode::ReadOnly,
            session_strategy: SessionStrategy::Fresh,
            timeout_secs: 30,
            max_budget_usd: None,
            extra_args: vec![],
            custom_command_template: None,
        },
        worktree_path: worktree,
        artifact_dir: artifact,
        prompt_text: "analyze".to_string(),
        schema_json: None,
        previous_session_id: None,
        global_binary_overrides: HashMap::new(),
        attachment_paths: vec![],
    });

    let (_stop_tx, stop_rx) = watch::channel(StopReason::None);
    let (notify_tx, _notify_rx) = mpsc::unbounded_channel();
    let res = run_agent_process(
        AgentRunOptions {
            agent: AgentKind::Agy,
            expected_stage: None,
            output_matcher: None,
            command: built,
            prompt_text: "analyze".to_string(),
            schema_json: None,
            timeout: Duration::from_secs(15),
            grace_period: Duration::from_secs(1),
            extra_env: HashMap::new(),
            proxy: ProxyConfig::default(),
        },
        stop_rx,
        notify_tx,
    )
    .await
    .unwrap();

    assert_eq!(res.outcome, RunOutcomeKind::Completed);
    assert!(res.structured_output.is_some());
    assert!(res.diagnostics.has_permission_denial());
}

#[tokio::test]
async fn agy_exit_zero_with_error_status_is_marked_failed() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake_agy_err.sh");
    fs::write(
        &script,
        "#!/bin/sh\n\
         echo '{\"event\":\"init\",\"conversation_id\":\"conv-err-1\",\"init\":{\"model\":\"gemini-4-neon\"}}'\n\
         echo '{\"event\":\"result\",\"result\":{\"conversation_id\":\"conv-err-1\",\"status\":\"ERROR\",\"error\":{\"message\":\"quota exceeded\"}}}'\n\
         exit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
    }

    let worktree = dir.path().join("wt");
    let artifact = dir.path().join("art");
    fs::create_dir_all(&worktree).unwrap();
    fs::create_dir_all(&artifact).unwrap();

    let built = build_agent_command(&CommandBuildInput {
        spec: StageAgentSpec {
            agent: AgentKind::Agy,
            binary_override: Some(script),
            model: Some("gemini-4-neon".to_string()),
            thinking_level: ThinkingLevel::Xhigh,
            permission_mode: PermissionMode::ReadOnly,
            session_strategy: SessionStrategy::Fresh,
            timeout_secs: 30,
            max_budget_usd: None,
            extra_args: vec![],
            custom_command_template: None,
        },
        worktree_path: worktree,
        artifact_dir: artifact,
        prompt_text: "analyze".to_string(),
        schema_json: None,
        previous_session_id: None,
        global_binary_overrides: HashMap::new(),
        attachment_paths: vec![],
    });

    let (_stop_tx, stop_rx) = watch::channel(StopReason::None);
    let (notify_tx, _notify_rx) = mpsc::unbounded_channel();
    let res = run_agent_process(
        AgentRunOptions {
            agent: AgentKind::Agy,
            expected_stage: None,
            output_matcher: None,
            command: built,
            prompt_text: "analyze".to_string(),
            schema_json: None,
            timeout: Duration::from_secs(15),
            grace_period: Duration::from_secs(1),
            extra_env: HashMap::new(),
            proxy: ProxyConfig::default(),
        },
        stop_rx,
        notify_tx,
    )
    .await
    .unwrap();

    assert_eq!(res.outcome, RunOutcomeKind::Failed);
    assert!(
        res.error_message
            .as_deref()
            .unwrap()
            .contains("quota exceeded")
    );
}

#[tokio::test]
async fn agy_runner_enforces_expected_stage_for_nested_structured_output() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake_agy_stale_plan.sh");
    fs::write(
        &script,
        "#!/bin/sh\n\
         echo '{\"event\":\"init\",\"conversation_id\":\"conv-stale-1\",\"init\":{\"model\":\"gemini-4-neon\"}}'\n\
         echo '{\"event\":\"result\",\"result\":{\"conversation_id\":\"conv-stale-1\",\"status\":\"SUCCESS\",\"response\":\"[FLOWBENCH_PROGRESS] {\\\"percent\\\": 100, \\\"step\\\": \\\"完成实现\\\"}\",\"structured_output\":{\"plan_summary\":\"stale plan\",\"file_changes\":[],\"test_plan\":[],\"verification_commands\":[],\"blockers\":[]}}}'\n\
         exit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
    }

    let worktree = dir.path().join("wt");
    let artifact = dir.path().join("art");
    fs::create_dir_all(&worktree).unwrap();
    fs::create_dir_all(&artifact).unwrap();

    let built = build_agent_command(&CommandBuildInput {
        spec: StageAgentSpec {
            agent: AgentKind::Agy,
            binary_override: Some(script),
            model: Some("gemini-4-neon".to_string()),
            thinking_level: ThinkingLevel::High,
            permission_mode: PermissionMode::AutoApprove,
            session_strategy: SessionStrategy::Fresh,
            timeout_secs: 30,
            max_budget_usd: None,
            extra_args: vec![],
            custom_command_template: None,
        },
        worktree_path: worktree,
        artifact_dir: artifact,
        prompt_text: "implement".to_string(),
        schema_json: None,
        previous_session_id: None,
        global_binary_overrides: HashMap::new(),
        attachment_paths: vec![],
    });

    let (_stop_tx, stop_rx) = watch::channel(StopReason::None);
    let (notify_tx, _notify_rx) = mpsc::unbounded_channel();
    let res = run_agent_process(
        AgentRunOptions {
            agent: AgentKind::Agy,
            expected_stage: Some(StageKind::Implement),
            output_matcher: None,
            command: built,
            prompt_text: "implement".to_string(),
            schema_json: None,
            timeout: Duration::from_secs(15),
            grace_period: Duration::from_secs(1),
            extra_env: HashMap::new(),
            proxy: ProxyConfig::default(),
        },
        stop_rx,
        notify_tx,
    )
    .await
    .unwrap();

    assert_eq!(res.outcome, RunOutcomeKind::Completed);
    assert!(res.structured_output.is_none());
    assert_eq!(res.session_id.as_deref(), Some("conv-stale-1"));
    assert!(
        res.diagnostics
            .rejected_structured_output
            .as_deref()
            .unwrap()
            .contains("Implementation Plan")
    );
}
