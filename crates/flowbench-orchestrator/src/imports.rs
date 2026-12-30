//! Imports tasks from an online spreadsheet: reading and scanning sheets, downloading images,
//! checking duplicates, letting an agent complete vague rows, and creating the work items.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use flowbench_agent::{
    AgentRunOptions, CommandBuildInput, RunOutcomeKind, StopReason, build_agent_command,
    run_agent_process,
};
use flowbench_core::{
    AgentKind, DuplicateAction, DuplicateTask, EnrichOutput, EnrichReview, EnrichStatus,
    ImportImage, ImportImageStatus, ImportRow, ImportRowContent, ImportRowFields, ImportSession,
    ImportSheetConfig, ImportSource, ImportStartMode, ImportStep, IncompleteAction, PermissionMode,
    SessionStrategy, SheetData, SheetIdentity, SheetStatusRef, SheetStatusTarget, StageAgentSpec,
    StoreUploadError, WorkItemStatus, build_enrich_prompt, build_import_sections,
    build_import_task, detect_duplicate, enrich_output_json_schema,
    extract_referenced_upload_names, extract_row_content, header_signature, incomplete_reasons,
    looks_like_enrich_output, new_id, prepare_worktree_attachments, row_matches_filters,
    sheet_headers, spec_candidate_key, store_uploaded_image, suggest_sheet_config,
};
use flowbench_feishu::{LarkCli, LarkError, LarkStatus, parse_sheet_link};
use flowbench_git::{create_detached_worktree, remove_path_blocking, remove_worktree};
use flowbench_store::{
    ArchivedFilter, CreateProblemInput, NewImportTask, Store, StoreError, WorkItemFilter,
};
use futures::StreamExt;
use futures::stream;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;
use tracing::warn;

use crate::{OrchResult, Orchestrator, OrchestratorError, format_local_reset_time};

/// Sessions untouched for this long are dropped together with their images.
pub const IMPORT_SESSION_TTL: chrono::Duration = chrono::Duration::days(7);

