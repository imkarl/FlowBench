use std::collections::HashMap;
use std::path::{Path, PathBuf};

use flowbench_core::{AgentKind, PermissionMode, SessionStrategy, StageAgentSpec, ThinkingLevel};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::catalog::split_agy_model_effort_suffix;
use crate::discovery::resolve_agent_binary;

/// Shell single-quote helper safe for macOS/Linux POSIX shells.
pub fn shell_quote(s: &str) -> String {
    let escaped = s.replace('\'', "'\\''");
    format!("'{escaped}'")
}

/// Builds the exact terminal resume command per Section 6.2.
pub fn build_resume_command(agent: &AgentKind, worktree: &Path, session_id: &str) -> String {
    let wt = shell_quote(&worktree.to_string_lossy());
    let sid = shell_quote(session_id);
    match agent {
        AgentKind::Claude => format!("cd {wt} && claude --resume {sid}"),
        AgentKind::Codex => format!("cd {wt} && codex resume {sid}"),
        AgentKind::Agy => format!("cd {wt} && agy --resume {sid}"),
        AgentKind::Opencode => format!("cd {wt} && opencode --session {sid} {wt}"),
        AgentKind::Custom(name) => format!("cd {wt} && {name} --resume {sid}"),
    }
}

#[derive(Debug, Clone)]
pub struct CommandBuildInput {
    pub spec: StageAgentSpec,
    pub worktree_path: PathBuf,
    pub artifact_dir: PathBuf,
    pub prompt_text: String,
    pub schema_json: Option<serde_json::Value>,
    pub previous_session_id: Option<String>,
    pub global_binary_overrides: HashMap<String, String>,
    pub attachment_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuiltAgentCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub preassigned_session_id: Option<String>,
    pub prompt_via_stdin: bool,
    pub prompt_file: PathBuf,
    pub schema_file: Option<PathBuf>,
    pub codex_last_message_file: Option<PathBuf>,
    pub warnings: Vec<String>,
    pub cli_command_redacted: String,
    pub preview_resume_command: String,
}

const AGY_READ_ONLY_SETTINGS: &str = r#"{"permissions":{"deny":["write_file(*)"]}}"#;

fn agy_is_fixed_tierless_model(model: &str) -> bool {
    model
        .to_ascii_lowercase()
        .starts_with("gemini-pro-orchestrator")
}

