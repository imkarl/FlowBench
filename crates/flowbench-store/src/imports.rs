use chrono::{DateTime, Utc};
use flowbench_core::{
    ImportRecord, ImportRow, ImportSession, ImportSheetConfig, SheetRowKey, SheetStatusOutcome,
    SheetStatusPhase, SheetStatusResult, SheetStatusTarget, WorkItem, WorkItemStatus,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{CreateProblemInput, Store, StoreError, StoreResult, insert_problem_work_item};

/// One row turned into a work item, together with what is remembered about its origin.
#[derive(Debug, Clone)]
pub struct NewImportTask {
    pub row_id: String,
    pub doc_token: String,
    pub source_url: String,
    pub problem: CreateProblemInput,
    pub initial_status: WorkItemStatus,
    pub summary: String,
    pub status_target: Option<SheetStatusTarget>,
}

/// A status cell waiting to be brought in line with its task.
#[derive(Debug, Clone)]
pub struct SheetStatusJob {
    pub record_id: i64,
    pub work_item_id: String,
    pub doc_token: String,
    pub sheet_id: String,
    pub row_number: u32,
    pub target: SheetStatusTarget,
    pub phase: SheetStatusPhase,
    /// Attempts that failed so far.
    pub attempts: u32,
}

/// How a task's row in the source sheet is doing, for display.
#[derive(Debug, Clone, Serialize)]
pub struct SheetStatusView {
    pub column: usize,
    pub header: String,
    pub row_number: u32,
    /// `None` until the task was started.
    pub phase: Option<SheetStatusPhase>,
    pub pending: bool,
    pub result: Option<SheetStatusResult>,
}

impl Store {
    pub fn create_import_session(&self, session: &ImportSession) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO import_sessions (id, repo_id, session_json, finished_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                session.id,
                session.repo_id,
                serde_json::to_string(session)?,
                session.finished_at.map(|t| t.to_rfc3339()),
                session.created_at.to_rfc3339(),
                session.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn get_import_session(&self, id: &str) -> StoreResult<ImportSession> {
        read_session(&self.lock(), id)
    }

    /// Unfinished sessions, most recently used first.
    pub fn list_open_import_sessions(&self) -> StoreResult<Vec<ImportSession>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT session_json FROM import_sessions
             WHERE finished_at IS NULL ORDER BY updated_at DESC",
        )?;
        let raw = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        raw.iter()
            .map(|json| Ok(serde_json::from_str(json)?))
            .collect()
    }

    /// Applies `change` to the stored session as one step, so concurrent writers cannot lose
    /// each other's updates.
    pub fn update_import_session(
        &self,
        id: &str,
        change: impl FnOnce(&mut ImportSession),
    ) -> StoreResult<ImportSession> {
        let conn = self.lock();
        let mut session = read_session(&conn, id)?;
        change(&mut session);
        session.updated_at = Utc::now();
        conn.execute(
            "UPDATE import_sessions
             SET repo_id = ?2, session_json = ?3, finished_at = ?4, updated_at = ?5
             WHERE id = ?1",
            params![
                id,
                session.repo_id,
                serde_json::to_string(&session)?,
                session.finished_at.map(|t| t.to_rfc3339()),
                session.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(session)
    }

    pub fn delete_import_session(&self, id: &str) -> StoreResult<()> {
        let removed = self
            .lock()
            .execute("DELETE FROM import_sessions WHERE id = ?1", params![id])?;
        if removed == 0 {
            return Err(StoreError::NotFound(format!("import session {id}")));
        }
        Ok(())
    }

    pub fn replace_import_rows(&self, session_id: &str, rows: &[ImportRow]) -> StoreResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM import_rows WHERE session_id = ?1",
            params![session_id],
        )?;
        for (position, row) in rows.iter().enumerate() {
            tx.execute(
                "INSERT INTO import_rows (id, session_id, position, row_json) VALUES (?1, ?2, ?3, ?4)",
                params![
                    row.id,
                    session_id,
                    position as i64,
                    serde_json::to_string(row)?
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_import_rows(&self, session_id: &str) -> StoreResult<Vec<ImportRow>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT row_json FROM import_rows WHERE session_id = ?1 ORDER BY position")?;
        let raw = stmt
            .query_map(params![session_id], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        raw.iter()
            .map(|json| Ok(serde_json::from_str(json)?))
            .collect()
    }

    /// Applies `change` to each listed row of the session in one transaction. Rows that no longer
    /// exist, e.g. because the sheet was scanned again, are ignored.
    pub fn update_import_rows(
        &self,
        session_id: &str,
        row_ids: &[String],
        mut change: impl FnMut(&mut ImportRow),
    ) -> StoreResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        for id in row_ids {
            if let Some(mut row) = read_row(&tx, session_id, id)? {
                change(&mut row);
                write_row(&tx, &row)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Creates the work item, remembers its origin, and marks the row as imported atomically, so
    /// retrying an import never creates the same task twice.
    pub fn create_import_work_item(
        &self,
        session_id: &str,
        task: NewImportTask,
    ) -> StoreResult<WorkItem> {
        let work_item_id = {
            let mut conn = self.lock();
            let tx = conn.transaction()?;
            let mut row = read_row(&tx, session_id, &task.row_id)?
                .ok_or_else(|| StoreError::NotFound(format!("import row {}", task.row_id)))?;
            if row.imported {
                return Err(StoreError::Conflict(format!("{} 已经导入过", row.place())));
            }
            let id = insert_problem_work_item(
                &tx,
                &task.problem,
                &task.source_url,
                task.initial_status,
                &task.summary,
            )?;
            tx.execute(
                "INSERT INTO import_records
                    (repo_id, doc_token, sheet_id, row_number, prefix, fingerprint, work_item_id, created_at,
                     status_target, row_key)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    task.problem.repo_id,
                    task.doc_token,
                    row.sheet_id,
                    row.row_number,
                    row.place(),
                    row.fingerprint,
                    id,
                    Utc::now().to_rfc3339(),
                    task.status_target
                        .as_ref()
                        .map(serde_json::to_string)
                        .transpose()?,
                    serde_json::to_string(&SheetRowKey::of(&row.content))?,
                ],
            )?;
            row.imported = true;
            row.work_item_id = Some(id.clone());
            row.error = None;
            write_row(&tx, &row)?;
            tx.commit()?;
            id
        };
        self.get_work_item(&work_item_id)
    }

    pub fn list_import_records(
        &self,
        repo_id: &str,
        doc_token: &str,
    ) -> StoreResult<Vec<ImportRecord>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT fingerprint, work_item_id, row_key, status_target
             FROM import_records WHERE repo_id = ?1 AND doc_token = ?2 ORDER BY id",
        )?;
        let records = stmt
            .query_map(params![repo_id, doc_token], |r| {
                let key: Option<String> = r.get(2)?;
                let target: Option<String> = r.get(3)?;
                // Older records have the texts only when their status column was followed.
                let key = key
                    .and_then(|json| serde_json::from_str(&json).ok())
                    .or_else(|| {
                        serde_json::from_str::<SheetStatusTarget>(&target?)
                            .ok()
                            .map(|t| t.key)
                    })
                    .unwrap_or_default();
                Ok(ImportRecord {
                    fingerprint: r.get(0)?,
                    key,
                    work_item_id: r.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(records)
    }

    /// Raw row documents of unfinished sessions. Their images are not referenced by any work item
    /// yet and must survive orphan cleanup.
    pub fn list_open_import_row_documents(&self) -> StoreResult<Vec<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT r.row_json FROM import_rows r
             JOIN import_sessions s ON s.id = r.session_id
             WHERE s.finished_at IS NULL",
        )?;
        let docs = stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(docs)
    }

    /// Removes sessions not used since `cutoff`. Import records are kept.
    pub fn delete_import_sessions_before(&self, cutoff: DateTime<Utc>) -> StoreResult<usize> {
        Ok(self.lock().execute(
            "DELETE FROM import_sessions WHERE updated_at < ?1",
            params![cutoff.to_rfc3339()],
        )?)
    }

    /// `suggested_status_column` applies to setups saved before a status column could be chosen;
    /// a deliberate "none" is kept.
    pub fn get_import_profile(
        &self,
        header_signature: &str,
        suggested_status_column: Option<usize>,
    ) -> StoreResult<Option<ImportSheetConfig>> {
        let raw: Option<String> = self
            .lock()
            .query_row(
                "SELECT config_json FROM import_profiles WHERE header_signature = ?1",
                params![header_signature],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        let mut config: Value = serde_json::from_str(&raw)?;
        if config.get("status_column").is_none() {
            config["status_column"] = json!(suggested_status_column);
        }
        Ok(Some(serde_json::from_value(config)?))
    }

    pub fn save_import_profile(
        &self,
        header_signature: &str,
        config: &ImportSheetConfig,
    ) -> StoreResult<()> {
        self.lock().execute(
            "INSERT INTO import_profiles (header_signature, config_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(header_signature) DO UPDATE SET
                config_json = excluded.config_json, updated_at = excluded.updated_at",
            params![
                header_signature,
                serde_json::to_string(config)?,
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }
}

// --- Status column ---

const JOB_COLUMNS: &str = "id, work_item_id, doc_token, sheet_id, row_number, status_target, \
                           status_phase, status_attempts";

impl Store {
    /// Status cells due for an update, oldest task first.
    pub fn list_due_sheet_status_jobs(
        &self,
        now: DateTime<Utc>,
    ) -> StoreResult<Vec<SheetStatusJob>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {JOB_COLUMNS} FROM import_records
             WHERE status_pending = 1 AND status_target IS NOT NULL AND work_item_id IS NOT NULL
               AND (status_next_at IS NULL OR status_next_at <= ?1)
             ORDER BY id"
        ))?;
        let raw = stmt
            .query_map(params![now.to_rfc3339()], read_job)?
            .collect::<Result<Vec<_>, _>>()?;
        raw.into_iter().filter_map(Result::transpose).collect()
    }

    /// Records what came of a job. With `retry_at` it stays pending. Returns false, leaving the
    /// newer request untouched, when the task moved on to another phase in the meantime.
    pub fn finish_sheet_status_job(
        &self,
        job: &SheetStatusJob,
        outcome: SheetStatusOutcome,
        message: &str,
        retry_at: Option<DateTime<Utc>>,
    ) -> StoreResult<bool> {
        let now = Utc::now();
        let result = SheetStatusResult {
            phase: job.phase,
            outcome,
            message: message.to_string(),
            at: now,
        };
        let changed = self.lock().execute(
            "UPDATE import_records
             SET status_pending = ?3, status_attempts = ?4, status_next_at = ?5, status_result = ?6
             WHERE id = ?1 AND status_phase = ?2 AND status_pending = 1",
            params![
                job.record_id,
                job.phase.as_str(),
                retry_at.is_some(),
                job.attempts + u32::from(outcome == SheetStatusOutcome::Failed),
                retry_at.map(|t| t.to_rfc3339()),
                serde_json::to_string(&result)?,
            ],
        )?;
        Ok(changed > 0)
    }

    /// `None` for tasks without a status column to follow.
    pub fn get_sheet_status(&self, work_item_id: &str) -> StoreResult<Option<SheetStatusView>> {
        let row = self
            .lock()
            .query_row(
                "SELECT row_number, status_target, status_phase, status_pending, status_result
                 FROM import_records
                 WHERE work_item_id = ?1 AND status_target IS NOT NULL ORDER BY id DESC LIMIT 1",
                params![work_item_id],
                |r| {
                    Ok((
                        r.get::<_, u32>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, bool>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((row_number, target, phase, pending, result)) = row else {
            return Ok(None);
        };
        let target: SheetStatusTarget = serde_json::from_str(&target)?;
        Ok(Some(SheetStatusView {
            column: target.row.column,
            header: target.row.header,
            row_number,
            phase: phase.as_deref().and_then(SheetStatusPhase::from_db_str),
            pending,
            result: result.map(|r| serde_json::from_str(&r)).transpose()?,
        }))
    }

    /// Tries the last phase again right away, e.g. after the cell or a permission was corrected.
    pub fn retry_sheet_status(&self, work_item_id: &str) -> StoreResult<()> {
        let changed = self.lock().execute(
            "UPDATE import_records
             SET status_pending = 1, status_attempts = 0, status_next_at = NULL,
                 status_result = NULL
             WHERE work_item_id = ?1 AND status_target IS NOT NULL AND status_phase IS NOT NULL",
            params![work_item_id],
        )?;
        if changed == 0 {
            return Err(StoreError::Conflict(
                "这项任务没有需要回写的表格状态".to_string(),
            ));
        }
        Ok(())
    }
}

/// Requests a sheet update when a task enters a new phase. Runs with every status change, so the
/// request survives a restart and cannot be forgotten by one of the many places that set it.
pub(crate) fn queue_sheet_status(
    conn: &Connection,
    work_item_id: &str,
    status: WorkItemStatus,
) -> StoreResult<()> {
    if let Some(phase) = SheetStatusPhase::for_work_item(status) {
        conn.execute(
            "UPDATE import_records
             SET status_phase = ?2, status_pending = 1, status_attempts = 0, status_next_at = NULL
             WHERE work_item_id = ?1 AND status_target IS NOT NULL AND status_phase IS NOT ?2",
            params![work_item_id, phase.as_str()],
        )?;
    }
    Ok(())
}

pub(crate) fn ensure_import_record_columns(conn: &Connection) -> StoreResult<()> {
    let cols: Vec<String> = conn
        .prepare("PRAGMA table_info(import_records)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    for (name, definition) in [
        ("status_target", "TEXT"),
        ("status_phase", "TEXT"),
        ("status_pending", "INTEGER NOT NULL DEFAULT 0"),
        ("status_attempts", "INTEGER NOT NULL DEFAULT 0"),
        ("status_next_at", "TEXT"),
        ("status_result", "TEXT"),
        ("row_key", "TEXT"),
    ] {
        if !cols.iter().any(|c| c == name) {
            conn.execute(
                &format!("ALTER TABLE import_records ADD COLUMN {name} {definition}"),
                [],
            )?;
        }
    }
    Ok(())
}

/// `None` when the stored phase is unknown, e.g. written by a newer version.
fn read_job(r: &Row<'_>) -> rusqlite::Result<StoreResult<Option<SheetStatusJob>>> {
    let target: String = r.get(5)?;
    let phase: String = r.get(6)?;
    let Some(phase) = SheetStatusPhase::from_db_str(&phase) else {
        return Ok(Ok(None));
    };
    let target = match serde_json::from_str(&target) {
        Ok(target) => target,
        Err(err) => return Ok(Err(err.into())),
    };
    Ok(Ok(Some(SheetStatusJob {
        record_id: r.get(0)?,
        work_item_id: r.get(1)?,
        doc_token: r.get(2)?,
        sheet_id: r.get(3)?,
        row_number: r.get(4)?,
        target,
        phase,
        attempts: r.get(7)?,
    })))
}

fn read_session(conn: &Connection, id: &str) -> StoreResult<ImportSession> {
    let raw: String = conn
        .query_row(
            "SELECT session_json FROM import_sessions WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("import session {id}")))?;
    Ok(serde_json::from_str(&raw)?)
}

fn read_row(conn: &Connection, session_id: &str, id: &str) -> StoreResult<Option<ImportRow>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT row_json FROM import_rows WHERE id = ?1 AND session_id = ?2",
            params![id, session_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw.map(|json| serde_json::from_str(&json)).transpose()?)
}

fn write_row(conn: &Connection, row: &ImportRow) -> StoreResult<()> {
    conn.execute(
        "UPDATE import_rows SET row_json = ?2 WHERE id = ?1",
        params![row.id, serde_json::to_string(row)?],
    )?;
    Ok(())
}
