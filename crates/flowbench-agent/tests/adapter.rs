use std::collections::HashMap;
use std::path::{Path, PathBuf};

use flowbench_agent::*;
use flowbench_core::{AgentKind, PermissionMode, SessionStrategy, StageAgentSpec, ThinkingLevel};

const EXPECTED_AGY_READ_ONLY_SETTINGS: &str = r#"{"permissions":{"deny":["write_file(*)"]}}"#;

fn base_input(
    agent: AgentKind,
    thinking: ThinkingLevel,
    perm: PermissionMode,
) -> CommandBuildInput {
    CommandBuildInput {
        spec: StageAgentSpec {
            agent,
            binary_override: Some(PathBuf::from("/bin/sh")),
            model: Some("test-model".to_string()),
            thinking_level: thinking,
            permission_mode: perm,
            session_strategy: SessionStrategy::Fresh,
            timeout_secs: 300,
            max_budget_usd: Some(2.5),
            extra_args: vec![],
            custom_command_template: None,
        },
        worktree_path: PathBuf::from("/tmp/wt/issue-42"),
        artifact_dir: PathBuf::from("/tmp/art/run-1"),
        prompt_text: "hello".to_string(),
        schema_json: Some(serde_json::json!({"type": "object"})),
        previous_session_id: None,
        global_binary_overrides: HashMap::new(),
        attachment_paths: vec![],
    }
}

#[test]
fn builds_claude_commands_for_all_modes_and_thinking() {
    let cmd = build_agent_command(&base_input(
        AgentKind::Claude,
        ThinkingLevel::None,
        PermissionMode::ReadOnly,
    ));
    assert!(cmd.args.contains(&"--output-format".to_string()));
    assert!(cmd.args.contains(&"stream-json".to_string()));
    assert!(cmd.args.contains(&"--session-id".to_string()));
    assert!(cmd.args.contains(&"plan".to_string()));
    assert!(cmd.args.contains(&"low".to_string()));
    assert!(cmd.args.contains(&"--max-budget-usd".to_string()));
    assert!(!cmd.warnings.is_empty());
    assert!(cmd.preassigned_session_id.is_some());

    let cmd_auto = build_agent_command(&base_input(
        AgentKind::Claude,
        ThinkingLevel::Max,
        PermissionMode::AutoApprove,
    ));
    assert!(cmd_auto.args.contains(&"bypassPermissions".to_string()));
    assert!(cmd_auto.args.contains(&"max".to_string()));
    assert!(cmd_auto.warnings.is_empty());
}

#[test]
fn builds_codex_commands_correctly() {
    let cmd = build_agent_command(&base_input(
        AgentKind::Codex,
        ThinkingLevel::Max,
        PermissionMode::WorkspaceWrite,
    ));
    assert_eq!(cmd.args[0], "exec");
    assert!(cmd.args.contains(&"--json".to_string()));
    assert!(
        cmd.args
            .contains(&"model_reasoning_effort=\"xhigh\"".to_string())
    );
    assert!(cmd.args.contains(&"workspace-write".to_string()));
    assert!(cmd.args.contains(&"--approve-for-me".to_string()));
    assert!(cmd.args.contains(&"--output-schema".to_string()));
    assert_eq!(cmd.args.last().unwrap(), "-");
    assert!(cmd.codex_last_message_file.is_some());

    let cmd_ro = build_agent_command(&base_input(
        AgentKind::Codex,
        ThinkingLevel::None,
        PermissionMode::ReadOnly,
    ));
    assert!(
        cmd_ro
            .args
            .contains(&"model_reasoning_effort=\"minimal\"".to_string())
    );
    assert!(cmd_ro.args.contains(&"read-only".to_string()));
}

