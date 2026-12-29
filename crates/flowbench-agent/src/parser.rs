use chrono::{DateTime, Duration as ChronoDuration, Utc};
use flowbench_core::{
    AgentKind, CooldownScope, PROGRESS_MARKER_PREFIX, ProgressPayload, StageKind, UnifiedRunEvent,
    describe_stage_handoff_mismatch, validate_stage_handoff,
};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitDiagnostics {
    pub scope: CooldownScope,
    pub reason: String,
    /// Exact reset timestamp when reported by the provider/CLI, if available.
    pub resets_at: Option<DateTime<Utc>>,
    /// Optional provider limit window kind (e.g. `five_hour`, `seven_day`).
    pub limit_type: Option<String>,
}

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
    /// Detected quota / rate-limit exhaustion diagnostics (strictly populated ONLY when the
    /// agent hit a rate limit or quota cap — never on normal crashes, timeouts, or permission denials).
    pub rate_limit: Option<RateLimitDiagnostics>,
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

/// Decides which JSON object in an agent's output is the final result.
#[derive(Debug, Clone, Copy)]
enum ExpectedOutput {
    Stage(Option<StageKind>),
    /// Runs outside the stage pipeline supply their own check.
    Custom(fn(&Value) -> bool),
}

impl ExpectedOutput {
    fn matches(self, val: &Value) -> bool {
        match self {
            Self::Stage(Some(stage)) => validate_stage_handoff(stage, val),
            Self::Stage(None) => looks_like_stage_handoff(val),
            Self::Custom(check) => check(val),
        }
    }

    fn stage(self) -> Option<StageKind> {
        match self {
            Self::Stage(stage) => stage,
            Self::Custom(_) => None,
        }
    }
}

/// Stateful stream parser that normalizes NDJSON events across Claude, Codex, Agy, OpenCode,
/// and custom agents while extracting session IDs, `[FLOWBENCH_PROGRESS]` lines, token usage,
/// heuristic progress, permission denials, stream errors, and final structured JSON handoffs.
#[derive(Debug)]
pub struct StreamParser {
    agent: AgentKind,
    expected: ExpectedOutput,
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
    rate_limit: Option<RateLimitDiagnostics>,
    rejected_structured_output: Option<String>,
    total_input_tokens: i64,
    total_output_tokens: i64,
    total_cost_usd: f64,
}

impl StreamParser {
    pub fn new(agent: AgentKind, preassigned_session_id: Option<String>) -> Self {
        Self {
            agent,
            expected: ExpectedOutput::Stage(None),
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
            rate_limit: None,
            rejected_structured_output: None,
            total_input_tokens: 0,
            total_output_tokens: 0,
            total_cost_usd: 0.0,
        }
    }

    pub fn with_expected_stage(mut self, stage: Option<StageKind>) -> Self {
        self.expected = ExpectedOutput::Stage(stage);
        self
    }

    /// Accepts JSON objects passing `check` as the final result instead of stage handoffs.
    pub fn with_output_matcher(mut self, check: fn(&Value) -> bool) -> Self {
        self.expected = ExpectedOutput::Custom(check);
        self
    }

