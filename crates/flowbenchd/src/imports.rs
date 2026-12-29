//! HTTP handlers for importing tasks from online spreadsheets.

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::routing::{get, patch, post, put};
use flowbench_orchestrator::imports::{
    CreateImportRequest, EnrichImportRequest, UpdateImportRequest, UpdateImportRowsRequest,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::api::ApiResult;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/imports", get(list_imports).post(create_import))
        .route("/imports/feishu/status", get(feishu_status))
        .route("/imports/{id}", get(get_import).delete(discard_import))
        .route("/imports/{id}/sheets/{sheet_id}", get(preview_sheet))
        .route("/imports/{id}/config", put(update_import))
        .route("/imports/{id}/scan", post(scan_import))
        .route("/imports/{id}/rows", patch(update_rows))
        .route("/imports/{id}/images/retry", post(retry_images))
        .route("/imports/{id}/enrich", post(start_enrich))
        .route("/imports/{id}/enrich/cancel", post(cancel_enrich))
        .route("/imports/{id}/commit", post(commit_import))
}

async fn feishu_status(State(state): State<AppState>) -> ApiResult<Value> {
    Ok(Json(json!(state.imports.lark_status().await)))
}

async fn list_imports(State(state): State<AppState>) -> ApiResult<Value> {
    Ok(Json(json!({ "imports": state.imports.list_open()? })))
}

async fn create_import(
    State(state): State<AppState>,
    Json(req): Json<CreateImportRequest>,
) -> ApiResult<Value> {
    Ok(Json(json!(state.imports.create_session(req).await?)))
}

async fn get_import(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    Ok(Json(json!(state.imports.detail(&id)?)))
}

async fn discard_import(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    state.imports.discard(&id).await?;
    Ok(Json(json!({ "deleted": true })))
}

#[derive(Debug, Deserialize)]
struct PreviewQuery {
    #[serde(default)]
    header_row: Option<u32>,
    #[serde(default)]
    refresh: bool,
}

async fn preview_sheet(
    State(state): State<AppState>,
    Path((id, sheet_id)): Path<(String, String)>,
    Query(q): Query<PreviewQuery>,
) -> ApiResult<Value> {
    let preview = state
        .imports
        .preview(&id, &sheet_id, q.header_row, q.refresh)
        .await?;
    Ok(Json(json!(preview)))
}

async fn update_import(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateImportRequest>,
) -> ApiResult<Value> {
    Ok(Json(json!(state.imports.update_session(&id, req)?)))
}

async fn scan_import(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    Ok(Json(json!(state.imports.scan(&id).await?)))
}

async fn update_rows(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateImportRowsRequest>,
) -> ApiResult<Value> {
    Ok(Json(json!(state.imports.update_rows(&id, req)?)))
}

async fn retry_images(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    Ok(Json(json!(state.imports.retry_images(&id)?)))
}

async fn start_enrich(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<EnrichImportRequest>,
) -> ApiResult<Value> {
    Ok(Json(json!(state.imports.start_enrich(&id, req)?)))
}

async fn cancel_enrich(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    Ok(Json(json!(state.imports.cancel_enrich(&id)?)))
}

async fn commit_import(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    Ok(Json(json!(state.imports.commit(&id)?)))
}
