use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use flowbench_core::{
    AgentCooldown, AgentKind, BatchActionResult, BlockerCategory, BlockerDecisionInput,
    BlockerOption, BlockerSeverity, BlockerSpec, BlockerStatus, CheckpointKind, CheckpointSource,
    CooldownScope, CreateRepositoryRequest, DecisionBlocker, DeliveryPolicy, GeneralSettings,
    InitialSyncMode, IntegrationStrategy, Notification, NotificationKind, NotificationSeverity,
    PermissionMode, PipelineConfig, ProgressCheckpoint, PromptTemplates, Repository, ResumeTarget,
    SOURCE_KIND_PROBLEM, StageKind, StageRun, StageRunStatus, StageTiming, ThinkingLevel,
    UpdateRepositoryRequest, WorkItem, WorkItemDetail, WorkItemIntegration, WorkItemStatus,
    agent_cooldown_key, make_problem_work_item_id, make_work_item_id, new_id,
    normalized_model_name,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use thiserror::Error;

mod imports;

pub use imports::{NewImportTask, SheetStatusJob, SheetStatusView};

const INITIAL_MIGRATION: &str = include_str!("../migrations/0001_initial.sql");

pub const SETTING_SCHEDULER_PAUSED: &str = "scheduler_paused";
pub const SETTING_PIPELINE_CONFIG: &str = "pipeline_config";
pub const SETTING_PROMPT_TEMPLATES: &str = "prompt_templates";
pub const SETTING_GENERAL_SETTINGS: &str = "general_settings";

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
}

pub type StoreResult<T> = Result<T, StoreError>;

#[derive(Debug, Clone)]
pub struct UpsertIssueInput {
    pub repo_id: String,
    pub external_number: i64,
    pub title: String,
    pub body: String,
    pub author: String,
    pub assignees: Vec<String>,
    pub labels: Vec<String>,
    pub html_url: String,
    pub source_state: String,
    pub source_updated_at: String,
}

#[derive(Debug, Clone)]
pub struct CreateProblemInput {
    pub repo_id: String,
    pub title: String,
    pub body: String,
    pub author: String,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct NewStageRun {
    pub id: String,
    pub work_item_id: String,
    pub stage: StageKind,
    pub attempt: i32,
    pub agent_kind: AgentKind,
    pub model: Option<String>,
    pub thinking_level: ThinkingLevel,
    pub permission_mode: PermissionMode,
    pub cli_command_redacted: String,
    pub artifact_dir: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArchivedFilter {
    /// Exclude archived work items (default for console task list).
    #[default]
    Exclude,
    /// Return only archived work items (for archive list).
    Only,
    /// Include both archived and non-archived work items.
    All,
}

#[derive(Debug, Clone, Default)]
pub struct WorkItemFilter {
    pub repo_id: Option<String>,
    pub status: Option<WorkItemStatus>,
    pub search: Option<String>,
    pub archived: ArchivedFilter,
}

const MAX_STORED_NOTIFICATIONS: i64 = 500;

#[derive(Debug, Clone)]
pub struct NewNotification {
    pub kind: NotificationKind,
    pub severity: NotificationSeverity,
    pub title: String,
    pub body: String,
    pub work_item_id: Option<String>,
    pub repo_id: Option<String>,
    pub repo_full_name: Option<String>,
    pub work_item_ref: Option<String>,
    pub work_item_title: Option<String>,
    pub stage: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NotificationFilter {
    pub kind: Option<NotificationKind>,
    pub unread_only: bool,
    pub limit: usize,
}

impl Default for NotificationFilter {
    fn default() -> Self {
        Self {
            kind: None,
            unread_only: false,
            limit: 100,
        }
    }
}

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    pub fn open(db_path: &Path) -> StoreResult<Self> {
        if let Some(parent) = db_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(db_path)?;
        Self::init_connection(conn)
    }

    pub fn open_in_memory() -> StoreResult<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init_connection(conn)
    }

    fn init_connection(conn: Connection) -> StoreResult<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )?;
        conn.execute_batch(INITIAL_MIGRATION)?;
        ensure_integration_cleanup_columns(&conn)?;
        ensure_repository_commit_conventions_column(&conn)?;
        ensure_work_item_waiting_external_columns(&conn)?;
        ensure_work_item_archived_column(&conn)?;
        ensure_work_item_quota_columns(&conn)?;
        ensure_stage_run_rate_limit_column(&conn)?;
        ensure_blocker_brief_column(&conn)?;
        imports::ensure_import_record_columns(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("sqlite mutex poisoned")
    }

    pub fn journal_mode(&self) -> StoreResult<String> {
        let conn = self.lock();
        let mode: String = conn.query_row("PRAGMA journal_mode;", [], |r| r.get(0))?;
        Ok(mode)
    }

    // --- App Settings ---