    pub fn diagnostics(&self) -> RunFailureDiagnostics {
        RunFailureDiagnostics {
            denied_actions: self.denied_actions.clone(),
            tool_errors: self.tool_errors.clone(),
            stream_error: self.stream_error.clone(),
            rate_limit: self.rate_limit.clone(),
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
        extract_expected_json(&self.accumulated_text, self.expected)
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

        if let Some(rl) = extract_rate_limit_event(&self.agent, &json) {
            self.rate_limit = Some(merge_rate_limit(self.rate_limit.take(), rl));
        }

        // 4. Structured output envelope detection (skip error result envelopes)
        if !(terminal_ev && delta.stream_error.is_some()) {
            let (structured, mismatch_note) = extract_structured_result(&json, self.expected);
            if let Some(structured) = structured {
                self.final_structured_output = Some(structured.clone());
                self.rejected_structured_output = None;
                delta.structured_output = Some(structured);
            } else if self.expected.matches(&json) {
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

fn extract_structured_result(
    json: &Value,
    expected: ExpectedOutput,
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
            if expected.matches(candidate) {
                return (Some(candidate.clone()), None);
            }
            if let Some(stage) = expected.stage() {
                mismatch_note = Some(describe_stage_handoff_mismatch(stage, candidate));
            }
        }
    }

    if let Some(res) = json.get("result") {
        if res.is_object() && expected.matches(res) {
            return (Some(res.clone()), None);
        }
        if let Some(s) = res.as_str()
            && let Some(parsed) = extract_expected_json(s, expected)
        {
            return (Some(parsed), None);
        }
        if let Some(s) = res.get("response").and_then(Value::as_str)
            && let Some(parsed) = extract_expected_json(s, expected)
        {
            return (Some(parsed), None);
        }
    }
    if let Some(text) = json.pointer("/item/text").and_then(Value::as_str)
        && let Some(parsed) = extract_expected_json(text, expected)
    {
        return (Some(parsed), None);
    }
    if let Some(text) = json.pointer("/part/text").and_then(Value::as_str)
        && let Some(parsed) = extract_expected_json(text, expected)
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
    extract_expected_json(text, ExpectedOutput::Stage(expected_stage))
}

/// Like [`extract_json_object_for_stage`], with a caller-supplied check.
pub fn extract_json_object_matching(text: &str, check: fn(&Value) -> bool) -> Option<Value> {
    extract_expected_json(text, ExpectedOutput::Custom(check))
}

fn extract_expected_json(text: &str, expected: ExpectedOutput) -> Option<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Direct JSON parse
    if let Ok(v) = serde_json::from_str::<Value>(trimmed)
        && expected.matches(&v)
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
            && expected.matches(&v)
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
            && expected.matches(&v)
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

fn parse_unix_timestamp(val: &Value) -> Option<DateTime<Utc>> {
    if let Some(secs) = val.as_i64() {
        let normalized = if secs > 10_000_000_000 {
            secs / 1000
        } else {
            secs
        };
        return DateTime::from_timestamp(normalized, 0);
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if let Ok(secs) = trimmed.parse::<i64>() {
            let normalized = if secs > 10_000_000_000 {
                secs / 1000
            } else {
                secs
            };
            return DateTime::from_timestamp(normalized, 0);
        }
        if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
            return Some(dt.with_timezone(&Utc));
        }
    }
    None
}

fn merge_rate_limit(
    existing: Option<RateLimitDiagnostics>,
    incoming: RateLimitDiagnostics,
) -> RateLimitDiagnostics {
    match existing {
        None => incoming,
        Some(prev) => {
            let scope = if prev.scope == CooldownScope::Agent
                || incoming.scope == CooldownScope::Agent
            {
                CooldownScope::Agent
            } else {
                CooldownScope::Model
            };
            let resets_at = incoming.resets_at.or(prev.resets_at);
            let limit_type = incoming.limit_type.or(prev.limit_type);
            let reason = if !incoming.reason.is_empty()
                && (prev.reason.is_empty() || incoming.reason.len() >= prev.reason.len())
            {
                incoming.reason
            } else {
                prev.reason
            };
            RateLimitDiagnostics {
                scope,
                reason,
                resets_at,
                limit_type,
            }
        }
    }
}

fn extract_rate_limit_event(agent: &AgentKind, json: &Value) -> Option<RateLimitDiagnostics> {
    let ev_type = json
        .get("type")
        .or_else(|| json.get("event"))
        .and_then(Value::as_str)
        .unwrap_or("");

    // 1. Claude explicit `rate_limit_event`: ONLY trigger on `status == "rejected"`
    //    (explicitly ignore `allowed` / `allowed_warning`).
    if ev_type == "rate_limit_event"
        && let Some(info) = json.get("rate_limit_info")
    {
        let status = info
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("");
        if status.eq_ignore_ascii_case("rejected") {
            let limit_type = info
                .get("rateLimitType")
                .and_then(Value::as_str)
                .map(str::to_string);
            let resets_at = info.get("resetsAt").and_then(parse_unix_timestamp).or_else(|| {
                limit_type.as_deref().and_then(|lt| {
                    info.pointer(&format!("/unifiedWindows/{lt}/resetsAt"))
                        .and_then(parse_unix_timestamp)
                })
            });
            let reason = match limit_type.as_deref() {
                Some("five_hour") => "Claude 5-hour usage limit reached".to_string(),
                Some("seven_day") => "Claude 7-day usage limit reached".to_string(),
                Some(other) => format!("Claude rate limit rejected ({other})"),
                None => "Claude rate limit rejected".to_string(),
            };
            return Some(RateLimitDiagnostics {
                scope: CooldownScope::Agent,
                reason,
                resets_at,
                limit_type,
            });
        }
        return None;
    }

    // 2. Claude synthetic API error assistant message or terminal `is_error: true` result
    let is_claude_error = json.get("is_error").and_then(Value::as_bool) == Some(true)
        || json.get("is_api_error_message").and_then(Value::as_bool) == Some(true);
    if is_claude_error {
        let api_status = json.get("api_error_status").and_then(Value::as_i64);
        let api_error = json.get("api_error").and_then(Value::as_str).unwrap_or("");
        let api_error_type = json
            .get("api_error_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        let err_field = json.get("error").and_then(Value::as_str).unwrap_or("");

        let structured_rl = api_status == Some(429)
            || api_error.eq_ignore_ascii_case("usage_limit_reached")
            || api_error_type.eq_ignore_ascii_case("rate_limit_error")
            || err_field.eq_ignore_ascii_case("rate_limit");

        let stream_err = extract_stream_error(json);
        let text_rl = stream_err
            .as_deref()
            .is_some_and(looks_like_rate_limit_error_text);

        if structured_rl || text_rl {
            let rl_info = json
                .pointer("/api_error_params/rate_limit_info")
                .or_else(|| json.get("rate_limit_info"));
            let resets_at = rl_info
                .and_then(|v| v.get("resetsAt"))
                .and_then(parse_unix_timestamp)
                .or_else(|| {
                    stream_err
                        .as_deref()
                        .and_then(|s| parse_retry_after_hint(s, Utc::now()))
                });
            let limit_type = rl_info
                .and_then(|v| v.get("rateLimitType"))
                .and_then(Value::as_str)
                .or_else(|| {
                    json.pointer("/api_error_params/limit_kind")
                        .and_then(Value::as_str)
                })
                .map(str::to_string);
            let reason = json
                .pointer("/api_error_params/plan_limit_line")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| truncate(s, 300))
                .or(stream_err)
                .unwrap_or_else(|| "Agent rate limit / quota exhausted".to_string());
            let is_account_wide = matches!(agent, AgentKind::Claude)
                && (api_error.eq_ignore_ascii_case("usage_limit_reached")
                    || matches!(
                        limit_type.as_deref(),
                        Some("five_hour" | "seven_day" | "session")
                    )
                    || is_account_wide_limit_text(&reason));
            return Some(RateLimitDiagnostics {
                scope: if is_account_wide {
                    CooldownScope::Agent
                } else {
                    default_cooldown_scope_for_agent(agent, &reason)
                },
                reason,
                resets_at,
                limit_type,
            });
        }
    }

    // 3. Codex / Agy / OpenCode / Custom explicit error events or non-SUCCESS result envelopes
    let is_error_envelope = matches!(ev_type, "error" | "turn.failed" | "session.error")
        || json
            .pointer("/result/status")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty() && !s.eq_ignore_ascii_case("SUCCESS"))
        || json.pointer("/result/error").is_some();

    if is_error_envelope {
        let err_obj = json
            .pointer("/result/error")
            .or_else(|| json.get("error"))
            .unwrap_or(json);
        let code_is_429 = err_obj.get("code").and_then(Value::as_i64) == Some(429)
            || err_obj.get("status").and_then(Value::as_i64) == Some(429)
            || err_obj.get("status_code").and_then(Value::as_i64) == Some(429);
        let status_is_rl = err_obj
            .get("status")
            .or_else(|| err_obj.get("code"))
            .or_else(|| err_obj.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|s| {
                let low = s.to_ascii_lowercase();
                low.contains("resource_exhausted")
                    || low.contains("rate_limit")
                    || low.contains("insufficient_quota")
                    || low.contains("usage_limit")
                    || low.contains("quota_exceeded")
                    || low == "too_many_requests"
            });

        let stream_err = extract_stream_error(json);
        let text_rl = stream_err
            .as_deref()
            .is_some_and(looks_like_rate_limit_error_text);

        if code_is_429 || status_is_rl || text_rl {
            let reason = stream_err.unwrap_or_else(|| "Agent rate limit / quota exhausted".to_string());
            let resets_at = err_obj
                .get("resets_at")
                .or_else(|| err_obj.get("resetsAt"))
                .or_else(|| err_obj.get("reset_at"))
                .and_then(parse_unix_timestamp)
                .or_else(|| {
                    err_obj
                        .get("retry_after")
                        .or_else(|| err_obj.get("retry_after_secs"))
                        .or_else(|| err_obj.get("retryAfter"))
                        .and_then(Value::as_i64)
                        .filter(|s| *s > 0)
                        .map(|s| Utc::now() + ChronoDuration::seconds(s))
                })
                .or_else(|| parse_retry_after_hint(&reason, Utc::now()));
            return Some(RateLimitDiagnostics {
                scope: default_cooldown_scope_for_agent(agent, &reason),
                reason,
                resets_at,
                limit_type: None,
            });
        }
    }

    None
}

/// Strictly classifies whether a **failed** Agent run failed due to quota / rate-limit exhaustion.
/// Never triggers on permission denials, normal crashes, or arbitrary source code output.
pub fn detect_rate_limit_from_failure(
    agent: &AgentKind,
    diagnostics: &RunFailureDiagnostics,
    stderr_excerpt: &str,
    accumulated_text: &str,
) -> Option<RateLimitDiagnostics> {
    if let Some(mut rl) = diagnostics.rate_limit.clone() {
        if let Some(stream_err) = &diagnostics.stream_error
            && !stream_err.trim().is_empty()
            && stream_err.len() > rl.reason.len()
            && looks_like_rate_limit_error_text(stream_err)
        {
            rl.reason = truncate(stream_err.trim(), 300);
        }
        if rl.resets_at.is_none() {
            rl.resets_at = parse_retry_after_hint(&rl.reason, Utc::now())
                .or_else(|| parse_retry_after_hint(stderr_excerpt, Utc::now()));
        }
        return Some(rl);
    }

    if diagnostics.has_permission_denial() {
        return None;
    }

    let mut candidates: Vec<&str> = Vec::new();
    if let Some(se) = diagnostics
        .stream_error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        candidates.push(se);
    }
    let trimmed_stderr = stderr_excerpt.trim();
    if !trimmed_stderr.is_empty() {
        candidates.push(trimmed_stderr);
    }
    if candidates.is_empty() {
        let trimmed_acc = accumulated_text.trim();
        if !trimmed_acc.is_empty() && trimmed_acc.chars().count() <= 2000 {
            candidates.push(trimmed_acc);
        }
    }

