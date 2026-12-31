use std::convert::Infallible;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use flowbench_agent::{
    CommandBuildInput, build_agent_command, build_sanitized_env_with_proxy, detect_system_proxy,
    probe_agent_catalog_with_proxies,
};
use flowbench_core::{
    BatchArchiveWorkItemsRequest, BatchDeleteWorkItemsRequest, BootstrapConfig,
    CreateProblemRequest, CreateRepositoryRequest, GeneralSettings, MAX_IMAGE_UPLOAD_BYTES,
    NotificationKind, NotificationSettings, PipelineConfig, PromptRenderContext, PromptTemplates,
    SOURCE_KIND_GITHUB_ISSUE, ServerConfig, StageAgentSpec, StageKind, StoreUploadError,
    SubmitDecisionsRequest, UpdateRepositoryRequest, WaitExternalRequest, WorkItem, WorkItemStatus,
    WorkspaceState, check_port_available, detect_image_format, is_valid_stored_image_name,
    mime_type_for_image_name, render_stage_prompt, save_bootstrap_config, stage_output_json_schema,
    store_uploaded_image, validate_host, validate_port,
};
use flowbench_git::verify_local_repo;
use flowbench_github::{probe_gh_status, verify_webhook_signature};
use flowbench_orchestrator::{DeliverRequest, OrchestratorError, SseClientGuard};
use flowbench_service::{
    ServiceSpec, open_terminal_with_command, service_status_at, set_autostart_at,
};
use flowbench_store::{
    ArchivedFilter, NotificationFilter, StoreError, UpsertIssueInput, WorkItemFilter,
};
use futures::stream::{self, Stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use tower_http::cors::CorsLayer;
use tracing::{info, warn};

use crate::assets::serve_spa;
use crate::state::AppState;

pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "bad_request",
            message: msg.into(),
        }
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "conflict",
            message: msg.into(),
        }
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: msg.into(),
        }
    }

    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message: msg.into(),
        }
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal_error",
            message: msg.into(),
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::NotFound(m) => ApiError::not_found(m),
            StoreError::Conflict(m) => ApiError::conflict(m),
            StoreError::InvalidArgument(m) => ApiError::bad_request(m),
            other => ApiError::internal(other.to_string()),
        }
    }
}

impl From<OrchestratorError> for ApiError {
    fn from(err: OrchestratorError) -> Self {
        match err {
            OrchestratorError::Store(e) => ApiError::from(e),
            OrchestratorError::Conflict(m) => ApiError::conflict(m),
            OrchestratorError::BadRequest(m) => ApiError::bad_request(m),
            OrchestratorError::Internal(e) => ApiError::internal(e.to_string()),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({
                "error": self.message,
                "code": self.code,
            })),
        )
            .into_response()
    }
}

pub(crate) type ApiResult<T> = Result<Json<T>, ApiError>;

pub fn build_router(state: AppState) -> Router {
    let api = Router::new()
        .route("/health", get(get_health))
        .route("/doctor", get(get_doctor))
        .route("/agents/catalog", get(get_agents_catalog))
        .route("/agents/preview-command", post(preview_agent_command))
        .route(
            "/agents/cooldowns",
            get(list_agent_cooldowns).delete(clear_all_agent_cooldowns),
        )
        .route(
            "/agents/cooldowns/{key}",
            axum::routing::delete(clear_agent_cooldown),
        )
        .route("/repos", get(list_repos).post(create_repo))
        .route("/repos/preview-query", post(preview_repo_query))
        .route(
            "/repos/{id}",
            get(get_repo)
                .put(update_repo)
                .patch(update_repo)
                .delete(delete_repo),
        )
        .route("/repos/{id}/poll", post(poll_repo))
        .route("/work-items", get(list_work_items).post(create_problem_work_item))
        .route("/work-items/trigger", post(trigger_issue))
        .route("/work-items/pause-all", post(pause_all))
        .route("/work-items/resume-all", post(resume_all))
        .route("/work-items/cancel-all", post(cancel_all))
        .route("/work-items/batch-archive", post(batch_archive_work_items))
        .route(
            "/work-items/batch-unarchive",
            post(batch_unarchive_work_items),
        )
        .route("/work-items/batch-delete", post(batch_delete_work_items))
        .route("/work-items/{id}", get(get_work_item).delete(delete_work_item))
        .route("/work-items/{id}/archive", post(archive_work_item))
        .route("/work-items/{id}/unarchive", post(unarchive_work_item))
        .route("/work-items/{id}/decisions", post(submit_decisions))
        .route("/work-items/{id}/wait-external", post(wait_external_work_item))
        .route("/work-items/{id}/complete-handover", post(complete_handover))
        .route("/work-items/{id}/pause", post(pause_work_item))
        .route("/work-items/{id}/resume", post(resume_work_item))
        .route("/work-items/{id}/cancel", post(cancel_work_item))
        .route("/work-items/{id}/trigger", post(trigger_existing_work_item))
        .route("/work-items/{id}/retry", post(retry_work_item))
        .route("/work-items/{id}/deliver", post(deliver_work_item))
        .route("/work-items/{id}/cleanup", post(cleanup_work_item))
        .route("/work-items/{id}/diff", get(get_work_item_diff))
        .route("/work-items/{id}/commits", get(get_work_item_commits))
        .route(
            "/work-items/{id}/sheet-status/retry",
            post(retry_sheet_status),
        )
        .route(
            "/uploads/images",
            post(upload_image).layer(DefaultBodyLimit::max(MAX_IMAGE_UPLOAD_BYTES)),
        )
        .route("/uploads/{name}", get(get_uploaded_image))
        .merge(crate::imports::routes())
        .route("/runs/{run_id}/logs", get(get_run_logs))
        .route("/runs/{run_id}/open-terminal", post(open_run_terminal))
        .route("/notifications", get(list_notifications))
        .route("/notifications/read-all", post(mark_all_notifications_read))
        .route("/notifications/clear", post(clear_notifications))
        .route(
            "/notifications/{id}",
            axum::routing::delete(delete_notification),
        )
        .route("/notifications/{id}/read", post(mark_notification_read))
        .route("/notifications/{id}/unread", post(mark_notification_unread))
        .route("/events/stream", get(events_stream))
        .route(
            "/settings/server",
            get(get_server_settings).put(put_server_settings),
        )
        .route(
            "/settings/pipeline",
            get(get_pipeline_settings).put(put_pipeline_settings),
        )
        .route(
            "/settings/prompts",
            get(get_prompt_settings).put(put_prompt_settings),
        )
        .route("/settings/prompts/reset", post(reset_prompt_settings))
        .route(
            "/settings/prompts/render-preview",
            post(render_prompt_preview),
        )
        .route(
            "/settings/general",
            get(get_general_settings).put(put_general_settings),
        )
        .route(
            "/settings/notifications",
            get(get_notification_settings).put(put_notification_settings),
        )
        .route("/settings/proxy/system", get(get_system_proxy))
        .route(
            "/service/autostart",
            get(get_service_autostart).post(set_service_autostart),
        )
        .route("/webhooks/github", post(handle_github_webhook));

    Router::new()
        .nest("/api/v1", api)
        .fallback(serve_spa)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_middleware,
        ))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

