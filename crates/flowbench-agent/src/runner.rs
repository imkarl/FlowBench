use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result};
use flowbench_core::{AgentKind, ProgressPayload, ProxyConfig, StageKind, UnifiedRunEvent};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::adapter::{BuiltAgentCommand, build_resume_command};
use crate::discovery::build_sanitized_env_with_proxy;
use crate::parser::{
    RunFailureDiagnostics, StreamParser, detect_rate_limit_from_failure,
    extract_json_object_for_stage, extract_json_object_matching,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    None,
    PausedByUser,
    CancelledByUser,
    DaemonRestart,
}

#[derive(Debug, Clone)]
pub enum RunnerNotification {
    Pid(i64),
    SessionCaptured {
        session_id: String,
        resume_command: String,
    },
    Progress(ProgressPayload),
    Event(UnifiedRunEvent),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcomeKind {
    Completed,
    PausedByUser,
    CancelledByUser,
    InterruptedByRestart,
    TimedOut,
    Failed,
}

#[derive(Debug, Clone)]
pub struct AgentRunResult {
    pub outcome: RunOutcomeKind,
    pub exit_code: Option<i32>,
    pub session_id: Option<String>,
    pub resume_command: Option<String>,
    pub structured_output: Option<Value>,
    pub raw_output_excerpt: String,
    pub stderr_excerpt: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
    pub error_message: Option<String>,
    pub diagnostics: RunFailureDiagnostics,
}

pub struct AgentRunOptions {
    pub agent: AgentKind,
    pub expected_stage: Option<StageKind>,
    /// Recognises the final JSON result of runs that are not pipeline stages.
    pub output_matcher: Option<fn(&Value) -> bool>,
    pub command: BuiltAgentCommand,
    pub prompt_text: String,
    pub schema_json: Option<Value>,
    pub timeout: Duration,
    pub grace_period: Duration,
    pub extra_env: HashMap<String, String>,
    pub proxy: ProxyConfig,
}

/// Executes an agent CLI command inside its own process group, streams & records all L2 logs
/// (`raw_stdout.ndjson`, `raw_stderr.log`, `run_events.jsonl`), extracts `session_id` &
/// `resume_command` on the first event, and supports graceful SIGTERM -> SIGKILL termination.
pub async fn run_agent_process(
    opts: AgentRunOptions,
    mut stop_rx: watch::Receiver<StopReason>,
    notify_tx: mpsc::UnboundedSender<RunnerNotification>,
) -> Result<AgentRunResult> {
    let artifact_dir = opts
        .command
        .prompt_file
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&artifact_dir)
        .with_context(|| format!("create artifact_dir {}", artifact_dir.display()))?;

    // Persist prompt and optional output schema for reproducibility and schema flags
    fs::write(&opts.command.prompt_file, &opts.prompt_text)?;
    if let (Some(sf), Some(schema)) = (&opts.command.schema_file, &opts.schema_json) {
        fs::write(sf, serde_json::to_string_pretty(schema)?)?;
    }

    let stdout_log_path = artifact_dir.join("raw_stdout.ndjson");
    let stderr_log_path = artifact_dir.join("raw_stderr.log");
    let events_log_path = artifact_dir.join("run_events.jsonl");

