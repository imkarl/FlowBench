use std::fs;
use std::path::Path;

use flowbench_core::{AgentKind, ProgressPayload, StageKind};
use serde_json::Value;

use crate::parser::parse_progress_marker;

const MAX_TRANSCRIPT_CHARS: usize = 24_000;
const MAX_KEY_ACTIONS: usize = 60;
const MAX_ASSISTANT_NOTES: usize = 30;

#[derive(Debug, Clone, Default)]
pub struct ExtractedRunHandoff {
    pub meaningful_progress: bool,
    pub last_progress: i32,
    pub last_step: Option<String>,
    pub recent_summary: Option<String>,
    pub key_actions: Vec<String>,
    pub transcript_markdown: String,
}

/// Extracts a concise, cross-Agent readable session handoff transcript from an interrupted
/// run's recorded artifacts (`raw_stdout.ndjson` + optional L3 `progress.json`).
///
/// Works uniformly across Claude, Codex, Agy, OpenCode, and custom agents without depending
/// on any provider-private session storage format outside the worktree.
pub fn extract_run_handoff_from_artifacts(
    agent: &AgentKind,
    model: Option<&str>,
    stage: StageKind,
    attempt: i32,
    artifact_dir: &Path,
    l3_progress_file: Option<&Path>,
) -> ExtractedRunHandoff {
    let mut milestones: Vec<(i32, String, Option<String>)> = Vec::new();
    let mut key_actions: Vec<String> = Vec::new();
    let mut assistant_notes: Vec<String> = Vec::new();

    if let Some(p_file) = l3_progress_file
        && let Ok(raw) = fs::read_to_string(p_file)
        && let Ok(p) = serde_json::from_str::<ProgressPayload>(&raw)
    {
        push_milestone(&mut milestones, p.percent.clamp(0, 100), p.step, p.detail);
    }

    let stdout_path = artifact_dir.join("raw_stdout.ndjson");
    if let Ok(raw) = fs::read_to_string(&stdout_path) {
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(p) = parse_progress_marker(trimmed) {
                push_milestone(&mut milestones, p.percent.clamp(0, 100), p.step, p.detail);
                continue;
            }
            let Ok(json) = serde_json::from_str::<Value>(trimmed) else {
                // Plain stdout text line (custom CLI or unstructured output)
                if !is_noise_or_rate_limit_line(trimmed) {
                    push_note(&mut assistant_notes, trimmed);
                }
                continue;
            };
            extract_from_json_event(&json, &mut milestones, &mut key_actions, &mut assistant_notes);
        }
    }

    let last_progress = milestones.last().map(|(pct, _, _)| *pct).unwrap_or(0);
    let last_step = milestones
        .last()
        .map(|(_, step, _)| step.clone())
        .filter(|s| !s.is_empty());
    let recent_summary = assistant_notes
        .last()
        .map(|s| truncate_chars(s, 360))
        .or_else(|| {
            milestones.last().and_then(|(_, step, detail)| match detail {
                Some(d) if !d.trim().is_empty() => Some(truncate_chars(&format!("{step}: {d}"), 360)),
                _ if !step.trim().is_empty() => Some(step.clone()),
                _ => None,
            })
        });

    let meaningful_progress = !key_actions.is_empty()
        || !milestones.is_empty()
        || assistant_notes.iter().any(|s| s.chars().count() >= 40);

    let transcript_markdown = format_transcript_markdown(
        agent,
        model,
        stage,
        attempt,
        &milestones,
        &key_actions,
        &assistant_notes,
    );

    ExtractedRunHandoff {
        meaningful_progress,
        last_progress,
        last_step,
        recent_summary,
        key_actions,
        transcript_markdown,
    }
}

/// Persists the sanitized handoff transcript inside `<worktree>/.flowbench/runs/<run_id>/handoff_transcript.md`
/// and returns its worktree-relative path.
pub fn write_worktree_handoff_transcript(
    worktree_path: &Path,
    run_id: &str,
    markdown: &str,
) -> std::io::Result<String> {
    let rel = format!(".flowbench/runs/{run_id}/handoff_transcript.md");
    let full = worktree_path.join(&rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&full, markdown)?;
    Ok(rel)
}

