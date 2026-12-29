use flowbench_core::DEFAULT_ISSUE_FILTER_QUERY;
use flowbench_github::*;
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

#[test]
fn normalizes_default_query_with_repo_me_and_issue_qualifier() {
    let q = normalize_issue_filter_query(
        DEFAULT_ISSUE_FILTER_QUERY,
        "octocat",
        "FlowBench",
        Some("octocat"),
    )
    .unwrap();
    assert_eq!(
        q,
        "repo:octocat/FlowBench is:issue state:open -label:Fixed -label:wontfix assignee:octocat"
    );
}

#[test]
fn injects_is_issue_and_preserves_existing_repo_qualifier() {
    let q = normalize_issue_filter_query(
        "repo:org/custom state:open mentions:@me",
        "octocat",
        "FlowBench",
        Some("alice"),
    )
    .unwrap();
    assert_eq!(q, "is:issue repo:org/custom state:open mentions:alice");
}

#[test]
fn errors_when_at_me_used_without_login() {
    let err = normalize_issue_filter_query("assignee:@me", "a", "b", None);
    assert!(err.is_err());
}

#[test]
fn wraps_top_level_or_when_injecting_repo_qualifier() {
    let raw = "is:issue state:open -label:Fixed -label:wontfix assignee:@me OR is:issue state:open -label:Fixed -label:wontfix assignee:carol";
    let q = normalize_issue_filter_query(raw, "octocat", "FlowBench", Some("octocat")).unwrap();
    assert_eq!(
        q,
        "repo:octocat/FlowBench (is:issue state:open -label:Fixed -label:wontfix assignee:octocat OR is:issue state:open -label:Fixed -label:wontfix assignee:carol)"
    );
}

#[test]
fn injects_outer_is_issue_when_any_or_branch_lacks_it() {
    let q = normalize_issue_filter_query(
        "is:issue state:open assignee:@me OR state:open assignee:carol",
        "octocat",
        "FlowBench",
        Some("octocat"),
    )
    .unwrap();
    assert_eq!(
        q,
        "repo:octocat/FlowBench is:issue (is:issue state:open assignee:octocat OR state:open assignee:carol)"
    );

    let q2 = normalize_issue_filter_query(
        "state:open assignee:@me OR state:open assignee:carol",
        "octocat",
        "FlowBench",
        Some("octocat"),
    )
    .unwrap();
    assert_eq!(
        q2,
        "repo:octocat/FlowBench is:issue (state:open assignee:octocat OR state:open assignee:carol)"
    );
}

#[test]
fn keeps_parenthesized_or_clean_and_expands_at_me_before_closing_paren() {
    let q = normalize_issue_filter_query(
        "is:issue state:open -label:Fixed -label:wontfix (assignee:carol OR assignee:@me)",
        "octocat",
        "FlowBench",
        Some("octocat"),
    )
    .unwrap();
    assert_eq!(
        q,
        "repo:octocat/FlowBench is:issue state:open -label:Fixed -label:wontfix (assignee:carol OR assignee:octocat)"
    );
}

#[test]
fn recognizes_parenthesized_or_branches_and_respects_quotes_and_negation() {
    let q_grouped = normalize_issue_filter_query(
        "(is:issue state:open assignee:@me) OR (is:issue state:open assignee:bob)",
        "octocat",
        "FlowBench",
        Some("alice"),
    )
    .unwrap();
    assert_eq!(
        q_grouped,
        "repo:octocat/FlowBench ((is:issue state:open assignee:alice) OR (is:issue state:open assignee:bob))"
    );

    // Quoted OR / is:issue / @me are literals, not operators or qualifiers
    let q_quoted = normalize_issue_filter_query(
        "is:issue state:open label:\"Fixed OR wontfix\" \"@me\"",
        "octocat",
        "FlowBench",
        None,
    )
    .unwrap();
    assert_eq!(
        q_quoted,
        "repo:octocat/FlowBench is:issue state:open label:\"Fixed OR wontfix\" \"@me\""
    );

    let q_negated = normalize_issue_filter_query(
        "-repo:other/repo NOT is:issue state:open",
        "octocat",
        "FlowBench",
        None,
    )
    .unwrap();
    assert_eq!(
        q_negated,
        "repo:octocat/FlowBench is:issue -repo:other/repo NOT is:issue state:open"
    );

    // Multi-repo explicit OR preserves user repo qualifiers without wrapping when nothing prepended
    let q_multi_repo = normalize_issue_filter_query(
        "repo:org/a is:issue label:中文 OR repo:org/b is:issue label:紧急",
        "octocat",
        "FlowBench",
        None,
    )
    .unwrap();
    assert_eq!(
        q_multi_repo,
        "repo:org/a is:issue label:中文 OR repo:org/b is:issue label:紧急"
    );
}

#[test]
fn query_needs_current_login_handles_default_parens_and_literals() {
    assert!(query_needs_current_login(""));
    assert!(query_needs_current_login("   "));
    assert!(query_needs_current_login("(assignee:bob OR assignee:@me)"));
    assert!(query_needs_current_login("assignee:@ME"));
    assert!(!query_needs_current_login("state:open label:bug"));
    assert!(!query_needs_current_login("state:open \"assignee:@me\""));
    assert!(!query_needs_current_login("state:open foo@me.com"));
    assert!(!query_needs_current_login("state:open assignee:@me-bot"));
}

#[test]
fn verifies_hmac_sha256_webhook_signature() {
    let secret = "super-secret-hook";
    let payload = br#"{"action":"opened","issue":{"number":1}}"#;
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(payload);
    let sig = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));

    assert!(verify_webhook_signature(secret, payload, &sig));
    assert!(!verify_webhook_signature(secret, b"tampered", &sig));
    assert!(!verify_webhook_signature("wrong-secret", payload, &sig));
    assert!(!verify_webhook_signature(secret, payload, "invalid-header"));
}