    for text in candidates {
        if looks_like_rate_limit_error_text(text) {
            let reason = extract_most_relevant_rate_limit_line(text);
            let resets_at = parse_retry_after_hint(text, Utc::now());
            return Some(RateLimitDiagnostics {
                scope: default_cooldown_scope_for_agent(agent, &reason),
                reason,
                resets_at,
                limit_type: None,
            });
        }
    }

    None
}

pub fn looks_like_rate_limit_error_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "usage_limit_reached",
        "rate_limit_error",
        "rate_limit_exceeded",
        "rate_limit_reached",
        "ratelimiterror",
        "too many requests",
        "http 429",
        "status 429",
        "status: 429",
        "status code 429",
        "code 429",
        "code: 429",
        "error 429",
        "429 resource_exhausted",
        "you've hit your 5-hour limit",
        "hit your 5-hour limit",
        "5-hour limit",
        "5 hour limit",
        "weekly limit",
        "usage limit reached",
        "hit your usage limit",
        "hit your limit",
        "reached your usage limit",
        "quota exceeded",
        "quota_exceeded",
        "exceeded your current quota",
        "insufficient_quota",
        "resource_exhausted",
        "resource has been exhausted",
        "quota exhausted",
        "capacity exhausted",
        "model capacity exhausted",
        "credits exhausted",
        "out of credits",
        "usage cap reached",
        "rate limit exceeded",
        "rate limit reached",
        "额度已用尽",
        "配额已用尽",
        "超出配额",
        "达到限额",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
}