    pub fn get_setting<T: DeserializeOwned>(&self, key: &str) -> StoreResult<Option<T>> {
        let conn = self.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            Some(s) => Ok(Some(serde_json::from_str(&s)?)),
            None => Ok(None),
        }
    }

    pub fn set_setting<T: Serialize>(&self, key: &str, value: &T) -> StoreResult<()> {
        let conn = self.lock();
        let json = serde_json::to_string(value)?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO app_settings (key, value_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            params![key, json, now],
        )?;
        Ok(())
    }

    pub fn is_scheduler_paused(&self) -> StoreResult<bool> {
        Ok(self
            .get_setting::<bool>(SETTING_SCHEDULER_PAUSED)?
            .unwrap_or(false))
    }

    pub fn set_scheduler_paused(&self, paused: bool) -> StoreResult<()> {
        self.set_setting(SETTING_SCHEDULER_PAUSED, &paused)
    }

    pub fn get_pipeline_config(&self) -> StoreResult<PipelineConfig> {
        Ok(self
            .get_setting::<PipelineConfig>(SETTING_PIPELINE_CONFIG)?
            .unwrap_or_default())
    }

    pub fn set_pipeline_config(&self, cfg: &PipelineConfig) -> StoreResult<()> {
        self.set_setting(SETTING_PIPELINE_CONFIG, cfg)
    }

    pub fn get_prompt_templates(&self) -> StoreResult<PromptTemplates> {
        Ok(self
            .get_setting::<PromptTemplates>(SETTING_PROMPT_TEMPLATES)?
            .unwrap_or_default())
    }

    pub fn set_prompt_templates(&self, templates: &PromptTemplates) -> StoreResult<()> {
        self.set_setting(SETTING_PROMPT_TEMPLATES, templates)
    }

    pub fn get_general_settings(&self) -> StoreResult<GeneralSettings> {
        Ok(self
            .get_setting::<GeneralSettings>(SETTING_GENERAL_SETTINGS)?
            .unwrap_or_default())
    }

    pub fn set_general_settings(&self, settings: &GeneralSettings) -> StoreResult<()> {
        let mut normalized = settings.clone();
        normalized.default_commit_conventions = normalized
            .default_commit_conventions
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.set_setting(SETTING_GENERAL_SETTINGS, &normalized)
    }

    // --- Repositories ---

    pub fn create_repository(&self, req: CreateRepositoryRequest) -> StoreResult<Repository> {
        let owner = req.owner.trim().to_string();
        let name = req.name.trim().to_string();
        if owner.is_empty() || name.is_empty() {
            return Err(StoreError::InvalidArgument(
                "repository owner and name are required".to_string(),
            ));
        }

        let id = new_id();
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let github_url = req
            .github_url
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| format!("https://github.com/{owner}/{name}"));
        let delivery_json = serde_json::to_string(&req.delivery_policy)?;
        let pipeline_json = req
            .pipeline_override
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let commit_conventions = req
            .commit_conventions
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let conn = self.lock();
        conn.execute(
            "INSERT INTO repositories (
                id, owner, name, github_url, local_repo_path, default_branch,
                worktree_root, enabled, poll_interval_secs, issue_filter_query,
                initial_sync_mode, baseline_synced_at, last_etag, last_polled_at,
                delivery_policy_json, pipeline_override_json, commit_conventions,
                created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, NULL, NULL, ?12, ?13, ?14, ?15, ?16)",
            params![
                id,
                owner,
                name,
                github_url,
                req.local_repo_path,
                req.default_branch,
                req.worktree_root,
                if req.enabled { 1 } else { 0 },
                req.poll_interval_secs as i64,
                req.issue_filter_query,
                req.initial_sync_mode.as_str(),
                delivery_json,
                pipeline_json,
                commit_conventions,
                now_str,
                now_str,
            ],
        )
        .map_err(|e| match e {
            rusqlite::Error::SqliteFailure(err, _)
                if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
            {
                StoreError::Conflict(format!("repository {owner}/{name} already exists"))
            }
            other => StoreError::Sqlite(other),
        })?;

        drop(conn);
        self.get_repository(&id)
    }

    pub fn list_repositories(&self) -> StoreResult<Vec<Repository>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, owner, name, github_url, local_repo_path, default_branch,
                    worktree_root, enabled, poll_interval_secs, issue_filter_query,
                    initial_sync_mode, baseline_synced_at, last_etag, last_polled_at,
                    delivery_policy_json, pipeline_override_json, commit_conventions,
                    created_at, updated_at
             FROM repositories
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], map_repository_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_repository(&self, id: &str) -> StoreResult<Repository> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, owner, name, github_url, local_repo_path, default_branch,
                    worktree_root, enabled, poll_interval_secs, issue_filter_query,
                    initial_sync_mode, baseline_synced_at, last_etag, last_polled_at,
                    delivery_policy_json, pipeline_override_json, commit_conventions,
                    created_at, updated_at
             FROM repositories WHERE id = ?1",
            params![id],
            map_repository_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("repository {id}")))
    }

    pub fn find_repository_by_full_name(&self, full_name: &str) -> StoreResult<Option<Repository>> {
        let Some((owner, name)) = full_name.split_once('/') else {
            return Ok(None);
        };
        let conn = self.lock();
        let repo = conn
            .query_row(
                "SELECT id, owner, name, github_url, local_repo_path, default_branch,
                        worktree_root, enabled, poll_interval_secs, issue_filter_query,
                        initial_sync_mode, baseline_synced_at, last_etag, last_polled_at,
                        delivery_policy_json, pipeline_override_json, commit_conventions,
                        created_at, updated_at
                 FROM repositories WHERE lower(owner) = lower(?1) AND lower(name) = lower(?2)",
                params![owner.trim(), name.trim()],
                map_repository_row,
            )
            .optional()?;
        Ok(repo)
    }

    pub fn update_repository(
        &self,
        id: &str,
        req: UpdateRepositoryRequest,
    ) -> StoreResult<Repository> {
        let mut repo = self.get_repository(id)?;
        let prev_default_github_url = format!("https://github.com/{}/{}", repo.owner, repo.name);
        let mut identity_changed = false;

        if let Some(v) = req.owner {
            let trimmed = v.trim().to_string();
            if trimmed.is_empty() {
                return Err(StoreError::InvalidArgument(
                    "repository owner is required".to_string(),
                ));
            }
            if trimmed != repo.owner {
                repo.owner = trimmed;
                identity_changed = true;
            }
        }
        if let Some(v) = req.name {
            let trimmed = v.trim().to_string();
            if trimmed.is_empty() {
                return Err(StoreError::InvalidArgument(
                    "repository name is required".to_string(),
                ));
            }
            if trimmed != repo.name {
                repo.name = trimmed;
                identity_changed = true;
            }
        }
        if identity_changed {
            repo.last_etag = None;
        }

        if let Some(v) = req.github_url {
            let trimmed = v.trim().to_string();
            repo.github_url = if trimmed.is_empty() {
                format!("https://github.com/{}/{}", repo.owner, repo.name)
            } else {
                trimmed
            };
        } else if identity_changed && repo.github_url == prev_default_github_url {
            repo.github_url = format!("https://github.com/{}/{}", repo.owner, repo.name);
        }

        if let Some(v) = req.local_repo_path {
            let trimmed = v.trim().to_string();
            if trimmed.is_empty() {
                return Err(StoreError::InvalidArgument(
                    "local repository path is required".to_string(),
                ));
            }
            repo.local_repo_path = trimmed;
        }
        if let Some(v) = req.default_branch {
            let trimmed = v.trim().to_string();
            if trimmed.is_empty() {
                return Err(StoreError::InvalidArgument(
                    "default branch is required".to_string(),
                ));
            }
            repo.default_branch = trimmed;
        }
        if let Some(v) = req.worktree_root {
            repo.worktree_root = v
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if let Some(v) = req.enabled {
            repo.enabled = v;
        }
        if let Some(v) = req.poll_interval_secs {
            repo.poll_interval_secs = v.max(10);
        }
        if let Some(v) = req.issue_filter_query {
            let trimmed = v.trim().to_string();
            if trimmed != repo.issue_filter_query {
                repo.last_etag = None;
            }
            repo.issue_filter_query = trimmed;
        }
        if let Some(v) = req.initial_sync_mode {
            repo.initial_sync_mode = v;
        }
        if let Some(v) = req.delivery_policy {
            repo.delivery_policy = v;
        }
        if let Some(v) = req.pipeline_override {
            repo.pipeline_override = v;
        }
        if let Some(v) = req.commit_conventions {
            repo.commit_conventions = v
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        let now_str = Utc::now().to_rfc3339();
        let delivery_json = serde_json::to_string(&repo.delivery_policy)?;
        let pipeline_json = repo
            .pipeline_override
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        let conn = self.lock();
        conn.execute(
            "UPDATE repositories SET
                owner = ?2,
                name = ?3,
                github_url = ?4,
                local_repo_path = ?5,
                default_branch = ?6,
                worktree_root = ?7,
                enabled = ?8,
                poll_interval_secs = ?9,
                issue_filter_query = ?10,
                initial_sync_mode = ?11,
                last_etag = ?12,
                delivery_policy_json = ?13,
                pipeline_override_json = ?14,
                commit_conventions = ?15,
                updated_at = ?16
             WHERE id = ?1",
            params![
                id,
                repo.owner,
                repo.name,
                repo.github_url,
                repo.local_repo_path,
                repo.default_branch,
                repo.worktree_root,
                if repo.enabled { 1 } else { 0 },
                repo.poll_interval_secs as i64,
                repo.issue_filter_query,
                repo.initial_sync_mode.as_str(),
                repo.last_etag,
                delivery_json,
                pipeline_json,
                repo.commit_conventions,
                now_str,
            ],
        )
        .map_err(|e| match e {
            rusqlite::Error::SqliteFailure(err, _)
                if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
            {
                StoreError::Conflict(format!(
                    "repository {}/{} already exists",
                    repo.owner, repo.name
                ))
            }
            other => StoreError::Sqlite(other),
        })?;
        drop(conn);
        self.get_repository(id)
    }

    pub fn update_repository_poll_state(
        &self,
        id: &str,
        etag: Option<&str>,
        mark_baseline_synced: bool,
    ) -> StoreResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        if mark_baseline_synced {
            conn.execute(
                "UPDATE repositories SET last_etag = ?2, last_polled_at = ?3, baseline_synced_at = COALESCE(baseline_synced_at, ?3), updated_at = ?3 WHERE id = ?1",
                params![id, etag, now],
            )?;
        } else {
            conn.execute(
                "UPDATE repositories SET last_etag = ?2, last_polled_at = ?3, updated_at = ?3 WHERE id = ?1",
                params![id, etag, now],
            )?;
        }
        Ok(())
    }

    pub fn delete_repository(&self, id: &str) -> StoreResult<()> {
        let conn = self.lock();
        let deleted = conn.execute("DELETE FROM repositories WHERE id = ?1", params![id])?;
        if deleted == 0 {
            return Err(StoreError::NotFound(format!("repository {id}")));
        }
        Ok(())
    }

    // --- Work Items ---

    /// Upserts an issue discovered by GitHub polling or manual trigger.
    /// Returns `(WorkItem, created_new)`.
    /// CRITICAL: If an existing item is `cancelled` (or already tracked), polling updates only its
    /// external metadata (title/body/labels/state) and NEVER re-queues a cancelled work item!
    pub fn upsert_discovered_issue(
        &self,
        input: UpsertIssueInput,
        initial_status: WorkItemStatus,
        summary: &str,
    ) -> StoreResult<(WorkItem, bool)> {
        let work_item_id = make_work_item_id(&input.repo_id, input.external_number);
        let now = Utc::now().to_rfc3339();
        let assignees_json = serde_json::to_string(&input.assignees)?;
        let labels_json = serde_json::to_string(&input.labels)?;

        let conn = self.lock();
        let existing_status: Option<String> = conn
            .query_row(
                "SELECT status FROM work_items WHERE id = ?1",
                params![work_item_id],
                |r| r.get(0),
            )
            .optional()?;

        if existing_status.is_some() {
            conn.execute(
                "UPDATE work_items SET
                    title = ?2,
                    body = ?3,
                    author = ?4,
                    assignees_json = ?5,
                    labels_json = ?6,
                    html_url = ?7,
                    source_state = ?8,
                    source_updated_at = ?9,
                    updated_at = ?10
                 WHERE id = ?1",
                params![
                    work_item_id,
                    input.title,
                    input.body,
                    input.author,
                    assignees_json,
                    labels_json,
                    input.html_url,
                    input.source_state,
                    input.source_updated_at,
                    now,
                ],
            )?;
            drop(conn);
            return Ok((self.get_work_item(&work_item_id)?, false));
        }

        conn.execute(
            "INSERT INTO work_items (
                id, source_kind, repo_id, external_number, title, body, author,
                assignees_json, labels_json, html_url, source_state, source_updated_at,
                status, current_stage, paused_from_stage, paused_at, cancelled_at,
                overall_progress, status_summary, open_blocker_count,
                created_at, updated_at
             ) VALUES (?1, 'github_issue', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, NULL, NULL, NULL, 0, ?13, 0, ?14, ?15)",
            params![
                work_item_id,
                input.repo_id,
                input.external_number,
                input.title,
                input.body,
                input.author,
                assignees_json,
                labels_json,
                input.html_url,
                input.source_state,
                input.source_updated_at,
                initial_status.as_str(),
                summary,
                now,
                now,
            ],
        )?;
        drop(conn);
        Ok((self.get_work_item(&work_item_id)?, true))
    }

    /// Creates a new work item backed by a user-supplied problem description (rather than a GitHub issue),
    /// assigning an auto-incrementing per-repository sequence number isolated under `source_kind = 'problem'`.
    pub fn create_problem_work_item(
        &self,
        input: CreateProblemInput,
        initial_status: WorkItemStatus,
        summary: &str,
    ) -> StoreResult<WorkItem> {
        let work_item_id = {
            let conn = self.lock();
            insert_problem_work_item(&conn, &input, "", initial_status, summary)?
        };
        self.get_work_item(&work_item_id)
    }

    pub fn get_work_item(&self, id: &str) -> StoreResult<WorkItem> {
        let conn = self.lock();
        let sql = format!("SELECT {WORK_ITEM_SELECT_COLUMNS} FROM work_items WHERE id = ?1");
        conn.query_row(&sql, params![id], map_work_item_row)
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("work item {id}")))
    }

    pub fn list_work_items(&self, filter: &WorkItemFilter) -> StoreResult<Vec<WorkItem>> {
        let conn = self.lock();
        let (where_clause, order_clause) = match filter.archived {
            ArchivedFilter::Exclude => (
                "WHERE archived_at IS NULL",
                "CASE WHEN status = 'paused_for_decision' THEN 0
                     WHEN status IN ('preparing','analyzing','planning','implementing','verifying','integrating') THEN 1
                     WHEN status IN ('queued','waiting_quota') THEN 2
                     WHEN status = 'awaiting_approval' THEN 3
                     WHEN status = 'waiting_external' THEN 4
                     WHEN status = 'paused_by_user' THEN 5
                     ELSE 6 END,
                updated_at DESC",
            ),
            ArchivedFilter::Only => (
                "WHERE archived_at IS NOT NULL",
                "archived_at DESC, updated_at DESC",
            ),
            ArchivedFilter::All => (
                "",
                "CASE WHEN status = 'paused_for_decision' THEN 0
                     WHEN status IN ('preparing','analyzing','planning','implementing','verifying','integrating') THEN 1
                     WHEN status IN ('queued','waiting_quota') THEN 2
                     WHEN status = 'awaiting_approval' THEN 3
                     WHEN status = 'waiting_external' THEN 4
                     WHEN status = 'paused_by_user' THEN 5
                     ELSE 6 END,
                updated_at DESC",
            ),
        };
        let sql = format!(
            "SELECT {WORK_ITEM_SELECT_COLUMNS}
             FROM work_items
             {where_clause}
             ORDER BY {order_clause}"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], map_work_item_row)?;
        let search_lower = filter.search.as_ref().map(|s| s.to_lowercase());
        let mut out = Vec::new();
        for row in rows {
            let item = row?;
            if let Some(rid) = &filter.repo_id
                && &item.repo_id != rid
            {
                continue;
            }
            if let Some(st) = filter.status
                && item.status != st
            {
                continue;
            }
            if let Some(q) = &search_lower {
                let hay = format!(
                    "{} {} #{} {} {} {}",
                    item.id,
                    item.display_ref(),
                    item.external_number,
                    item.title,
                    item.body,
                    item.status_summary
                )
                .to_lowercase();
                if !hay.contains(q) {
                    continue;
                }
            }
            out.push(item);
        }
        Ok(out)
    }

    pub fn count_archived_work_items(&self) -> StoreResult<usize> {
        let conn = self.lock();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM work_items WHERE archived_at IS NOT NULL",
            [],
            |r| r.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    /// Returns all non-empty `body` strings across every work item in SQLite (both active and
    /// archived), used for uploaded-image reachability scanning and orphan GC.
    pub fn list_all_work_item_bodies(&self) -> StoreResult<Vec<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT body FROM work_items WHERE body <> ''")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn list_queued_work_items(&self) -> StoreResult<Vec<WorkItem>> {
        let conn = self.lock();
        let sql = format!(
            "SELECT {WORK_ITEM_SELECT_COLUMNS}
             FROM work_items
             WHERE status = 'queued'
             ORDER BY updated_at ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], map_work_item_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn list_waiting_external_github_items(&self, repo_id: &str) -> StoreResult<Vec<WorkItem>> {
        let conn = self.lock();
        let sql = format!(
            "SELECT {WORK_ITEM_SELECT_COLUMNS}
             FROM work_items
             WHERE repo_id = ?1
               AND source_kind = 'github_issue'
               AND status = 'waiting_external'
             ORDER BY updated_at ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![repo_id], map_work_item_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_work_item_detail(&self, id: &str) -> StoreResult<WorkItemDetail> {
        let work_item = self.get_work_item(id)?;
        let repository = self.get_repository(&work_item.repo_id).ok();
        let stage_runs = self.list_stage_runs(id)?;
        let blockers = self.list_blockers(id, false)?;
        let checkpoints = self.list_checkpoints(id)?;
        let integration = self.get_work_item_integration(id)?;
        Ok(WorkItemDetail {
            work_item,
            repository,
            stage_runs,
            blockers,
            checkpoints,
            integration,
        })
    }

    pub fn upsert_work_item_integration(
        &self,
        rec: &WorkItemIntegration,
    ) -> StoreResult<WorkItemIntegration> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let conflict_json = serde_json::to_string(&rec.conflict_files)?;
        let cleaned_at_str = rec.cleaned_at.map(|dt| dt.to_rfc3339());
        let conn = self.lock();
        conn.execute(
            "INSERT INTO work_item_integrations (
                work_item_id, strategy, target_branch, push_default_branch, squash_commits,
                target_base_sha, had_conflicts, conflict_files_json,
                verified_head_sha, last_error, cleaned_at, cleanup_summary, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(work_item_id) DO UPDATE SET
                strategy = excluded.strategy,
                target_branch = excluded.target_branch,
                push_default_branch = excluded.push_default_branch,
                squash_commits = excluded.squash_commits,
                target_base_sha = excluded.target_base_sha,
                had_conflicts = excluded.had_conflicts,
                conflict_files_json = excluded.conflict_files_json,
                verified_head_sha = excluded.verified_head_sha,
                last_error = excluded.last_error,
                cleaned_at = excluded.cleaned_at,
                cleanup_summary = excluded.cleanup_summary,
                updated_at = excluded.updated_at",
            params![
                rec.work_item_id,
                rec.strategy.as_str(),
                rec.target_branch,
                if rec.push_default_branch { 1 } else { 0 },
                if rec.squash_commits { 1 } else { 0 },
                rec.target_base_sha,
                if rec.had_conflicts { 1 } else { 0 },
                conflict_json,
                rec.verified_head_sha,
                rec.last_error,
                cleaned_at_str,
                rec.cleanup_summary,
                now_str,
            ],
        )?;
        drop(conn);
        let mut updated = rec.clone();
        updated.updated_at = now;
        Ok(updated)
    }

    pub fn get_work_item_integration(
        &self,
        work_item_id: &str,
    ) -> StoreResult<Option<WorkItemIntegration>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT work_item_id, strategy, target_branch, push_default_branch, squash_commits,
                    target_base_sha, had_conflicts, conflict_files_json,
                    verified_head_sha, last_error, cleaned_at, cleanup_summary, updated_at
             FROM work_item_integrations
             WHERE work_item_id = ?1",
            params![work_item_id],
            |r| {
                let strategy_str: String = r.get(1)?;
                let conflict_raw: String = r.get(7)?;
                let cleaned_at_raw: Option<String> = r.get(10)?;
                let updated_raw: String = r.get(12)?;
                Ok(WorkItemIntegration {
                    work_item_id: r.get(0)?,
                    strategy: IntegrationStrategy::from_db_str(&strategy_str),
                    target_branch: r.get(2)?,
                    push_default_branch: r.get::<_, i64>(3)? != 0,
                    squash_commits: r.get::<_, i64>(4)? != 0,
                    target_base_sha: r.get(5)?,
                    had_conflicts: r.get::<_, i64>(6)? != 0,
                    conflict_files: serde_json::from_str(&conflict_raw).unwrap_or_default(),
                    verified_head_sha: r.get(8)?,
                    last_error: r.get(9)?,
                    cleaned_at: parse_opt_dt(cleaned_at_raw),
                    cleanup_summary: r.get(11)?,
                    updated_at: parse_dt(&updated_raw),
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// Commits at which work items of a repository landed on its default branch.
    pub fn list_verified_head_shas(&self, repo_id: &str) -> StoreResult<HashSet<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT i.verified_head_sha
             FROM work_item_integrations i
             JOIN work_items w ON w.id = i.work_item_id
             WHERE w.repo_id = ?1 AND i.verified_head_sha IS NOT NULL",
        )?;
        let shas = stmt
            .query_map(params![repo_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(shas)
    }

    pub fn mark_work_item_integration_cleaned(
        &self,
        work_item_id: &str,
        summary: &str,
    ) -> StoreResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_item_integrations
             SET cleaned_at = ?2, cleanup_summary = ?3, updated_at = ?2
             WHERE work_item_id = ?1",
            params![work_item_id, now, summary],
        )?;
        Ok(())
    }

    pub fn clear_work_item_integration_verified_sha(
        &self,
        work_item_id: &str,
    ) -> StoreResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_item_integrations SET verified_head_sha = NULL, updated_at = ?2 WHERE work_item_id = ?1",
            params![work_item_id, now],
        )?;
        Ok(())
    }

    pub fn update_work_item_state(
        &self,
        id: &str,
        status: WorkItemStatus,
        current_stage: Option<&str>,
        overall_progress: i32,
        status_summary: &str,
    ) -> StoreResult<WorkItem> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        if status == WorkItemStatus::WaitingExternal {
            conn.execute(
                "UPDATE work_items SET
                    status = ?2,
                    current_stage = ?3,
                    archived_at = NULL,
                    quota_wait_until = NULL,
                    overall_progress = ?4,
                    status_summary = ?5,
                    updated_at = ?6
                 WHERE id = ?1",
                params![
                    id,
                    status.as_str(),
                    current_stage,
                    overall_progress.clamp(0, 100),
                    status_summary,
                    now
                ],
            )?;
        } else {
            conn.execute(
                "UPDATE work_items SET
                    status = ?2,
                    current_stage = ?3,
                    archived_at = CASE WHEN ?2 IN ('completed', 'delivered') THEN archived_at ELSE NULL END,
                    waiting_external_since = NULL,
                    waiting_external_note = NULL,
                    waiting_external_baseline_updated_at = NULL,
                    quota_wait_until = CASE WHEN ?2 = 'waiting_quota' THEN quota_wait_until ELSE NULL END,
                    overall_progress = ?4,
                    status_summary = ?5,
                    updated_at = ?6
                 WHERE id = ?1",
                params![
                    id,
                    status.as_str(),
                    current_stage,
                    overall_progress.clamp(0, 100),
                    status_summary,
                    now
                ],
            )?;
        }
        imports::queue_sheet_status(&conn, id, status)?;
        drop(conn);
        self.get_work_item(id)
    }

    pub fn update_work_item_progress(
        &self,
        id: &str,
        overall_progress: i32,
        status_summary: &str,
    ) -> StoreResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET overall_progress = ?2, status_summary = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, overall_progress.clamp(0, 100), status_summary, now],
        )?;
        Ok(())
    }

    pub fn update_work_item_worktree(
        &self,
        id: &str,
        worktree_path: &str,
        branch_name: &str,
        base_commit_sha: Option<&str>,
        head_commit_sha: Option<&str>,
    ) -> StoreResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET
                worktree_path = ?2,
                branch_name = ?3,
                base_commit_sha = COALESCE(?4, base_commit_sha),
                head_commit_sha = COALESCE(?5, head_commit_sha),
                updated_at = ?6
             WHERE id = ?1",
            params![
                id,
                worktree_path,
                branch_name,
                base_commit_sha,
                head_commit_sha,
                now
            ],
        )?;
        Ok(())
    }

    pub fn update_work_item_head_sha(&self, id: &str, head_commit_sha: &str) -> StoreResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET head_commit_sha = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, head_commit_sha, now],
        )?;
        Ok(())
    }

    /// Clears `worktree_path` and/or `branch_name` after workspace cleanup and optionally refreshes
    /// `status_summary`.
    pub fn clear_work_item_workspace_refs(
        &self,
        id: &str,
        clear_worktree: bool,
        clear_branch: bool,
        status_summary: Option<&str>,
    ) -> StoreResult<WorkItem> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET
                worktree_path = CASE WHEN ?2 = 1 THEN NULL ELSE worktree_path END,
                branch_name = CASE WHEN ?3 = 1 THEN NULL ELSE branch_name END,
                status_summary = COALESCE(?4, status_summary),
                updated_at = ?5
             WHERE id = ?1",
            params![
                id,
                if clear_worktree { 1 } else { 0 },
                if clear_branch { 1 } else { 0 },
                status_summary,
                now
            ],
        )?;
        drop(conn);
        self.get_work_item(id)
    }

    pub fn increment_fix_loop_count(&self, id: &str) -> StoreResult<i32> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET fix_loop_count = fix_loop_count + 1, updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        let count: i32 = conn.query_row(
            "SELECT fix_loop_count FROM work_items WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        Ok(count)
    }

    pub fn update_work_item_delivery(
        &self,
        id: &str,
        status: WorkItemStatus,
        pr_url: Option<&str>,
        pr_number: Option<i64>,
        summary: &str,
    ) -> StoreResult<WorkItem> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET
                status = ?2,
                pr_url = COALESCE(?3, pr_url),
                pr_number = COALESCE(?4, pr_number),
                status_summary = ?5,
                overall_progress = CASE WHEN ?2 IN ('delivered', 'completed') THEN 100 ELSE overall_progress END,
                updated_at = ?6
             WHERE id = ?1",
            params![id, status.as_str(), pr_url, pr_number, summary, now],
        )?;
        imports::queue_sheet_status(&conn, id, status)?;
        drop(conn);
        self.get_work_item(id)
    }

    pub fn add_work_item_usage(
        &self,
        id: &str,
        input_tokens: i64,
        output_tokens: i64,
        cost_usd: f64,
    ) -> StoreResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET
                total_input_tokens = total_input_tokens + ?2,
                total_output_tokens = total_output_tokens + ?3,
                total_cost_usd = total_cost_usd + ?4,
                updated_at = ?5
             WHERE id = ?1",
            params![id, input_tokens, output_tokens, cost_usd, now],
        )?;
        Ok(())
    }

    /// Re-queues a running work item that was interrupted by a daemon restart (distinct from
    /// manual `paused_by_user`), closing any active `running` stage runs as `interrupted` while
    /// preserving the interrupted stage so the pipeline resumes cleanly from that stage.
    pub fn requeue_interrupted_work_item(
        &self,
        id: &str,
        scheduler_paused: bool,
    ) -> StoreResult<WorkItem> {
        let item = self.get_work_item(id)?;
        if !item.status.is_running() {
            return Err(StoreError::Conflict(format!(
                "work item {} in status '{}' is not running and cannot be recovered as interrupted",
                id,
                item.status.as_str()
            )));
        }

        let resume_stage = item
            .current_stage
            .clone()
            .or_else(|| {
                item.status
                    .stage_for_status()
                    .map(|s| s.as_str().to_string())
            })
            .or_else(|| item.paused_from_stage.clone());
        let stage_label = resume_stage
            .as_deref()
            .and_then(StageKind::from_db_str)
            .map(|s| s.display_name().to_string())
            .unwrap_or_else(|| "准备环境".to_string());
        let summary = if scheduler_paused {
            format!(
                "守护进程重启中断（{stage_label}），已重新入队等待全局调度恢复后继续"
            )
        } else {
            format!("守护进程重启，已自动重新入队并从 {stage_label} 阶段继续执行")
        };
        let now = Utc::now().to_rfc3339();

        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE stage_runs SET
                status = 'interrupted',
                current_step = '守护进程重启中断',
                error_message = COALESCE(error_message, 'Interrupted by daemon restart'),
                finished_at = COALESCE(finished_at, ?2)
             WHERE work_item_id = ?1 AND status = 'running'",
            params![id, now],
        )?;
        tx.execute(
            "UPDATE work_items SET
                status = 'queued',
                current_stage = ?2,
                paused_from_stage = ?2,
                paused_at = NULL,
                status_summary = ?3,
                updated_at = ?4
             WHERE id = ?1",
            params![id, resume_stage, summary, now],
        )?;
        tx.commit()?;
        drop(conn);
        self.get_work_item(id)
    }

    /// Closes any orphaned `running` stage runs left behind by a previous daemon process
    /// (for example on tasks already paused before restart or crashed mid-run).
    pub fn mark_running_stage_runs_interrupted(
        &self,
        work_item_id: Option<&str>,
        reason: &str,
    ) -> StoreResult<usize> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        let updated = match work_item_id {
            Some(id) => conn.execute(
                "UPDATE stage_runs SET
                    status = 'interrupted',
                    current_step = '守护进程重启中断',
                    error_message = COALESCE(error_message, ?2),
                    finished_at = COALESCE(finished_at, ?3)
                 WHERE work_item_id = ?1 AND status = 'running'",
                params![id, reason, now],
            )?,
            None => conn.execute(
                "UPDATE stage_runs SET
                    status = 'interrupted',
                    current_step = '守护进程重启中断',
                    error_message = COALESCE(error_message, ?1),
                    finished_at = COALESCE(finished_at, ?2)
                 WHERE status = 'running'",
                params![reason, now],
            )?,
        };
        Ok(updated)
    }

    /// Marks a single work item as `paused_by_user`, preserving all records and remembering
    /// `paused_from_stage`. Explicitly rejects `paused_for_decision` with `StoreError::Conflict`.
    pub fn mark_work_item_paused_by_user(&self, id: &str) -> StoreResult<WorkItem> {
        let item = self.get_work_item(id)?;
        item.status
            .can_manual_pause()
            .map_err(|msg| StoreError::Conflict(msg.to_string()))?;

        let paused_from = item
            .current_stage
            .clone()
            .or_else(|| {
                item.status
                    .stage_for_status()
                    .map(|s| s.as_str().to_string())
            })
            .or_else(|| item.paused_from_stage.clone());
        let now = Utc::now().to_rfc3339();

        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET
                status = 'paused_by_user',
                paused_from_stage = ?2,
                paused_at = ?3,
                quota_wait_until = NULL,
                status_summary = '已手动暂停，可随时从中断阶段恢复',
                updated_at = ?3
             WHERE id = ?1",
            params![id, paused_from, now],
        )?;
        drop(conn);
        self.get_work_item(id)
    }

    /// Marks a single `paused_by_user`, `waiting_external`, or `waiting_quota` work item back to
    /// `queued` to continue from `paused_from_stage`. Explicitly rejects `paused_for_decision`
    /// with `StoreError::Conflict`.
    pub fn mark_work_item_resumed_by_user(&self, id: &str) -> StoreResult<WorkItem> {
        let item = self.get_work_item(id)?;
        item.status
            .can_manual_resume()
            .map_err(|msg| StoreError::Conflict(msg.to_string()))?;

        let resume_stage = item
            .paused_from_stage
            .clone()
            .or(item.current_stage.clone());
        let now = Utc::now().to_rfc3339();
        let summary = if item.status == WorkItemStatus::WaitingExternal {
            "已手动恢复等待外部回复的任务，重新排队执行"
        } else if item.status == WorkItemStatus::WaitingQuota {
            "已手动唤醒等待限额的任务，重新排队执行"
        } else {
            "已恢复排队，将从中断阶段继续执行"
        };

        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET
                status = 'queued',
                current_stage = ?2,
                paused_at = NULL,
                waiting_external_since = NULL,
                waiting_external_note = NULL,
                waiting_external_baseline_updated_at = NULL,
                quota_wait_until = NULL,
                status_summary = ?3,
                updated_at = ?4
             WHERE id = ?1",
            params![id, resume_stage, summary, now],
        )?;
        drop(conn);
        self.get_work_item(id)
    }

    /// Suspends a work item in `waiting_quota` when all configured Agent candidates for the
    /// current stage are in rate-limit cooldown. The background scheduler automatically wakes it
    /// once `wait_until` arrives or a candidate cooldown is cleared.
    pub fn mark_work_item_waiting_quota(
        &self,
        id: &str,
        stage: Option<&str>,
        overall_progress: i32,
        wait_until: DateTime<Utc>,
        summary: &str,
    ) -> StoreResult<WorkItem> {
        let item = self.get_work_item(id)?;
        let resume_stage = stage
            .map(str::to_string)
            .or(item.current_stage.clone())
            .or(item.paused_from_stage.clone());
        let now = Utc::now().to_rfc3339();
        let wait_until_str = wait_until.to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET
                status = 'waiting_quota',
                current_stage = ?2,
                paused_from_stage = ?2,
                paused_at = NULL,
                waiting_external_since = NULL,
                waiting_external_note = NULL,
                waiting_external_baseline_updated_at = NULL,
                quota_wait_until = ?3,
                overall_progress = ?4,
                status_summary = ?5,
                updated_at = ?6
             WHERE id = ?1",
            params![
                id,
                resume_stage,
                wait_until_str,
                overall_progress.clamp(0, 100),
                summary,
                now
            ],
        )?;
        drop(conn);
        self.get_work_item(id)
    }

    pub fn list_waiting_quota_work_items(&self) -> StoreResult<Vec<WorkItem>> {
        let conn = self.lock();
        let sql = format!(
            "SELECT {WORK_ITEM_SELECT_COLUMNS}
             FROM work_items
             WHERE status = 'waiting_quota' AND archived_at IS NULL
             ORDER BY COALESCE(quota_wait_until, updated_at) ASC, created_at ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], map_work_item_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Transitions a `waiting_quota` work item back to `queued` preserving `current_stage` /
    /// `paused_from_stage`. Returns `Ok(None)` if the item is no longer in `waiting_quota`
    /// (for example if the user concurrently paused or cancelled it).
    pub fn wake_waiting_quota_work_item(
        &self,
        id: &str,
        summary: &str,
    ) -> StoreResult<Option<WorkItem>> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE work_items SET
                status = 'queued',
                current_stage = COALESCE(paused_from_stage, current_stage),
                quota_wait_until = NULL,
                status_summary = ?2,
                updated_at = ?3
             WHERE id = ?1 AND status = 'waiting_quota'",
            params![id, summary, now],
        )?;
        drop(conn);
        if changed == 0 {
            Ok(None)
        } else {
            self.get_work_item(id).map(Some)
        }
    }

    /// Suspends a work item in `waiting_external` state, dismissing any currently open blockers
    /// so they do not pollute the decision queue or future `user_decisions` prompts, and recording
    /// the baseline external timestamp for automatic wake-up when new GitHub updates arrive.
    pub fn mark_work_item_waiting_external(
        &self,
        id: &str,
        resume_stage: Option<&str>,
        note: &str,
        baseline_updated_at: &str,
        summary: &str,
    ) -> StoreResult<WorkItem> {
        let item = self.get_work_item(id)?;
        let stage = resume_stage
            .map(str::to_string)
            .or(item.current_stage.clone())
            .or(item.paused_from_stage.clone())
            .or_else(|| Some(StageKind::Analysis.as_str().to_string()));
        let now = Utc::now().to_rfc3339();
        let dismiss_note = format!("已挂起等待外部回复：{note}");

        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE decision_blockers SET
                status = 'dismissed',
                custom_instruction = COALESCE(custom_instruction, ?2),
                resolved_at = ?3
             WHERE work_item_id = ?1 AND status = 'open'",
            params![id, dismiss_note, now],
        )?;
        tx.execute(
            "UPDATE work_items SET
                status = 'waiting_external',
                current_stage = ?2,
                paused_from_stage = ?2,
                paused_at = ?3,
                waiting_external_since = ?3,
                waiting_external_note = ?4,
                waiting_external_baseline_updated_at = ?5,
                quota_wait_until = NULL,
                open_blocker_count = 0,
                status_summary = ?6,
                updated_at = ?3
             WHERE id = ?1",
            params![id, stage, now, note, baseline_updated_at, summary],
        )?;
        tx.commit()?;
        drop(conn);
        self.get_work_item(id)
    }

    pub fn update_waiting_external_baseline(
        &self,
        id: &str,
        baseline_updated_at: &str,
        status_summary: Option<&str>,
    ) -> StoreResult<WorkItem> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        if let Some(summary) = status_summary {
            conn.execute(
                "UPDATE work_items SET
                    waiting_external_baseline_updated_at = ?2,
                    status_summary = ?3,
                    updated_at = ?4
                 WHERE id = ?1",
                params![id, baseline_updated_at, summary, now],
            )?;
        } else {
            conn.execute(
                "UPDATE work_items SET
                    waiting_external_baseline_updated_at = ?2,
                    updated_at = ?3
                 WHERE id = ?1",
                params![id, baseline_updated_at, now],
            )?;
        }
        drop(conn);
        self.get_work_item(id)
    }

    /// Cancels a work item while strictly retaining ALL DB rows, logs, worktree, and resume commands.
    pub fn mark_work_item_cancelled(&self, id: &str) -> StoreResult<WorkItem> {
        let item = self.get_work_item(id)?;
        if !item.status.can_cancel() {
            return Err(StoreError::Conflict(format!(
                "work item {} in status '{}' cannot be cancelled",
                id,
                item.status.as_str()
            )));
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET
                status = 'cancelled',
                cancelled_at = ?2,
                waiting_external_since = NULL,
                waiting_external_note = NULL,
                waiting_external_baseline_updated_at = NULL,
                quota_wait_until = NULL,
                status_summary = '已取消（历史记录、日志、Worktree 与终端恢复命令已完整保留）',
                updated_at = ?2
             WHERE id = ?1",
            params![id, now],
        )?;
        drop(conn);
        self.get_work_item(id)
    }

    /// Re-queues a cancelled / failed / awaiting_approval / completed / waiting_external item for retry.
    pub fn mark_work_item_retry(
        &self,
        id: &str,
        start_stage: Option<&str>,
        summary: &str,
    ) -> StoreResult<WorkItem> {
        let _ = self.get_work_item(id)?;
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET
                status = 'queued',
                current_stage = ?2,
                paused_from_stage = ?2,
                paused_at = NULL,
                cancelled_at = NULL,
                archived_at = NULL,
                waiting_external_since = NULL,
                waiting_external_note = NULL,
                waiting_external_baseline_updated_at = NULL,
                quota_wait_until = NULL,
                status_summary = ?3,
                updated_at = ?4
             WHERE id = ?1",
            params![id, start_stage, summary, now],
        )?;
        drop(conn);
        self.get_work_item(id)
    }

    /// Archives a completed or delivered work item so it moves into the archive list
    /// and no longer appears in the console task list.
    pub fn mark_work_item_archived(&self, id: &str) -> StoreResult<WorkItem> {
        let item = self.get_work_item(id)?;
        if !item.status.can_archive() {
            return Err(StoreError::Conflict(format!(
                "仅已处理完成的任务支持归档（当前状态：{}）",
                item.status.as_str()
            )));
        }
        if item.archived_at.is_some() {
            return Ok(item);
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET archived_at = ?2, updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        drop(conn);
        self.get_work_item(id)
    }

    /// Unarchives an archived work item, returning it to the console task list while keeping
    /// its completion status (`completed` / `delivered`) intact.
    pub fn mark_work_item_unarchived(&self, id: &str) -> StoreResult<WorkItem> {
        let item = self.get_work_item(id)?;
        if item.archived_at.is_none() {
            return Ok(item);
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE work_items SET archived_at = NULL, updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        drop(conn);
        self.get_work_item(id)
    }

    /// Archives multiple completed/delivered work items in a single transaction.
    /// Returns `(archived_items, skipped_ids, not_found_ids)`.
    pub fn archive_work_items(
        &self,
        ids: &[String],
    ) -> StoreResult<(Vec<WorkItem>, Vec<String>, Vec<String>)> {
        let mut unique_ids = Vec::new();
        for raw in ids {
            let id = raw.trim();
            if !id.is_empty() && !unique_ids.iter().any(|existing: &String| existing == id) {
                unique_ids.push(id.to_string());
            }
        }
        if unique_ids.is_empty() {
            return Err(StoreError::InvalidArgument(
                "at least one work item id is required".to_string(),
            ));
        }

        let now = Utc::now().to_rfc3339();
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let select_sql = format!("SELECT {WORK_ITEM_SELECT_COLUMNS} FROM work_items WHERE id = ?1");
        let mut archived_items = Vec::new();
        let mut skipped_ids = Vec::new();
        let mut not_found_ids = Vec::new();

        for id in unique_ids {
            let existing = tx
                .query_row(&select_sql, params![id], map_work_item_row)
                .optional()?;
            match existing {
                None => not_found_ids.push(id),
                Some(item) if !item.status.can_archive() || item.archived_at.is_some() => {
                    skipped_ids.push(id);
                }
                Some(_) => {
                    tx.execute(
                        "UPDATE work_items SET archived_at = ?2, updated_at = ?2 WHERE id = ?1",
                        params![id, now],
                    )?;
                    let updated = tx.query_row(&select_sql, params![id], map_work_item_row)?;
                    archived_items.push(updated);
                }
            }
        }

        tx.commit()?;
        Ok((archived_items, skipped_ids, not_found_ids))
    }

    /// Unarchives multiple archived work items in a single transaction.
    /// Returns `(unarchived_items, skipped_ids, not_found_ids)`.
    pub fn unarchive_work_items(
        &self,
        ids: &[String],
    ) -> StoreResult<(Vec<WorkItem>, Vec<String>, Vec<String>)> {
        let mut unique_ids = Vec::new();
        for raw in ids {
            let id = raw.trim();
            if !id.is_empty() && !unique_ids.iter().any(|existing: &String| existing == id) {
                unique_ids.push(id.to_string());
            }
        }
        if unique_ids.is_empty() {
            return Err(StoreError::InvalidArgument(
                "at least one work item id is required".to_string(),
            ));
        }

        let now = Utc::now().to_rfc3339();
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let select_sql = format!("SELECT {WORK_ITEM_SELECT_COLUMNS} FROM work_items WHERE id = ?1");
        let mut unarchived_items = Vec::new();
        let mut skipped_ids = Vec::new();
        let mut not_found_ids = Vec::new();

        for id in unique_ids {
            let existing = tx
                .query_row(&select_sql, params![id], map_work_item_row)
                .optional()?;
            match existing {
                None => not_found_ids.push(id),
                Some(item) if item.archived_at.is_none() => {
                    skipped_ids.push(id);
                }
                Some(_) => {
                    tx.execute(
                        "UPDATE work_items SET archived_at = NULL, updated_at = ?2 WHERE id = ?1",
                        params![id, now],
                    )?;
                    let updated = tx.query_row(&select_sql, params![id], map_work_item_row)?;
                    unarchived_items.push(updated);
                }
            }
        }

        tx.commit()?;
        Ok((unarchived_items, skipped_ids, not_found_ids))
    }

    /// Global Pause All: sets `scheduler_paused = true`, pauses all pausable work items,
    /// and skips all `paused_for_decision` items without touching them.
    pub fn pause_all_work_items(&self) -> StoreResult<BatchActionResult> {
        self.set_scheduler_paused(true)?;
        let items = self.list_work_items(&WorkItemFilter::default())?;
        let mut affected_ids = Vec::new();
        let mut skipped_decision_ids = Vec::new();

        for item in items {
            if item.status.is_paused_for_decision() {
                skipped_decision_ids.push(item.id);
            } else if item.status.is_pausable() {
                let _ = self.mark_work_item_paused_by_user(&item.id)?;
                affected_ids.push(item.id);
            }
        }

        Ok(BatchActionResult {
            affected_ids,
            skipped_decision_ids,
            scheduler_paused: true,
        })
    }

    /// Global Resume All: sets `scheduler_paused = false`, resumes all `paused_by_user` items,
    /// and skips all `paused_for_decision` items so blockers are never bypassed.
    pub fn resume_all_work_items(&self) -> StoreResult<BatchActionResult> {
        self.set_scheduler_paused(false)?;
        let items = self.list_work_items(&WorkItemFilter::default())?;
        let mut affected_ids = Vec::new();
        let mut skipped_decision_ids = Vec::new();

        for item in items {
            if item.status.is_paused_for_decision() {
                skipped_decision_ids.push(item.id);
            } else if item.status == WorkItemStatus::PausedByUser {
                let _ = self.mark_work_item_resumed_by_user(&item.id)?;
                affected_ids.push(item.id);
            }
        }

        Ok(BatchActionResult {
            affected_ids,
            skipped_decision_ids,
            scheduler_paused: false,
        })
    }

    /// Cancels all active/queued/paused/paused_for_decision items without deleting any records.
    pub fn cancel_all_work_items(&self) -> StoreResult<BatchActionResult> {
        let items = self.list_work_items(&WorkItemFilter::default())?;
        let scheduler_paused = self.is_scheduler_paused()?;
        let mut affected_ids = Vec::new();

        for item in items {
            if item.status.can_cancel() {
                let _ = self.mark_work_item_cancelled(&item.id)?;
                affected_ids.push(item.id);
            }
        }

        Ok(BatchActionResult {
            affected_ids,
            skipped_decision_ids: vec![],
            scheduler_paused,
        })
    }

    /// Permanently deletes a single work item and cascades deletion of its stage runs,
    /// decision blockers, and progress checkpoints. Returns the deleted item snapshot.
    pub fn delete_work_item(&self, id: &str) -> StoreResult<WorkItem> {
        let item = self.get_work_item(id)?;
        let conn = self.lock();
        let deleted = conn.execute("DELETE FROM work_items WHERE id = ?1", params![id])?;
        if deleted == 0 {
            return Err(StoreError::NotFound(format!("work item {id}")));
        }
        Ok(item)
    }

    /// Permanently deletes multiple work items in a single SQLite transaction, cascading
    /// child stage_runs/blockers/checkpoints. Returns `(deleted_items, not_found_ids)`.
    pub fn delete_work_items(&self, ids: &[String]) -> StoreResult<(Vec<WorkItem>, Vec<String>)> {
        let mut unique_ids = Vec::new();
        for raw in ids {
            let id = raw.trim();
            if !id.is_empty() && !unique_ids.iter().any(|existing: &String| existing == id) {
                unique_ids.push(id.to_string());
            }
        }
        if unique_ids.is_empty() {
            return Err(StoreError::InvalidArgument(
                "at least one work item id is required".to_string(),
            ));
        }

        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let mut deleted_items = Vec::new();
        let mut not_found_ids = Vec::new();

        let select_sql = format!("SELECT {WORK_ITEM_SELECT_COLUMNS} FROM work_items WHERE id = ?1");
        for id in unique_ids {
            let existing = tx
                .query_row(&select_sql, params![id], map_work_item_row)
                .optional()?;

            if let Some(item) = existing {
                tx.execute("DELETE FROM work_items WHERE id = ?1", params![id])?;
                deleted_items.push(item);
            } else {
                not_found_ids.push(id);
            }
        }

        tx.commit()?;
        Ok((deleted_items, not_found_ids))
    }

    // --- Stage Runs ---

    pub fn next_stage_attempt(&self, work_item_id: &str, stage: StageKind) -> StoreResult<i32> {
        let conn = self.lock();
        let max_attempt: i32 = conn.query_row(
            "SELECT COALESCE(MAX(attempt), 0) FROM stage_runs WHERE work_item_id = ?1 AND stage = ?2",
            params![work_item_id, stage.as_str()],
            |r| r.get(0),
        )?;
        Ok(max_attempt + 1)
    }

    pub fn create_stage_run(&self, req: NewStageRun) -> StoreResult<StageRun> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO stage_runs (
                id, work_item_id, stage, attempt, agent_kind, model, thinking_level,
                permission_mode, status, stage_progress, current_step, session_id,
                resume_command, cli_command_redacted, pid, exit_code, input_tokens,
                output_tokens, cost_usd, handoff_json, artifact_dir, error_message,
                rate_limited, started_at, finished_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'running', 0, '启动中', NULL, NULL, ?9, NULL, NULL, 0, 0, 0.0, NULL, ?10, NULL, 0, ?11, NULL)",
            params![
                req.id,
                req.work_item_id,
                req.stage.as_str(),
                req.attempt,
                req.agent_kind.as_db_str(),
                req.model,
                req.thinking_level.as_str(),
                req.permission_mode.as_str(),
                req.cli_command_redacted,
                req.artifact_dir,
                now,
            ],
        )?;
        drop(conn);
        self.get_stage_run(&req.id)
    }

    pub fn get_stage_run(&self, run_id: &str) -> StoreResult<StageRun> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, work_item_id, stage, attempt, agent_kind, model, thinking_level,
                    permission_mode, status, stage_progress, current_step, session_id,
                    resume_command, cli_command_redacted, pid, exit_code, input_tokens,
                    output_tokens, cost_usd, handoff_json, artifact_dir, error_message,
                    rate_limited, started_at, finished_at
             FROM stage_runs WHERE id = ?1",
            params![run_id],
            map_stage_run_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("stage run {run_id}")))
    }

    pub fn list_stage_runs(&self, work_item_id: &str) -> StoreResult<Vec<StageRun>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, work_item_id, stage, attempt, agent_kind, model, thinking_level,
                    permission_mode, status, stage_progress, current_step, session_id,
                    resume_command, cli_command_redacted, pid, exit_code, input_tokens,
                    output_tokens, cost_usd, handoff_json, artifact_dir, error_message,
                    rate_limited, started_at, finished_at
             FROM stage_runs WHERE work_item_id = ?1 ORDER BY started_at ASC",
        )?;
        let rows = stmt.query_map(params![work_item_id], map_stage_run_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Per-stage time of each given work item, keyed by work item ID and ordered by when the
    /// stage first ran. Items that never ran are absent.
    pub fn list_stage_timings(
        &self,
        work_item_ids: &[&str],
    ) -> StoreResult<HashMap<String, Vec<StageTiming>>> {
        let ids_json = serde_json::to_string(work_item_ids)?;
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT work_item_id, stage, started_at, finished_at
             FROM stage_runs
             WHERE work_item_id IN (SELECT value FROM json_each(?1))
             ORDER BY work_item_id, started_at ASC",
        )?;
        let mut rows = stmt.query(params![ids_json])?;
        let mut out: HashMap<String, Vec<StageTiming>> = HashMap::new();
        while let Some(r) = rows.next()? {
            let Some(stage) = StageKind::from_db_str(&r.get::<_, String>(1)?) else {
                continue;
            };
            let started_at = parse_dt(&r.get::<_, String>(2)?);
            let finished_at = parse_opt_dt(r.get(3)?);
            let timings = out.entry(r.get(0)?).or_default();
            let idx = timings
                .iter()
                .position(|t| t.stage == stage)
                .unwrap_or_else(|| {
                    timings.push(StageTiming {
                        stage,
                        runs: 0,
                        finished_ms: 0,
                        running_since: None,
                    });
                    timings.len() - 1
                });
            let timing = &mut timings[idx];
            timing.runs += 1;
            match finished_at {
                Some(end) => {
                    timing.finished_ms += (end - started_at).num_milliseconds().max(0);
                }
                None => timing.running_since = Some(started_at),
            }
        }
        Ok(out)
    }

    pub fn latest_succeeded_handoff(
        &self,
        work_item_id: &str,
        stage: StageKind,
    ) -> StoreResult<Option<Value>> {
        let conn = self.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT handoff_json FROM stage_runs
                 WHERE work_item_id = ?1 AND stage = ?2 AND handoff_json IS NOT NULL
                   AND status IN ('succeeded', 'paused_with_blockers')
                 ORDER BY started_at DESC LIMIT 1",
                params![work_item_id, stage.as_str()],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        match raw {
            Some(s) => Ok(Some(serde_json::from_str(&s)?)),
            None => Ok(None),
        }
    }

    pub fn update_stage_run_pid(&self, run_id: &str, pid: i64) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE stage_runs SET pid = ?2 WHERE id = ?1",
            params![run_id, pid],
        )?;
        Ok(())
    }

    /// Immediately persists captured `session_id` and `resume_command` on the stage run AND
    /// updates `work_items.latest_*` for instant dashboard rendering.
    pub fn update_stage_run_session(
        &self,
        run_id: &str,
        work_item_id: &str,
        agent_kind: &AgentKind,
        session_id: &str,
        resume_command: &str,
    ) -> StoreResult<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "UPDATE stage_runs SET session_id = ?2, resume_command = ?3 WHERE id = ?1",
            params![run_id, session_id, resume_command],
        )?;
        conn.execute(
            "UPDATE work_items SET
                latest_agent = ?2,
                latest_session_id = ?3,
                latest_resume_command = ?4,
                updated_at = ?5
             WHERE id = ?1",
            params![
                work_item_id,
                agent_kind.as_db_str(),
                session_id,
                resume_command,
                now
            ],
        )?;
        Ok(())
    }

    pub fn update_stage_run_progress(
        &self,
        run_id: &str,
        progress: i32,
        step: &str,
    ) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE stage_runs SET stage_progress = ?2, current_step = ?3 WHERE id = ?1",
            params![run_id, progress.clamp(0, 100), step],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_stage_run(
        &self,
        run_id: &str,
        status: StageRunStatus,
        stage_progress: i32,
        current_step: &str,
        exit_code: Option<i32>,
        input_tokens: i64,
        output_tokens: i64,
        cost_usd: f64,
        handoff_json: Option<&Value>,
        error_message: Option<&str>,
    ) -> StoreResult<StageRun> {
        let now = Utc::now().to_rfc3339();
        let handoff_str = handoff_json.map(serde_json::to_string).transpose()?;
        let conn = self.lock();
        conn.execute(
            "UPDATE stage_runs SET
                status = ?2,
                stage_progress = ?3,
                current_step = ?4,
                exit_code = ?5,
                input_tokens = ?6,
                output_tokens = ?7,
                cost_usd = ?8,
                handoff_json = COALESCE(?9, handoff_json),
                error_message = ?10,
                finished_at = ?11
             WHERE id = ?1",
            params![
                run_id,
                status.as_str(),
                stage_progress.clamp(0, 100),
                current_step,
                exit_code,
                input_tokens,
                output_tokens,
                cost_usd,
                handoff_str,
                error_message,
                now,
            ],
        )?;
        drop(conn);
        self.get_stage_run(run_id)
    }

    pub fn mark_stage_run_rate_limited(&self, run_id: &str) -> StoreResult<StageRun> {
        let conn = self.lock();
        conn.execute(
            "UPDATE stage_runs SET rate_limited = 1 WHERE id = ?1",
            params![run_id],
        )?;
        drop(conn);
        self.get_stage_run(run_id)
    }

    // --- Agent Rate-Limit Cooldowns ---

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_agent_cooldown(
        &self,
        agent_kind: &AgentKind,
        scope: CooldownScope,
        model: Option<&str>,
        reason: &str,
        resets_at: DateTime<Utc>,
        reset_time_exact: bool,
        triggered_by_work_item_id: Option<&str>,
    ) -> StoreResult<AgentCooldown> {
        let normalized_model = match scope {
            CooldownScope::Agent => None,
            CooldownScope::Model => normalized_model_name(model),
        };
        let key = agent_cooldown_key(agent_kind, scope, normalized_model.as_deref());
        let now = Utc::now().to_rfc3339();
        let resets_str = resets_at.to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO agent_cooldowns (
                cooldown_key, agent_kind, scope, model, reason, resets_at,
                reset_time_exact, triggered_by_work_item_id, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
             ON CONFLICT(cooldown_key) DO UPDATE SET
                reason = excluded.reason,
                resets_at = CASE
                    WHEN excluded.reset_time_exact = 1 THEN excluded.resets_at
                    WHEN excluded.resets_at > agent_cooldowns.resets_at THEN excluded.resets_at
                    ELSE agent_cooldowns.resets_at
                END,
                reset_time_exact = CASE
                    WHEN excluded.reset_time_exact = 1 THEN 1
                    ELSE agent_cooldowns.reset_time_exact
                END,
                triggered_by_work_item_id = COALESCE(excluded.triggered_by_work_item_id, agent_cooldowns.triggered_by_work_item_id),
                updated_at = excluded.updated_at",
            params![
                key,
                agent_kind.as_db_str(),
                scope.as_str(),
                normalized_model,
                reason,
                resets_str,
                if reset_time_exact { 1 } else { 0 },
                triggered_by_work_item_id,
                now,
            ],
        )?;
        let out = conn.query_row(
            "SELECT cooldown_key, agent_kind, scope, model, reason, resets_at,
                    reset_time_exact, triggered_by_work_item_id, created_at, updated_at
             FROM agent_cooldowns WHERE cooldown_key = ?1",
            params![key],
            map_agent_cooldown_row,
        )?;
        Ok(out)
    }

    pub fn prune_expired_agent_cooldowns(&self, now: DateTime<Utc>) -> StoreResult<usize> {
        let now_str = now.to_rfc3339();
        let conn = self.lock();
        let deleted = conn.execute(
            "DELETE FROM agent_cooldowns WHERE resets_at <= ?1",
            params![now_str],
        )?;
        Ok(deleted)
    }

    pub fn list_active_agent_cooldowns(&self, now: DateTime<Utc>) -> StoreResult<Vec<AgentCooldown>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT cooldown_key, agent_kind, scope, model, reason, resets_at,
                    reset_time_exact, triggered_by_work_item_id, created_at, updated_at
             FROM agent_cooldowns
             ORDER BY resets_at ASC, cooldown_key ASC",
        )?;
        let rows = stmt.query_map([], map_agent_cooldown_row)?;
        let mut out = Vec::new();
        for row in rows {
            let item = row?;
            if item.is_active_at(now) {
                out.push(item);
            }
        }
        Ok(out)
    }

    pub fn delete_agent_cooldown(&self, key: &str) -> StoreResult<bool> {
        let conn = self.lock();
        let deleted = conn.execute(
            "DELETE FROM agent_cooldowns WHERE cooldown_key = ?1",
            params![key],
        )?;
        Ok(deleted > 0)
    }

    pub fn clear_all_agent_cooldowns(&self) -> StoreResult<usize> {
        let conn = self.lock();
        let deleted = conn.execute("DELETE FROM agent_cooldowns", [])?;
        Ok(deleted)
    }

    // --- Decision Blockers ---

    pub fn create_blockers(
        &self,
        work_item_id: &str,
        stage_run_id: Option<&str>,
        stage: &str,
        specs: &[BlockerSpec],
    ) -> StoreResult<Vec<DecisionBlocker>> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let conn = self.lock();
        let mut created_ids = Vec::with_capacity(specs.len());

        for (idx, spec) in specs.iter().enumerate() {
            let id = new_id();
            let local_key = if spec.id.trim().is_empty() {
                format!("blk-{}", idx + 1)
            } else {
                spec.id.clone()
            };
            let options_json = serde_json::to_string(&spec.options)?;
            conn.execute(
                "INSERT INTO decision_blockers (
                    id, work_item_id, stage_run_id, stage, local_key, category,
                    severity, title, context, impact, resume_target, options_json,
                    recommended_option_id, recommendation_reason, status,
                    selected_option_id, custom_instruction, resolved_at, created_at, brief
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 'open', NULL, NULL, NULL, ?15, ?16)",
                params![
                    id,
                    work_item_id,
                    stage_run_id,
                    stage,
                    local_key,
                    spec.category.as_str(),
                    spec.severity.as_str(),
                    spec.title,
                    spec.context,
                    spec.impact,
                    spec.resume_target.as_str(),
                    options_json,
                    spec.recommended_option_id,
                    spec.recommendation_reason,
                    now_str,
                    spec.brief,
                ],
            )?;
            created_ids.push(id);
        }

        // Sync open_blocker_count on work_items
        conn.execute(
            "UPDATE work_items SET
                open_blocker_count = (SELECT COUNT(*) FROM decision_blockers WHERE work_item_id = ?1 AND status = 'open'),
                updated_at = ?2
             WHERE id = ?1",
            params![work_item_id, now_str],
        )?;
        drop(conn);

        let all = self.list_blockers(work_item_id, false)?;
        Ok(all
            .into_iter()
            .filter(|b| created_ids.contains(&b.id))
            .collect())
    }

    pub fn list_blockers(
        &self,
        work_item_id: &str,
        only_open: bool,
    ) -> StoreResult<Vec<DecisionBlocker>> {
        let conn = self.lock();
        let sql = if only_open {
            "SELECT id, work_item_id, stage_run_id, stage, local_key, category, severity,
                    title, context, impact, resume_target, options_json,
                    recommended_option_id, recommendation_reason, status,
                    selected_option_id, custom_instruction, resolved_at, created_at, brief
             FROM decision_blockers
             WHERE work_item_id = ?1 AND status = 'open'
             ORDER BY created_at ASC"
        } else {
            "SELECT id, work_item_id, stage_run_id, stage, local_key, category, severity,
                    title, context, impact, resume_target, options_json,
                    recommended_option_id, recommendation_reason, status,
                    selected_option_id, custom_instruction, resolved_at, created_at, brief
             FROM decision_blockers
             WHERE work_item_id = ?1
             ORDER BY created_at ASC"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params![work_item_id], map_blocker_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn resolve_blockers(
        &self,
        work_item_id: &str,
        decisions: &[BlockerDecisionInput],
    ) -> StoreResult<Vec<DecisionBlocker>> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock();
        for dec in decisions {
            if dec.selected_option_id.is_none()
                && dec
                    .custom_instruction
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
            {
                return Err(StoreError::InvalidArgument(format!(
                    "decision for blocker {} must specify selected_option_id or custom_instruction",
                    dec.blocker_id
                )));
            }
            let selected = dec
                .selected_option_id
                .clone()
                .unwrap_or_else(|| "__custom__".to_string());
            let updated = conn.execute(
                "UPDATE decision_blockers SET
                    status = 'resolved',
                    selected_option_id = ?3,
                    custom_instruction = ?4,
                    resolved_at = ?5
                 WHERE id = ?1 AND work_item_id = ?2",
                params![
                    dec.blocker_id,
                    work_item_id,
                    selected,
                    dec.custom_instruction,
                    now
                ],
            )?;
            if updated == 0 {
                return Err(StoreError::NotFound(format!(
                    "blocker {} for work item {}",
                    dec.blocker_id, work_item_id
                )));
            }
        }

        conn.execute(
            "UPDATE work_items SET
                open_blocker_count = (SELECT COUNT(*) FROM decision_blockers WHERE work_item_id = ?1 AND status = 'open'),
                updated_at = ?2
             WHERE id = ?1",
            params![work_item_id, now],
        )?;
        drop(conn);
        self.list_blockers(work_item_id, false)
    }

    // --- Progress Checkpoints ---

    #[allow(clippy::too_many_arguments)]
    pub fn add_checkpoint(
        &self,
        work_item_id: &str,
        stage_run_id: Option<&str>,
        source: CheckpointSource,
        kind: CheckpointKind,
        percent: Option<i32>,
        title: &str,
        detail: Option<&str>,
    ) -> StoreResult<ProgressCheckpoint> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO progress_checkpoints (
                work_item_id, stage_run_id, source, kind, percent, title, detail, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                work_item_id,
                stage_run_id,
                source.as_str(),
                kind.as_str(),
                percent,
                title,
                detail,
                now_str,
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(ProgressCheckpoint {
            id,
            work_item_id: work_item_id.to_string(),
            stage_run_id: stage_run_id.map(str::to_string),
            source,
            kind,
            percent,
            title: title.to_string(),
            detail: detail.map(str::to_string),
            created_at: now,
        })
    }

    pub fn list_checkpoints(&self, work_item_id: &str) -> StoreResult<Vec<ProgressCheckpoint>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, work_item_id, stage_run_id, source, kind, percent, title, detail, created_at
             FROM progress_checkpoints
             WHERE work_item_id = ?1
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![work_item_id], |r| {
            let created_str: String = r.get(8)?;
            Ok(ProgressCheckpoint {
                id: r.get(0)?,
                work_item_id: r.get(1)?,
                stage_run_id: r.get(2)?,
                source: CheckpointSource::from_db_str(&r.get::<_, String>(3)?),
                kind: CheckpointKind::from_db_str(&r.get::<_, String>(4)?),
                percent: r.get(5)?,
                title: r.get(6)?,
                detail: r.get(7)?,
                created_at: parse_dt(&created_str),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // --- Notifications ---

    pub fn create_notification(&self, input: NewNotification) -> StoreResult<Notification> {
        let id = new_id();
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO notifications (
                id, kind, severity, title, body, work_item_id, repo_id,
                repo_full_name, work_item_ref, work_item_title, stage, read_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, ?12)",
            params![
                id,
                input.kind.as_str(),
                input.severity.as_str(),
                input.title,
                input.body,
                input.work_item_id,
                input.repo_id,
                input.repo_full_name,
                input.work_item_ref,
                input.work_item_title,
                input.stage,
                now_str,
            ],
        )?;
        // Prune oldest notifications beyond cap to keep DB compact
        conn.execute(
            "DELETE FROM notifications
             WHERE id NOT IN (
                SELECT id FROM notifications ORDER BY created_at DESC, id DESC LIMIT ?1
             )",
            params![MAX_STORED_NOTIFICATIONS],
        )?;
        Ok(Notification {
            id,
            kind: input.kind,
            severity: input.severity,
            title: input.title,
            body: input.body,
            work_item_id: input.work_item_id,
            repo_id: input.repo_id,
            repo_full_name: input.repo_full_name,
            work_item_ref: input.work_item_ref,
            work_item_title: input.work_item_title,
            stage: input.stage,
            read_at: None,
            created_at: now,
        })
    }

    pub fn get_notification(&self, id: &str) -> StoreResult<Notification> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, kind, severity, title, body, work_item_id, repo_id,
                    repo_full_name, work_item_ref, work_item_title, stage, read_at, created_at
             FROM notifications WHERE id = ?1",
            params![id],
            map_notification_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("notification {id}")))
    }

    pub fn list_notifications(
        &self,
        filter: &NotificationFilter,
    ) -> StoreResult<Vec<Notification>> {
        let limit = filter.limit.clamp(1, MAX_STORED_NOTIFICATIONS as usize) as i64;
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, kind, severity, title, body, work_item_id, repo_id,
                    repo_full_name, work_item_ref, work_item_title, stage, read_at, created_at
             FROM notifications
             WHERE (?1 IS NULL OR kind = ?1)
               AND (?2 = 0 OR read_at IS NULL)
             ORDER BY created_at DESC, id DESC
             LIMIT ?3",
        )?;
        let kind_str = filter.kind.map(|k| k.as_str());
        let unread_flag: i64 = if filter.unread_only { 1 } else { 0 };
        let rows = stmt.query_map(params![kind_str, unread_flag, limit], map_notification_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn count_unread_notifications(&self) -> StoreResult<usize> {
        let conn = self.lock();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM notifications WHERE read_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    pub fn mark_notification_read(&self, id: &str) -> StoreResult<Notification> {
        let now_str = Utc::now().to_rfc3339();
        let conn = self.lock();
        let updated = conn.execute(
            "UPDATE notifications SET read_at = COALESCE(read_at, ?2) WHERE id = ?1",
            params![id, now_str],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound(format!("notification {id}")));
        }
        drop(conn);
        self.get_notification(id)
    }

    pub fn mark_notification_unread(&self, id: &str) -> StoreResult<Notification> {
        let conn = self.lock();
        let updated = conn.execute(
            "UPDATE notifications SET read_at = NULL WHERE id = ?1",
            params![id],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound(format!("notification {id}")));
        }
        drop(conn);
        self.get_notification(id)
    }

    pub fn mark_all_notifications_read(
        &self,
        kind: Option<NotificationKind>,
    ) -> StoreResult<usize> {
        let now_str = Utc::now().to_rfc3339();
        let conn = self.lock();
        let updated = match kind {
            Some(k) => conn.execute(
                "UPDATE notifications SET read_at = ?1 WHERE read_at IS NULL AND kind = ?2",
                params![now_str, k.as_str()],
            )?,
            None => conn.execute(
                "UPDATE notifications SET read_at = ?1 WHERE read_at IS NULL",
                params![now_str],
            )?,
        };
        Ok(updated)
    }

    pub fn delete_notification(&self, id: &str) -> StoreResult<()> {
        let conn = self.lock();
        let deleted = conn.execute("DELETE FROM notifications WHERE id = ?1", params![id])?;
        if deleted == 0 {
            return Err(StoreError::NotFound(format!("notification {id}")));
        }
        Ok(())
    }

    pub fn clear_notifications(&self, read_only: bool) -> StoreResult<usize> {
        let conn = self.lock();
        let deleted = if read_only {
            conn.execute("DELETE FROM notifications WHERE read_at IS NOT NULL", [])?
        } else {
            conn.execute("DELETE FROM notifications", [])?
        };
        Ok(deleted)
    }
}

