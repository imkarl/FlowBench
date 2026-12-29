use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Utc};
use flowbench_agent::{build_sanitized_env, resolve_tool_binary};
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, AUTHORIZATION, ETAG, HeaderMap, IF_NONE_MATCH, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::process::Command;
use url::Url;

use crate::query::{normalize_issue_filter_query, query_needs_current_login};

pub const DEFAULT_GITHUB_API_BASE: &str = "https://api.github.com";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubIssueItem {
    pub number: i64,
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    pub html_url: String,
    pub state: String,
    pub user: GitHubUser,
    #[serde(default)]
    pub assignees: Vec<GitHubUser>,
    #[serde(default)]
    pub labels: Vec<GitHubLabel>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub pull_request: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubUser {
    pub login: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubLabel {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubComment {
    pub id: i64,
    pub user: GitHubUser,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatedPullRequest {
    pub number: i64,
    pub html_url: String,
    pub state: String,
    pub draft: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RateLimitInfo {
    pub limit: Option<u64>,
    pub remaining: Option<u64>,
    pub reset_epoch_secs: Option<i64>,
    pub retry_after_secs: Option<u64>,
}

impl RateLimitInfo {
    /// Computes adaptive backoff delay for Search API (30 req/min limit).
    pub fn recommended_backoff(&self, now_epoch_secs: i64) -> Duration {
        if let Some(ra) = self.retry_after_secs {
            return Duration::from_secs(ra.max(1));
        }
        match (self.remaining, self.reset_epoch_secs) {
            (Some(0), Some(reset)) => {
                let wait = (reset - now_epoch_secs).clamp(1, 120) as u64;
                Duration::from_secs(wait + 1)
            }
            (Some(rem), _) if rem <= 3 => Duration::from_secs(15),
            (Some(rem), _) if rem <= 8 => Duration::from_secs(5),
            _ => Duration::from_secs(0),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchIssuesResponse {
    pub normalized_query: String,
    pub not_modified: bool,
    pub etag: Option<String>,
    pub total_count: u64,
    pub items: Vec<GitHubIssueItem>,
    pub rate_limit: RateLimitInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GhCliStatus {
    pub installed: bool,
    pub resolved_path: Option<String>,
    pub version: Option<String>,
    pub authenticated: bool,
    pub login: Option<String>,
    pub scopes: Vec<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawSearchResponse {
    total_count: u64,
    items: Vec<GitHubIssueItem>,
}

#[derive(Clone)]
pub struct GitHubClient {
    api_base: String,
    http: reqwest::Client,
    cached_login: Arc<Mutex<Option<String>>>,
    cached_gh_token: Arc<Mutex<Option<String>>>,
    last_rate_limit: Arc<Mutex<RateLimitInfo>>,
}

impl Default for GitHubClient {
    fn default() -> Self {
        Self::new(DEFAULT_GITHUB_API_BASE)
    }
}

impl GitHubClient {
    pub fn new(api_base: impl Into<String>) -> Self {
        let base = api_base.into().trim_end_matches('/').to_string();
        let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(30));
        if base.starts_with("http://127.0.0.1") || base.starts_with("http://localhost") {
            builder = builder.no_proxy();
        }
        let http = builder.build().expect("build reqwest client");
        Self {
            api_base: base,
            http,
            cached_login: Arc::new(Mutex::new(None)),
            cached_gh_token: Arc::new(Mutex::new(None)),
            last_rate_limit: Arc::new(Mutex::new(RateLimitInfo::default())),
        }
    }

    pub fn with_cached_login(self, login: impl Into<String>) -> Self {
        *self.cached_login.lock().expect("login lock") = Some(login.into());
        self
    }

    pub fn last_rate_limit(&self) -> RateLimitInfo {
        self.last_rate_limit.lock().expect("rl lock").clone()
    }

    /// Resolves GitHub auth token by priority:
    /// repo PAT -> global PAT -> `gh auth token` (cached).
    pub async fn resolve_token(
        &self,
        repo_pat: Option<&str>,
        global_pat: Option<&str>,
    ) -> Option<String> {
        if let Some(p) = repo_pat.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(p.to_string());
        }
        if let Some(p) = global_pat.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(p.to_string());
        }
        if let Some(cached) = self.cached_gh_token.lock().expect("tok lock").clone() {
            return Some(cached);
        }
        if let Some(tok) = fetch_gh_auth_token().await {
            *self.cached_gh_token.lock().expect("tok lock") = Some(tok.clone());
            return Some(tok);
        }
        None
    }

    pub async fn resolve_current_login(
        &self,
        repo_pat: Option<&str>,
        global_pat: Option<&str>,
    ) -> Result<String> {
        if let Some(cached) = self.cached_login.lock().expect("login lock").clone() {
            return Ok(cached);
        }

        let token = self.resolve_token(repo_pat, global_pat).await;
        let url = format!("{}/user", self.api_base);
        let mut req = self
            .http
            .get(&url)
            .header(ACCEPT, "application/vnd.github+json")
            .header(USER_AGENT, "FlowBench/0.1");
        if let Some(tok) = token {
            req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
        }
        let resp = req.send().await.context("GET /user failed")?;
        if !resp.status().is_success() {
            return Err(anyhow!(
                "GET /user returned HTTP {} (check gh auth login or PAT)",
                resp.status()
            ));
        }
        let user: GitHubUser = resp.json().await.context("parse /user JSON")?;
        *self.cached_login.lock().expect("login lock") = Some(user.login.clone());
        Ok(user.login)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn search_issues(
        &self,
        owner: &str,
        name: &str,
        raw_query: &str,
        etag: Option<&str>,
        repo_pat: Option<&str>,
        global_pat: Option<&str>,
    ) -> Result<SearchIssuesResponse> {
        let login = if query_needs_current_login(raw_query) {
            Some(self.resolve_current_login(repo_pat, global_pat).await?)
        } else {
            self.cached_login.lock().expect("login lock").clone()
        };

        let normalized_query =
            normalize_issue_filter_query(raw_query, owner, name, login.as_deref())?;

        let mut url = Url::parse(&format!("{}/search/issues", self.api_base))?;
        url.query_pairs_mut()
            .append_pair("q", &normalized_query)
            .append_pair("advanced_search", "true")
            .append_pair("sort", "updated")
            .append_pair("order", "desc")
            .append_pair("per_page", "50");

        let token = self.resolve_token(repo_pat, global_pat).await;
        let mut req = self
            .http
            .get(url)
            .header(ACCEPT, "application/vnd.github+json")
            .header(USER_AGENT, "FlowBench/0.1");
        if let Some(tok) = token {
            req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
        }
        if let Some(tag) = etag.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header(IF_NONE_MATCH, tag);
        }

        let resp = req.send().await.context("GET /search/issues failed")?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let rate_limit = parse_rate_limit(&headers);
        *self.last_rate_limit.lock().expect("rl lock") = rate_limit.clone();
        let new_etag = headers
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);

        if status == StatusCode::NOT_MODIFIED {
            return Ok(SearchIssuesResponse {
                normalized_query,
                not_modified: true,
                etag: new_etag.or_else(|| etag.map(str::to_string)),
                total_count: 0,
                items: vec![],
                rate_limit,
            });
        }

        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("GitHub search failed with HTTP {status}: {body}"));
        }

        let raw: RawSearchResponse = resp
            .json()
            .await
            .context("failed to parse GitHub /search/issues JSON")?;

        // Secondary response-side guarantee: strictly exclude pull requests even if query mutated.
        let items: Vec<GitHubIssueItem> = raw
            .items
            .into_iter()
            .filter(|item| item.pull_request.is_none())
            .collect();

        Ok(SearchIssuesResponse {
            normalized_query,
            not_modified: false,
            etag: new_etag,
            total_count: raw.total_count,
            items,
            rate_limit,
        })
    }

    pub async fn get_issue(
        &self,
        owner: &str,
        name: &str,
        number: i64,
        repo_pat: Option<&str>,
        global_pat: Option<&str>,
    ) -> Result<GitHubIssueItem> {
        let url = format!("{}/repos/{owner}/{name}/issues/{number}", self.api_base);
        let token = self.resolve_token(repo_pat, global_pat).await;
        let mut req = self
            .http
            .get(&url)
            .header(ACCEPT, "application/vnd.github+json")
            .header(USER_AGENT, "FlowBench/0.1");
        if let Some(tok) = token {
            req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
        }
        let resp = req.send().await.context("GET issue failed")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(anyhow!("GET issue #{number} failed ({status}): {text}"));
        }
        resp.json().await.context("parse issue JSON")
    }

    pub async fn list_issue_comments(
        &self,
        owner: &str,
        name: &str,
        number: i64,
        repo_pat: Option<&str>,
        global_pat: Option<&str>,
    ) -> Result<Vec<GitHubComment>> {
        let url = format!(
            "{}/repos/{owner}/{name}/issues/{number}/comments?per_page=30",
            self.api_base
        );
        let token = self.resolve_token(repo_pat, global_pat).await;
        let mut req = self
            .http
            .get(&url)
            .header(ACCEPT, "application/vnd.github+json")
            .header(USER_AGENT, "FlowBench/0.1");
        if let Some(tok) = token {
            req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
        }
        let resp = req.send().await.context("GET issue comments failed")?;
        if !resp.status().is_success() {
            return Ok(vec![]);
        }
        Ok(resp.json().await.unwrap_or_default())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_pull_request(
        &self,
        owner: &str,
        name: &str,
        title: &str,
        head: &str,
        base: &str,
        body: &str,
        draft: bool,
        repo_pat: Option<&str>,
        global_pat: Option<&str>,
    ) -> Result<CreatedPullRequest> {
        let url = format!("{}/repos/{owner}/{name}/pulls", self.api_base);
        let token = self
            .resolve_token(repo_pat, global_pat)
            .await
            .ok_or_else(|| anyhow!("GitHub auth token required to create PR"))?;
        let resp = self
            .http
            .post(&url)
            .header(ACCEPT, "application/vnd.github+json")
            .header(USER_AGENT, "FlowBench/0.1")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .json(&json!({
                "title": title,
                "head": head,
                "base": base,
                "body": body,
                "draft": draft,
            }))
            .send()
            .await
            .context("POST /pulls failed")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(anyhow!("create PR failed ({status}): {text}"));
        }
        resp.json().await.context("parse created PR JSON")
    }

    pub async fn create_issue_comment(
        &self,
        owner: &str,
        name: &str,
        number: i64,
        body: &str,
        repo_pat: Option<&str>,
        global_pat: Option<&str>,
    ) -> Result<String> {
        let (html_url, _) = self
            .create_issue_comment_detailed(owner, name, number, body, repo_pat, global_pat)
            .await?;
        Ok(html_url)
    }

    /// Creates a GitHub Issue comment and returns `(html_url, updated_at_or_created_at)`.
    pub async fn create_issue_comment_detailed(
        &self,
        owner: &str,
        name: &str,
        number: i64,
        body: &str,
        repo_pat: Option<&str>,
        global_pat: Option<&str>,
    ) -> Result<(String, Option<String>)> {
        let url = format!(
            "{}/repos/{owner}/{name}/issues/{number}/comments",
            self.api_base
        );
        let token = self
            .resolve_token(repo_pat, global_pat)
            .await
            .ok_or_else(|| anyhow!("GitHub auth token required to comment on issue"))?;
        let resp = self
            .http
            .post(&url)
            .header(ACCEPT, "application/vnd.github+json")
            .header(USER_AGENT, "FlowBench/0.1")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .json(&json!({ "body": body }))
            .send()
            .await
            .context("POST issue comment failed")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(anyhow!("create issue comment failed ({status}): {text}"));
        }
        let val: Value = resp.json().await.unwrap_or(json!({}));
        let html_url = val
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let timestamp = val
            .get("updated_at")
            .or_else(|| val.get("created_at"))
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok((html_url, timestamp))
    }
}

fn parse_rate_limit(headers: &HeaderMap) -> RateLimitInfo {
    let parse_u64 = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
    };
    let parse_i64 = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<i64>().ok())
    };
    RateLimitInfo {
        limit: parse_u64("x-ratelimit-limit"),
        remaining: parse_u64("x-ratelimit-remaining"),
        reset_epoch_secs: parse_i64("x-ratelimit-reset"),
        retry_after_secs: parse_u64("retry-after"),
    }
}