const DOWNLOAD_CONCURRENCY: usize = 4;
const ENRICH_CONCURRENCY: usize = 2;
const ENRICH_TIMEOUT_SECS: u64 = 300;
const EVENT_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Deserialize)]
pub struct CreateImportRequest {
    pub url: String,
    /// Repository ID or `owner/name`
    pub repo: String,
    #[serde(default)]
    pub identity: SheetIdentity,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateImportRequest {
    #[serde(default)]
    pub configs: Option<Vec<ImportSheetConfig>>,
    #[serde(default)]
    pub step: Option<ImportStep>,
    #[serde(default)]
    pub start_mode: Option<ImportStartMode>,
    /// Account used for reading from now on, e.g. after images were refused to the bot.
    #[serde(default)]
    pub identity: Option<SheetIdentity>,
    #[serde(default)]
    pub enrich_spec: Option<StageAgentSpec>,
    #[serde(default)]
    pub enrich_fallback_specs: Option<Vec<StageAgentSpec>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateImportRowsRequest {
    pub row_ids: Vec<String>,
    #[serde(default)]
    pub selected: Option<bool>,
    #[serde(default)]
    pub duplicate_action: Option<DuplicateAction>,
    #[serde(default)]
    pub incomplete_action: Option<IncompleteAction>,
    #[serde(default)]
    pub review: Option<EnrichReview>,
    /// Edited text to accept instead of the agent's own.
    #[serde(default)]
    pub fields: Option<ImportRowFields>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EnrichImportRequest {
    /// Rows to run again; all rows still waiting for a result when omitted.
    #[serde(default)]
    pub row_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportRowView {
    #[serde(flatten)]
    pub row: ImportRow,
    pub prefix: String,
    pub skipped: bool,
    pub blocking_reason: Option<&'static str>,
    /// Title and body the task will be created with.
    pub task_title: String,
    pub task_body: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportSessionDetail {
    pub session: ImportSession,
    pub rows: Vec<ImportRowView>,
    pub enriching: bool,
    /// Agent used for completing rows, with read-only access enforced.
    pub enrich_spec: StageAgentSpec,
    /// Ordered fallback Agents used ONLY when higher-priority Agents hit rate limits.
    pub enrich_fallback_specs: Vec<StageAgentSpec>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SheetPreview {
    pub data: SheetData,
    pub suggested: ImportSheetConfig,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanResult {
    #[serde(flatten)]
    pub detail: ImportSessionDetail,
    /// The document changed since the preview the columns and filters were chosen on.
    pub document_changed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommitResult {
    #[serde(flatten)]
    pub detail: ImportSessionDetail,
    pub created_ids: Vec<String>,
    pub failed: usize,
}

struct EnrichJob {
    stop_tx: watch::Sender<StopReason>,
}

#[derive(Clone)]
pub struct ImportService {
    pub(crate) orch: Orchestrator,
    pub(crate) lark: LarkCli,
    previews: Arc<Mutex<HashMap<(String, String), SheetData>>>,
    downloads: Arc<Mutex<HashMap<String, AbortHandle>>>,
    enrich_jobs: Arc<Mutex<HashMap<String, EnrichJob>>>,
    committing: Arc<Mutex<HashSet<String>>>,
}

impl From<LarkError> for OrchestratorError {
    fn from(err: LarkError) -> Self {
        match err {
            LarkError::Timeout | LarkError::Other(_) => {
                OrchestratorError::Internal(anyhow::anyhow!(err.to_string()))
            }
            other => OrchestratorError::BadRequest(other.to_string()),
        }
    }
}

impl ImportService {
    pub fn new(orch: Orchestrator) -> Self {
        Self {
            orch,
            lark: LarkCli::new(),
            previews: Default::default(),
            downloads: Default::default(),
            enrich_jobs: Default::default(),
            committing: Default::default(),
        }
    }

    pub fn with_lark_cli(mut self, lark: LarkCli) -> Self {
        self.lark = lark;
        self
    }

    pub(crate) fn store(&self) -> &Store {
        &self.orch.store
    }

    fn notify(&self, session_id: &str) {
        self.orch.emit_event(
            "import_session_updated",
            None,
            None,
            json!({ "session_id": session_id }),
        );
    }

    pub async fn lark_status(&self) -> LarkStatus {
        self.lark.status().await
    }

    // --- Sessions ---

    pub async fn create_session(
        &self,
        req: CreateImportRequest,
    ) -> OrchResult<ImportSessionDetail> {
        let link = parse_sheet_link(&req.url)?;
        let repo = match self.store().get_repository(&req.repo) {
            Ok(repo) => repo,
            Err(_) => self
                .store()
                .find_repository_by_full_name(&req.repo)?
                .ok_or_else(|| StoreError::NotFound(format!("repository {}", req.repo)))?,
        };
        let book = self.lark.workbook(&link.doc_url, req.identity).await?;
        if book.sheets.is_empty() {
            return Err(OrchestratorError::BadRequest(
                "文档中没有可读取的工作表".to_string(),
            ));
        }
        // Preselect the sheet named in the link; its columns are filled in with the preview.
        let configs = link
            .sheet_id
            .filter(|id| book.sheets.iter().any(|s| &s.sheet_id == id))
            .map(|sheet_id| ImportSheetConfig {
                sheet_id,
                header_row: 1,
                title_column: None,
                fields: Vec::new(),
                filters: Vec::new(),
                status_column: None,
            })
            .into_iter()
            .collect();
        let now = Utc::now();
        let session = ImportSession {
            id: new_id(),
            repo_id: repo.id,
            doc_url: link.doc_url,
            doc_token: book.token,
            doc_title: book.title,
            identity: req.identity,
            revision: book.revision,
            sheets: book.sheets,
            configs,
            step: ImportStep::Columns,
            start_mode: ImportStartMode::Queue,
            enrich_spec: None,
            enrich_fallback_specs: None,
            created_at: now,
            updated_at: now,
            finished_at: None,
        };
        self.store().create_import_session(&session)?;
        self.detail(&session.id)
    }

    pub fn list_open(&self) -> OrchResult<Vec<ImportSession>> {
        Ok(self.store().list_open_import_sessions()?)
    }

    pub fn detail(&self, id: &str) -> OrchResult<ImportSessionDetail> {
        let session = self.store().get_import_session(id)?;
        let rows = self.store().list_import_rows(id)?;
        // Downloads do not survive a restart; pick them up again when the import is opened.
        if session.finished_at.is_none()
            && rows.iter().any(|r| {
                r.images
                    .iter()
                    .any(|i| i.status == ImportImageStatus::Pending)
            })
        {
            self.start_downloads(&session, false);
        }
        let mut candidates = self.enrich_candidates(&session)?;
        let enrich_spec = candidates.remove(0);
        Ok(ImportSessionDetail {
            enriching: self.is_enriching(id),
            enrich_spec,
            enrich_fallback_specs: candidates,
            rows: rows
                .into_iter()
                .map(|row| {
                    let (task_title, task_body) = build_import_task(
                        &row,
                        &ImportSource {
                            doc_title: session.doc_title.clone(),
                            sheet_url: session.sheet_url(&row.sheet_id),
                        },
                    );
                    ImportRowView {
                        prefix: row.prefix(),
                        skipped: row.is_skipped(),
                        blocking_reason: row.blocking_reason(),
                        task_title,
                        task_body,
                        row,
                    }
                })
                .collect(),
            session,
        })
    }

    pub async fn discard(&self, id: &str) -> OrchResult<()> {
        self.stop_enrich(id, StopReason::CancelledByUser);
        self.stop_downloads(id);
        let mut images = HashSet::new();
        for row in self.store().list_import_rows(id)? {
            for image in &row.images {
                images.extend(extract_referenced_upload_names(
                    &image.url,
                    &self.orch.paths.uploads_dir(),
                ));
            }
        }
        self.store().delete_import_session(id)?;
        self.drop_previews(id);
        self.orch.reclaim_unreferenced_uploads(&images).await?;
        let _ = remove_path_blocking(self.artifacts_root().join(id)).await;
        self.notify(id);
        Ok(())
    }

    fn drop_previews(&self, id: &str) {
        self.previews
            .lock()
            .expect("previews lock")
            .retain(|(session, _), _| session != id);
    }

    fn open_session(&self, id: &str) -> OrchResult<ImportSession> {
        let session = self.store().get_import_session(id)?;
        if session.finished_at.is_some() {
            return Err(OrchestratorError::Conflict(
                "这次导入已经完成，请新建导入".to_string(),
            ));
        }
        Ok(session)
    }

    pub async fn preview(
        &self,
        id: &str,
        sheet_id: &str,
        header_row: Option<u32>,
        refresh: bool,
    ) -> OrchResult<SheetPreview> {
        let session = self.store().get_import_session(id)?;
        let key = (id.to_string(), sheet_id.to_string());
        let cached = (!refresh)
            .then(|| {
                self.previews
                    .lock()
                    .expect("previews lock")
                    .get(&key)
                    .cloned()
            })
            .flatten();
        let data = match cached {
            Some(data) => data,
            None => {
                let data = self.read_sheet(&session, sheet_id).await?;
                self.previews
                    .lock()
                    .expect("previews lock")
                    .insert(key, data.clone());
                data
            }
        };
        let header_row = header_row.unwrap_or(1);
        let headers = sheet_headers(&data, header_row);
        let suggestion = suggest_sheet_config(&data, header_row);
        let suggested = match self
            .store()
            .get_import_profile(&header_signature(&headers), suggestion.status_column)?
        {
            Some(saved) => ImportSheetConfig {
                sheet_id: sheet_id.to_string(),
                header_row,
                ..saved
            },
            None => suggestion,
        };
        Ok(SheetPreview { data, suggested })
    }

    async fn read_sheet(&self, session: &ImportSession, sheet_id: &str) -> OrchResult<SheetData> {
        let sheet = session
            .sheets
            .iter()
            .find(|s| s.sheet_id == sheet_id)
            .ok_or_else(|| StoreError::NotFound(format!("sheet {sheet_id}")))?;
        Ok(self
            .lark
            .sheet(&session.doc_token, sheet, session.identity)
            .await?)
    }

    pub fn update_session(
        &self,
        id: &str,
        req: UpdateImportRequest,
    ) -> OrchResult<ImportSessionDetail> {
        let session = self.open_session(id)?;
        if let Some(configs) = &req.configs {
            let mut seen = HashSet::new();
            for config in configs {
                if !session.sheets.iter().any(|s| s.sheet_id == config.sheet_id)
                    || !seen.insert(&config.sheet_id)
                {
                    return Err(OrchestratorError::BadRequest(
                        "列设置中的工作表无效".to_string(),
                    ));
                }
            }
        }
        self.store().update_import_session(id, |s| {
            if let Some(configs) = req.configs {
                s.configs = configs;
            }
            if let Some(step) = req.step {
                s.step = step;
            }
            if let Some(mode) = req.start_mode {
                s.start_mode = mode;
            }
            if let Some(identity) = req.identity {
                s.identity = identity;
            }
            if let Some(spec) = req.enrich_spec {
                s.enrich_spec = Some(spec);
            }
            if let Some(fallbacks) = req.enrich_fallback_specs {
                s.enrich_fallback_specs = Some(fallbacks);
            }
        })?;
        self.detail(id)
    }

    // --- Scan ---

    /// Reads the selected sheets again and rebuilds the row list. Decisions are kept for rows
    /// whose position and content did not change.
    pub async fn scan(&self, id: &str) -> OrchResult<ScanResult> {
        let session = self.open_session(id)?;
        self.ensure_not_enriching(id)?;
        if session.configs.is_empty() {
            return Err(OrchestratorError::BadRequest(
                "请至少选择一个工作表".to_string(),
            ));
        }
        for config in &session.configs {
            if config.title_column.is_none() && config.fields.is_empty() {
                let name = session
                    .sheets
                    .iter()
                    .find(|s| s.sheet_id == config.sheet_id)
                    .map(|s| s.sheet_name.as_str())
                    .unwrap_or_default();
                return Err(OrchestratorError::BadRequest(format!(
                    "请先为「{name}」选择要写入任务的列"
                )));
            }
        }
        // Row and column counts may have grown since the import was started.
        let book = self
            .lark
            .workbook(&session.doc_url, session.identity)
            .await?;
        let session = self.store().update_import_session(id, |s| {
            s.sheets = book.sheets;
        })?;

        let mut fresh: Vec<ImportRow> = Vec::new();
        let mut revision = 0;
        let mut document_changed = false;
        for config in &session.configs {
            let data = self.read_sheet(&session, &config.sheet_id).await?;
            revision = revision.max(data.revision);
            let key = (id.to_string(), config.sheet_id.clone());
            let previous = self
                .previews
                .lock()
                .expect("previews lock")
                .insert(key, data.clone());
            document_changed |= previous.is_some_and(|p| p.rows != data.rows);
            let mut saved = config.clone();
            // Filter values belong to this import; only the column setup is worth remembering.
            saved.filters.clear();
            self.store().save_import_profile(
                &header_signature(&sheet_headers(&data, config.header_row)),
                &saved,
            )?;
            fresh.extend(build_rows(&data, config));
        }

        let old = self.store().list_import_rows(id)?;
        if old.iter().any(|r| r.imported) {
            return Err(OrchestratorError::Conflict(
                "已有问题完成导入，不能重新扫描，请新建导入".to_string(),
            ));
        }
        let ready: HashMap<String, ImportImage> = old
            .iter()
            .flat_map(|r| &r.images)
            .filter(|i| i.status == ImportImageStatus::Ready)
            .map(|i| (i.token.clone(), i.clone()))
            .collect();
        let tasks = self.existing_tasks(&session.repo_id, &HashSet::new())?;
        let records = self
            .store()
            .list_import_records(&session.repo_id, &session.doc_token)?;
        let rows: Vec<ImportRow> = fresh
            .into_iter()
            .map(|mut row| {
                if let Some(kept) = old.iter().find(|o| {
                    o.sheet_id == row.sheet_id
                        && o.row_number == row.row_number
                        && o.fingerprint == row.fingerprint
                }) {
                    row = ImportRow {
                        // Column roles may have changed even though the text did not.
                        incomplete: row.incomplete,
                        content: row.content,
                        images: row.images,
                        status_ref: row.status_ref,
                        sheet_name: row.sheet_name,
                        ..kept.clone()
                    };
                }
                for image in &mut row.images {
                    if let Some(done) = ready.get(&image.token) {
                        *image = done.clone();
                    }
                }
                let duplicate = detect_duplicate(&session.doc_token, &row, &tasks, &records);
                row.set_duplicate(duplicate);
                row
            })
            .collect();
        self.stop_downloads(id);
        self.store().replace_import_rows(id, &rows)?;
        let session = self.store().update_import_session(id, |s| {
            s.revision = revision;
            s.step = ImportStep::Rows;
        })?;
        self.start_downloads(&session, true);
        Ok(ScanResult {
            detail: self.detail(id)?,
            document_changed,
        })
    }

    fn existing_tasks(
        &self,
        repo_id: &str,
        exclude: &HashSet<String>,
    ) -> OrchResult<Vec<DuplicateTask>> {
        Ok(self
            .store()
            .list_work_items(&WorkItemFilter {
                repo_id: Some(repo_id.to_string()),
                archived: ArchivedFilter::All,
                ..Default::default()
            })?
            .into_iter()
            .filter(|item| !exclude.contains(&item.id))
            .map(|item| DuplicateTask {
                archived: item.archived_at.is_some(),
                status: item.status.as_str().to_string(),
                id: item.id,
                title: item.title,
            })
            .collect())
    }

    pub fn update_rows(
        &self,
        id: &str,
        req: UpdateImportRowsRequest,
    ) -> OrchResult<ImportSessionDetail> {
        self.open_session(id)?;
        self.store().update_import_rows(id, &req.row_ids, |row| {
            if row.imported {
                return;
            }
            if let Some(selected) = req.selected {
                row.selected = selected;
            }
            if let Some(action) = req.duplicate_action {
                row.duplicate_action = action;
            }
            if let Some(action) = req.incomplete_action {
                row.incomplete_action = action;
            }
            if let Some(review) = req.review {
                let generated = row.enrichment.output.as_ref().map(|o| o.fields.clone());
                match review {
                    // Only a finished result can be accepted.
                    EnrichReview::Accepted => {
                        if row.enrichment.status == EnrichStatus::Succeeded
                            && let Some(fields) = req.fields.clone().or(generated)
                        {
                            row.enrichment.reviewed = Some(fields);
                            row.enrichment.review = review;
                        }
                    }
                    _ => row.enrichment.review = review,
                }
            }
        })?;
        // Keeps the session from expiring while the user is working on it.
        self.store().update_import_session(id, |_| {})?;
        self.detail(id)
    }

    // --- Images ---

    pub fn retry_images(&self, id: &str) -> OrchResult<ImportSessionDetail> {
        let session = self.open_session(id)?;
        self.stop_downloads(id);
        let ids = self.row_ids(id, |_| true)?;
        self.store().update_import_rows(id, &ids, |row| {
            for image in &mut row.images {
                if image.status == ImportImageStatus::Failed {
                    image.status = ImportImageStatus::Pending;
                    image.error = None;
                }
            }
        })?;
        self.start_downloads(&session, true);
        self.detail(id)
    }

    fn row_ids(&self, id: &str, keep: impl Fn(&ImportRow) -> bool) -> OrchResult<Vec<String>> {
        Ok(self
            .store()
            .list_import_rows(id)?
            .into_iter()
            .filter(|r| keep(r))
            .map(|r| r.id)
            .collect())
    }

    fn stop_downloads(&self, id: &str) {
        if let Some(handle) = self.downloads.lock().expect("downloads lock").remove(id) {
            handle.abort();
        }
    }

    fn start_downloads(&self, session: &ImportSession, restart: bool) {
        let mut downloads = self.downloads.lock().expect("downloads lock");
        if !restart && downloads.get(&session.id).is_some_and(|h| !h.is_finished()) {
            return;
        }
        let service = self.clone();
        let session = session.clone();
        let id = session.id.clone();
        let handle = tokio::spawn(async move {
            if let Err(err) = service.download_images(&session).await {
                warn!(session = %session.id, error = %err, "failed to download import images");
            }
            service.notify(&session.id);
        });
        if let Some(previous) = downloads.insert(id, handle.abort_handle()) {
            previous.abort();
        }
    }

    async fn download_images(&self, session: &ImportSession) -> OrchResult<()> {
        let mut pending: Vec<(String, String, String)> = Vec::new();
        for row in self.store().list_import_rows(&session.id)? {
            for (index, image) in row.images.iter().enumerate() {
                if image.status == ImportImageStatus::Pending {
                    pending.push((
                        row.id.clone(),
                        image.token.clone(),
                        format!("L{}-{}", row.row_number, index + 1),
                    ));
                }
            }
        }
        // Access problems concern the whole document, so one refusal settles the rest.
        let refused: Mutex<Option<String>> = Mutex::new(None);
        let last_event = Mutex::new(Instant::now());
        stream::iter(pending)
            .for_each_concurrent(DOWNLOAD_CONCURRENCY, |(row_id, token, name)| {
                let (refused, last_event) = (&refused, &last_event);
                async move {
                    let known = refused.lock().expect("refused lock").clone();
                    let result = match known {
                        Some(reason) => Err(reason),
                        None => match self.lark.download_image(&token, session.identity).await {
                            Ok(bytes) => store_uploaded_image(
                                &self.orch.paths.uploads_dir(),
                                &bytes,
                                Some(&name),
                            )
                            .map_err(|e| match e {
                                StoreUploadError::Rejected(msg) => msg,
                                StoreUploadError::Io(e) => format!("保存图片失败：{e}"),
                            }),
                            Err(err) => {
                                let reason = err.to_string();
                                if !matches!(
                                    err,
                                    LarkError::Timeout | LarkError::Other(_) | LarkError::NotFound
                                ) {
                                    *refused.lock().expect("refused lock") = Some(reason.clone());
                                }
                                Err(reason)
                            }
                        },
                    };
                    let update = self
                        .store()
                        .update_import_rows(&session.id, &[row_id], |row| {
                            for image in row.images.iter_mut().filter(|i| i.token == token) {
                                match &result {
                                    Ok(stored) => {
                                        image.status = ImportImageStatus::Ready;
                                        image.filename = stored.filename.clone();
                                        image.url = stored.url();
                                        image.error = None;
                                    }
                                    Err(reason) => {
                                        image.status = ImportImageStatus::Failed;
                                        image.error = Some(reason.clone());
                                    }
                                }
                            }
                        });
                    if let Err(err) = update {
                        warn!(error = %err, "failed to save import image state");
                    }
                    let mut last = last_event.lock().expect("event lock");
                    if last.elapsed() >= EVENT_INTERVAL {
                        *last = Instant::now();
                        self.notify(&session.id);
                    }
                }
            })
            .await;
        Ok(())
    }

    // --- Agent enrichment ---

    fn artifacts_root(&self) -> PathBuf {
        self.orch.paths.artifacts_dir.join("imports")
    }

    fn worktrees_root(&self) -> PathBuf {
        self.orch.paths.worktrees_dir.join("imports")
    }

    /// Ordered Agent candidates (`#1, #2, #3...`) for completing vague rows of this import.
    /// Every candidate is strictly restricted to read-only access.
    fn enrich_candidates(&self, session: &ImportSession) -> OrchResult<Vec<StageAgentSpec>> {
        let repo = self.store().get_repository(&session.repo_id)?;
        let pipeline = self
            .store()
            .get_pipeline_config()?
            .merge_override(repo.pipeline_override.as_ref());
        let pipeline_cands = pipeline.import_enrich_candidates();

        let primary = session
            .enrich_spec
            .clone()
            .unwrap_or_else(|| pipeline_cands[0].clone());
        let primary_key = spec_candidate_key(&primary);

        let fallbacks: Vec<StageAgentSpec> = match &session.enrich_fallback_specs {
            Some(explicit) => explicit.clone(),
            None if session.enrich_spec.is_some() => pipeline_cands
                .into_iter()
                .filter(|c| spec_candidate_key(c) != primary_key)
                .collect(),
            None => pipeline_cands.into_iter().skip(1).collect(),
        };

        let clamp = |mut spec: StageAgentSpec| {
            spec.permission_mode = PermissionMode::ReadOnly;
            spec.session_strategy = SessionStrategy::Fresh;
            spec.timeout_secs = ENRICH_TIMEOUT_SECS;
            if !matches!(spec.agent, AgentKind::Custom(_)) {
                // Extra arguments could lift the read-only restriction again.
                spec.extra_args.clear();
            }
            spec
        };

        let mut out = Vec::with_capacity(1 + fallbacks.len());
        out.push(clamp(primary));
        out.extend(fallbacks.into_iter().map(clamp));
        Ok(out)
    }

    fn is_enriching(&self, id: &str) -> bool {
        self.enrich_jobs
            .lock()
            .expect("enrich lock")
            .contains_key(id)
    }

    fn ensure_not_enriching(&self, id: &str) -> OrchResult<()> {
        if self.is_enriching(id) {
            return Err(OrchestratorError::Conflict(
                "Agent 正在补全，请等待完成或先取消".to_string(),
            ));
        }
        Ok(())
    }

    pub fn start_enrich(
        &self,
        id: &str,
        req: EnrichImportRequest,
    ) -> OrchResult<ImportSessionDetail> {
        let session = self.open_session(id)?;
        let _candidates = self.enrich_candidates(&session)?;
        let rows: Vec<ImportRow> = self
            .store()
            .list_import_rows(id)?
            .into_iter()
            .filter(|r| r.wants_enrichment() && r.selected && !r.imported)
            .filter(|r| match &req.row_ids {
                Some(ids) => ids.contains(&r.id),
                None => !r.is_skipped() && r.enrichment.status != EnrichStatus::Succeeded,
            })
            .collect();
        if rows.is_empty() {
            return Err(OrchestratorError::BadRequest(
                "没有需要补全的问题".to_string(),
            ));
        }
        if rows.iter().any(|r| {
            r.images
                .iter()
                .any(|i| i.status == ImportImageStatus::Pending)
        }) {
            return Err(OrchestratorError::Conflict(
                "图片仍在下载，请稍后再开始补全".to_string(),
            ));
        }
        let (stop_tx, stop_rx) = watch::channel(StopReason::None);
        {
            let mut jobs = self.enrich_jobs.lock().expect("enrich lock");
            if jobs.contains_key(id) {
                return Err(OrchestratorError::Conflict(
                    "Agent 正在补全，请等待完成或先取消".to_string(),
                ));
            }
            jobs.insert(id.to_string(), EnrichJob { stop_tx });
        }
        let guard = EnrichGuard {
            service: self.clone(),
            id: id.to_string(),
        };
        let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
        self.store().update_import_rows(id, &ids, |row| {
            row.enrichment = flowbench_core::ImportRowEnrichment {
                status: EnrichStatus::Queued,
                ..Default::default()
            };
        })?;
        let service = self.clone();
        tokio::spawn(async move {
            let _guard = guard;
            service.run_enrich_job(&session, rows, stop_rx).await;
        });
        self.detail(id)
    }

    pub fn cancel_enrich(&self, id: &str) -> OrchResult<ImportSessionDetail> {
        self.stop_enrich(id, StopReason::CancelledByUser);
        self.detail(id)
    }

    fn stop_enrich(&self, id: &str, reason: StopReason) {
        if let Some(job) = self.enrich_jobs.lock().expect("enrich lock").get(id) {
            let _ = job.stop_tx.send(reason);
        }
    }

    async fn run_enrich_job(
        &self,
        session: &ImportSession,
        rows: Vec<ImportRow>,
        stop_rx: watch::Receiver<StopReason>,
    ) {
        let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
        let fail_all = |message: String| {
            let _ = self.store().update_import_rows(&session.id, &ids, |row| {
                row.enrichment.status = EnrichStatus::Failed;
                row.enrichment.error = Some(message.clone());
            });
        };
        let repo = match self.store().get_repository(&session.repo_id) {
            Ok(repo) => repo,
            Err(err) => return fail_all(err.to_string()),
        };
        let repo_path = PathBuf::from(&repo.local_repo_path);
        let worktree = self
            .worktrees_root()
            .join(format!("{}-{}", session.id, new_id()));
        if let Err(err) =
            create_detached_worktree(&repo_path, &repo.default_branch, &worktree).await
        {
            return fail_all(format!("无法准备代码目录：{err}"));
        }
        stream::iter(rows)
            .for_each_concurrent(ENRICH_CONCURRENCY, |row| {
                let (worktree, stop_rx) = (&worktree, stop_rx.clone());
                async move {
                    self.enrich_row(session, &row, worktree, stop_rx).await;
                    self.notify(&session.id);
                }
            })
            .await;
        if let Err(err) = remove_worktree(&repo_path, &worktree).await {
            warn!(path = %worktree.display(), error = %err, "failed to remove import worktree");
        }
    }

    async fn enrich_row(
        &self,
        session: &ImportSession,
        row: &ImportRow,
        worktree: &Path,
        mut stop_rx: watch::Receiver<StopReason>,
    ) {
        let set = |change: &dyn Fn(&mut flowbench_core::ImportRowEnrichment)| {
            let ids = [row.id.clone()];
            if let Err(err) = self
                .store()
                .update_import_rows(&session.id, &ids, |r| change(&mut r.enrichment))
            {
                warn!(error = %err, "failed to save enrichment state");
            }
        };

        let mut cooldown_wake_rx = self.orch.subscribe_cooldown_wake();
        let mut tried_keys: HashSet<String> = HashSet::new();
        let mut total_input_tokens: i64 = 0;
        let mut total_output_tokens: i64 = 0;
        let mut total_cost_usd: f64 = 0.0;

        loop {
            match *stop_rx.borrow() {
                StopReason::None => {}
                StopReason::DaemonRestart => {
                    return set(&|e| {
                        e.status = EnrichStatus::Interrupted;
                        e.waiting_until = None;
                    });
                }
                _ => {
                    return set(&|e| {
                        e.status = EnrichStatus::Cancelled;
                        e.waiting_until = None;
                    });
                }
            }

            let fresh_session = self
                .store()
                .get_import_session(&session.id)
                .unwrap_or_else(|_| session.clone());
            let candidates = match self.enrich_candidates(&fresh_session) {
                Ok(c) if !c.is_empty() => c,
                Ok(_) => {
                    return set(&|e| {
                        e.status = EnrichStatus::Failed;
                        e.waiting_until = None;
                        e.error = Some("未配置可用的补全 Agent".to_string());
                    });
                }
                Err(err) => {
                    return set(&|e| {
                        e.status = EnrichStatus::Failed;
                        e.waiting_until = None;
                        e.error = Some(err.to_string());
                    });
                }
            };

            let now = Utc::now();
            let active_cooldowns = self
                .store()
                .list_active_agent_cooldowns(now)
                .unwrap_or_default();

            let Some((_cand_idx, chosen)) =
                self.orch
                    .select_next_candidate(&candidates, &tried_keys, &active_cooldowns)
            else {
                let wait_until = self
                    .orch
                    .earliest_candidate_reset(&candidates, &active_cooldowns);
                let msg = format!(
                    "所有候选 Agent 均处于限额冷却，预计 {} 自动继续",
                    format_local_reset_time(wait_until)
                );
                set(&|e| {
                    e.status = EnrichStatus::WaitingQuota;
                    e.waiting_until = Some(wait_until);
                    e.error = Some(msg.clone());
                    e.input_tokens = total_input_tokens;
                    e.output_tokens = total_output_tokens;
                    e.cost_usd = total_cost_usd;
                });
                self.notify(&session.id);

                let wait_secs = (wait_until - Utc::now()).num_seconds().max(1) as u64;
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                    _ = cooldown_wake_rx.recv() => {}
                    _ = stop_rx.changed() => {}
                }
                tried_keys.clear();
                continue;
            };

            let chosen_spec = chosen.clone();
            let chosen_key = spec_candidate_key(&chosen_spec);

            set(&|e| {
                e.status = EnrichStatus::Running;
                e.waiting_until = None;
                e.error = None;
            });
            self.notify(&session.id);

            let result = self
                .run_enrich_agent(session, &chosen_spec, row, worktree, stop_rx.clone())
                .await;
            match result {
                Ok(run) => {
                    total_input_tokens += run.input_tokens;
                    total_output_tokens += run.output_tokens;
                    total_cost_usd += run.cost_usd;

                    // Automatic failover STRICTLY on rate-limit / quota exhaustion.
                    if run.outcome == RunOutcomeKind::Failed
                        && let Some(rl) = run.diagnostics.rate_limit.clone()
                    {
                        let _ = self.orch.record_agent_rate_limit(&chosen_spec, &rl, None);
                        tried_keys.insert(chosen_key);
                        continue;
                    }

                    let output = run
                        .structured_output
                        .and_then(|v| serde_json::from_value::<EnrichOutput>(v).ok());
                    set(&|e| {
                        e.input_tokens = total_input_tokens;
                        e.output_tokens = total_output_tokens;
                        e.cost_usd = total_cost_usd;
                        e.waiting_until = None;
                        match (run.outcome, &output) {
                            (RunOutcomeKind::Completed, Some(output)) => {
                                e.status = EnrichStatus::Succeeded;
                                e.output = Some(output.clone());
                            }
                            (RunOutcomeKind::CancelledByUser | RunOutcomeKind::PausedByUser, _) => {
                                e.status = EnrichStatus::Cancelled;
                            }
                            (RunOutcomeKind::InterruptedByRestart, _) => {
                                e.status = EnrichStatus::Interrupted;
                            }
                            (RunOutcomeKind::TimedOut, _) => {
                                e.status = EnrichStatus::Failed;
                                e.error =
                                    Some(format!("超过 {} 分钟未完成", ENRICH_TIMEOUT_SECS / 60));
                            }
                            _ => {
                                e.status = EnrichStatus::Failed;
                                e.error = Some(
                                    run.error_message
                                        .clone()
                                        .unwrap_or_else(|| "Agent 没有返回可用的结果".to_string()),
                                );
                            }
                        }
                    });
                    return;
                }
                Err(err) => {
                    set(&|e| {
                        e.status = EnrichStatus::Failed;
                        e.waiting_until = None;
                        e.input_tokens = total_input_tokens;
                        e.output_tokens = total_output_tokens;
                        e.cost_usd = total_cost_usd;
                        e.error = Some(format!("启动 Agent 失败：{err}"));
                    });
                    return;
                }
            }
        }
    }

    async fn run_enrich_agent(
        &self,
        session: &ImportSession,
        spec: &StageAgentSpec,
        row: &ImportRow,
        worktree: &Path,
        stop_rx: watch::Receiver<StopReason>,
    ) -> anyhow::Result<flowbench_agent::AgentRunResult> {
        let general = self.store().get_general_settings()?;
        let sections = build_import_sections(row, None);
        let prepared =
            prepare_worktree_attachments(&sections, &self.orch.paths.uploads_dir(), worktree);
        let attachments: Vec<String> = prepared
            .attachments
            .iter()
            .map(|a| a.worktree_rel_path.clone())
            .collect();
        let prompt =
            build_enrich_prompt(&row.content.title, &prepared.rewritten_body, &attachments);
        let artifact_dir =
            self.artifacts_root()
                .join(&session.id)
                .join(format!("{}-{}", row.id, new_id()));
        fs::create_dir_all(&artifact_dir)?;
        let schema = enrich_output_json_schema();
        let command = build_agent_command(&CommandBuildInput {
            spec: spec.clone(),
            worktree_path: worktree.to_path_buf(),
            artifact_dir,
            prompt_text: prompt.clone(),
            schema_json: Some(schema.clone()),
            previous_session_id: None,
            global_binary_overrides: general.agent_binary_overrides.clone(),
            attachment_paths: prepared
                .attachments
                .iter()
                .map(|a| a.worktree_abs_path.clone())
                .collect(),
        });
        let (notify_tx, _notify_rx) = mpsc::unbounded_channel();
        run_agent_process(
            AgentRunOptions {
                agent: spec.agent.clone(),
                expected_stage: None,
                output_matcher: Some(looks_like_enrich_output),
                command,
                prompt_text: prompt,
                schema_json: Some(schema),
                timeout: Duration::from_secs(spec.timeout_secs),
                grace_period: self.orch.grace_period,
                extra_env: HashMap::new(),
                proxy: general.effective_proxy_for_agent(&spec.agent).clone(),
            },
            stop_rx,
            notify_tx,
        )
        .await
    }

    // --- Commit ---

    /// Creates the work items. Rows that were already imported are left alone, so a partly failed
    /// import can simply be committed again.
    pub fn commit(&self, id: &str) -> OrchResult<CommitResult> {
        let session = self.open_session(id)?;
        self.ensure_not_enriching(id)?;
        if !self
            .committing
            .lock()
            .expect("commit lock")
            .insert(id.to_string())
        {
            return Err(OrchestratorError::Conflict("正在导入，请稍候".to_string()));
        }
        let result = self.commit_locked(&session);
        self.committing.lock().expect("commit lock").remove(id);
        self.notify(id);
        result
    }

    fn commit_locked(&self, session: &ImportSession) -> OrchResult<CommitResult> {
        let id = &session.id;
        let rows = self.store().list_import_rows(id)?;
        let pending: Vec<&ImportRow> = rows
            .iter()
            .filter(|r| !r.imported && !r.is_skipped())
            .collect();
        if pending.is_empty() {
            return Err(OrchestratorError::BadRequest(
                "没有需要导入的问题".to_string(),
            ));
        }
        let blocked: Vec<(String, &str)> = pending
            .iter()
            .filter_map(|r| r.blocking_reason().map(|why| (r.prefix(), why)))
            .collect();
        if let Some((prefix, why)) = blocked.first() {
            return Err(OrchestratorError::Conflict(format!(
                "还有 {} 条问题不能导入，例如 {prefix}：{why}",
                blocked.len()
            )));
        }

        // Tasks may have been created since the scan. Tasks of this import do not count: rows of
        // one sheet can legitimately share a title.
        let own: HashSet<String> = rows.iter().filter_map(|r| r.work_item_id.clone()).collect();
        let tasks = self.existing_tasks(&session.repo_id, &own)?;
        let records: Vec<_> = self
            .store()
            .list_import_records(&session.repo_id, &session.doc_token)?
            .into_iter()
            .filter(|r| r.work_item_id.as_ref().is_none_or(|w| !own.contains(w)))
            .collect();
        let ids: Vec<String> = pending.iter().map(|r| r.id.clone()).collect();
        let mut newly_duplicate = 0;
        self.store().update_import_rows(id, &ids, |row| {
            let duplicate = detect_duplicate(&session.doc_token, row, &tasks, &records);
            if row.set_duplicate(duplicate) {
                newly_duplicate += 1;
            }
        })?;
        if newly_duplicate > 0 {
            self.store()
                .update_import_session(id, |s| s.step = ImportStep::Duplicates)?;
            return Err(OrchestratorError::Conflict(format!(
                "发现 {newly_duplicate} 条新的重复问题，请重新确认后再导入"
            )));
        }

        let (status, summary, checkpoint) = match session.start_mode {
            ImportStartMode::Queue => (
                WorkItemStatus::Queued,
                "已从在线表格导入，等待进入自动化流水线",
                "已从在线表格导入并进入自动化流水线",
            ),
            ImportStartMode::Paused => (
                WorkItemStatus::PausedByUser,
                "已从在线表格导入，等待手动启动",
                "已从在线表格导入，等待手动启动",
            ),
        };
        let mut created_ids = Vec::new();
        let mut failed = 0;
        for row in pending {
            let source_url = session.sheet_url(&row.sheet_id);
            let (title, body) = build_import_task(
                row,
                &ImportSource {
                    doc_title: session.doc_title.clone(),
                    sheet_url: source_url.clone(),
                },
            );
            let created = self.store().create_import_work_item(
                id,
                NewImportTask {
                    row_id: row.id.clone(),
                    doc_token: session.doc_token.clone(),
                    source_url,
                    problem: CreateProblemInput {
                        repo_id: session.repo_id.clone(),
                        title,
                        body,
                        author: "local".to_string(),
                        labels: Vec::new(),
                    },
                    initial_status: status,
                    summary: summary.to_string(),
                    status_target: row.status_ref.clone().map(|status_ref| SheetStatusTarget {
                        doc_url: session.doc_url.clone(),
                        identity: session.identity,
                        row: status_ref,
                    }),
                },
            );
            match created {
                Ok(item) => {
                    self.orch.announce_new_problem(&item, checkpoint);
                    created_ids.push(item.id);
                }
                Err(err) => {
                    failed += 1;
                    let message = err.to_string();
                    self.store()
                        .update_import_rows(id, std::slice::from_ref(&row.id), |r| {
                            r.error = Some(message.clone());
                        })?;
                }
            }
        }
        self.store().update_import_session(id, |s| {
            s.step = ImportStep::Commit;
            if failed == 0 {
                s.finished_at = Some(Utc::now());
            }
        })?;
        if failed == 0 {
            self.drop_previews(id);
        }
        Ok(CommitResult {
            detail: self.detail(id)?,
            created_ids,
            failed,
        })
    }

    // --- Daemon lifecycle ---

    /// Marks runs cut off by a restart and removes the worktrees they left behind.
    pub async fn recover(&self) {
        let sessions = self.store().list_open_import_sessions().unwrap_or_default();
        for session in sessions {
            let Ok(ids) = self.row_ids(&session.id, |r| r.enrichment.status.is_active()) else {
                continue;
            };
            let _ = self.store().update_import_rows(&session.id, &ids, |row| {
                row.enrichment.status = EnrichStatus::Interrupted;
            });
        }
        let Ok(entries) = fs::read_dir(self.worktrees_root()) else {
            return;
        };
        for path in entries.flatten().map(|e| e.path()) {
            // A linked worktree's `.git` file reads `gitdir: <repo>/.git/worktrees/<name>`.
            let repo = fs::read_to_string(path.join(".git")).ok().and_then(|raw| {
                let dir = raw.trim().strip_prefix("gitdir: ")?.to_string();
                let end = dir.find("/.git/worktrees/")?;
                Some(PathBuf::from(&dir[..end]))
            });
            match repo {
                Some(repo) => {
                    let _ = remove_worktree(&repo, &path).await;
                }
                None => {
                    let _ = remove_path_blocking(path).await;
                }
            }
        }
    }

    /// Stops running agents so none outlive the daemon.
    pub async fn shutdown(&self, timeout: Duration) {
        for job in self.enrich_jobs.lock().expect("enrich lock").values() {
            let _ = job.stop_tx.send(StopReason::DaemonRestart);
        }
        let deadline = Instant::now() + timeout;
        while !self.enrich_jobs.lock().expect("enrich lock").is_empty() && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// Frees the session for another run however the job ends.
struct EnrichGuard {
    service: ImportService,
    id: String,
}

impl Drop for EnrichGuard {
    fn drop(&mut self) {
        if let Ok(mut jobs) = self.service.enrich_jobs.lock() {
            jobs.remove(&self.id);
        }
        self.service.notify(&self.id);
    }
}

pub(crate) fn content_fingerprint(content: &ImportRowContent) -> String {
    hex::encode(Sha256::digest(content.fingerprint_source()))
}

fn build_rows(data: &SheetData, config: &ImportSheetConfig) -> Vec<ImportRow> {
    // The status column changes while the task is worked on, so it cannot identify the row.
    let status = config.status_column.map(|column| {
        let mut stable = config.clone();
        stable.filters.clear();
        stable.fields.retain(|f| f.column != column);
        let header = sheet_headers(data, config.header_row)
            .get(column)
            .cloned()
            .unwrap_or_default();
        (column, header, stable)
    });
    data.rows
        .iter()
        .filter(|r| r.row > config.header_row && row_matches_filters(r, &config.filters))
        .filter_map(|r| {
            let content = extract_row_content(r, config)?;
            let mut images: Vec<ImportImage> = Vec::new();
            for image in content.images() {
                if !images.iter().any(|i| i.token == image.token) {
                    images.push(ImportImage {
                        token: image.token.clone(),
                        status: ImportImageStatus::Pending,
                        filename: String::new(),
                        url: String::new(),
                        error: None,
                    });
                }
            }
            Some(ImportRow {
                id: new_id(),
                sheet_id: data.sheet_id.clone(),
                sheet_name: data.sheet_name.clone(),
                row_number: r.row,
                fingerprint: content_fingerprint(&content),
                status_ref: status.as_ref().and_then(|(column, header, stable)| {
                    let content = extract_row_content(r, stable)?;
                    Some(SheetStatusRef {
                        column: *column,
                        header: header.clone(),
                        config: stable.clone(),
                        fingerprint: content_fingerprint(&content),
                        title: content.title,
                    })
                }),
                incomplete: incomplete_reasons(&content),
                content,
                selected: true,
                images,
                duplicate: None,
                duplicate_action: DuplicateAction::Pending,
                incomplete_action: IncompleteAction::Pending,
                enrichment: Default::default(),
                work_item_id: None,
                imported: false,
                error: None,
            })
        })
        .collect()
}
