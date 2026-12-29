use std::collections::HashMap;
use std::time::Duration;

use flowbench_github::*;
use url::Url;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_mock_github() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");

                let (status_line, extra_headers, body) = if path.starts_with("/user") {
                    (
                        "HTTP/1.1 200 OK",
                        "Content-Type: application/json\r\n",
                        r#"{"login":"octocat"}"#.to_string(),
                    )
                } else if path.starts_with("/search/issues") {
                    if req
                        .to_ascii_lowercase()
                        .contains("if-none-match: \"etag-v1\"")
                    {
                        (
                            "HTTP/1.1 304 Not Modified",
                            "ETag: \"etag-v1\"\r\nX-RateLimit-Remaining: 29\r\n",
                            String::new(),
                        )
                    } else {
                        // Verify advanced_search=true and normalized repo: / @me -> octocat
                        let parsed = Url::parse(&format!("http://localhost{path}")).unwrap();
                        let params: HashMap<String, String> = parsed
                            .query_pairs()
                            .map(|(k, v)| (k.into_owned(), v.into_owned()))
                            .collect();
                        assert_eq!(
                            params.get("advanced_search").map(String::as_str),
                            Some("true")
                        );
                        let q = params.get("q").map(String::as_str).unwrap_or("");
                        assert!(q.contains("repo:octocat/demo"), "unexpected q: {q}");
                        assert!(q.contains("assignee:octocat"), "unexpected q: {q}");
                        (
                            "HTTP/1.1 200 OK",
                            "Content-Type: application/json\r\nETag: \"etag-v1\"\r\nX-RateLimit-Limit: 30\r\nX-RateLimit-Remaining: 2\r\nX-RateLimit-Reset: 1999999999\r\n",
                            serde_json::json!({
                                "total_count": 2,
                                "items": [
                                    {
                                        "number": 10,
                                        "title": "Real Issue",
                                        "body": "Fix bug",
                                        "html_url": "https://github.com/octocat/demo/issues/10",
                                        "state": "open",
                                        "user": {"login": "octocat"},
                                        "assignees": [{"login": "octocat"}],
                                        "labels": [{"name": "bug"}],
                                        "created_at": "2026-12-28T00:00:00Z",
                                        "updated_at": "2026-12-28T00:00:00Z"
                                    },
                                    {
                                        "number": 11,
                                        "title": "Accidental PR",
                                        "body": "PR body",
                                        "html_url": "https://github.com/octocat/demo/pull/11",
                                        "state": "open",
                                        "user": {"login": "octocat"},
                                        "assignees": [],
                                        "labels": [],
                                        "created_at": "2026-12-28T00:00:00Z",
                                        "updated_at": "2026-12-28T00:00:00Z",
                                        "pull_request": {"url": "https://api.github.com/repos/octocat/demo/pulls/11"}
                                    }
                                ]
                            })
                            .to_string(),
                        )
                    }
                } else {
                    ("HTTP/1.1 404 Not Found", "", "{}".to_string())
                };

                let resp = format!(
                    "{status_line}\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    format!("http://{addr}")
}

#[tokio::test]
async fn search_normalizes_excludes_prs_handles_etag_304_and_rate_limit() {
    let base = spawn_mock_github().await;
    let client = GitHubClient::new(base);

    let res1 = client
        .search_issues(
            "octocat",
            "demo",
            flowbench_core::DEFAULT_ISSUE_FILTER_QUERY,
            None,
            Some("test-pat"),
            None,
        )
        .await
        .unwrap();

    assert!(!res1.not_modified);
    assert_eq!(res1.etag.as_deref(), Some("\"etag-v1\""));
    assert_eq!(res1.items.len(), 1); // PR #11 filtered out!
    assert_eq!(res1.items[0].number, 10);
    assert_eq!(res1.rate_limit.remaining, Some(2));
    assert!(res1.rate_limit.recommended_backoff(1_700_000_000) >= Duration::from_secs(15));

    // Second call with ETag gets 304 Not Modified
    let res2 = client
        .search_issues(
            "octocat",
            "demo",
            flowbench_core::DEFAULT_ISSUE_FILTER_QUERY,
            res1.etag.as_deref(),
            Some("test-pat"),
            None,
        )
        .await
        .unwrap();
    assert!(res2.not_modified);
    assert!(res2.items.is_empty());
}

#[tokio::test]
async fn search_supports_advanced_boolean_or_queries() {
    let base = spawn_mock_github().await;
    let client = GitHubClient::new(base);

    let raw = "is:issue state:open -label:Fixed -label:wontfix assignee:@me OR is:issue state:open -label:Fixed -label:wontfix assignee:carol";
    let res = client
        .search_issues("octocat", "demo", raw, None, Some("test-pat"), None)
        .await
        .unwrap();

    assert_eq!(
        res.normalized_query,
        "repo:octocat/demo (is:issue state:open -label:Fixed -label:wontfix assignee:octocat OR is:issue state:open -label:Fixed -label:wontfix assignee:carol)"
    );
    assert_eq!(res.items.len(), 1);
}