fn is_account_wide_limit_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("5-hour")
        || lower.contains("5 hour")
        || lower.contains("five_hour")
        || lower.contains("7-day")
        || lower.contains("seven_day")
        || lower.contains("weekly limit")
        || lower.contains("usage_limit_reached")
        || lower.contains("insufficient_quota")
        || lower.contains("credits exhausted")
        || lower.contains("out of credits")
        || lower.contains("hit your")
        || lower.contains("plan limit")
}

fn default_cooldown_scope_for_agent(agent: &AgentKind, reason: &str) -> CooldownScope {
    match agent {
        AgentKind::Claude | AgentKind::Codex => {
            if is_account_wide_limit_text(reason) {
                CooldownScope::Agent
            } else {
                CooldownScope::Model
            }
        }
        // Agy / OpenCode / Custom host multiple independent model quotas, so cool down the specific
        // model unless it explicitly indicates account-wide credits/plan exhaustion.
        AgentKind::Agy | AgentKind::Opencode | AgentKind::Custom(_) => {
            let lower = reason.to_ascii_lowercase();
            if lower.contains("out of credits") || lower.contains("credits exhausted") {
                CooldownScope::Agent
            } else {
                CooldownScope::Model
            }
        }
    }
}

fn extract_most_relevant_rate_limit_line(text: &str) -> String {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && looks_like_rate_limit_error_text(trimmed) {
            return truncate(trimmed, 300);
        }
    }
    truncate(text.trim(), 300)
}