/// Enforces DNS Rebinding protection in loopback mode and Bearer Token auth in non-loopback mode.
async fn security_middleware(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let cfg = state.current_server_config();
    let path = req.uri().path().to_string();

    if cfg.is_loopback() {
        // Validate Host header against loopback names to prevent DNS rebinding
        if let Some(host_val) = req
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
        {
            let host_only = strip_host_port(host_val);
            if !is_loopback_host(host_only) {
                return ApiError::unauthorized(format!(
                    "rejected non-loopback Host header '{host_val}'"
                ))
                .into_response();
            }
        }
        // Validate Origin header if present
        if let Some(origin_val) = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            && !is_loopback_origin(origin_val)
        {
            return ApiError::unauthorized(format!(
                "rejected non-loopback Origin header '{origin_val}'"
            ))
            .into_response();
        }
    } else if path.starts_with("/api/v1/")
        && path != "/api/v1/health"
        && path != "/api/v1/webhooks/github"
        && let Some(expected) = cfg.auth_token.as_deref()
    {
        let auth_header = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "));
        let query_token = req
            .uri()
            .query()
            .and_then(|q| q.split('&').find_map(|pair| pair.strip_prefix("token=")));
        let matched = auth_header == Some(expected) || query_token == Some(expected);
        if !matched {
            return ApiError::unauthorized(
                "Bearer token required when listening on non-loopback address",
            )
            .into_response();
        }
    }

    next.run(req).await
}

fn strip_host_port(host: &str) -> &str {
    if host.starts_with('[') {
        host.split(']')
            .next()
            .map(|s| s.trim_start_matches('['))
            .unwrap_or(host)
    } else {
        host.split(':').next().unwrap_or(host)
    }
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "127.0.0.1" || h == "localhost" || h == "::1"
}

fn is_loopback_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    if let Ok(u) = url::Url::parse(trimmed)
        && let Some(host) = u.host_str()
    {
        return is_loopback_host(host.trim_matches(|c| c == '[' || c == ']'));
    }
    false
}

// --- Handlers ---

async fn get_health(State(state): State<AppState>) -> ApiResult<Value> {
    let cfg = state.current_server_config();
    let scheduler_paused = state.store.is_scheduler_paused().unwrap_or(false);
    let items = state
        .store
        .list_work_items(&WorkItemFilter::default())
        .unwrap_or_default();
    let archived_count = state.store.count_archived_work_items().unwrap_or(0);
    let running_count = items.iter().filter(|i| i.status.is_running()).count();
    let blocker_count = items
        .iter()
        .filter(|i| i.status == WorkItemStatus::PausedForDecision)
        .count();
    let awaiting_approval_count = items
        .iter()
        .filter(|i| i.status == WorkItemStatus::AwaitingApproval)
        .count();
    let waiting_external_count = items
        .iter()
        .filter(|i| i.status == WorkItemStatus::WaitingExternal)
        .count();
    let external_handling_count = items
        .iter()
        .filter(|i| i.status == WorkItemStatus::ExternalHandling)
        .count();
    let waiting_quota_count = items
        .iter()
        .filter(|i| i.status == WorkItemStatus::WaitingQuota)
        .count();
    let paused_by_user_count = items
        .iter()
        .filter(|i| i.status == WorkItemStatus::PausedByUser)
        .count();
    let unread_notifications = state.store.count_unread_notifications().unwrap_or(0);
    let active_cooldowns = state
        .store
        .list_active_agent_cooldowns(Utc::now())
        .unwrap_or_default();

    Ok(Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "host": cfg.host,
        "port": cfg.port,
        "base_url": cfg.base_url(),
        "requires_auth": cfg.requires_auth(),
        "scheduler_paused": scheduler_paused,
        "counts": {
            "total": items.len(),
            "archived": archived_count,
            "running": running_count,
            "paused_for_decision": blocker_count,
            "waiting_external": waiting_external_count,
            "external_handling": external_handling_count,
            "waiting_quota": waiting_quota_count,
            "paused_by_user": paused_by_user_count,
            "awaiting_approval": awaiting_approval_count,
            "unread_notifications": unread_notifications,
            "active_cooldowns": active_cooldowns.len(),
        },
        "timestamp": Utc::now().to_rfc3339(),
    })))
}

async fn get_doctor(State(state): State<AppState>) -> ApiResult<Value> {
    let cfg = state.current_server_config();
    let general = state.store.get_general_settings()?;
    let (gh, feishu, agents) = tokio::join!(
        probe_gh_status(),
        state.imports.lark_status(),
        probe_agent_catalog_with_proxies(
            &general.agent_binary_overrides,
            &general.agent_proxy,
            &general.agent_proxy_overrides,
            true
        )
    );
    let system_proxy = detect_system_proxy().redacted();
    let service_spec = ServiceSpec::discover(Some(&state.paths.home_dir), None);
    let service = service_status_at(&service_spec, state.service_file_override.as_deref()).ok();
    let journal_mode = state.store.journal_mode().unwrap_or_default();

    Ok(Json(json!({
        "server": {
            "host": cfg.host,
            "port": cfg.port,
            "base_url": cfg.base_url(),
            "requires_auth": cfg.requires_auth(),
        },
        "storage": {
            "home_dir": state.paths.home_dir,
            "db_file": state.paths.db_file,
            "journal_mode": journal_mode,
        },
        "github": gh,
        "feishu": feishu,
        "agents": agents,
        "system_proxy": system_proxy,
        "agent_proxy": general.agent_proxy,
        "agent_proxy_overrides": general.agent_proxy_overrides,
        "service": service,
    })))
}

