use flowbench_agent::*;
use flowbench_core::{AgentKind, StageKind};

#[test]
fn extracts_session_id_across_all_four_agents() {
    // 1. Claude
    let mut claude = StreamParser::new(AgentKind::Claude, None);
    let d = claude.feed_line(r#"{"type":"system","subtype":"init","session_id":"cld-111"}"#);
    assert_eq!(d.session_id.as_deref(), Some("cld-111"));
    assert_eq!(d.heuristic_progress.as_ref().map(|(p, _)| *p), Some(10));

    // 2. Codex
    let mut codex = StreamParser::new(AgentKind::Codex, None);
    let d = codex.feed_line(r#"{"type":"thread.started","thread_id":"thr-222"}"#);
    assert_eq!(d.session_id.as_deref(), Some("thr-222"));

    // 3. Agy real stream-json envelope (`event: "init"` + `result.response` + `result.usage`)
    let mut agy = StreamParser::new(AgentKind::Agy, None);
    let d = agy.feed_line(
        r#"{"event":"init","conversation_id":"conv-333","init":{"model":"gemini-4-neon"}}"#,
    );
    assert_eq!(d.session_id.as_deref(), Some("conv-333"));
    assert_eq!(d.heuristic_progress.as_ref().map(|(p, _)| *p), Some(10));
    let d_res = agy.feed_line(
        r#"{"event":"result","result":{"conversation_id":"conv-333","status":"SUCCESS","response":"{\"decision\":\"proceed\",\"summary\":\"ok\",\"blockers\":[]}","usage":{"input_tokens":500,"output_tokens":40}}}"#,
    );
    assert!(d_res.structured_output.is_some());
    assert_eq!(agy.usage(), (500, 40, 0.0));

    // 4. OpenCode
    let mut opencode = StreamParser::new(AgentKind::Opencode, None);
    let d = opencode.feed_line(
        r#"{"type":"step_start","sessionID":"ses_444","part":{"type":"step-start"}}"#,
    );
    assert_eq!(d.session_id.as_deref(), Some("ses_444"));
}

#[test]
fn parses_progress_markers_and_structured_blockers() {
    let mut parser = StreamParser::new(AgentKind::Claude, None);
    let d1 = parser.feed_line(
        r#"[FLOWBENCH_PROGRESS] {"percent": 45, "step": "定位根因", "detail": "已找到 retry.rs:88"}"#,
    );
    assert_eq!(d1.progress.as_ref().map(|p| p.percent), Some(45));
    assert_eq!(
        d1.progress.as_ref().map(|p| p.step.as_str()),
        Some("定位根因")
    );

    let d2 = parser.feed_line(
        r#"{"type":"result","result":"```json\n{\"decision\":\"paused_with_blockers\",\"summary\":\"need choice\",\"blockers\":[{\"id\":\"blk-1\",\"category\":\"ambiguity\",\"severity\":\"blocking\",\"title\":\"Retry bound\",\"context\":\"ctx\",\"impact\":\"imp\",\"options\":[]}]}\n```","usage":{"input_tokens":1200,"output_tokens":340},"total_cost_usd":0.042}"#,
    );
    assert!(d2.structured_output.is_some());
    assert_eq!(parser.usage(), (1200, 340, 0.042));
    let out = parser.final_structured_output().unwrap();
    assert_eq!(out["decision"], "paused_with_blockers");
    assert_eq!(out["blockers"].as_array().unwrap().len(), 1);
}

#[test]
fn detects_agy_permission_denials_and_tool_errors_without_jumping_progress() {
    let mut agy = StreamParser::new(AgentKind::Agy, None);
    let d_err = agy.feed_line(
        r#"{"event":"step_update","step_update":{"conversation_id":"conv-1","step_index":3,"state":"ERROR","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","error":{"type":"TOOL_ERROR","message":"permission check failed for unsandboxed \"find App\": user denied permission to run command:\nfind App\nDo not attempt to circumvent this denial."}}}}"#,
    );
    assert!(d_err.tool_error.is_some());
    assert_eq!(d_err.event.as_ref().unwrap().kind, "tool_error");
    assert!(d_err.heuristic_progress.is_none());

    let d_res = agy.feed_line(
        r#"{"event":"result","result":{"conversation_id":"conv-1","status":"SUCCESS","response":"[FLOWBENCH_PROGRESS] {\"percent\": 15, \"step\": \"理解诉求\"}\n","num_turns":1,"denied_actions":[{"action":"command","display_name":"Bash"}]}}"#,
    );
    assert_eq!(d_res.denied_actions, vec!["Bash (command)"]);
    assert_eq!(d_res.event.as_ref().unwrap().kind, "permission_denied");
    assert!(d_res.heuristic_progress.is_none());

    let diag = agy.diagnostics();
    assert!(diag.has_permission_denial());
    let summary = diag.format_permission_denial_summary().unwrap();
    assert!(summary.contains("Bash (command)"), "{summary}");
    assert!(summary.contains("permission check failed"), "{summary}");
    assert!(
        !summary.contains("Do not attempt to circumvent"),
        "{summary}"
    );
}

#[test]
fn detects_claude_stdout_api_error_result_without_jumping_progress() {
    let mut claude = StreamParser::new(AgentKind::Claude, None);
    let d_asst = claude.feed_line(
        r#"{"type":"assistant","is_api_error_message":true,"api_error_status":403,"api_error":"network_edge_blocked","message":{"content":[{"type":"text","text":"API Error: Request blocked before it reached Anthropic's API (HTTP 403)"}]}}"#,
    );
    assert_eq!(d_asst.event.as_ref().unwrap().kind, "error");
    assert!(d_asst.stream_error.is_some());

    let d_res = claude.feed_line(
        r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":403,"api_error":"network_edge_blocked","result":"API Error: Request blocked before it reached Anthropic's API (HTTP 403) · unsupported region"}"#,
    );
    assert_eq!(d_res.event.as_ref().unwrap().kind, "error");
    assert!(d_res.heuristic_progress.is_none());
    assert!(d_res.structured_output.is_none());
    assert!(claude.has_terminal_stream_error());
    assert!(
        claude
            .diagnostics()
            .stream_error
            .as_deref()
            .unwrap()
            .contains("HTTP 403")
    );
}

#[test]
fn agy_nested_structured_output_is_accepted_when_matching_stage_and_rejected_when_stale() {
    // 1. Valid Implement payload inside Agy `/result/structured_output` even with plain response text
    let mut ok_parser = StreamParser::new(AgentKind::Agy, None)
        .with_expected_stage(Some(StageKind::Implement));
    let ok_delta = ok_parser.feed_line(
        r#"{"event":"result","result":{"conversation_id":"conv-impl","status":"SUCCESS","response":"[FLOWBENCH_PROGRESS] {\"percent\": 100, \"step\": \"done\"}\n","structured_output":{"status":"completed","summary":"implemented fix","changed_files":["src/a.rs"],"blockers":[]}}}"#,
    );
    let out = ok_delta
        .structured_output
        .expect("matching /result/structured_output should be extracted");
    assert_eq!(out["status"], "completed");
    assert!(ok_parser.diagnostics().rejected_structured_output.is_none());

    // 2. Stale Plan JSON leaked into `/result/structured_output` during Implement stage is REJECTED
    let mut stale_parser = StreamParser::new(AgentKind::Agy, None)
        .with_expected_stage(Some(StageKind::Implement));
    let stale_delta = stale_parser.feed_line(
        r#"{"event":"result","result":{"conversation_id":"conv-stale-1","status":"SUCCESS","response":"[FLOWBENCH_PROGRESS] {\"percent\": 100, \"step\": \"完成实现与提交\"}\n","structured_output":{"plan_summary":"old plan","file_changes":[{"path":"src/app.rs","action":"modify","purpose":"fix"}],"test_plan":[],"verification_commands":["cargo test"],"blockers":[]}}}"#,
    );
    assert!(stale_delta.structured_output.is_none());
    assert!(stale_parser.final_structured_output().is_none());
    let note = stale_parser
        .diagnostics()
        .rejected_structured_output
        .expect("mismatch diagnostic should be recorded");
    assert!(note.contains("Implementation Plan"), "{note}");
    assert!(note.contains("Implement"), "{note}");

    // 3. Stale Plan JSON in `/result/structured_output` falls back cleanly to valid Implement JSON in `/result/response`
    let mut fallback_parser = StreamParser::new(AgentKind::Agy, None)
        .with_expected_stage(Some(StageKind::Implement));
    let fb_delta = fallback_parser.feed_line(
        r#"{"event":"result","result":{"conversation_id":"conv-fb","status":"SUCCESS","response":"{\"status\":\"completed\",\"summary\":\"from response\",\"changed_files\":[\"src/app.rs\"],\"blockers\":[]}\n[FLOWBENCH_PROGRESS] {\"percent\": 100, \"step\": \"done\"}\n","structured_output":{"plan_summary":"old plan","file_changes":[],"test_plan":[],"verification_commands":[],"blockers":[]}}}"#,
    );
    let fb_out = fb_delta
        .structured_output
        .expect("should fall back to valid Implement JSON in result.response even with trailing progress line");
    assert_eq!(fb_out["summary"], "from response");
    assert!(
        fallback_parser
            .diagnostics()
            .rejected_structured_output
            .is_none()
    );

    // 4. Stale Verify JSON is rejected in Integrate stage (missing `conflicts_resolved`)
    let mut integ_parser = StreamParser::new(AgentKind::Agy, None)
        .with_expected_stage(Some(StageKind::Integrate));
    let integ_delta = integ_parser.feed_line(
        r#"{"event":"result","result":{"conversation_id":"conv-int","status":"SUCCESS","response":"done","structured_output":{"verdict":"approve","summary":"verified","checks":[],"blocking_issues":[],"blockers":[]}}}"#,
    );
    assert!(integ_delta.structured_output.is_none());
    assert!(integ_parser.final_structured_output().is_none());
    assert!(
        integ_parser
            .diagnostics()
            .rejected_structured_output
            .as_deref()
            .unwrap()
            .contains("Verify")
    );
}

#[test]
fn custom_output_matcher_accepts_results_that_are_not_stage_handoffs() {
    let line = r#"{"type":"result","result":"done","structured_output":{"title":"a","problem":"b","steps":"","expected":""}}"#;
    let mut plain = StreamParser::new(AgentKind::Claude, None);
    plain.feed_line(line);
    assert!(plain.final_structured_output().is_none());

    let mut custom = StreamParser::new(AgentKind::Claude, None)
        .with_output_matcher(flowbench_core::looks_like_enrich_output);
    custom.feed_line(line);
    assert_eq!(custom.final_structured_output().unwrap()["title"], "a");

    let text = "说明 {\"title\":\"x\"}\n```json\n{\"title\":\"t\",\"problem\":\"p\",\"steps\":\"\",\"expected\":\"\"}\n```";
    let found = flowbench_agent::extract_json_object_matching(
        text,
        flowbench_core::looks_like_enrich_output,
    );
    assert_eq!(found.unwrap()["problem"], "p");
}

#[test]
fn detects_claude_five_hour_limit_with_exact_reset_and_ignores_warnings() {
    use chrono::TimeZone;
    use flowbench_agent::{detect_rate_limit_from_failure, extract_run_handoff_from_artifacts};
    use flowbench_core::CooldownScope;

    // 1. `allowed_warning` at 92% utilization MUST NOT trigger rate limit!
    let mut warn_parser = StreamParser::new(AgentKind::Claude, None);
    warn_parser.feed_line(
        r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","resetsAt":1798567200,"rateLimitType":"seven_day","utilization":0.92}}"#,
    );
    assert!(warn_parser.diagnostics().rate_limit.is_none());

    // 2. Real Claude `rejected` 5-hour limit event + synthetic API error result
    let mut rl_parser = StreamParser::new(AgentKind::Claude, None);
    rl_parser.feed_line(
        r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1798581600,"rateLimitType":"five_hour","overageStatus":"rejected"}}"#,
    );
    rl_parser.feed_line(
        r#"{"type":"result","is_error":true,"api_error_status":429,"api_error":"usage_limit_reached","api_error_type":"rate_limit_error","result":"You've hit your 5-hour limit · resets 6am (Asia/Singapore)"}"#,
    );
    let diag = rl_parser.diagnostics();
    let rl = detect_rate_limit_from_failure(&AgentKind::Claude, &diag, "", "")
        .expect("Claude 5-hour rejection must be classified as rate limit");
    assert_eq!(rl.scope, CooldownScope::Agent);
    assert_eq!(
        rl.resets_at,
        Some(chrono::Utc.timestamp_opt(1798581600, 0).unwrap())
    );
    assert!(rl.reason.contains("5-hour limit"), "reason={}", rl.reason);

    // 3. Agy RESOURCE_EXHAUSTED is model-scoped (allows switching to another Agy model)
    let mut agy_parser = StreamParser::new(AgentKind::Agy, None);
    agy_parser.feed_line(
        r#"{"event":"result","result":{"status":"ERROR","error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"HTTP 429 RESOURCE_EXHAUSTED: model capacity exhausted; retry after 180s"}}}"#,
    );
    let agy_rl = detect_rate_limit_from_failure(&AgentKind::Agy, &agy_parser.diagnostics(), "", "")
        .expect("Agy 429 RESOURCE_EXHAUSTED must be classified as rate limit");
    assert_eq!(agy_rl.scope, CooldownScope::Model);
    assert!(agy_rl.resets_at.is_some());

    // 4. Permission denial and normal crashes MUST NOT trigger rate-limit failover
    let mut perm_parser = StreamParser::new(AgentKind::Agy, None);
    perm_parser.feed_line(
        r#"{"event":"result","result":{"status":"ERROR","denied_actions":["write_file"],"response":"permission denied"}}"#,
    );
    assert!(
        detect_rate_limit_from_failure(&AgentKind::Agy, &perm_parser.diagnostics(), "", "")
            .is_none()
    );

    let mut crash_parser = StreamParser::new(AgentKind::Codex, None);
    crash_parser.feed_line(r#"{"type":"turn.failed","error":{"message":"compilation failed in retry_429.rs"}}"#);
    assert!(
        detect_rate_limit_from_failure(&AgentKind::Codex, &crash_parser.diagnostics(), "", "")
            .is_none()
    );

    // 5. Mid-stage handoff extraction separates real progress from turn-0 instant rejections
    let tmp = tempfile::tempdir().unwrap();
    let art_progress = tmp.path().join("with_progress");
    std::fs::create_dir_all(&art_progress).unwrap();
    std::fs::write(
        art_progress.join("raw_stdout.ndjson"),
        concat!(
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"[FLOWBENCH_PROGRESS] {\"percent\": 45, \"step\": \"修改核心逻辑\"}\n已定位根因位于 src/app.rs，开始补齐重试与单测。"},{"type":"tool_use","name":"Edit","input":{"file_path":"src/app.rs"}}]}}"#,
            "\n",
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1798581600,"rateLimitType":"five_hour"}}"#,
            "\n",
            r#"{"type":"result","is_error":true,"result":"You've hit your 5-hour limit · resets 6am (Asia/Singapore)"}"#,
            "\n"
        ),
    )
    .unwrap();
    let extracted = extract_run_handoff_from_artifacts(
        &AgentKind::Claude,
        Some("claude-opus-5-6"),
        StageKind::Implement,
        1,
        &art_progress,
        None,
    );
    assert!(extracted.meaningful_progress);
    assert_eq!(extracted.last_progress, 45);
    assert!(extracted.transcript_markdown.contains("Edit: src/app.rs"));
    assert!(extracted.transcript_markdown.contains("src/app.rs"));
    assert!(!extracted.transcript_markdown.contains("5-hour limit"));

    let art_zero = tmp.path().join("zero_progress");
    std::fs::create_dir_all(&art_zero).unwrap();
    std::fs::write(
        art_zero.join("raw_stdout.ndjson"),
        concat!(
            r#"{"type":"system","subtype":"init","session_id":"s1"}"#,
            "\n",
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1798581600,"rateLimitType":"five_hour"}}"#,
            "\n",
            r#"{"type":"result","is_error":true,"result":"You've hit your 5-hour limit · resets 6am (Asia/Singapore)"}"#,
            "\n"
        ),
    )
    .unwrap();
    let zero_extracted = extract_run_handoff_from_artifacts(
        &AgentKind::Claude,
        Some("claude-opus-5-6"),
        StageKind::Analysis,
        1,
        &art_zero,
        None,
    );
    assert!(!zero_extracted.meaningful_progress);
}
