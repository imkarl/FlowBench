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