#[derive(Debug, Deserialize)]
struct CatalogQuery {
    #[serde(default)]
    probe: bool,
}

async fn get_agents_catalog(
    State(state): State<AppState>,
    Query(q): Query<CatalogQuery>,
) -> ApiResult<Value> {
    let general = state.store.get_general_settings()?;
    let agents = probe_agent_catalog_with_proxies(
        &general.agent_binary_overrides,
        &general.agent_proxy,
        &general.agent_proxy_overrides,
        q.probe,
    )
    .await;
    Ok(Json(json!({ "agents": agents })))
}

async fn list_agent_cooldowns(State(state): State<AppState>) -> ApiResult<Value> {
    let now = Utc::now();
    let _ = state.store.prune_expired_agent_cooldowns(now);
    let cooldowns = state.store.list_active_agent_cooldowns(now)?;
    Ok(Json(json!({ "cooldowns": cooldowns })))
}

async fn clear_agent_cooldown(
    State(state): State<AppState>,
    AxumPath(key): AxumPath<String>,
) -> ApiResult<Value> {
    let cleared = state.orchestrator.clear_agent_cooldown(&key)?;
    let cooldowns = state.store.list_active_agent_cooldowns(Utc::now())?;
    Ok(Json(json!({
        "cleared": cleared,
        "key": key,
        "cooldowns": cooldowns,
    })))
}

async fn clear_all_agent_cooldowns(State(state): State<AppState>) -> ApiResult<Value> {
    let cleared_count = state.orchestrator.clear_all_agent_cooldowns()?;
    Ok(Json(json!({
        "cleared_count": cleared_count,
        "cooldowns": [],
    })))
}

#[derive(Debug, Deserialize)]
struct PreviewCommandRequest {
    spec: StageAgentSpec,
    #[serde(default)]
    worktree_path: Option<String>,
    #[serde(default)]
    stage: Option<StageKind>,
}

async fn preview_agent_command(
    State(state): State<AppState>,
    Json(req): Json<PreviewCommandRequest>,
) -> ApiResult<Value> {
    let general = state.store.get_general_settings()?;
    let effective_proxy_cfg = general.effective_proxy_for_agent(&req.spec.agent);
    let (_, effective_proxy) =
        build_sanitized_env_with_proxy(&std::collections::HashMap::new(), effective_proxy_cfg);

    let wt = req
        .worktree_path
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state.paths.worktrees_dir.join("demo/issue-42"));
    let schema = req
        .stage
        .map(|stage| stage_output_json_schema(stage, general.fix_summary_limit));
    let built = build_agent_command(&CommandBuildInput {
        spec: req.spec,
        worktree_path: wt,
        artifact_dir: state.paths.artifacts_dir.join("preview"),
        prompt_text: String::new(),
        schema_json: schema,
        previous_session_id: None,
        global_binary_overrides: general.agent_binary_overrides,
        attachment_paths: vec![],
    });
    let mut val = serde_json::to_value(built).unwrap_or(json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            "effective_proxy".to_string(),
            serde_json::to_value(effective_proxy).unwrap_or(json!(null)),
        );
    }
    Ok(Json(val))
}

// --- Repositories ---

async fn list_repos(State(state): State<AppState>) -> ApiResult<Value> {
    let repos = state.store.list_repositories()?;
    Ok(Json(json!({ "repositories": repos })))
}

async fn get_repo(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let repo = state.store.get_repository(&id)?;
    Ok(Json(serde_json::to_value(repo).unwrap_or(json!({}))))
}

async fn create_repo(
    State(state): State<AppState>,
    Json(req): Json<CreateRepositoryRequest>,
) -> ApiResult<Value> {
    if !req.local_repo_path.trim().is_empty() {
        verify_local_repo(Path::new(&req.local_repo_path))
            .await
            .map_err(|e| ApiError::bad_request(format!("本地 Git 仓库校验失败: {e}")))?;
    }
    let repo = state.store.create_repository(req)?;
    Ok(Json(serde_json::to_value(repo).unwrap_or(json!({}))))
}

async fn update_repo(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdateRepositoryRequest>,
) -> ApiResult<Value> {
    let existing = state.store.get_repository(&id)?;
    if let Some(p) = &req.local_repo_path {
        let trimmed = p.trim();
        if trimmed.is_empty() {
            return Err(ApiError::bad_request("本机源码目录不能为空"));
        }
        if trimmed != existing.local_repo_path {
            verify_local_repo(Path::new(trimmed))
                .await
                .map_err(|e| ApiError::bad_request(format!("本地 Git 仓库校验失败: {e}")))?;
        }
    }
    let repo = state.store.update_repository(&id, req)?;
    state.orchestrator.notify_cooldowns_or_pipeline_changed();
    Ok(Json(serde_json::to_value(repo).unwrap_or(json!({}))))
}

async fn delete_repo(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    state.store.delete_repository(&id)?;
    Ok(Json(json!({ "deleted": true, "id": id })))
}

#[derive(Debug, Deserialize)]
struct PreviewQueryRequest {
    owner: String,
    name: String,
    query: String,
}

async fn preview_repo_query(
    State(state): State<AppState>,
    Json(req): Json<PreviewQueryRequest>,
) -> ApiResult<Value> {
    let res = state
        .orchestrator
        .preview_filter_query(&req.owner, &req.name, &req.query)
        .await?;
    Ok(Json(serde_json::to_value(res).unwrap_or(json!({}))))
}

async fn poll_repo(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let summary = state.orchestrator.poll_repository(&id).await?;
    Ok(Json(serde_json::to_value(summary).unwrap_or(json!({}))))
}