fn ensure_integration_cleanup_columns(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(work_item_integrations)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if !cols.iter().any(|c| c == "cleaned_at") {
        conn.execute(
            "ALTER TABLE work_item_integrations ADD COLUMN cleaned_at TEXT",
            [],
        )?;
    }
    if !cols.iter().any(|c| c == "cleanup_summary") {
        conn.execute(
            "ALTER TABLE work_item_integrations ADD COLUMN cleanup_summary TEXT",
            [],
        )?;
    }
    if !cols.iter().any(|c| c == "squash_commits") {
        conn.execute(
            "ALTER TABLE work_item_integrations ADD COLUMN squash_commits INTEGER NOT NULL DEFAULT 1",
            [],
        )?;
    }
    Ok(())
}

fn ensure_repository_commit_conventions_column(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(repositories)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if !cols.iter().any(|c| c == "commit_conventions") {
        conn.execute(
            "ALTER TABLE repositories ADD COLUMN commit_conventions TEXT",
            [],
        )?;
    }
    Ok(())
}

fn ensure_work_item_waiting_external_columns(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(work_items)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if !cols.iter().any(|c| c == "waiting_external_since") {
        conn.execute(
            "ALTER TABLE work_items ADD COLUMN waiting_external_since TEXT",
            [],
        )?;
    }
    if !cols.iter().any(|c| c == "waiting_external_note") {
        conn.execute(
            "ALTER TABLE work_items ADD COLUMN waiting_external_note TEXT",
            [],
        )?;
    }
    if !cols
        .iter()
        .any(|c| c == "waiting_external_baseline_updated_at")
    {
        conn.execute(
            "ALTER TABLE work_items ADD COLUMN waiting_external_baseline_updated_at TEXT",
            [],
        )?;
    }
    Ok(())
}

