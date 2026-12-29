use chrono::Utc;
use flowbench_core::{
    AgentKind, PROGRESS_MARKER_PREFIX, ProgressPayload, StageKind, UnifiedRunEvent,
    describe_stage_handoff_mismatch, validate_stage_handoff,
};
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunFailureDiagnostics {
    /// Denied tool/command actions reported by the agent (e.g. Agy `result.denied_actions`
    /// or Claude `permission_denials`).
    pub denied_actions: Vec<String>,
    /// Tool-level errors observed during the run (e.g. Agy `step_update` `TOOL_ERROR`).
    pub tool_errors: Vec<String>,
    /// Explicit stream-level error reported by the agent (e.g. Claude `is_error: true`,
    /// Agy `result.status != SUCCESS`, Codex `turn.failed` / `error`).
    pub stream_error: Option<String>,
    /// Diagnostic note if a structured_output envelope was observed but rejected because
    /// it did not match the expected stage schema (e.g. stale previous-stage JSON on `--resume`).
    pub rejected_structured_output: Option<String>,
    /// Last explicit `[FLOWBENCH_PROGRESS]` percentage reported by the agent during this run.
    pub last_explicit_progress: Option<i32>,
    /// Step label accompanying `last_explicit_progress`.
    pub last_explicit_progress_step: Option<String>,
    /// Highest stage progress (explicit or heuristic) observed during this run.
    pub last_progress: i32,
}

impl RunFailureDiagnostics {
    pub fn has_permission_denial(&self) -> bool {
        !self.denied_actions.is_empty()
            || self.tool_errors.iter().any(|e| is_permission_error_text(e))
    }

    pub fn format_permission_denial_summary(&self) -> Option<String> {
        if !self.has_permission_denial() {
            return None;
        }
        let perm_errors: Vec<&str> = self
            .tool_errors
            .iter()
            .filter(|e| is_permission_error_text(e))
            .map(String::as_str)
            .collect();
        let detail_slice: Vec<&str> = if perm_errors.is_empty() {
            self.tool_errors
                .iter()
                .take(2)
                .map(String::as_str)
                .collect()
        } else {
            perm_errors.into_iter().take(2).collect()
        };
        let detail = detail_slice.join(" | ");

        let actions = self.denied_actions.join(", ");
        match (actions.is_empty(), detail.is_empty()) {
            (false, false) => Some(format!("Agent 工具权限被拒绝（{actions}）：{detail}")),
            (false, true) => Some(format!("Agent 工具权限被拒绝（{actions}）")),
            (true, false) => Some(format!("Agent 工具权限被拒绝：{detail}")),
            (true, true) => Some("Agent 工具权限被拒绝".to_string()),
        }
    }

    pub fn format_tool_errors_summary(&self) -> Option<String> {
        if self.tool_errors.is_empty() {
            return None;
        }
        let start = self.tool_errors.len().saturating_sub(2);
        Some(self.tool_errors[start..].join(" | "))
    }
}

#[derive(Debug, Default)]
pub struct ParsedLineDelta {
    pub session_id: Option<String>,
    pub progress: Option<ProgressPayload>,
    pub heuristic_progress: Option<(i32, String)>,
    pub event: Option<UnifiedRunEvent>,
    pub assistant_text: Option<String>,
    pub structured_output: Option<Value>,
    pub denied_actions: Vec<String>,
    pub tool_error: Option<String>,
    pub stream_error: Option<String>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
}

/// Stateful stream parser that normalizes NDJSON events across Claude, Codex, Agy, OpenCode,
/// and custom agents while extracting session IDs, `[FLOWBENCH_PROGRESS]` lines, token usage,
/// heuristic progress, permission denials, stream errors, and final structured JSON handoffs.
#[derive(Debug)]
pub struct StreamParser {
    agent: AgentKind,
    expected_stage: Option<StageKind>,
    captured_session_id: Option<String>,
    last_progress: i32,
    last_explicit_progress: Option<i32>,
    last_explicit_progress_step: Option<String>,
    accumulated_text: String,
    final_structured_output: Option<Value>,
    denied_actions: Vec<String>,
    tool_errors: Vec<String>,
    stream_error: Option<String>,
    stream_error_is_terminal: bool,
    rejected_structured_output: Option<String>,
    total_input_tokens: i64,
    total_output_tokens: i64,
    total_cost_usd: f64,
}

