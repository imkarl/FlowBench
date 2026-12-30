//! Keeps the status column of imported sheets in line with their tasks.
//!
//! The document belongs to other people as well, so a cell is only changed when the row is
//! certainly the imported one and its value is one the change is defined for.

use std::time::Duration;

use chrono::Utc;
use flowbench_core::{
    CheckpointKind, CheckpointSource, SheetStatusOutcome, locate_status_row, sheet_headers,
};
use flowbench_feishu::{LarkError, column_letters};
use flowbench_store::SheetStatusJob;
use serde_json::json;
use tracing::warn;

use crate::imports::{ImportService, content_fingerprint};

const SYNC_INTERVAL: Duration = Duration::from_secs(3);
/// Waits between attempts while Feishu cannot be reached or refuses; afterwards it is given up
/// until the user asks for another try.
const RETRY_MINUTES: [i64; 5] = [1, 5, 15, 60, 240];
/// Times a row is looked up again within one attempt because the document is being edited.
const EDIT_RETRIES: usize = 3;

struct Outcome {
    kind: SheetStatusOutcome,
    message: String,
}

fn skipped(message: String) -> Outcome {
    Outcome {
        kind: SheetStatusOutcome::Skipped,
        message,
    }
}

impl ImportService {
    /// Applies requested status changes in the background, one at a time.
    pub fn start_status_sync(&self) {
        let service = self.clone();
        tokio::spawn(async move {
            loop {
                service.sync_sheet_statuses().await;
                tokio::time::sleep(SYNC_INTERVAL).await;
            }
        });
    }

    /// Works through everything that is due now.
    pub async fn sync_sheet_statuses(&self) {
        let jobs = match self.store().list_due_sheet_status_jobs(Utc::now()) {
            Ok(jobs) => jobs,
            Err(err) => {
                warn!(error = %err, "failed to list sheet status updates");
                return;
            }
        };
        for job in jobs {
            let (outcome, retry_at) = match self.apply_sheet_status(&job).await {
                Ok(outcome) => (outcome, None),
                Err(err) => (
                    Outcome {
                        kind: SheetStatusOutcome::Failed,
                        message: err.to_string(),
                    },
                    RETRY_MINUTES
                        .get(job.attempts as usize)
                        .map(|m| Utc::now() + chrono::Duration::minutes(*m)),
                ),
            };
            self.record_sheet_status(&job, &outcome, retry_at);
        }
    }

    fn record_sheet_status(
        &self,
        job: &SheetStatusJob,
        outcome: &Outcome,
        retry_at: Option<chrono::DateTime<Utc>>,
    ) {
        let id = job.work_item_id.as_str();
        match self
            .store()
            .finish_sheet_status_job(job, outcome.kind, &outcome.message, retry_at)
        {
            // A change that was made belongs in the timeline even if the task has moved on since.
            Ok(false) if outcome.kind != SheetStatusOutcome::Updated => return,
            Ok(_) => {}
            Err(err) => warn!(work_item_id = id, error = %err, "failed to save sheet status"),
        }
        let entry = match outcome.kind {
            SheetStatusOutcome::Updated => {
                Some((CheckpointKind::Milestone, "已更新飞书表格的状态"))
            }
            SheetStatusOutcome::Skipped => {
                Some((CheckpointKind::Warning, "没有修改飞书表格的状态"))
            }
            SheetStatusOutcome::Failed if retry_at.is_none() => {
                Some((CheckpointKind::Warning, "更新飞书表格的状态失败"))
            }
            _ => None,
        };
        if let Some((kind, title)) = entry {
            let _ = self.store().add_checkpoint(
                id,
                None,
                CheckpointSource::Orchestrator,
                kind,
                None,
                title,
                Some(&outcome.message),
            );
        }
        if let Ok(item) = self.store().get_work_item(id) {
            self.orch
                .emit_event("work_item_updated", Some(id), None, json!(item));
        }
    }

    /// Errors are worth another attempt; everything that will not change by itself is an outcome.
    async fn apply_sheet_status(&self, job: &SheetStatusJob) -> Result<Outcome, LarkError> {
        for _ in 0..EDIT_RETRIES {
            if let Some(outcome) = self.try_sheet_status(job).await? {
                return Ok(outcome);
            }
        }
        Err(LarkError::Other(
            "文档正在被频繁编辑，暂时无法确认行号".to_string(),
        ))
    }

    /// `None` when the document was edited between finding the row and reading its status.
    async fn try_sheet_status(&self, job: &SheetStatusJob) -> Result<Option<Outcome>, LarkError> {
        let target = &job.target;
        let expected = &target.row;
        let (identity, column) = (target.identity, expected.column);
        let letters = column_letters(column);

        let book = self.lark.workbook(&target.doc_url, identity).await?;
        let Some(sheet) = book
            .sheets
            .iter()
            .find(|s| s.sheet_id == job.sheet_id && book.token == job.doc_token)
        else {
            return Ok(Some(skipped("来源工作表已不存在，没有修改".to_string())));
        };
        let data = self.lark.sheet(&book.token, sheet, identity).await?;
        let header = sheet_headers(&data, expected.config.header_row)
            .get(column)
            .cloned()
            .unwrap_or_default();
        if header != expected.header {
            return Ok(Some(skipped(format!(
                "{letters} 列的表头已从「{}」变为「{header}」，没有修改",
                expected.header
            ))));
        }
        let Some(row) = locate_status_row(&data, expected, job.row_number, content_fingerprint)
        else {
            return Ok(Some(skipped(format!(
                "第 {} 行已不是导入时的内容，也找不到唯一对应的行，没有修改",
                job.row_number
            ))));
        };
        let address = if row == job.row_number {
            format!("{letters}{row}")
        } else {
            format!("{letters}{row}（导入时在第 {} 行）", job.row_number)
        };
        if self
            .lark
            .is_merged(&book.token, &sheet.sheet_id, column, row, identity)
            .await?
        {
            return Ok(Some(skipped(format!(
                "{address} 是合并单元格，修改会影响其他行，没有修改"
            ))));
        }

        let read = || {
            self.lark
                .cell(&book.token, &sheet.sheet_id, column, row, identity)
        };
        let current = read().await?;
        if current.revision != data.revision {
            return Ok(None);
        }
        let (from, to) = (current.text.as_str(), job.phase.target());
        if from == to {
            return Ok(Some(Outcome {
                kind: SheetStatusOutcome::Unchanged,
                message: format!("{address} 已经是「{to}」"),
            }));
        }
        if !job.phase.replaceable().contains(&from) {
            let allowed = job
                .phase
                .replaceable()
                .iter()
                .map(|v| format!("「{v}」"))
                .collect::<String>();
            let shown = if from.is_empty() { "空" } else { from };
            return Ok(Some(skipped(format!(
                "{address} 当前是「{shown}」，只有{allowed}才会改为「{to}」，没有修改"
            ))));
        }
        self.lark
            .replace_cell(
                &book.token,
                &sheet.sheet_id,
                (column, row),
                from,
                to,
                identity,
            )
            .await?;
        // A mismatch at the last moment is not reported as an error, only the cell can tell.
        let after = read().await?.text;
        Ok(Some(if after == to {
            Outcome {
                kind: SheetStatusOutcome::Updated,
                message: format!("{address}：「{from}」→「{to}」"),
            }
        } else if after == from {
            return Err(LarkError::Other(format!(
                "飞书没有执行修改，{address} 仍是「{from}」"
            )));
        } else {
            skipped(format!("{address} 刚刚被改为「{after}」，没有修改"))
        }))
    }
}