#[test]
fn builds_agy_commands_with_base_model_and_effort_without_conflict() {
    let mut input = base_input(
        AgentKind::Agy,
        ThinkingLevel::Xhigh,
        PermissionMode::AutoApprove,
    );
    input.spec.model = Some("gemini-4-neon".to_string());
    let cmd = build_agent_command(&input);
    assert!(!cmd.prompt_via_stdin);
    assert_eq!(cmd.args[0], "--output-format");
    assert_eq!(cmd.args[1], "stream-json");
    assert!(cmd.args.contains(&"gemini-4-neon".to_string()));
    assert!(cmd.args.contains(&"--effort".to_string()));
    assert!(cmd.args.contains(&"xhigh".to_string()));
    assert!(cmd.args.contains(&"auto".to_string()));
    assert!(
        cmd.args
            .contains(&"--dangerously-skip-permissions".to_string())
    );
    assert!(!cmd.args.contains(&"--sandbox".to_string()));
    assert_eq!(cmd.args[cmd.args.len() - 2], "--print");
    assert_eq!(cmd.args[cmd.args.len() - 1], "hello");

    // ReadOnly & WorkspaceWrite use `--mode auto --sandbox` so headless `--print` runs
    // auto-allow sandboxed shell commands without `--mode plan` / `--mode accept-edits`
    // `request-review` denials; ReadOnly additionally enforces `write_file(*)` deny via
    // session-scoped `--settings`.
    let ro_cmd = build_agent_command(&base_input(
        AgentKind::Agy,
        ThinkingLevel::Xhigh,
        PermissionMode::ReadOnly,
    ));
    assert!(ro_cmd.args.contains(&"auto".to_string()));
    assert!(!ro_cmd.args.contains(&"plan".to_string()));
    assert!(ro_cmd.args.contains(&"--sandbox".to_string()));
    assert!(ro_cmd.args.contains(&"--settings".to_string()));
    assert!(ro_cmd.args.contains(&EXPECTED_AGY_READ_ONLY_SETTINGS.to_string()));
    assert!(
        !ro_cmd
            .args
            .contains(&"--dangerously-skip-permissions".to_string())
    );

    let ws_cmd = build_agent_command(&base_input(
        AgentKind::Agy,
        ThinkingLevel::High,
        PermissionMode::WorkspaceWrite,
    ));
    assert!(ws_cmd.args.contains(&"auto".to_string()));
    assert!(!ws_cmd.args.contains(&"accept-edits".to_string()));
    assert!(ws_cmd.args.contains(&"--sandbox".to_string()));
    assert!(!ws_cmd.args.contains(&"--settings".to_string()));

    // Do not duplicate `--sandbox`, `--mode`, or `--settings` when overridden via extra_args
    let mut custom_extra = base_input(
        AgentKind::Agy,
        ThinkingLevel::High,
        PermissionMode::ReadOnly,
    );
    custom_extra.spec.extra_args = vec![
        "--mode".to_string(),
        "plan".to_string(),
        "--sandbox".to_string(),
        "--settings".to_string(),
        "{}".to_string(),
    ];
    let dedup_cmd = build_agent_command(&custom_extra);
    assert_eq!(
        dedup_cmd
            .args
            .iter()
            .filter(|a| a.as_str() == "--mode")
            .count(),
        1
    );
    assert_eq!(
        dedup_cmd
            .args
            .iter()
            .filter(|a| a.as_str() == "--sandbox")
            .count(),
        1
    );
    assert_eq!(
        dedup_cmd
            .args
            .iter()
            .filter(|a| a.as_str() == "--settings")
            .count(),
        1
    );

    custom_extra.spec.extra_args = vec!["--dangerously-skip-permissions".to_string()];
    let skip_override_cmd = build_agent_command(&custom_extra);
    assert!(!skip_override_cmd.args.contains(&"--sandbox".to_string()));
    assert!(!skip_override_cmd.args.contains(&"--settings".to_string()));
    assert!(
        skip_override_cmd
            .args
            .contains(&"--dangerously-skip-permissions".to_string())
    );

    // If user passes a suffixed model AND an explicit thinking level, normalize to base model + --effort
    input.spec.model = Some("gemini-4-neon-medium".to_string());
    input.spec.thinking_level = ThinkingLevel::High;
    let cmd2 = build_agent_command(&input);
    assert!(cmd2.args.contains(&"gemini-4-neon".to_string()));
    assert!(cmd2.args.contains(&"--effort".to_string()));
    assert!(cmd2.args.contains(&"high".to_string()));
    assert!(!cmd2.warnings.is_empty());
}

#[test]
fn builds_opencode_commands_and_resume_formats() {
    let mut input = base_input(
        AgentKind::Opencode,
        ThinkingLevel::High,
        PermissionMode::ReadOnly,
    );
    input.spec.model = Some("zhipuai-coding-plan/glm-5.4".to_string());
    let cmd = build_agent_command(&input);
    assert_eq!(cmd.args[0], "run");
    assert!(cmd.args.contains(&"--format".to_string()));
    assert!(cmd.args.contains(&"--thinking".to_string()));
    assert!(
        cmd.args
            .contains(&"zhipuai-coding-plan/glm-5.4#high".to_string())
    );
    assert!(cmd.args.contains(&"--agent".to_string()));
    assert!(cmd.args.contains(&"plan".to_string()));

    assert_eq!(
        build_resume_command(&AgentKind::Claude, Path::new("/tmp/wt"), "sid-1"),
        "cd '/tmp/wt' && claude --resume 'sid-1'"
    );
    assert_eq!(
        build_resume_command(&AgentKind::Codex, Path::new("/tmp/wt"), "thr-2"),
        "cd '/tmp/wt' && codex resume 'thr-2'"
    );
    assert_eq!(
        build_resume_command(&AgentKind::Agy, Path::new("/tmp/wt"), "conv-3"),
        "cd '/tmp/wt' && agy --resume 'conv-3'"
    );
    assert_eq!(
        build_resume_command(&AgentKind::Opencode, Path::new("/tmp/wt"), "ses_4"),
        "cd '/tmp/wt' && opencode --session 'ses_4' '/tmp/wt'"
    );
}

#[test]
fn attaches_uploaded_images_for_codex_and_opencode() {
    let img = PathBuf::from("/tmp/wt/issue-42/.flowbench/attachments/01_shot.png");

    let mut codex_input = base_input(
        AgentKind::Codex,
        ThinkingLevel::High,
        PermissionMode::ReadOnly,
    );
    codex_input.attachment_paths = vec![img.clone()];
    let codex_cmd = build_agent_command(&codex_input);
    let i_idx = codex_cmd.args.iter().position(|a| a == "-i").unwrap();
    let o_idx = codex_cmd.args.iter().position(|a| a == "-o").unwrap();
    assert_eq!(codex_cmd.args[i_idx + 1], img.to_string_lossy());
    assert!(i_idx < o_idx, "codex -i must precede -o so - stdin is never swallowed");
    assert_eq!(codex_cmd.args.last().unwrap(), "-");

    let mut oc_input = base_input(
        AgentKind::Opencode,
        ThinkingLevel::Default,
        PermissionMode::ReadOnly,
    );
    oc_input.attachment_paths = vec![img.clone()];
    let oc_cmd = build_agent_command(&oc_input);
    let f_idx = oc_cmd.args.iter().position(|a| a == "-f").unwrap();
    assert_eq!(oc_cmd.args[f_idx + 1], img.to_string_lossy());
}