pub fn build_agent_command(input: &CommandBuildInput) -> BuiltAgentCommand {
    let mut warnings = Vec::new();
    let spec = &input.spec;

    let discovered = resolve_agent_binary(
        &spec.agent,
        spec.binary_override.as_deref(),
        &input.global_binary_overrides,
    );
    let program = discovered
        .as_ref()
        .map(|d| d.path.clone())
        .unwrap_or_else(|| match &spec.agent {
            AgentKind::Claude => PathBuf::from("claude"),
            AgentKind::Codex => PathBuf::from("codex"),
            AgentKind::Agy => PathBuf::from("agy"),
            AgentKind::Opencode => PathBuf::from("opencode"),
            AgentKind::Custom(name) => PathBuf::from(name),
        });

    let prompt_file = input.artifact_dir.join("prompt.md");
    let schema_file = input
        .schema_json
        .as_ref()
        .map(|_| input.artifact_dir.join("output_schema.json"));
    let mut codex_last_message_file = None;
    let mut preassigned_session_id = None;
    let mut args: Vec<String> = Vec::new();
    let mut prompt_via_stdin = true;

    let resume_prev = matches!(
        spec.session_strategy,
        SessionStrategy::ContinuePreviousIfSameAgent
    )
    .then(|| input.previous_session_id.clone())
    .flatten();

    match &spec.agent {
        AgentKind::Claude => {
            args.push("-p".to_string());
            args.push("--output-format".to_string());
            args.push("stream-json".to_string());
            args.push("--verbose".to_string());

            if let Some(prev_sid) = resume_prev {
                args.push("--resume".to_string());
                args.push(prev_sid.clone());
                preassigned_session_id = Some(prev_sid);
            } else {
                let sid = Uuid::new_v4().to_string();
                args.push("--session-id".to_string());
                args.push(sid.clone());
                preassigned_session_id = Some(sid);
            }

            if let Some(model) = &spec.model
                && !model.trim().is_empty()
            {
                args.push("--model".to_string());
                args.push(model.trim().to_string());
            }

            match spec.thinking_level {
                ThinkingLevel::Default => {}
                ThinkingLevel::None => {
                    warnings.push(
                        "Claude Code does not support thinking_level='none'; downgraded to '--effort low'.".to_string(),
                    );
                    args.push("--effort".to_string());
                    args.push("low".to_string());
                }
                level => {
                    args.push("--effort".to_string());
                    args.push(level.as_str().to_string());
                }
            }

            args.push("--permission-mode".to_string());
            args.push(match spec.permission_mode {
                PermissionMode::ReadOnly => "plan".to_string(),
                PermissionMode::WorkspaceWrite => "acceptEdits".to_string(),
                PermissionMode::AutoApprove => "bypassPermissions".to_string(),
            });

            if let Some(schema) = &input.schema_json {
                args.push("--json-schema".to_string());
                args.push(schema.to_string());
            }

            if let Some(budget) = spec.max_budget_usd
                && budget > 0.0
            {
                args.push("--max-budget-usd".to_string());
                args.push(format!("{budget:.2}"));
            }
        }
        AgentKind::Codex => {
            args.push("exec".to_string());
            if let Some(prev_sid) = &resume_prev {
                args.push("resume".to_string());
                args.push(prev_sid.clone());
            }
            args.push("--json".to_string());
            args.push("-C".to_string());
            args.push(input.worktree_path.to_string_lossy().to_string());

            if let Some(model) = &spec.model
                && !model.trim().is_empty()
            {
                args.push("-m".to_string());
                args.push(model.trim().to_string());
            }

            match spec.thinking_level {
                ThinkingLevel::Default => {}
                ThinkingLevel::None => {
                    args.push("-c".to_string());
                    args.push("model_reasoning_effort=\"minimal\"".to_string());
                }
                ThinkingLevel::Max => {
                    warnings.push(
                        "Codex maps thinking_level='max' to model_reasoning_effort=\"xhigh\"."
                            .to_string(),
                    );
                    args.push("-c".to_string());
                    args.push("model_reasoning_effort=\"xhigh\"".to_string());
                }
                level => {
                    args.push("-c".to_string());
                    args.push(format!("model_reasoning_effort=\"{}\"", level.as_str()));
                }
            }

            match spec.permission_mode {
                PermissionMode::ReadOnly => {
                    args.push("-s".to_string());
                    args.push("read-only".to_string());
                }
                PermissionMode::WorkspaceWrite => {
                    args.push("-s".to_string());
                    args.push("workspace-write".to_string());
                    args.push("--approve-for-me".to_string());
                }
                PermissionMode::AutoApprove => {
                    args.push("--dangerously-bypass-approvals-and-sandbox".to_string());
                }
            }

            if let Some(sf) = &schema_file {
                args.push("--output-schema".to_string());
                args.push(sf.to_string_lossy().to_string());
            }

            // Place `-i <file>` before `-o` so clap's variadic `-i <FILE>...` never swallows the trailing `-` stdin marker.
            for img in &input.attachment_paths {
                args.push("-i".to_string());
                args.push(img.to_string_lossy().to_string());
            }

            let last_msg = input.artifact_dir.join("codex_last_message.txt");
            args.push("-o".to_string());
            args.push(last_msg.to_string_lossy().to_string());
            codex_last_message_file = Some(last_msg);

            for extra in &spec.extra_args {
                args.push(extra.clone());
            }
            args.push("-".to_string()); // read prompt from stdin
        }
        AgentKind::Agy => {
            // `agy --print <prompt>` requires the prompt as the flag argument (not plain stdin).
            prompt_via_stdin = false;
            args.push("--output-format".to_string());
            args.push("stream-json".to_string());

            if let Some(prev_sid) = &resume_prev {
                args.push("--resume".to_string());
                args.push(prev_sid.clone());
                preassigned_session_id = Some(prev_sid.clone());
            }

            if let Some(model) = &spec.model
                && !model.trim().is_empty()
            {
                let trimmed = model.trim();
                let (base_model, baked_tier) = split_agy_model_effort_suffix(trimmed);

                if agy_is_fixed_tierless_model(trimmed) {
                    args.push("--model".to_string());
                    args.push(trimmed.to_string());
                    if spec.thinking_level != ThinkingLevel::Default {
                        warnings.push(format!(
                            "Agy 模型 {trimmed} 不区分思考档位，已忽略 --effort={}。",
                            spec.thinking_level.as_str()
                        ));
                    }
                } else if spec.thinking_level == ThinkingLevel::Default {
                    args.push("--model".to_string());
                    args.push(trimmed.to_string());
                } else {
                    // Always pass clean base model + --effort so agy never throws a suffix conflict error!
                    if baked_tier.is_some() {
                        warnings.push(format!(
                            "已将带档位后缀的模型 {trimmed} 规范化为基础模型 {base_model} + --effort {}。",
                            spec.thinking_level.as_str()
                        ));
                    }
                    args.push("--model".to_string());
                    args.push(base_model.to_string());
                    args.push("--effort".to_string());
                    args.push(spec.thinking_level.as_str().to_string());
                }
            } else if spec.thinking_level != ThinkingLevel::Default {
                args.push("--effort".to_string());
                args.push(spec.thinking_level.as_str().to_string());
            }

            let has_mode_flag = spec
                .extra_args
                .iter()
                .any(|a| a == "--mode" || a.starts_with("--mode="));
            let has_sandbox_flag = spec
                .extra_args
                .iter()
                .any(|a| a == "--sandbox" || a.starts_with("--sandbox=") || a == "--no-sandbox");
            let has_skip_permissions = spec
                .extra_args
                .iter()
                .any(|a| a == "--dangerously-skip-permissions");
            let has_settings_flag = spec
                .extra_args
                .iter()
                .any(|a| a == "--settings" || a.starts_with("--settings="));

            match spec.permission_mode {
                PermissionMode::ReadOnly => {
                    // In headless `--print` mode, `--mode plan` leaves agy in `request-review`
                    // (denying non-allowlisted shell commands such as `find ... | sort` even with
                    // `--sandbox`) and injects `/plan` artifact templates that conflict with
                    // FlowBench's JSON Schema contract. Use `--mode auto --sandbox` so read-only
                    // shell commands run autonomously inside the OS sandbox, while enforcing
                    // read-only file protection via a session-scoped `write_file(*)` deny rule.
                    if !has_mode_flag {
                        args.push("--mode".to_string());
                        args.push("auto".to_string());
                    }
                    if !has_sandbox_flag && !has_skip_permissions {
                        args.push("--sandbox".to_string());
                    }
                    if !has_settings_flag && !has_skip_permissions {
                        args.push("--settings".to_string());
                        args.push(AGY_READ_ONLY_SETTINGS.to_string());
                    }
                }
                PermissionMode::WorkspaceWrite => {
                    // In headless `--print` mode, `--mode accept-edits` still uses `request-review`
                    // for shell commands (`cargo test`, `pnpm build`, `find`, etc.) and fails
                    // immediately. `--mode auto --sandbox` auto-approves workspace edits and
                    // sandboxed terminal commands while keeping OS-level sandbox boundaries.
                    if !has_mode_flag {
                        args.push("--mode".to_string());
                        args.push("auto".to_string());
                    }
                    if !has_sandbox_flag && !has_skip_permissions {
                        args.push("--sandbox".to_string());
                    }
                }
                PermissionMode::AutoApprove => {
                    if !has_mode_flag {
                        args.push("--mode".to_string());
                        args.push("auto".to_string());
                    }
                    if !has_skip_permissions {
                        args.push("--dangerously-skip-permissions".to_string());
                    }
                }
            }

            if let Some(sf) = &schema_file {
                args.push("--json-schema".to_string());
                args.push(sf.to_string_lossy().to_string());
            }

            for extra in &spec.extra_args {
                args.push(extra.clone());
            }
            args.push("--print".to_string());
            args.push(input.prompt_text.clone());
        }
        AgentKind::Opencode => {
            args.push("run".to_string());
            args.push("--format".to_string());
            args.push("json".to_string());
            if spec.thinking_level != ThinkingLevel::None {
                args.push("--thinking".to_string());
            }

            if let Some(prev_sid) = &resume_prev {
                args.push("--session".to_string());
                args.push(prev_sid.clone());
                preassigned_session_id = Some(prev_sid.clone());
            }

            if let Some(model) = &spec.model
                && !model.trim().is_empty()
            {
                let trimmed = model.trim();
                let formatted = match spec.thinking_level {
                    ThinkingLevel::Default | ThinkingLevel::None => trimmed.to_string(),
                    level => {
                        if trimmed.contains('#') {
                            trimmed.to_string()
                        } else {
                            warnings.push(format!(
                                "OpenCode 已附加变体后缀 #{}; 若该模型未定义此变体会报 Variant unavailable，可将思考等级改为 Default。",
                                level.as_str()
                            ));
                            format!("{trimmed}#{}", level.as_str())
                        }
                    }
                };
                args.push("-m".to_string());
                args.push(formatted);
            }

            match spec.permission_mode {
                PermissionMode::ReadOnly => {
                    args.push("--agent".to_string());
                    args.push("plan".to_string());
                }
                PermissionMode::WorkspaceWrite | PermissionMode::AutoApprove => {
                    args.push("--auto".to_string());
                }
            }

            for img in &input.attachment_paths {
                args.push("-f".to_string());
                args.push(img.to_string_lossy().to_string());
            }
        }
        AgentKind::Custom(_) => {
            if let Some(tmpl) = &spec.custom_command_template
                && !tmpl.trim().is_empty()
            {
                let rendered = tmpl
                    .replace("{{worktree}}", &input.worktree_path.to_string_lossy())
                    .replace("{{model}}", spec.model.as_deref().unwrap_or(""))
                    .replace("{{thinking}}", spec.thinking_level.as_str())
                    .replace("{{prompt_file}}", &prompt_file.to_string_lossy())
                    .replace(
                        "{{schema_file}}",
                        schema_file
                            .as_ref()
                            .map(|p| p.to_string_lossy().to_string())
                            .as_deref()
                            .unwrap_or(""),
                    )
                    .replace("{{artifact_dir}}", &input.artifact_dir.to_string_lossy());
                let parts: Vec<String> = rendered.split_whitespace().map(str::to_string).collect();
                if parts.len() > 1 {
                    args.extend(parts[1..].iter().cloned());
                }
                if tmpl.contains("{{prompt_file}}") {
                    prompt_via_stdin = false;
                }
            }
        }
    }

    if !matches!(spec.agent, AgentKind::Codex | AgentKind::Agy) {
        args.extend(spec.extra_args.iter().cloned());
    }

    let cli_command_redacted = format_redacted_command(&program, &args, prompt_via_stdin);
    let sid_preview = preassigned_session_id
        .as_deref()
        .unwrap_or("<captured-session-id>");
    let preview_resume_command =
        build_resume_command(&spec.agent, &input.worktree_path, sid_preview);

    BuiltAgentCommand {
        program,
        args,
        cwd: input.worktree_path.clone(),
        preassigned_session_id,
        prompt_via_stdin,
        prompt_file,
        schema_file,
        codex_last_message_file,
        warnings,
        cli_command_redacted,
        preview_resume_command,
    }
}

fn format_redacted_command(program: &Path, args: &[String], prompt_via_stdin: bool) -> String {
    let mut parts = vec![program.to_string_lossy().to_string()];
    let mut redact_next: Option<&'static str> = None;
    for arg in args {
        if let Some(placeholder) = redact_next.take() {
            parts.push(placeholder.to_string());
            continue;
        }
        if arg == "--json-schema" && args.len() > 2 {
            parts.push(arg.clone());
            redact_next = Some("<json-schema>");
            continue;
        }
        if arg == "--print" {
            parts.push(arg.clone());
            redact_next = Some("<prompt.md>");
            continue;
        }
        if arg.contains(' ') || arg.contains('"') || arg.contains('\'') {
            parts.push(shell_quote(arg));
        } else {
            parts.push(arg.clone());
        }
    }
    if prompt_via_stdin {
        parts.push("< prompt.md".to_string());
    }
    parts.join(" ")
}