impl StreamParser {
    pub fn new(agent: AgentKind, preassigned_session_id: Option<String>) -> Self {
        Self {
            agent,
            expected_stage: None,
            captured_session_id: preassigned_session_id,
            last_progress: 0,
            last_explicit_progress: None,
            last_explicit_progress_step: None,
            accumulated_text: String::new(),
            final_structured_output: None,
            denied_actions: Vec::new(),
            tool_errors: Vec::new(),
            stream_error: None,
            stream_error_is_terminal: false,
            rejected_structured_output: None,
            total_input_tokens: 0,
            total_output_tokens: 0,
            total_cost_usd: 0.0,
        }
    }

    pub fn with_expected_stage(mut self, stage: Option<StageKind>) -> Self {
        self.expected_stage = stage;
        self
    }

    pub fn diagnostics(&self) -> RunFailureDiagnostics {
        RunFailureDiagnostics {
            denied_actions: self.denied_actions.clone(),
            tool_errors: self.tool_errors.clone(),
            stream_error: self.stream_error.clone(),
            rejected_structured_output: self.rejected_structured_output.clone(),
            last_explicit_progress: self.last_explicit_progress,
            last_explicit_progress_step: self.last_explicit_progress_step.clone(),
            last_progress: self.last_progress,
        }
    }

    pub fn has_terminal_stream_error(&self) -> bool {
        self.stream_error_is_terminal
    }

    pub fn session_id(&self) -> Option<&str> {
        self.captured_session_id.as_deref()
    }

    pub fn usage(&self) -> (i64, i64, f64) {
        (
            self.total_input_tokens,
            self.total_output_tokens,
            self.total_cost_usd,
        )
    }

    pub fn accumulated_text(&self) -> &str {
        &self.accumulated_text
    }

    pub fn final_structured_output(&self) -> Option<Value> {
        if let Some(v) = &self.final_structured_output {
            return Some(v.clone());
        }
        extract_json_object_for_stage(&self.accumulated_text, self.expected_stage)
    }

    pub fn feed_line(&mut self, raw_line: &str) -> ParsedLineDelta {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            return ParsedLineDelta::default();
        }

        let mut delta = ParsedLineDelta::default();

        // Direct `[FLOWBENCH_PROGRESS]` marker in plain stdout
        if let Some(progress) = parse_progress_marker(trimmed) {
            let clamped = progress.percent.clamp(0, 100);
            self.last_progress = self.last_progress.max(clamped);
            self.last_explicit_progress = Some(clamped);
            if !progress.step.trim().is_empty() {
                self.last_explicit_progress_step = Some(progress.step.trim().to_string());
            }
            delta.event = Some(UnifiedRunEvent {
                timestamp: Utc::now(),
                kind: "progress".to_string(),
                title: progress.step.clone(),
                detail: progress.detail.clone(),
                percent: Some(progress.percent),
                session_id: self.captured_session_id.clone(),
                input_tokens: None,
                output_tokens: None,
                cost_usd: None,
                raw: None,
            });
            delta.progress = Some(progress);
            return delta;
        }

        // Try parsing as JSON NDJSON event
        let Ok(json) = serde_json::from_str::<Value>(trimmed) else {
            self.accumulated_text.push_str(trimmed);
            self.accumulated_text.push('\n');
            delta.assistant_text = Some(trimmed.to_string());
            delta.event = Some(UnifiedRunEvent {
                timestamp: Utc::now(),
                kind: "stdout".to_string(),
                title: "输出".to_string(),
                detail: Some(truncate(trimmed, 400)),
                percent: None,
                session_id: self.captured_session_id.clone(),
                input_tokens: None,
                output_tokens: None,
                cost_usd: None,
                raw: None,
            });
            return delta;
        };