    let mut raw_stdout_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&stdout_log_path)?;
    let mut raw_stderr_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&stderr_log_path)?;
    let mut events_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&events_log_path)?;

    let (env_map, _) = build_sanitized_env_with_proxy(&opts.extra_env, &opts.proxy);
    let mut cmd = Command::new(&opts.command.program);
    cmd.args(&opts.command.args)
        .current_dir(&opts.command.cwd)
        .env_clear()
        .envs(env_map)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if opts.command.prompt_via_stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        });

    // Place the agent and all its subprocesses into a dedicated process group so cancellation
    // cleanly terminates the entire process tree without leaving orphans.
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }

    let mut child = cmd.spawn().with_context(|| {
        format!(
            "failed to spawn agent binary '{}'",
            opts.command.program.display()
        )
    })?;

    let pid = child.id();
    if let Some(p) = pid {
        let _ = notify_tx.send(RunnerNotification::Pid(p as i64));
    }

    // If session_id was pre-assigned (e.g., Claude `--session-id <uuid>`), emit immediately!
    let mut parser = StreamParser::new(
        opts.agent.clone(),
        opts.command.preassigned_session_id.clone(),
    )
    .with_expected_stage(opts.expected_stage);
    if let Some(check) = opts.output_matcher {
        parser = parser.with_output_matcher(check);
    }
    if let Some(sid) = &opts.command.preassigned_session_id {
        let resume = build_resume_command(&opts.agent, &opts.command.cwd, sid);
        let _ = notify_tx.send(RunnerNotification::SessionCaptured {
            session_id: sid.clone(),
            resume_command: resume,
        });
    }

    // Feed prompt on stdin in background task and close EOF promptly
    if opts.command.prompt_via_stdin
        && let Some(mut stdin) = child.stdin.take()
    {
        let prompt = opts.prompt_text.clone();
        tokio::spawn(async move {
            let _ = stdin.write_all(prompt.as_bytes()).await;
            let _ = stdin.shutdown().await;
        });
    }

    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");

    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<(bool, String)>();
    let out_tx = line_tx.clone();
    let stdout_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            if out_tx.send((true, line)).is_err() {
                break;
            }
        }
    });
    let err_tx = line_tx.clone();
    let stderr_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            if err_tx.send((false, line)).is_err() {
                break;
            }
        }
    });
    drop(line_tx);

    let mut stderr_lines: Vec<String> = Vec::new();
    let mut stop_triggered: Option<RunOutcomeKind> = None;
    let deadline = tokio::time::sleep(opts.timeout);
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            maybe_line = line_rx.recv() => {
                match maybe_line {
                    Some((true, line)) => {
                        let _ = writeln!(raw_stdout_file, "{line}");
                        let delta = parser.feed_line(&line);
                        if let Some(sid) = delta.session_id {
                            let resume = build_resume_command(&opts.agent, &opts.command.cwd, &sid);
                            let _ = notify_tx.send(RunnerNotification::SessionCaptured {
                                session_id: sid,
                                resume_command: resume,
                            });
                        }
                        if let Some(progress) = delta.progress {
                            let _ = notify_tx.send(RunnerNotification::Progress(progress));
                        } else if let Some((pct, step)) = delta.heuristic_progress {
                            let _ = notify_tx.send(RunnerNotification::Progress(ProgressPayload {
                                percent: pct,
                                step,
                                detail: None,
                            }));
                        }
                        if let Some(ev) = delta.event {
                            if let Ok(serialized) = serde_json::to_string(&ev) {
                                let _ = writeln!(events_file, "{serialized}");
                            }
                            let _ = notify_tx.send(RunnerNotification::Event(ev));
                        }
                    }
                    Some((false, line)) => {
                        let _ = writeln!(raw_stderr_file, "{line}");
                        if stderr_lines.len() < 80 {
                            stderr_lines.push(line);
                        }
                    }
                    None => break,
                }
            }
            _ = &mut deadline, if stop_triggered.is_none() => {
                stop_triggered = Some(RunOutcomeKind::TimedOut);
                terminate_process_group(&mut child, pid, opts.grace_period).await;
                break;
            }
            res = stop_rx.changed(), if stop_triggered.is_none() => {
                if res.is_ok() {
                    let reason = *stop_rx.borrow();
                    match reason {
                        StopReason::PausedByUser => {
                            stop_triggered = Some(RunOutcomeKind::PausedByUser);
                            terminate_process_group(&mut child, pid, opts.grace_period).await;
                            break;
                        }
                        StopReason::CancelledByUser => {
                            stop_triggered = Some(RunOutcomeKind::CancelledByUser);
                            terminate_process_group(&mut child, pid, opts.grace_period).await;
                            break;
                        }
                        StopReason::DaemonRestart => {
                            stop_triggered = Some(RunOutcomeKind::InterruptedByRestart);
                            terminate_process_group(&mut child, pid, opts.grace_period).await;
                            break;
                        }
                        StopReason::None => {}
                    }
                }
            }
        }
    }

    let status = child.wait().await.ok();
    let _ = tokio::time::timeout(Duration::from_secs(2), stdout_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), stderr_task).await;

    // Drain any remaining buffered lines after child exited
    while let Ok((is_out, line)) = line_rx.try_recv() {
        if is_out {
            let _ = writeln!(raw_stdout_file, "{line}");
            let delta = parser.feed_line(&line);
            if let Some(sid) = delta.session_id {
                let resume = build_resume_command(&opts.agent, &opts.command.cwd, &sid);
                let _ = notify_tx.send(RunnerNotification::SessionCaptured {
                    session_id: sid,
                    resume_command: resume,
                });
            }
            if let Some(ev) = delta.event
                && let Ok(serialized) = serde_json::to_string(&ev)
            {
                let _ = writeln!(events_file, "{serialized}");
            }
        } else {
            let _ = writeln!(raw_stderr_file, "{line}");
            if stderr_lines.len() < 80 {
                stderr_lines.push(line);
            }
        }
    }

    let exit_code = status.and_then(|s| s.code());
    let mut structured_output = parser.final_structured_output();

    // Codex `-o <last_msg>` fallback for structured output
    if structured_output.is_none()
        && let Some(last_msg_path) = &opts.command.codex_last_message_file
        && let Ok(raw) = fs::read_to_string(last_msg_path)
    {
        structured_output = match opts.output_matcher {
            Some(check) => extract_json_object_matching(&raw, check),
            None => extract_json_object_for_stage(&raw, opts.expected_stage),
        };
    }

    let session_id = parser.session_id().map(str::to_string);
    let resume_command = session_id
        .as_deref()
        .map(|sid| build_resume_command(&opts.agent, &opts.command.cwd, sid));
    let (input_tokens, output_tokens, cost_usd) = parser.usage();
    let stderr_excerpt = stderr_lines.join("\n");
    let mut diagnostics = parser.diagnostics();

    let (outcome, error_message) = if let Some(forced) = stop_triggered {
        diagnostics.rate_limit = None;
        let msg = match forced {
            RunOutcomeKind::TimedOut => Some(format!(
                "Stage execution exceeded timeout ({}s)",
                opts.timeout.as_secs()
            )),
            RunOutcomeKind::PausedByUser => Some("Paused by user".to_string()),
            RunOutcomeKind::CancelledByUser => Some("Cancelled by user".to_string()),
            RunOutcomeKind::InterruptedByRestart => {
                Some("Interrupted by daemon restart".to_string())
            }
            _ => None,
        };
        (forced, msg)
    } else if exit_code == Some(0) {
        if let Some(stream_err) = &diagnostics.stream_error
            && (structured_output.is_none() || parser.has_terminal_stream_error())
        {
            diagnostics.rate_limit = detect_rate_limit_from_failure(
                &opts.agent,
                &diagnostics,
                &stderr_excerpt,
                parser.accumulated_text(),
            );
            let stderr_summary = summarize_stderr(&stderr_excerpt);
            let msg = if !stderr_summary.is_empty() && !stream_err.contains(&stderr_summary) {
                format!("{stream_err} | stderr: {stderr_summary}")
            } else {
                stream_err.clone()
            };
            (RunOutcomeKind::Failed, Some(msg))
        } else if diagnostics.has_permission_denial() && structured_output.is_none() {
            diagnostics.rate_limit = None;
            (
                RunOutcomeKind::Failed,
                Some(format_permission_denial_error(
                    &opts.agent,
                    &diagnostics,
                    &stderr_excerpt,
                )),
            )
        } else {
            diagnostics.rate_limit = None;
            (RunOutcomeKind::Completed, None)
        }
    } else {
        diagnostics.rate_limit = detect_rate_limit_from_failure(
            &opts.agent,
            &diagnostics,
            &stderr_excerpt,
            parser.accumulated_text(),
        );
        (
            RunOutcomeKind::Failed,
            Some(format_process_failure_error(
                &opts.agent,
                exit_code,
                &diagnostics,
                &stderr_excerpt,
                parser.accumulated_text(),
            )),
        )
    };

    Ok(AgentRunResult {
        outcome,
        exit_code,
        session_id,
        resume_command,
        structured_output,
        raw_output_excerpt: parser.accumulated_text().chars().take(4000).collect(),
        stderr_excerpt,
        input_tokens,
        output_tokens,
        cost_usd,
        error_message,
        diagnostics,
    })
}