// --- Work Items ---

#[derive(Debug, Deserialize)]
struct ListWorkItemsQuery {
    repo_id: Option<String>,
    status: Option<String>,
    search: Option<String>,
    archived: Option<String>,
}

/// A work item plus the cleanup state of its local files, which only the daemon can see.
fn work_item_with_workspace(state: &AppState, item: &WorkItem) -> Value {
    let mut value = serde_json::to_value(item).unwrap_or(json!({}));
    value["workspace"] = json!(WorkspaceState::inspect(
        item,
        &state.paths.work_item_artifacts_dir(&item.id),
    ));
    value
}

async fn list_work_items(
    State(state): State<AppState>,
    Query(q): Query<ListWorkItemsQuery>,
) -> ApiResult<Value> {
    let status = q.status.as_deref().map(WorkItemStatus::from_db_str);
    let archived = match q
        .archived
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None | Some("exclude" | "false" | "0") => ArchivedFilter::Exclude,
        Some("only" | "true" | "1") => ArchivedFilter::Only,
        Some("all") => ArchivedFilter::All,
        Some(other) => {
            return Err(ApiError::bad_request(format!(
                "unsupported archived filter '{other}' (expected exclude, only, or all)"
            )));
        }
    };
    let items = state.store.list_work_items(&WorkItemFilter {
        repo_id: q.repo_id,
        status,
        search: q.search,
        archived,
    })?;
    let archived_count = state.store.count_archived_work_items()?;
    let scheduler_paused = state.store.is_scheduler_paused()?;
    let ids: Vec<&str> = items.iter().map(|item| item.id.as_str()).collect();
    let timings = state.store.list_stage_timings(&ids)?;
    let items: Vec<Value> = items
        .iter()
        .map(|item| {
            let mut value = work_item_with_workspace(&state, item);
            value["stage_timings"] = json!(timings.get(&item.id).map_or(&[][..], Vec::as_slice));
            value
        })
        .collect();
    Ok(Json(json!({
        "work_items": items,
        "archived_count": archived_count,
        "scheduler_paused": scheduler_paused,
    })))
}

async fn get_work_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let detail = state.store.get_work_item_detail(&id)?;
    let mut value = serde_json::to_value(&detail).unwrap_or(json!({}));
    value["work_item"] = work_item_with_workspace(&state, &detail.work_item);
    value["sheet_status"] = json!(state.store.get_sheet_status(&detail.work_item.id)?);
    Ok(Json(value))
}

async fn create_problem_work_item(
    State(state): State<AppState>,
    Json(req): Json<CreateProblemRequest>,
) -> ApiResult<Value> {
    let item = state.orchestrator.enqueue_problem(req).await?;
    Ok(Json(serde_json::to_value(item).unwrap_or(json!({}))))
}

#[derive(Debug, Deserialize)]
struct TriggerIssueRequest {
    /// Repository ID or `owner/name`
    pub repo: String,
    pub issue_number: i64,
    /// Optional local/offline payload allowing direct trigger without GitHub network call
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub assignees: Vec<String>,
    #[serde(default)]
    pub html_url: Option<String>,
}

async fn trigger_issue(
    State(state): State<AppState>,
    Json(req): Json<TriggerIssueRequest>,
) -> ApiResult<Value> {
    if req.issue_number <= 0 {
        return Err(ApiError::bad_request("Issue 编号必须为正整数"));
    }
    let item = if let Some(title) = req.title.filter(|t| !t.trim().is_empty()) {
        let repo = match state.store.get_repository(&req.repo) {
            Ok(r) => r,
            Err(_) => state
                .store
                .find_repository_by_full_name(&req.repo)?
                .ok_or_else(|| ApiError::not_found(format!("repository {}", req.repo)))?,
        };
        let html_url = req.html_url.unwrap_or_else(|| {
            format!(
                "https://github.com/{}/{}/issues/{}",
                repo.owner, repo.name, req.issue_number
            )
        });
        state
            .orchestrator
            .enqueue_issue(UpsertIssueInput {
                repo_id: repo.id,
                external_number: req.issue_number,
                title,
                body: req.body.unwrap_or_default(),
                author: req.author.unwrap_or_else(|| "local".to_string()),
                assignees: req.assignees,
                labels: req.labels,
                html_url,
                source_state: "open".to_string(),
                source_updated_at: Utc::now().to_rfc3339(),
            })
            .await?
    } else {
        state
            .orchestrator
            .trigger_github_issue(&req.repo, req.issue_number)
            .await?
    };

    Ok(Json(serde_json::to_value(item).unwrap_or(json!({}))))
}

async fn trigger_existing_work_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let updated = state.orchestrator.retry_work_item(&id, None, None).await?;
    Ok(Json(serde_json::to_value(updated).unwrap_or(json!({}))))
}

async fn submit_decisions(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<SubmitDecisionsRequest>,
) -> ApiResult<Value> {
    let updated = state.orchestrator.submit_decisions(&id, req).await?;
    Ok(Json(serde_json::to_value(updated).unwrap_or(json!({}))))
}

async fn pause_work_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let updated = state.orchestrator.pause_work_item(&id).await?;
    Ok(Json(serde_json::to_value(updated).unwrap_or(json!({}))))
}

async fn resume_work_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let updated = state.orchestrator.resume_work_item(&id).await?;
    Ok(Json(serde_json::to_value(updated).unwrap_or(json!({}))))
}

async fn cancel_work_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let updated = state.orchestrator.cancel_work_item(&id).await?;
    Ok(Json(serde_json::to_value(updated).unwrap_or(json!({}))))
}

async fn pause_all(State(state): State<AppState>) -> ApiResult<Value> {
    let res = state.orchestrator.pause_all().await?;
    Ok(Json(serde_json::to_value(res).unwrap_or(json!({}))))
}

async fn resume_all(State(state): State<AppState>) -> ApiResult<Value> {
    let res = state.orchestrator.resume_all().await?;
    Ok(Json(serde_json::to_value(res).unwrap_or(json!({}))))
}

async fn cancel_all(State(state): State<AppState>) -> ApiResult<Value> {
    let res = state.orchestrator.cancel_all().await?;
    Ok(Json(serde_json::to_value(res).unwrap_or(json!({}))))
}