/// Best-effort extraction of a relative reset wait hint such as `retry after 120s`,
/// `try again in 15 minutes`, or `resets in 2 hours 30 minutes`.
pub fn parse_retry_after_hint(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let lower = text.to_ascii_lowercase();
    for marker in [
        "retry-after:",
        "retry-after ",
        "retry after ",
        "try again in ",
        "resets in ",
        "reset in ",
        "wait ",
    ] {
        if let Some(pos) = lower.find(marker) {
            let rest = lower[pos + marker.len()..].trim_start();
            if let Some(total_secs) = parse_leading_duration_secs(rest)
                && total_secs > 0
                && total_secs <= 7 * 24 * 3600
            {
                return Some(now + ChronoDuration::seconds(total_secs));
            }
        }
    }
    None
}

fn parse_leading_duration_secs(s: &str) -> Option<i64> {
    let mut rest = s;
    let mut total = 0i64;
    let mut matched_any = false;

    for _ in 0..3 {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if let Some(after_and) = rest.strip_prefix("and ") {
            rest = after_and.trim_start();
        }
        let digit_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digit_len == 0 {
            break;
        }
        let num: i64 = rest[..digit_len].parse().ok()?;
        let after_num = rest[digit_len..].trim_start();
        let unit_len = after_num
            .bytes()
            .take_while(|b| b.is_ascii_alphabetic())
            .count();
        let unit = &after_num[..unit_len];
        let mult = match unit {
            "" if !matched_any => 1, // e.g. `Retry-After: 120`
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
            "d" | "day" | "days" => 86_400,
            _ => break,
        };
        total = total.saturating_add(num.saturating_mul(mult));
        matched_any = true;
        rest = &after_num[unit_len..];
        if unit.is_empty() {
            break;
        }
    }

    matched_any.then_some(total)
}