        // 1. Extract Session ID across all 4 Agent formats
        if let Some(sid) = extract_session_id(&self.agent, &json)
            && self.captured_session_id.as_deref() != Some(sid.as_str())
        {
            self.captured_session_id = Some(sid.clone());
            delta.session_id = Some(sid);
        }

        // 2. Extract token usage & cost
        if let Some((inp, out, cost)) = extract_usage(&json) {
            if inp > 0 {
                self.total_input_tokens = self.total_input_tokens.max(inp);
                delta.input_tokens = Some(inp);
            }
            if out > 0 {
                self.total_output_tokens = self.total_output_tokens.max(out);
                delta.output_tokens = Some(out);
            }
            if cost > 0.0 {
                self.total_cost_usd = self.total_cost_usd.max(cost);
                delta.cost_usd = Some(cost);
            }
        }

        // 3. Extract assistant/result text and inspect for `[FLOWBENCH_PROGRESS]` or structured JSON
        let extracted_texts = extract_text_chunks(&json);
        for text in &extracted_texts {
            for line in text.lines() {
                if let Some(p) = parse_progress_marker(line.trim()) {
                    let clamped = p.percent.clamp(0, 100);
                    self.last_progress = self.last_progress.max(clamped);
                    self.last_explicit_progress = Some(clamped);
                    if !p.step.trim().is_empty() {
                        self.last_explicit_progress_step = Some(p.step.trim().to_string());
                    }
                    delta.progress = Some(p);
                }
            }
            self.accumulated_text.push_str(text);
            self.accumulated_text.push('\n');
        }
        if !extracted_texts.is_empty() {
            delta.assistant_text = Some(extracted_texts.join("\n"));
        }

        // 3.5. Extract permission denials, tool errors, and explicit stream-level errors
        let denied = extract_denied_actions(&json);
        if !denied.is_empty() {
            for item in &denied {
                if !self.denied_actions.contains(item) {
                    self.denied_actions.push(item.clone());
                }
            }
            delta.denied_actions = denied;
        }

        if let Some(tool_err) = extract_tool_error(&json) {
            if self.tool_errors.len() < 10 && !self.tool_errors.contains(&tool_err) {
                self.tool_errors.push(tool_err.clone());
            }
            delta.tool_error = Some(tool_err);
        }

        let terminal_ev = is_terminal_event(&json);
        if let Some(err_msg) = extract_stream_error(&json) {
            if terminal_ev || !self.stream_error_is_terminal {
                self.stream_error = Some(err_msg.clone());
                if terminal_ev {
                    self.stream_error_is_terminal = true;
                }
            }
            delta.stream_error = Some(err_msg);
        }

        // 4. Structured output envelope detection (skip error result envelopes)
        if !(terminal_ev && delta.stream_error.is_some()) {
            let (structured, mismatch_note) =
                extract_structured_result(&json, self.expected_stage);
            if let Some(structured) = structured {
                self.final_structured_output = Some(structured.clone());
                self.rejected_structured_output = None;
                delta.structured_output = Some(structured);
            } else if matches_stage_handoff(self.expected_stage, &json) {
                self.final_structured_output = Some(json.clone());
                self.rejected_structured_output = None;
                delta.structured_output = Some(json.clone());
            } else if let Some(note) = mismatch_note
                && self.final_structured_output.is_none()
            {
                self.rejected_structured_output = Some(note);
            }
        }

        // 5. Normalize event kind & heuristic progress
        let (kind, title, detail, heuristic) = classify_json_event(&json);
        if let Some((hp, step)) = heuristic
            && hp > self.last_progress
        {
            self.last_progress = hp;
            delta.heuristic_progress = Some((hp, step));
        }

        delta.event = Some(UnifiedRunEvent {
            timestamp: Utc::now(),
            kind,
            title,
            detail,
            percent: delta
                .progress
                .as_ref()
                .map(|p| p.percent)
                .or_else(|| delta.heuristic_progress.as_ref().map(|(p, _)| *p)),
            session_id: self.captured_session_id.clone(),
            input_tokens: delta.input_tokens,
            output_tokens: delta.output_tokens,
            cost_usd: delta.cost_usd,
            raw: Some(json),
        });