fn extract_from_json_event(
    json: &Value,
    milestones: &mut Vec<(i32, String, Option<String>)>,
    key_actions: &mut Vec<String>,
    assistant_notes: &mut Vec<String>,
) {
    // Skip synthetic error envelopes / rate limit events
    if json.get("is_api_error_message").and_then(Value::as_bool) == Some(true)
        || json.get("is_error").and_then(Value::as_bool) == Some(true)
        || json.get("type").and_then(Value::as_str) == Some("rate_limit_event")
    {
        return;
    }

    let ev_type = json
        .get("type")
        .or_else(|| json.get("event"))
        .and_then(Value::as_str)
        .unwrap_or("");

    // 1. Claude assistant content blocks (text + tool_use)
    if ev_type == "assistant"
        && let Some(blocks) = json.pointer("/message/content").and_then(Value::as_array)
    {
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        ingest_assistant_text(text, milestones, assistant_notes);
                    }
                }
                Some("tool_use") => {
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("tool");
                    let summary = summarize_tool_input(name, block.get("input"));
                    push_action(key_actions, summary);
                }
                _ => {}
            }
        }
        return;
    }

    // 2. Codex `item.completed` / `item.started`
    if let Some(item) = json.get("item").and_then(Value::as_object) {
        let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
        match item_type {
            "agent_message" | "reasoning" => {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    ingest_assistant_text(text, milestones, assistant_notes);
                }
            }
            "command_execution" => {
                if ev_type == "item.completed" {
                    let cmd = item
                        .get("command")
                        .and_then(Value::as_str)
                        .unwrap_or("command");
                    let exit = item.get("exit_code").and_then(Value::as_i64);
                    let suffix = exit
                        .map(|c| format!(" (exit {c})"))
                        .unwrap_or_default();
                    push_action(
                        key_actions,
                        format!("Command: {}{}", truncate_chars(cmd.trim(), 140), suffix),
                    );
                }
            }
            "file_change" => {
                if let Some(changes) = item.get("changes").and_then(Value::as_array) {
                    for ch in changes {
                        let kind = ch.get("kind").and_then(Value::as_str).unwrap_or("edit");
                        if let Some(path) = ch.get("path").and_then(Value::as_str) {
                            push_action(key_actions, format!("File {kind}: {path}"));
                        }
                    }
                } else if let Some(path) = item.get("path").and_then(Value::as_str) {
                    push_action(key_actions, format!("File change: {path}"));
                }
            }
            "mcp_tool_call" => {
                let tool = item
                    .get("tool")
                    .or_else(|| item.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("mcp_tool");
                push_action(key_actions, format!("Tool: {tool}"));
            }
            _ => {}
        }
        return;
    }

    // 3. Agy `step_update` & `result`
    if let Some(su) = json.get("step_update") {
        let step_type = su
            .get("step_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        let state = su.get("state").and_then(Value::as_str).unwrap_or("");
        if step_type == "tool" && state.eq_ignore_ascii_case("DONE") {
            let name = su
                .get("tool_name")
                .or_else(|| su.pointer("/tool_info/name"))
                .and_then(Value::as_str)
                .unwrap_or("tool");
            let args = su
                .pointer("/tool_info/arguments")
                .or_else(|| su.pointer("/tool_info/input"))
                .or_else(|| su.get("tool_info"));
            push_action(key_actions, summarize_tool_input(name, args));
        }
        for ptr in ["/text", "/content", "/message", "/response"] {
            if let Some(text) = su.pointer(ptr).and_then(Value::as_str) {
                ingest_assistant_text(text, milestones, assistant_notes);
            }
        }
        return;
    }

    // 4. OpenCode `part`
    if let Some(part) = json.get("part") {
        if let Some(tool) = part.get("tool").and_then(Value::as_str) {
            let input = part.pointer("/state/input").or_else(|| part.get("input"));
            push_action(key_actions, summarize_tool_input(tool, input));
        }
        if let Some(text) = part.get("text").and_then(Value::as_str) {
            ingest_assistant_text(text, milestones, assistant_notes);
        }
        return;
    }

    // 5. Generic non-error response text
    if let Some(text) = json
        .pointer("/result/response")
        .or_else(|| json.get("text"))
        .and_then(Value::as_str)
    {
        ingest_assistant_text(text, milestones, assistant_notes);
    }
}