fn summarize_stderr(stderr_excerpt: &str) -> String {
    stderr_excerpt
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(5)
        .collect::<Vec<_>>()
        .join(" | ")
}

fn summarize_tail_text(text: &str, max_chars: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let start = lines.len().saturating_sub(3);
    let joined = lines[start..].join(" | ");
    if joined.chars().count() <= max_chars {
        joined
    } else {
        let mut out: String = joined.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}

fn format_permission_denial_error(
    agent: &AgentKind,
    diagnostics: &RunFailureDiagnostics,
    stderr_excerpt: &str,
) -> String {
    let base = diagnostics
        .format_permission_denial_summary()
        .unwrap_or_else(|| "Agent 工具权限被拒绝".to_string());
    let hint = match agent {
        AgentKind::Agy => {
            "非交互执行已提前中止，请确保使用 --mode auto --sandbox（只读阶段禁止写文件），若需突破沙箱/网络限制请将阶段权限模式调整为 AutoApprove。"
        }
        _ => "非交互执行已提前中止，请检查阶段权限模式或工具放行配置。",
    };
    let stderr_summary = summarize_stderr(stderr_excerpt);
    if !stderr_summary.is_empty() && !base.contains(&stderr_summary) {
        format!("{base}。{hint} (stderr: {stderr_summary})")
    } else {
        format!("{base}。{hint}")
    }
}

fn format_process_failure_error(
    agent: &AgentKind,
    exit_code: Option<i32>,
    diagnostics: &RunFailureDiagnostics,
    stderr_excerpt: &str,
    accumulated_text: &str,
) -> String {
    let prefix = match exit_code {
        Some(code) => format!("Agent exited with code {code}"),
        None => "Agent terminated by signal".to_string(),
    };

    if diagnostics.has_permission_denial() {
        return format!(
            "{prefix}: {}",
            format_permission_denial_error(agent, diagnostics, stderr_excerpt)
        );
    }

    let mut details: Vec<String> = Vec::new();
    if let Some(stream_err) = &diagnostics.stream_error {
        details.push(stream_err.clone());
    }
    let stderr_summary = summarize_stderr(stderr_excerpt);
    if !stderr_summary.is_empty() && !details.iter().any(|d| d.contains(&stderr_summary)) {
        details.push(stderr_summary);
    }
    if details.is_empty()
        && let Some(tool_err) = diagnostics.format_tool_errors_summary()
    {
        details.push(tool_err);
    }
    if details.is_empty() {
        let tail = summarize_tail_text(accumulated_text, 300);
        if !tail.is_empty() {
            details.push(tail);
        }
    }

    if details.is_empty() {
        prefix
    } else {
        format!("{prefix}: {}", details.join(" | "))
    }
}

async fn terminate_process_group(
    child: &mut tokio::process::Child,
    pid: Option<u32>,
    grace_period: Duration,
) {
    #[cfg(unix)]
    if let Some(p) = pid {
        let pgid = p as libc::pid_t;
        // Send SIGTERM to the entire process group (-pgid) so Agent flushes session state cleanly.
        unsafe {
            libc::killpg(pgid, libc::SIGTERM);
        }
        if tokio::time::timeout(grace_period, child.wait())
            .await
            .is_ok()
        {
            return;
        }
        unsafe {
            libc::killpg(pgid, libc::SIGKILL);
        }
        let _ = child.wait().await;
        return;
    }

    let _ = child.kill().await;
    let _ = child.wait().await;
}