fn ensure_work_item_archived_column(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(work_items)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if !cols.iter().any(|c| c == "archived_at") {
        conn.execute("ALTER TABLE work_items ADD COLUMN archived_at TEXT", [])?;
    }
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_work_items_archived ON work_items(archived_at, updated_at DESC)",
        [],
    )?;
    Ok(())
}

fn ensure_work_item_quota_columns(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(work_items)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if !cols.iter().any(|c| c == "quota_wait_until") {
        conn.execute("ALTER TABLE work_items ADD COLUMN quota_wait_until TEXT", [])?;
    }
    Ok(())
}

fn ensure_stage_run_rate_limit_column(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(stage_runs)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if !cols.iter().any(|c| c == "rate_limited") {
        conn.execute(
            "ALTER TABLE stage_runs ADD COLUMN rate_limited INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
}

fn ensure_blocker_brief_column(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(decision_blockers)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if !cols.iter().any(|c| c == "brief") {
        conn.execute(
            "ALTER TABLE decision_blockers ADD COLUMN brief TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    Ok(())
}

/// Inserts a `problem` work item under the repository's next free number and returns its id.
/// `source_url` links back to where the problem was reported, if anywhere.
fn insert_problem_work_item(
    conn: &Connection,
    input: &CreateProblemInput,
    source_url: &str,
    initial_status: WorkItemStatus,
    summary: &str,
) -> StoreResult<String> {
    let title = input.title.trim().to_string();
    let body = input.body.trim().to_string();
    if body.is_empty() {
        return Err(StoreError::InvalidArgument(
            "problem description cannot be empty".to_string(),
        ));
    }
    if title.is_empty() {
        return Err(StoreError::InvalidArgument(
            "problem title cannot be empty".to_string(),
        ));
    }
    let now = Utc::now().to_rfc3339();
    let paused_at = (initial_status == WorkItemStatus::PausedByUser).then(|| now.clone());
    let labels_json = serde_json::to_string(&input.labels)?;
    let next_number: i64 = conn.query_row(
        "SELECT COALESCE(MAX(external_number), 0) + 1
         FROM work_items
         WHERE repo_id = ?1 AND source_kind = ?2",
        params![input.repo_id, SOURCE_KIND_PROBLEM],
        |r| r.get(0),
    )?;
    let work_item_id = make_problem_work_item_id(&input.repo_id, next_number);
    conn.execute(
        "INSERT INTO work_items (
            id, source_kind, repo_id, external_number, title, body, author,
            assignees_json, labels_json, html_url, source_state, source_updated_at,
            status, current_stage, paused_from_stage, paused_at, cancelled_at,
            overall_progress, status_summary, open_blocker_count,
            created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '[]', ?8, ?9, 'open', ?10, ?11, NULL, NULL, ?12, NULL, 0, ?13, 0, ?10, ?10)",
        params![
            work_item_id,
            SOURCE_KIND_PROBLEM,
            input.repo_id,
            next_number,
            title,
            body,
            input.author,
            labels_json,
            source_url,
            now,
            initial_status.as_str(),
            paused_at,
            summary,
        ],
    )?;
    Ok(work_item_id)
}

const WORK_ITEM_SELECT_COLUMNS: &str = "id, source_kind, repo_id, external_number, title, body, author,
    assignees_json, labels_json, html_url, source_state, source_updated_at,
    status, current_stage, paused_from_stage, paused_at, cancelled_at, archived_at,
    waiting_external_since, waiting_external_note, waiting_external_baseline_updated_at,
    quota_wait_until,
    overall_progress, status_summary, open_blocker_count,
    worktree_path, branch_name, base_commit_sha, head_commit_sha,
    fix_loop_count, pr_url, pr_number, latest_agent, latest_session_id,
    latest_resume_command, total_input_tokens, total_output_tokens,
    total_cost_usd, created_at, updated_at";

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn parse_opt_dt(s: Option<String>) -> Option<DateTime<Utc>> {
    s.map(|v| parse_dt(&v))
}

fn map_repository_row(r: &Row<'_>) -> rusqlite::Result<Repository> {
    let delivery_json: String = r.get(14)?;
    let pipeline_json: Option<String> = r.get(15)?;
    let commit_conventions: Option<String> = r.get(16)?;
    let delivery_policy: DeliveryPolicy = serde_json::from_str(&delivery_json).unwrap_or_default();
    let pipeline_override: Option<PipelineConfig> = pipeline_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());
    Ok(Repository {
        id: r.get(0)?,
        owner: r.get(1)?,
        name: r.get(2)?,
        github_url: r.get(3)?,
        local_repo_path: r.get(4)?,
        default_branch: r.get(5)?,
        worktree_root: r.get(6)?,
        enabled: r.get::<_, i64>(7)? != 0,
        poll_interval_secs: r.get::<_, i64>(8)?.max(10) as u64,
        issue_filter_query: r.get(9)?,
        initial_sync_mode: InitialSyncMode::from_db_str(&r.get::<_, String>(10)?),
        baseline_synced_at: parse_opt_dt(r.get(11)?),
        last_etag: r.get(12)?,
        last_polled_at: parse_opt_dt(r.get(13)?),
        delivery_policy,
        pipeline_override,
        commit_conventions,
        created_at: parse_dt(&r.get::<_, String>(17)?),
        updated_at: parse_dt(&r.get::<_, String>(18)?),
    })
}

fn map_work_item_row(r: &Row<'_>) -> rusqlite::Result<WorkItem> {
    let assignees_json: String = r.get(7)?;
    let labels_json: String = r.get(8)?;
    Ok(WorkItem {
        id: r.get(0)?,
        source_kind: r.get(1)?,
        repo_id: r.get(2)?,
        external_number: r.get(3)?,
        title: r.get(4)?,
        body: r.get(5)?,
        author: r.get(6)?,
        assignees: serde_json::from_str(&assignees_json).unwrap_or_default(),
        labels: serde_json::from_str(&labels_json).unwrap_or_default(),
        html_url: r.get(9)?,
        source_state: r.get(10)?,
        source_updated_at: r.get(11)?,
        status: WorkItemStatus::from_db_str(&r.get::<_, String>(12)?),
        current_stage: r.get(13)?,
        paused_from_stage: r.get(14)?,
        paused_at: parse_opt_dt(r.get(15)?),
        cancelled_at: parse_opt_dt(r.get(16)?),
        archived_at: parse_opt_dt(r.get(17)?),
        waiting_external_since: parse_opt_dt(r.get(18)?),
        waiting_external_note: r.get(19)?,
        waiting_external_baseline_updated_at: r.get(20)?,
        quota_wait_until: parse_opt_dt(r.get(21)?),
        overall_progress: r.get(22)?,
        status_summary: r.get(23)?,
        open_blocker_count: r.get(24)?,
        worktree_path: r.get(25)?,
        branch_name: r.get(26)?,
        base_commit_sha: r.get(27)?,
        head_commit_sha: r.get(28)?,
        fix_loop_count: r.get(29)?,
        pr_url: r.get(30)?,
        pr_number: r.get(31)?,
        latest_agent: r.get(32)?,
        latest_session_id: r.get(33)?,
        latest_resume_command: r.get(34)?,
        total_input_tokens: r.get(35)?,
        total_output_tokens: r.get(36)?,
        total_cost_usd: r.get(37)?,
        created_at: parse_dt(&r.get::<_, String>(38)?),
        updated_at: parse_dt(&r.get::<_, String>(39)?),
    })
}

fn map_stage_run_row(r: &Row<'_>) -> rusqlite::Result<StageRun> {
    let stage_str: String = r.get(2)?;
    let handoff_raw: Option<String> = r.get(19)?;
    Ok(StageRun {
        id: r.get(0)?,
        work_item_id: r.get(1)?,
        stage: StageKind::from_db_str(&stage_str).unwrap_or(StageKind::Analysis),
        attempt: r.get(3)?,
        agent_kind: AgentKind::from_db_str(&r.get::<_, String>(4)?),
        model: r.get(5)?,
        thinking_level: ThinkingLevel::from_db_str(&r.get::<_, String>(6)?),
        permission_mode: PermissionMode::from_db_str(&r.get::<_, String>(7)?),
        status: StageRunStatus::from_db_str(&r.get::<_, String>(8)?),
        stage_progress: r.get(9)?,
        current_step: r.get(10)?,
        session_id: r.get(11)?,
        resume_command: r.get(12)?,
        cli_command_redacted: r.get(13)?,
        pid: r.get(14)?,
        exit_code: r.get(15)?,
        input_tokens: r.get::<_, Option<i64>>(16)?.unwrap_or(0),
        output_tokens: r.get::<_, Option<i64>>(17)?.unwrap_or(0),
        cost_usd: r.get::<_, Option<f64>>(18)?.unwrap_or(0.0),
        handoff_json: handoff_raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok()),
        artifact_dir: r.get(20)?,
        error_message: r.get(21)?,
        rate_limited: r.get::<_, Option<i64>>(22)?.unwrap_or(0) != 0,
        started_at: parse_dt(&r.get::<_, String>(23)?),
        finished_at: parse_opt_dt(r.get(24)?),
    })
}

fn map_agent_cooldown_row(r: &Row<'_>) -> rusqlite::Result<AgentCooldown> {
    Ok(AgentCooldown {
        key: r.get(0)?,
        agent_kind: AgentKind::from_db_str(&r.get::<_, String>(1)?),
        scope: CooldownScope::from_db_str(&r.get::<_, String>(2)?),
        model: r.get(3)?,
        reason: r.get(4)?,
        resets_at: parse_dt(&r.get::<_, String>(5)?),
        reset_time_exact: r.get::<_, i64>(6)? != 0,
        triggered_by_work_item_id: r.get(7)?,
        created_at: parse_dt(&r.get::<_, String>(8)?),
        updated_at: parse_dt(&r.get::<_, String>(9)?),
    })
}

fn map_blocker_row(r: &Row<'_>) -> rusqlite::Result<DecisionBlocker> {
    let options_json: String = r.get(11)?;
    let options: Vec<BlockerOption> = serde_json::from_str(&options_json).unwrap_or_default();
    Ok(DecisionBlocker {
        id: r.get(0)?,
        work_item_id: r.get(1)?,
        stage_run_id: r.get(2)?,
        stage: r.get(3)?,
        local_key: r.get(4)?,
        category: BlockerCategory::from_db_str(&r.get::<_, String>(5)?),
        severity: BlockerSeverity::from_db_str(&r.get::<_, String>(6)?),
        title: r.get(7)?,
        context: r.get(8)?,
        impact: r.get(9)?,
        resume_target: ResumeTarget::from_db_str(&r.get::<_, String>(10)?),
        options,
        recommended_option_id: r.get(12)?,
        recommendation_reason: r.get(13)?,
        status: BlockerStatus::from_db_str(&r.get::<_, String>(14)?),
        selected_option_id: r.get(15)?,
        custom_instruction: r.get(16)?,
        resolved_at: parse_opt_dt(r.get(17)?),
        created_at: parse_dt(&r.get::<_, String>(18)?),
        brief: r.get(19)?,
    })
}

fn map_notification_row(r: &Row<'_>) -> rusqlite::Result<Notification> {
    Ok(Notification {
        id: r.get(0)?,
        kind: NotificationKind::from_db_str(&r.get::<_, String>(1)?),
        severity: NotificationSeverity::from_db_str(&r.get::<_, String>(2)?),
        title: r.get(3)?,
        body: r.get(4)?,
        work_item_id: r.get(5)?,
        repo_id: r.get(6)?,
        repo_full_name: r.get(7)?,
        work_item_ref: r.get(8)?,
        work_item_title: r.get(9)?,
        stage: r.get(10)?,
        read_at: parse_opt_dt(r.get(11)?),
        created_at: parse_dt(&r.get::<_, String>(12)?),
    })
}