async fn delete_work_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let deleted = state.orchestrator.delete_work_item(&id).await?;
    Ok(Json(json!({
        "deleted": true,
        "id": deleted.id,
        "work_item": deleted,
    })))
}

async fn batch_delete_work_items(
    State(state): State<AppState>,
    Json(req): Json<BatchDeleteWorkItemsRequest>,
) -> ApiResult<Value> {
    let res = state.orchestrator.delete_work_items(&req.ids).await?;
    Ok(Json(serde_json::to_value(res).unwrap_or(json!({}))))
}

async fn archive_work_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let updated = state.orchestrator.archive_work_item(&id).await?;
    Ok(Json(serde_json::to_value(updated).unwrap_or(json!({}))))
}

async fn unarchive_work_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let updated = state.orchestrator.unarchive_work_item(&id).await?;
    Ok(Json(serde_json::to_value(updated).unwrap_or(json!({}))))
}

async fn batch_archive_work_items(
    State(state): State<AppState>,
    Json(req): Json<BatchArchiveWorkItemsRequest>,
) -> ApiResult<Value> {
    let res = state.orchestrator.archive_work_items(&req.ids).await?;
    Ok(Json(serde_json::to_value(res).unwrap_or(json!({}))))
}

async fn batch_unarchive_work_items(
    State(state): State<AppState>,
    Json(req): Json<BatchArchiveWorkItemsRequest>,
) -> ApiResult<Value> {
    let res = state.orchestrator.unarchive_work_items(&req.ids).await?;
    Ok(Json(serde_json::to_value(res).unwrap_or(json!({}))))
}

#[derive(Debug, Default, Deserialize)]
struct RetryRequest {
    #[serde(default)]
    start_stage: Option<StageKind>,
    #[serde(default)]
    feedback: Option<String>,
}

async fn retry_work_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<RetryRequest>>,
) -> ApiResult<Value> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let updated = state
        .orchestrator
        .retry_work_item(&id, req.start_stage, req.feedback)
        .await?;
    Ok(Json(serde_json::to_value(updated).unwrap_or(json!({}))))
}

async fn complete_handover(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let updated = state.orchestrator.complete_handover(&id).await?;
    Ok(Json(serde_json::to_value(updated).unwrap_or(json!({}))))
}

async fn wait_external_work_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<WaitExternalRequest>>,
) -> ApiResult<Value> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let updated = state
        .orchestrator
        .wait_external_work_item(&id, req)
        .await?;
    Ok(Json(serde_json::to_value(updated).unwrap_or(json!({}))))
}

async fn deliver_work_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<DeliverRequest>,
) -> ApiResult<Value> {
    let updated = state.orchestrator.deliver_work_item(&id, req).await?;
    Ok(Json(serde_json::to_value(updated).unwrap_or(json!({}))))
}

#[derive(Debug, Default, Deserialize)]
struct CleanupWorkItemRequest {
    #[serde(default)]
    force: bool,
}

async fn cleanup_work_item(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<CleanupWorkItemRequest>>,
) -> ApiResult<Value> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let res = state
        .orchestrator
        .cleanup_work_item(&id, req.force)
        .await?;
    Ok(Json(serde_json::to_value(res).unwrap_or(json!({}))))
}

async fn get_work_item_diff(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let diff = state.orchestrator.get_work_item_diff(&id).await?;
    Ok(Json(serde_json::to_value(diff).unwrap_or(json!({}))))
}

async fn get_work_item_commits(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let commits = state.orchestrator.get_work_item_commits(&id).await?;
    Ok(Json(serde_json::to_value(commits).unwrap_or(json!({}))))
}

async fn retry_sheet_status(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    state.store.retry_sheet_status(&id)?;
    Ok(Json(json!(state.store.get_sheet_status(&id)?)))
}

// --- Image Uploads ---

#[derive(Debug, Default, Deserialize)]
struct UploadImageQuery {
    #[serde(default)]
    filename: Option<String>,
}