fn summarize_tool_input(tool_name: &str, input: Option<&Value>) -> String {
    let Some(val) = input else {
        return tool_name.to_string();
    };
    if let Some(obj) = val.as_object() {
        for key in [
            "file_path",
            "path",
            "Path",
            "TargetFile",
            "command",
            "CommandLine",
            "pattern",
            "query",
            "url",
        ] {
            if let Some(s) = obj.get(key).and_then(Value::as_str) {
                let clean = collapse_whitespace(s);
                if !clean.is_empty() {
                    return format!("{tool_name}: {}", truncate_chars(&clean, 140));
                }
            }
        }
    }
    tool_name.to_string()
}

fn ingest_assistant_text(
    text: &str,
    milestones: &mut Vec<(i32, String, Option<String>)>,
    assistant_notes: &mut Vec<String>,
) {
    let mut kept_lines = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(p) = parse_progress_marker(trimmed) {
            push_milestone(milestones, p.percent.clamp(0, 100), p.step, p.detail);
            continue;
        }
        if is_noise_or_rate_limit_line(trimmed) {
            continue;
        }
        kept_lines.push(trimmed);
    }
    let joined = kept_lines.join("\n").trim().to_string();
    if !joined.is_empty() {
        push_note(assistant_notes, &joined);
    }
}

fn is_noise_or_rate_limit_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("5-hour limit")
        || lower.contains("usage_limit_reached")
        || lower.contains("rate_limit_error")
        || lower.contains("you've hit your")
}

fn push_milestone(
    milestones: &mut Vec<(i32, String, Option<String>)>,
    percent: i32,
    step: String,
    detail: Option<String>,
) {
    let step = step.trim().to_string();
    let detail = detail
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty());
    if let Some(last) = milestones.last()
        && last.0 == percent
        && last.1 == step
        && last.2 == detail
    {
        return;
    }
    milestones.push((percent, step, detail));
}

fn push_action(actions: &mut Vec<String>, action: String) {
    let clean = action.trim().to_string();
    if clean.is_empty() {
        return;
    }
    if actions.last().is_some_and(|prev| prev == &clean) {
        return;
    }
    if actions.len() >= MAX_KEY_ACTIONS {
        actions.remove(0);
    }
    actions.push(clean);
}

fn push_note(notes: &mut Vec<String>, note: &str) {
    let trimmed = truncate_chars(note.trim(), 1200);
    if trimmed.is_empty() {
        return;
    }
    if notes.last().is_some_and(|prev| prev == &trimmed) {
        return;
    }
    if notes.len() >= MAX_ASSISTANT_NOTES {
        notes.remove(0);
    }
    notes.push(trimmed);
}

fn format_transcript_markdown(
    agent: &AgentKind,
    model: Option<&str>,
    stage: StageKind,
    attempt: i32,
    milestones: &[(i32, String, Option<String>)],
    key_actions: &[String],
    assistant_notes: &[String],
) -> String {
    let mut out = String::new();
    let model_str = model.unwrap_or("default");
    out.push_str(&format!(
        "# 会话交接摘录 — {} 阶段（第 {} 次尝试）\n\n",
        stage.display_name(),
        attempt
    ));
    out.push_str(&format!(
        "- 前序 Agent：`{}`（模型：`{}`）\n- 中断原因：触发额度 / 速率限制，已切换由后续 Agent 接力完成\n\n",
        agent.display_name(),
        model_str
    ));

    if !milestones.is_empty() {
        out.push_str("## 已汇报进度节点\n");
        for (pct, step, detail) in milestones {
            match detail {
                Some(d) => out.push_str(&format!("- `{pct}%` **{step}** — {d}\n")),
                None => out.push_str(&format!("- `{pct}%` **{step}**\n")),
            }
        }
        out.push('\n');
    }

    if !key_actions.is_empty() {
        out.push_str("## 工具调用与文件操作轨迹\n");
        for (idx, act) in key_actions.iter().enumerate() {
            out.push_str(&format!("{}. {}\n", idx + 1, act));
        }
        out.push('\n');
    }

    if !assistant_notes.is_empty() {
        out.push_str("## 前序 Agent 思考与阶段性结论\n");
        for (idx, note) in assistant_notes.iter().enumerate() {
            out.push_str(&format!("### 记录 {}\n{}\n\n", idx + 1, note));
        }
    }

    if out.chars().count() > MAX_TRANSCRIPT_CHARS {
        let kept: String = out
            .chars()
            .rev()
            .take(MAX_TRANSCRIPT_CHARS - 80)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!(
            "# 会话交接摘录（头部较早内容已裁剪，保留最近上下文）\n\n...{kept}"
        )
    } else {
        out
    }
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}