        delta
    }
}

pub fn parse_progress_marker(line: &str) -> Option<ProgressPayload> {
    let idx = line.find(PROGRESS_MARKER_PREFIX)?;
    let rest = line[idx + PROGRESS_MARKER_PREFIX.len()..].trim();
    serde_json::from_str::<ProgressPayload>(rest).ok()
}

fn extract_session_id(agent: &AgentKind, json: &Value) -> Option<String> {
    let candidates: &[&str] = match agent {
        AgentKind::Claude => &["session_id", "sessionId"],
        AgentKind::Codex => &["thread_id", "threadId", "session_id"],
        AgentKind::Agy => &[
            "conversation_id",
            "conversationId",
            "session_id",
            "sessionId",
        ],
        AgentKind::Opencode => &["sessionID", "session_id", "sessionId"],
        AgentKind::Custom(_) => &["session_id", "thread_id", "conversation_id", "sessionID"],
    };

    for key in candidates {
        if let Some(s) = json.get(*key).and_then(Value::as_str)
            && !s.trim().is_empty()
        {
            return Some(s.trim().to_string());
        }
    }

    // Nested common envelopes (e.g., {"part": {"sessionID": "..."}}, {"step_update": {"conversation_id": "..."}})
    for nested_key in [
        "part",
        "step_update",
        "result",
        "session",
        "thread",
        "conversation",
        "data",
        "metadata",
    ] {
        if let Some(obj) = json.get(nested_key) {
            for key in [
                "sessionID",
                "session_id",
                "thread_id",
                "conversation_id",
                "id",
            ] {
                if let Some(s) = obj.get(key).and_then(Value::as_str)
                    && !s.trim().is_empty()
                    && (key != "id"
                        || nested_key == "session"
                        || nested_key == "thread"
                        || nested_key == "conversation")
                {
                    return Some(s.trim().to_string());
                }
            }
        }
    }
    None
}