async fn fetch_gh_auth_token() -> Option<String> {
    let gh = resolve_tool_binary("gh")?;
    let env_map = build_sanitized_env(&HashMap::new());
    let out = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new(gh)
            .args(["auth", "token"])
            .env_clear()
            .envs(env_map)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if out.status.success() {
        let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !tok.is_empty() {
            return Some(tok);
        }
    }
    None
}

/// Probes `gh` CLI availability, version, and authentication state for `flowbench doctor`.
pub async fn probe_gh_status() -> GhCliStatus {
    let Some(gh) = resolve_tool_binary("gh") else {
        return GhCliStatus {
            installed: false,
            resolved_path: None,
            version: None,
            authenticated: false,
            login: None,
            scopes: vec![],
            detail: Some("未在系统路径中检测到 gh CLI".to_string()),
        };
    };

    let resolved_path = Some(gh.to_string_lossy().to_string());
    let env_map = build_sanitized_env(&HashMap::new());

    let version = tokio::time::timeout(
        Duration::from_secs(3),
        Command::new(&gh)
            .arg("--version")
            .env_clear()
            .envs(&env_map)
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .filter(|o| o.status.success())
    .and_then(|o| {
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .next()
            .map(|l| l.trim().to_string())
    });

    let auth_out = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new(&gh)
            .args(["auth", "status"])
            .env_clear()
            .envs(&env_map)
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok);

    let mut authenticated = false;
    let mut login = None;
    let mut scopes = Vec::new();
    let mut detail = None;

    if let Some(out) = auth_out {
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        authenticated = out.status.success();
        for line in combined.lines() {
            let trimmed = line.trim();
            if let Some(idx) = trimmed.find("account ") {
                let after = &trimmed[idx + 8..];
                if let Some(tok) = after.split_whitespace().next() {
                    login = Some(tok.trim_matches(|c| c == '(' || c == ')').to_string());
                }
            }
            if let Some(idx) = trimmed.find("Token scopes:") {
                let raw_scopes = &trimmed[idx + 13..];
                for s in raw_scopes.split(',') {
                    let cleaned = s.trim().trim_matches('\'').trim_matches('"');
                    if !cleaned.is_empty() {
                        scopes.push(cleaned.to_string());
                    }
                }
            }
        }
        if !authenticated {
            detail = Some(combined.trim().to_string());
        }
    }

    GhCliStatus {
        installed: true,
        resolved_path,
        version,
        authenticated,
        login,
        scopes,
        detail,
    }
}

pub fn parse_rfc3339_opt(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}