fn percent_decode_header_filename(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(val) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(val);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

async fn upload_image(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<UploadImageQuery>,
    body: Bytes,
) -> ApiResult<Value> {
    let header_filename = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .map(percent_decode_header_filename);
    let raw_name = header_filename.as_deref().or(q.filename.as_deref());
    let stored = store_uploaded_image(&state.paths.uploads_dir(), &body, raw_name).map_err(
        |err| match err {
            StoreUploadError::Rejected(msg) => ApiError::bad_request(msg),
            StoreUploadError::Io(e) => ApiError::internal(format!("保存上传图片失败: {e}")),
        },
    )?;

    Ok(Json(json!({
        "id": stored.stored_name,
        "filename": stored.filename,
        "stored_name": stored.stored_name,
        "path": stored.path.to_string_lossy(),
        "url": stored.url(),
        "mime_type": stored.mime_type,
        "size_bytes": body.len(),
    })))
}

async fn get_uploaded_image(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Response, ApiError> {
    if !is_valid_stored_image_name(&name) {
        return Err(ApiError::bad_request("非法的图片文件名"));
    }

    let uploads_dir = state.paths.uploads_dir();
    let candidate = uploads_dir.join(&name);
    let canonical_dir = fs::canonicalize(&uploads_dir)
        .map_err(|_| ApiError::not_found("图片不存在"))?;
    let canonical_file = fs::canonicalize(&candidate)
        .map_err(|_| ApiError::not_found("图片不存在"))?;
    if canonical_file.parent() != Some(canonical_dir.as_path()) || !canonical_file.is_file() {
        return Err(ApiError::not_found("图片不存在"));
    }

    let bytes = fs::read(&canonical_file)
        .map_err(|e| ApiError::internal(format!("读取图片失败: {e}")))?;
    let mime = detect_image_format(&bytes)
        .map(|f| f.mime_type())
        .or_else(|| mime_type_for_image_name(&name))
        .ok_or_else(|| ApiError::not_found("不支持的图片格式"))?;

    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, max-age=31536000, immutable"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

// --- Stage Run Logs & Terminal Takeover ---

async fn get_run_logs(
    State(state): State<AppState>,
    AxumPath(run_id): AxumPath<String>,
) -> ApiResult<Value> {
    let run = state.store.get_stage_run(&run_id)?;
    let art = Path::new(&run.artifact_dir);
    let cleaned = !art.exists();
    let events: Vec<Value> = fs::read_to_string(art.join("run_events.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    let stderr = fs::read_to_string(art.join("raw_stderr.log")).unwrap_or_default();
    let raw_stdout = fs::read_to_string(art.join("raw_stdout.ndjson")).unwrap_or_default();
    Ok(Json(json!({
        "run_id": run.id,
        "cleaned": cleaned,
        "events": events,
        "stderr": stderr,
        "raw_stdout_tail": raw_stdout.lines().rev().take(200).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n"),
    })))
}

async fn open_run_terminal(
    State(state): State<AppState>,
    AxumPath(run_id): AxumPath<String>,
) -> ApiResult<Value> {
    let run = state.store.get_stage_run(&run_id)?;
    let Some(cmd) = run.resume_command else {
        return Err(ApiError::bad_request(
            "this stage run has not captured a session_id / resume_command yet",
        ));
    };
    open_terminal_with_command(&cmd).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(json!({
        "opened": true,
        "run_id": run_id,
        "resume_command": cmd,
    })))
}

// --- Notifications ---

#[derive(Debug, Deserialize)]
struct ListNotificationsQuery {
    kind: Option<String>,
    #[serde(default)]
    unread_only: bool,
    limit: Option<usize>,
}

async fn list_notifications(
    State(state): State<AppState>,
    Query(q): Query<ListNotificationsQuery>,
) -> ApiResult<Value> {
    let kind = match q.kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(NotificationKind::parse_opt(raw).ok_or_else(|| {
            ApiError::bad_request(format!("unsupported notification kind '{raw}'"))
        })?),
        None => None,
    };
    let notifications = state.store.list_notifications(&NotificationFilter {
        kind,
        unread_only: q.unread_only,
        limit: q.limit.unwrap_or(100),
    })?;
    let unread_count = state.store.count_unread_notifications()?;
    Ok(Json(json!({
        "notifications": notifications,
        "unread_count": unread_count,
    })))
}

async fn mark_notification_read(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let notification = state.store.mark_notification_read(&id)?;
    let unread_count = state.store.count_unread_notifications()?;
    state.orchestrator.emit_event(
        "notifications_updated",
        notification.work_item_id.as_deref(),
        None,
        json!({ "action": "read", "id": id, "unread_count": unread_count }),
    );
    Ok(Json(json!({
        "notification": notification,
        "unread_count": unread_count,
    })))
}

async fn mark_notification_unread(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    let notification = state.store.mark_notification_unread(&id)?;
    let unread_count = state.store.count_unread_notifications()?;
    state.orchestrator.emit_event(
        "notifications_updated",
        notification.work_item_id.as_deref(),
        None,
        json!({ "action": "unread", "id": id, "unread_count": unread_count }),
    );
    Ok(Json(json!({
        "notification": notification,
        "unread_count": unread_count,
    })))
}

#[derive(Debug, Default, Deserialize)]
struct MarkAllReadRequest {
    #[serde(default)]
    kind: Option<NotificationKind>,
}

async fn mark_all_notifications_read(
    State(state): State<AppState>,
    body: Option<Json<MarkAllReadRequest>>,
) -> ApiResult<Value> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let updated_count = state.store.mark_all_notifications_read(req.kind)?;
    let unread_count = state.store.count_unread_notifications()?;
    state.orchestrator.emit_event(
        "notifications_updated",
        None,
        None,
        json!({ "action": "read_all", "updated_count": updated_count, "unread_count": unread_count }),
    );
    Ok(Json(json!({
        "updated_count": updated_count,
        "unread_count": unread_count,
    })))
}

async fn delete_notification(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Value> {
    state.store.delete_notification(&id)?;
    let unread_count = state.store.count_unread_notifications()?;
    state.orchestrator.emit_event(
        "notifications_updated",
        None,
        None,
        json!({ "action": "delete", "id": id, "unread_count": unread_count }),
    );
    Ok(Json(json!({
        "deleted": true,
        "id": id,
        "unread_count": unread_count,
    })))
}

#[derive(Debug, Default, Deserialize)]
struct ClearNotificationsRequest {
    #[serde(default)]
    read_only: bool,
}

async fn clear_notifications(
    State(state): State<AppState>,
    body: Option<Json<ClearNotificationsRequest>>,
) -> ApiResult<Value> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let deleted_count = state.store.clear_notifications(req.read_only)?;
    let unread_count = state.store.count_unread_notifications()?;
    state.orchestrator.emit_event(
        "notifications_updated",
        None,
        None,
        json!({ "action": "clear", "read_only": req.read_only, "deleted_count": deleted_count, "unread_count": unread_count }),
    );
    Ok(Json(json!({
        "deleted_count": deleted_count,
        "unread_count": unread_count,
    })))
}

// --- SSE Event Stream ---

struct GuardedSseStream {
    inner: std::pin::Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>>,
    _guard: SseClientGuard,
}

impl Stream for GuardedSseStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

#[derive(Debug, Deserialize)]
struct EventsStreamQuery {
    work_item_id: Option<String>,
}

async fn events_stream(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<EventsStreamQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);

    let filter_wi = q.work_item_id;
    let replay: Vec<Result<Event, Infallible>> = if last_event_id > 0 {
        state
            .orchestrator
            .replay_events_since(last_event_id)
            .into_iter()
            .filter(|e| {
                filter_wi
                    .as_ref()
                    .map(|id| e.work_item_id.as_deref() == Some(id.as_str()))
                    .unwrap_or(true)
            })
            .map(|e| {
                let data = serde_json::to_string(&e).unwrap_or_default();
                Ok(Event::default()
                    .id(e.event_id.to_string())
                    .event(e.event_type)
                    .data(data))
            })
            .collect()
    } else {
        vec![]
    };

    let guard = state.orchestrator.register_sse_client();
    let rx = state.orchestrator.subscribe_events();
    let live = BroadcastStream::new(rx).filter_map(move |item| {
        let filter_wi = filter_wi.clone();
        match item {
            Ok(ev) => {
                if let Some(id) = filter_wi
                    && ev.work_item_id.as_deref() != Some(id.as_str())
                {
                    return None;
                }
                let data = serde_json::to_string(&ev).unwrap_or_default();
                Some(Ok(Event::default()
                    .id(ev.event_id.to_string())
                    .event(ev.event_type)
                    .data(data)))
            }
            Err(_) => None,
        }
    });

    let combined = stream::iter(replay).chain(live);
    let guarded = GuardedSseStream {
        inner: Box::pin(combined),
        _guard: guard,
    };
    Sse::new(guarded).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}

// --- Settings ---

async fn get_server_settings(State(state): State<AppState>) -> ApiResult<Value> {
    let cfg = state.current_server_config();
    Ok(Json(json!({
        "host": cfg.host,
        "port": cfg.port,
        "base_url": cfg.base_url(),
        "requires_auth": cfg.requires_auth(),
        "auth_token": cfg.auth_token,
        "config_file": state.paths.config_file,
    })))
}

#[derive(Debug, Deserialize)]
struct UpdateServerSettingsRequest {
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub auth_token: Option<String>,
    #[serde(default)]
    pub apply_immediately: Option<bool>,
}

async fn put_server_settings(
    State(state): State<AppState>,
    Json(req): Json<UpdateServerSettingsRequest>,
) -> ApiResult<Value> {
    let host = req.host.trim().to_string();
    validate_host(&host).map_err(|e| ApiError::bad_request(e.to_string()))?;
    validate_port(req.port, false).map_err(|e| ApiError::bad_request(e.to_string()))?;

    let current = state.current_server_config();
    let changed = current.host != host || current.port != req.port;
    if changed {
        check_port_available(&host, req.port).map_err(|e| ApiError::conflict(e.to_string()))?;
    }

    let mut next_cfg = ServerConfig {
        host,
        port: req.port,
        auth_token: req.auth_token.or(current.auth_token),
    };
    next_cfg.ensure_auth_token_if_needed();

    save_bootstrap_config(
        &state.paths.config_file,
        &BootstrapConfig {
            server: next_cfg.clone(),
        },
    )
    .map_err(|e| ApiError::internal(e.to_string()))?;

    {
        let mut guard = state.server_config.write().expect("server_cfg lock");
        *guard = next_cfg.clone();
    }

    let apply_now = req.apply_immediately.unwrap_or(true);
    if changed && apply_now {
        state.orchestrator.emit_event(
            "server_restarting",
            None,
            None,
            json!({ "new_base_url": next_cfg.base_url(), "port": next_cfg.port }),
        );
        let rebind_tx = state.rebind_tx.clone();
        let target = next_cfg.clone();
        // Give the HTTP response 150ms to flush before hot-rebinding the listener
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let _ = rebind_tx.send(target);
        });
    }

    Ok(Json(json!({
        "saved": true,
        "rebind_scheduled": changed && apply_now,
        "host": next_cfg.host,
        "port": next_cfg.port,
        "base_url": next_cfg.base_url(),
        "requires_auth": next_cfg.requires_auth(),
        "auth_token": next_cfg.auth_token,
    })))
}