fn extract_usage(json: &Value) -> Option<(i64, i64, f64)> {
    let usage = json
        .get("usage")
        .or_else(|| json.pointer("/message/usage"))
        .or_else(|| json.pointer("/part/tokens"))
        .or_else(|| json.pointer("/step_update/usage"))
        .or_else(|| json.pointer("/result/usage"));

    let mut inp = 0i64;
    let mut out = 0i64;
    let mut cost = json
        .get("total_cost_usd")
        .or_else(|| json.get("cost_usd"))
        .or_else(|| json.pointer("/part/cost"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);

    if let Some(u) = usage {
        inp = u
            .get("input_tokens")
            .or_else(|| u.get("input"))
            .or_else(|| u.get("prompt_tokens"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        out = u
            .get("output_tokens")
            .or_else(|| u.get("output"))
            .or_else(|| u.get("completion_tokens"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if cost == 0.0 {
            cost = u.get("cost_usd").and_then(Value::as_f64).unwrap_or(0.0);
        }
    }

    if inp > 0 || out > 0 || cost > 0.0 {
        Some((inp, out, cost))
    } else {
        None
    }
}

fn extract_text_chunks(json: &Value) -> Vec<String> {
    let mut out = Vec::new();

    // Direct text / result fields
    if let Some(s) = json.get("result").and_then(Value::as_str) {
        out.push(s.to_string());
    }
    if let Some(s) = json.get("text").and_then(Value::as_str) {
        out.push(s.to_string());
    }
    if let Some(s) = json.pointer("/part/text").and_then(Value::as_str) {
        out.push(s.to_string());
    }
    if let Some(s) = json.pointer("/item/text").and_then(Value::as_str) {
        out.push(s.to_string());
    }
    if let Some(s) = json.pointer("/delta/text").and_then(Value::as_str) {
        out.push(s.to_string());
    }
    if let Some(s) = json
        .pointer("/step_update/text_delta")
        .and_then(Value::as_str)
    {
        out.push(s.to_string());
    }
    if let Some(s) = json.pointer("/result/response").and_then(Value::as_str) {
        out.push(s.to_string());
    }
    if let Some(s) = json.pointer("/content").and_then(Value::as_str) {
        out.push(s.to_string());
    }

    // Claude / Anthropic assistant message content blocks
    if let Some(blocks) = json
        .pointer("/message/content")
        .or_else(|| json.get("content"))
        .and_then(Value::as_array)
    {
        for block in blocks {
            if let Some(t) = block.get("text").and_then(Value::as_str) {
                out.push(t.to_string());
            }
        }
    }

    out
}

fn matches_stage_handoff(expected_stage: Option<StageKind>, val: &Value) -> bool {
    match expected_stage {
        Some(stage) => validate_stage_handoff(stage, val),
        None => looks_like_stage_handoff(val),
    }
}

fn extract_structured_result(
    json: &Value,
    expected_stage: Option<StageKind>,
) -> (Option<Value>, Option<String>) {
    let mut mismatch_note: Option<String> = None;

    // 1. Claude top-level `structured_output` and Agy nested `/result/structured_output`
    for candidate in [
        json.get("structured_output"),
        json.pointer("/result/structured_output"),
    ]
    .into_iter()
    .flatten()
    {
        if candidate.is_object() {
            if matches_stage_handoff(expected_stage, candidate) {
                return (Some(candidate.clone()), None);
            }
            if let Some(stage) = expected_stage {
                mismatch_note = Some(describe_stage_handoff_mismatch(stage, candidate));
            }
        }
    }

    if let Some(res) = json.get("result") {
        if res.is_object() && matches_stage_handoff(expected_stage, res) {
            return (Some(res.clone()), None);
        }
        if let Some(s) = res.as_str()
            && let Some(parsed) = extract_json_object_for_stage(s, expected_stage)
        {
            return (Some(parsed), None);
        }
        if let Some(s) = res.get("response").and_then(Value::as_str)
            && let Some(parsed) = extract_json_object_for_stage(s, expected_stage)
        {
            return (Some(parsed), None);
        }
    }
    if let Some(text) = json.pointer("/item/text").and_then(Value::as_str)
        && let Some(parsed) = extract_json_object_for_stage(text, expected_stage)
    {
        return (Some(parsed), None);
    }
    if let Some(text) = json.pointer("/part/text").and_then(Value::as_str)
        && let Some(parsed) = extract_json_object_for_stage(text, expected_stage)
    {
        return (Some(parsed), None);
    }
    (None, mismatch_note)
}

pub fn looks_like_stage_handoff(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    obj.contains_key("blockers")
        || obj.contains_key("plan_summary")
        || obj.contains_key("verdict")
        || (obj.contains_key("decision") && obj.contains_key("summary"))
        || (obj.contains_key("status") && obj.contains_key("changed_files"))
}

/// Extracts the last valid stage handoff JSON object from freeform text or fenced ```json blocks.
pub fn extract_json_object_from_text(text: &str) -> Option<Value> {
    extract_json_object_for_stage(text, None)
}

/// Extracts the last JSON object matching `expected_stage` (or generic stage handoff heuristics when
/// `expected_stage` is `None`) from freeform text or fenced ```json blocks.
pub fn extract_json_object_for_stage(
    text: &str,
    expected_stage: Option<StageKind>,
) -> Option<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Direct JSON parse
    if let Ok(v) = serde_json::from_str::<Value>(trimmed)
        && matches_stage_handoff(expected_stage, &v)
    {
        return Some(v);
    }

    // 2. Scan fenced ```json ... ``` blocks from last to first
    let mut candidates = Vec::new();
    let mut search = trimmed;
    while let Some(start) = search.find("```json") {
        let after = &search[start + 7..];
        if let Some(end) = after.find("```") {
            candidates.push(after[..end].trim());
            search = &after[end + 3..];
        } else {
            break;
        }
    }
    for cand in candidates.into_iter().rev() {
        if let Ok(v) = serde_json::from_str::<Value>(cand)
            && matches_stage_handoff(expected_stage, &v)
        {
            return Some(v);
        }
    }

    // 3. Fallback: scan `{` starts from last to first using streaming deserialization so
    // trailing prose or trailing `[FLOWBENCH_PROGRESS] {...}` lines never break extraction.
    let bytes = trimmed.as_bytes();
    let mut brace_starts = Vec::new();
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'{' {
            brace_starts.push(i);
        }
    }
    for start in brace_starts.into_iter().rev() {
        let mut iter = serde_json::Deserializer::from_str(&trimmed[start..]).into_iter::<Value>();
        if let Some(Ok(v)) = iter.next()
            && matches_stage_handoff(expected_stage, &v)
        {
            return Some(v);
        }
    }

    None
}

fn is_permission_error_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("permission check failed")
        || lower.contains("user denied permission")
        || lower.contains("permission denied")
        || lower.contains("denied permission to run")
}

fn is_terminal_event(json: &Value) -> bool {
    let ev_type = json
        .get("type")
        .or_else(|| json.get("event"))
        .and_then(Value::as_str)
        .unwrap_or("");
    matches!(
        ev_type,
        "result" | "turn.completed" | "turn.failed" | "step_finish" | "session.error"
    )
}

fn extract_denied_actions(json: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let arrays = [
        json.pointer("/result/denied_actions"),
        json.get("denied_actions"),
        json.get("permission_denials"),
        json.pointer("/result/permission_denials"),
    ];

    for arr in arrays.into_iter().flatten().filter_map(Value::as_array) {
        for item in arr {
            let formatted = if let Some(s) = item.as_str() {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_string())
            } else if let Some(obj) = item.as_object() {
                let primary = obj
                    .get("display_name")
                    .or_else(|| obj.get("tool_name"))
                    .or_else(|| obj.get("tool"))
                    .or_else(|| obj.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let action = obj
                    .get("action")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                match (primary, action) {
                    (Some(p), Some(a)) if !p.eq_ignore_ascii_case(a) => Some(format!("{p} ({a})")),
                    (Some(p), _) => Some(p.to_string()),
                    (None, Some(a)) => Some(a.to_string()),
                    (None, None) => obj
                        .get("reason")
                        .or_else(|| obj.get("message"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                }
            } else {
                None
            };

            if let Some(entry) = formatted
                && !out.contains(&entry)
            {
                out.push(entry);
            }
        }
    }

    out
}

fn clean_tool_error_message(raw: &str) -> String {
    let stripped = raw
        .split("Do not attempt to circumvent")
        .next()
        .unwrap_or(raw)
        .trim();
    let collapsed = stripped
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    truncate(&collapsed, 320)
}

fn extract_tool_error(json: &Value) -> Option<String> {
    if let Some(su) = json.get("step_update") {
        let is_err_state = su
            .get("state")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("ERROR") || s.eq_ignore_ascii_case("FAILED"));
        let err_obj = su.pointer("/tool_info/error").or_else(|| su.get("error"));
        if is_err_state || err_obj.is_some() {
            let tool_name = su
                .get("tool_name")
                .or_else(|| su.pointer("/tool_info/name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("tool");
            let msg = err_obj
                .and_then(|e| {
                    e.get("message")
                        .and_then(Value::as_str)
                        .or_else(|| e.as_str())
                        .or_else(|| e.get("type").and_then(Value::as_str))
                })
                .or_else(|| su.pointer("/tool_info/output").and_then(Value::as_str))
                .map(clean_tool_error_message)
                .filter(|s| !s.is_empty());
            if let Some(m) = msg {
                return Some(format!("{tool_name}: {m}"));
            }
        }
    }

    // Claude `tool_result` content blocks marked `is_error: true`
    if let Some(blocks) = json.pointer("/message/content").and_then(Value::as_array) {
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("tool_result")
                && block.get("is_error").and_then(Value::as_bool) == Some(true)
                && let Some(content) = block.get("content").and_then(Value::as_str)
            {
                let cleaned = clean_tool_error_message(content);
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
        }
    }

    None
}

fn extract_error_string_field(val: &Value) -> Option<String> {
    val.as_str()
        .or_else(|| val.get("message").and_then(Value::as_str))
        .or_else(|| val.get("detail").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate(s, 500))
}

fn extract_stream_error(json: &Value) -> Option<String> {
    let ev_type = json
        .get("type")
        .or_else(|| json.get("event"))
        .and_then(Value::as_str)
        .unwrap_or("");

    // 1. Claude `type: "result"` with `is_error: true`
    if json.get("is_error").and_then(Value::as_bool) == Some(true) {
        if let Some(s) = json
            .get("result")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(truncate(s, 500));
        }
        if let Some(s) = json.get("error").and_then(extract_error_string_field) {
            return Some(s);
        }
        let api_err = json.get("api_error").and_then(Value::as_str);
        let api_status = json.get("api_error_status").and_then(Value::as_i64);
        let reason = json.get("terminal_reason").and_then(Value::as_str);
        if api_err.is_some() || api_status.is_some() || reason.is_some() {
            let mut parts = Vec::new();
            if let Some(code) = api_status {
                parts.push(format!("HTTP {code}"));
            }
            if let Some(ae) = api_err {
                parts.push(ae.to_string());
            } else if let Some(r) = reason {
                parts.push(r.to_string());
            }
            return Some(format!("Agent API error ({})", parts.join(", ")));
        }
        return Some("Agent reported an error result".to_string());
    }

    // 2. Claude synthetic API error assistant message (`is_api_error_message: true`)
    if json.get("is_api_error_message").and_then(Value::as_bool) == Some(true) {
        if let Some(blocks) = json.pointer("/message/content").and_then(Value::as_array) {
            let text: Vec<&str> = blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if !text.is_empty() {
                return Some(truncate(&text.join(" "), 500));
            }
        }
        if let Some(s) = json
            .get("api_error")
            .or_else(|| json.get("error"))
            .and_then(extract_error_string_field)
        {
            return Some(s);
        }
    }

    // 3. Agy `event: "result"` with non-SUCCESS `result.status` or `result.error`
    if let Some(res_obj) = json.get("result").and_then(Value::as_object) {
        let non_success_status = res_obj
            .get("status")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("SUCCESS"));
        let res_err = res_obj.get("error").and_then(extract_error_string_field);
        if non_success_status.is_some() || res_err.is_some() {
            if let Some(err) = res_err {
                return Some(err);
            }
            if let Some(msg) = res_obj
                .get("message")
                .or_else(|| res_obj.get("response"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(truncate(msg, 500));
            }
            if let Some(st) = non_success_status {
                return Some(format!("Agent result status: {st}"));
            }
        }
    }

    // 4. Codex / OpenCode / generic explicit error events
    if matches!(ev_type, "error" | "turn.failed" | "session.error") {
        if let Some(s) = json
            .get("error")
            .and_then(extract_error_string_field)
            .or_else(|| json.get("message").and_then(extract_error_string_field))
            .or_else(|| json.get("detail").and_then(extract_error_string_field))
        {
            return Some(s);
        }
        return Some(format!("Agent emitted {ev_type} event"));
    }

    None
}

fn classify_json_event(json: &Value) -> (String, String, Option<String>, Option<(i32, String)>) {
    let ev_type = json
        .get("type")
        .or_else(|| json.get("event"))
        .and_then(Value::as_str)
        .unwrap_or("event");
    let subtype = json.get("subtype").and_then(Value::as_str).unwrap_or("");

    match (ev_type, subtype) {
        ("system", "init") | ("thread.started", _) | ("step_start", _) | ("init", _) => (
            "init".to_string(),
            "会话已初始化".to_string(),
            None,
            Some((10, "会话初始化".to_string())),
        ),
        ("result", _) | ("turn.completed", _) | ("step_finish", _) => {
            let denied = extract_denied_actions(json);
            if !denied.is_empty() {
                return (
                    "permission_denied".to_string(),
                    format!("工具权限被拒绝: {}", denied.join(", ")),
                    extract_stream_error(json).or_else(|| {
                        json.pointer("/result/response")
                            .or_else(|| json.get("result"))
                            .and_then(Value::as_str)
                            .map(|s| truncate(s, 300))
                    }),
                    None,
                );
            }
            if let Some(err) = extract_stream_error(json) {
                return (
                    "error".to_string(),
                    "阶段执行报错".to_string(),
                    Some(truncate(&err, 320)),
                    None,
                );
            }
            (
                "result".to_string(),
                "阶段执行收尾".to_string(),
                json.get("result")
                    .and_then(Value::as_str)
                    .or_else(|| json.pointer("/result/response").and_then(Value::as_str))
                    .map(|s| truncate(s, 300)),
                Some((95, "整理终态结果".to_string())),
            )
        }
        ("error", _) | ("turn.failed", _) | ("session.error", _) => (
            "error".to_string(),
            "阶段执行报错".to_string(),
            extract_stream_error(json).map(|s| truncate(&s, 320)),
            None,
        ),
        ("step_update", _) => {
            if let Some(tool_err) = extract_tool_error(json) {
                return (
                    "tool_error".to_string(),
                    "工具调用失败".to_string(),
                    Some(truncate(&tool_err, 320)),
                    None,
                );
            }
            if json
                .pointer("/step_update/step_type")
                .and_then(Value::as_str)
                == Some("tool")
                && let Some(tool) = json
                    .pointer("/step_update/tool_name")
                    .and_then(Value::as_str)
            {
                let state = json
                    .pointer("/step_update/state")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if state.eq_ignore_ascii_case("ACTIVE") {
                    let lower = tool.to_ascii_lowercase();
                    let heuristic = if lower.contains("read")
                        || lower.contains("view")
                        || lower.contains("grep")
                        || lower.contains("glob")
                        || lower.contains("find")
                        || lower.contains("search")
                        || lower.contains("list")
                    {
                        Some((30, format!("检索代码 ({tool})")))
                    } else if lower.contains("edit")
                        || lower.contains("write")
                        || lower.contains("replace")
                        || lower.contains("patch")
                    {
                        Some((65, format!("修改文件 ({tool})")))
                    } else {
                        None
                    };
                    return (
                        "tool_use".to_string(),
                        format!("调用工具: {tool}"),
                        Some(truncate(&json.to_string(), 320)),
                        heuristic,
                    );
                }
            }
            let detail = extract_text_chunks(json)
                .into_iter()
                .next()
                .map(|s| truncate(&s, 320));
            (ev_type.to_string(), ev_type.to_string(), detail, None)
        }
        _ => {
            if let Some(err) = extract_stream_error(json) {
                return (
                    "error".to_string(),
                    "模型或接口报错".to_string(),
                    Some(truncate(&err, 320)),
                    None,
                );
            }
            let tool_name = json
                .pointer("/item/type")
                .or_else(|| json.pointer("/part/tool"))
                .or_else(|| json.pointer("/message/content/0/name"))
                .or_else(|| json.get("tool"))
                .and_then(Value::as_str);

            if let Some(tool) = tool_name {
                let lower = tool.to_ascii_lowercase();
                let heuristic = if lower.contains("read")
                    || lower.contains("grep")
                    || lower.contains("glob")
                    || lower.contains("search")
                    || lower.contains("list")
                {
                    Some((30, format!("检索代码 ({tool})")))
                } else if lower.contains("edit")
                    || lower.contains("write")
                    || lower.contains("patch")
                    || lower.contains("file_change")
                {
                    Some((65, format!("修改文件 ({tool})")))
                } else if lower.contains("bash")
                    || lower.contains("command")
                    || lower.contains("shell")
                    || lower.contains("exec")
                {
                    Some((85, format!("执行验证命令 ({tool})")))
                } else {
                    None
                };
                return (
                    "tool_use".to_string(),
                    format!("调用工具: {tool}"),
                    Some(truncate(&json.to_string(), 320)),
                    heuristic,
                );
            }

            let detail = extract_text_chunks(json)
                .into_iter()
                .next()
                .map(|s| truncate(&s, 320));
            (ev_type.to_string(), ev_type.to_string(), detail, None)
        }
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}
