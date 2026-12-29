use chrono::{DateTime, Utc};
use flowbench_core::{
    ImportRecord, ImportRow, ImportSession, ImportSheetConfig, WorkItem, WorkItemStatus,
};
use rusqlite::{Connection, OptionalExtension, params};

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
                return Err(StoreError::Conflict(format!("{} 已经导入过", row.prefix())));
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
                    (repo_id, doc_token, sheet_id, row_number, prefix, fingerprint, work_item_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    task.problem.repo_id,
                    task.doc_token,
                    row.sheet_id,
                    row.row_number,
                    row.prefix(),
                    row.fingerprint,
                    id,
                    Utc::now().to_rfc3339(),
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
            "SELECT doc_token, sheet_id, prefix, fingerprint, work_item_id
             FROM import_records WHERE repo_id = ?1 AND doc_token = ?2 ORDER BY id",
        )?;
        let records = stmt
            .query_map(params![repo_id, doc_token], |r| {
                Ok(ImportRecord {
                    doc_token: r.get(0)?,
                    sheet_id: r.get(1)?,
                    prefix: r.get(2)?,
                    fingerprint: r.get(3)?,
                    work_item_id: r.get(4)?,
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

    pub fn get_import_profile(
        &self,
        header_signature: &str,
    ) -> StoreResult<Option<ImportSheetConfig>> {
        let raw: Option<String> = self
            .lock()
            .query_row(
                "SELECT config_json FROM import_profiles WHERE header_signature = ?1",
                params![header_signature],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw.map(|json| serde_json::from_str(&json)).transpose()?)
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