async fn get_pipeline_settings(State(state): State<AppState>) -> ApiResult<PipelineConfig> {
    Ok(Json(state.store.get_pipeline_config()?))
}

async fn put_pipeline_settings(
    State(state): State<AppState>,
    Json(cfg): Json<PipelineConfig>,
) -> ApiResult<PipelineConfig> {
    state.store.set_pipeline_config(&cfg)?;
    state.orchestrator.notify_cooldowns_or_pipeline_changed();
    Ok(Json(cfg))
}

async fn get_prompt_settings(State(state): State<AppState>) -> ApiResult<PromptTemplates> {
    Ok(Json(state.store.get_prompt_templates()?))
}

async fn put_prompt_settings(
    State(state): State<AppState>,
    Json(templates): Json<PromptTemplates>,
) -> ApiResult<PromptTemplates> {
    state.store.set_prompt_templates(&templates)?;
    Ok(Json(templates))
}

async fn reset_prompt_settings(State(state): State<AppState>) -> ApiResult<PromptTemplates> {
    let defaults = PromptTemplates::default();
    state.store.set_prompt_templates(&defaults)?;
    Ok(Json(defaults))
}

#[derive(Debug, Deserialize)]
struct RenderPromptPreviewRequest {
    stage: StageKind,
    #[serde(default)]
    templates: Option<PromptTemplates>,
    #[serde(default)]
    context: Option<PromptRenderContext>,
}

async fn render_prompt_preview(
    State(state): State<AppState>,
    Json(req): Json<RenderPromptPreviewRequest>,
) -> ApiResult<Value> {
    let templates = match req.templates {
        Some(t) => t,
        None => state.store.get_prompt_templates()?,
    };
    let general = state.store.get_general_settings()?;
    let ctx = req
        .context
        .unwrap_or_else(|| sample_preview_context(&general));
    let rendered = render_stage_prompt(&templates, req.stage, None, &ctx)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(Json(json!({ "rendered": rendered })))
}

fn sample_preview_context(general: &GeneralSettings) -> PromptRenderContext {
    let (commit_conventions, commit_conventions_source) =
        flowbench_core::resolve_commit_conventions(
            None,
            "",
            general.default_commit_conventions.as_deref(),
        );
    PromptRenderContext {
        issue: flowbench_core::IssueContext {
            source_kind: SOURCE_KIND_GITHUB_ISSUE.to_string(),
            display_ref: "#42".to_string(),
            is_problem: false,
            number: 42,
            title: "Prevent concurrent token refresh race".to_string(),
            body: "When two API requests hit 401 simultaneously, refresh token gets invalidated."
                .to_string(),
            author: "octocat".to_string(),
            assignees: vec!["octocat".to_string()],
            labels: vec!["bug".to_string()],
            url: "https://github.com/octocat/demo/issues/42".to_string(),
            comments: String::new(),
            attachments: vec![],
        },
        repo: flowbench_core::RepoContext {
            full_name: "octocat/demo".to_string(),
            default_branch: "main".to_string(),
            local_path: "/path/to/demo".to_string(),
            conventions_summary: "Run cargo test && cargo clippy before committing.".to_string(),
            commit_conventions,
            commit_conventions_source,
        },
        workspace: flowbench_core::WorkspaceContext {
            worktree_path: "/tmp/worktrees/issue-42".to_string(),
            branch_name: "flowbench/issue-42-prevent-concurrent-token-refresh".to_string(),
            progress_file: "/tmp/worktrees/issue-42/.flowbench/runs/preview/progress.json"
                .to_string(),
            artifact_dir: "/tmp/artifacts/preview".to_string(),
        },
        handoff: flowbench_core::HandoffContext::default(),
        policy: flowbench_core::PolicyContext {
            allow_code_edits: true,
            allow_git_commit: true,
            max_fix_loops: 2,
            current_fix_loop: 0,
            auto_resolve_low_risk: false,
            fix_summary_limit: general.fix_summary_limit,
            squash_commits: true,
        },
        integration: flowbench_core::IntegrationContext {
            strategy: "rebase".to_string(),
            target_branch: "main".to_string(),
            target_ref: "origin/main".to_string(),
            had_conflicts: false,
            conflict_files: vec![],
            git_status_summary: String::new(),
            push_default_branch: false,
            squashed_commit_count: 0,
            squashed_commit_subjects: vec![],
            single_commit: true,
        },
    }
}

async fn get_general_settings(State(state): State<AppState>) -> ApiResult<GeneralSettings> {
    Ok(Json(state.store.get_general_settings()?))
}

async fn put_general_settings(
    State(state): State<AppState>,
    Json(raw): Json<Value>,
) -> ApiResult<GeneralSettings> {
    let has_notifications = raw.get("notifications").is_some();
    let has_default_commit_conventions = raw.get("default_commit_conventions").is_some();
    let has_fix_summary_limit = raw.get("fix_summary_limit").is_some();
    let mut settings: GeneralSettings = serde_json::from_value(raw)
        .map_err(|e| ApiError::bad_request(format!("无效的全局设置: {e}")))?;
    if !has_notifications || !has_default_commit_conventions || !has_fix_summary_limit {
        let existing = state.store.get_general_settings()?;
        if !has_notifications {
            settings.notifications = existing.notifications;
        }
        if !has_default_commit_conventions {
            settings.default_commit_conventions = existing.default_commit_conventions;
        }
        if !has_fix_summary_limit {
            settings.fix_summary_limit = existing.fix_summary_limit;
        }
    }
    settings.default_commit_conventions = settings
        .default_commit_conventions
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    settings.validate_proxies().map_err(ApiError::bad_request)?;
    settings.max_concurrency = settings.max_concurrency.clamp(1, 16);
    settings.fix_summary_limit = settings.fix_summary_limit.clamp(20, 500);
    state.store.set_general_settings(&settings)?;
    state.orchestrator.emit_event(
        "settings_updated",
        None,
        None,
        json!({ "scope": "general", "notifications": &settings.notifications }),
    );
    Ok(Json(settings))
}

async fn get_notification_settings(
    State(state): State<AppState>,
) -> ApiResult<NotificationSettings> {
    Ok(Json(state.store.get_general_settings()?.notifications))
}

async fn put_notification_settings(
    State(state): State<AppState>,
    Json(notif_settings): Json<NotificationSettings>,
) -> ApiResult<NotificationSettings> {
    let mut general = state.store.get_general_settings()?;
    general.notifications = notif_settings.clone();
    state.store.set_general_settings(&general)?;
    state.orchestrator.emit_event(
        "settings_updated",
        None,
        None,
        json!({ "scope": "notifications", "notifications": &notif_settings }),
    );
    Ok(Json(notif_settings))
}

async fn get_system_proxy() -> ApiResult<Value> {
    let detected = detect_system_proxy().redacted();
    Ok(Json(serde_json::to_value(detected).unwrap_or(json!({}))))
}

// --- Service Autostart ---

async fn get_service_autostart(State(state): State<AppState>) -> ApiResult<Value> {
    let spec = ServiceSpec::discover(Some(&state.paths.home_dir), None);
    let st = service_status_at(&spec, state.service_file_override.as_deref())
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(serde_json::to_value(st).unwrap_or(json!({}))))
}

#[derive(Debug, Deserialize)]
struct AutostartToggleRequest {
    enabled: bool,
}

async fn set_service_autostart(
    State(state): State<AppState>,
    Json(req): Json<AutostartToggleRequest>,
) -> ApiResult<Value> {
    let spec = ServiceSpec::discover(Some(&state.paths.home_dir), None);
    let st = set_autostart_at(&spec, req.enabled, state.service_file_override.as_deref())
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(serde_json::to_value(st).unwrap_or(json!({}))))
}

// --- GitHub Webhook ---

async fn handle_github_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Value> {
    let general = state.store.get_general_settings()?;
    if let Some(secret) = general
        .webhook_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let sig = headers
            .get("x-hub-signature-256")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !verify_webhook_signature(secret, &body, sig) {
            return Err(ApiError::unauthorized("invalid X-Hub-Signature-256"));
        }
    }

    let payload: Value =
        serde_json::from_slice(&body).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let full_name = payload
        .pointer("/repository/full_name")
        .and_then(Value::as_str);

    if let Some(name) = full_name
        && let Ok(Some(repo)) = state.store.find_repository_by_full_name(name)
    {
        let orch = state.orchestrator.clone();
        let repo_id = repo.id.clone();
        info!(repo = %name, "webhook triggered immediate filter-query poll");
        tokio::spawn(async move {
            if let Err(e) = orch.poll_repository(&repo_id).await {
                warn!(error = %e, "webhook poll failed");
            }
        });
        return Ok(Json(json!({ "accepted": true, "repo_id": repo.id })));
    }

    Ok(Json(json!({ "accepted": true, "matched_repo": false })))
}

#[derive(Debug, Serialize)]
pub struct HealthResponse {
    pub status: String,
    pub host: String,
    pub port: u16,
}
