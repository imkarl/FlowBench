use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::Result;
use chrono::{DateTime, Duration as ChronoDuration, Local, LocalResult, NaiveTime, TimeZone, Utc};
use flowbench_agent::{
    AgentRunOptions, CommandBuildInput, RateLimitDiagnostics, RunOutcomeKind, RunnerNotification,
    StopReason, build_agent_command, extract_run_handoff_from_artifacts, run_agent_process,
    write_worktree_handoff_transcript,
};
use flowbench_core::{
    AgentCooldown, AgentKind, AnalysisHandoff, BatchActionResult, BatchArchiveResult,
    BatchDeleteResult, BatchUnarchiveResult, BlockerCategory, BlockerOption, BlockerSeverity,
    BlockerSpec, CheckpointKind, CheckpointSource, CreateProblemRequest,
    DEFAULT_ORPHAN_UPLOAD_GRACE_PERIOD, DECISION_OUT_OF_SCOPE, DEFAULT_RATE_LIMIT_COOLDOWN_SECS,
    DecisionBlocker, EffortRiskLevel, FlowBenchEvent, FlowBenchPaths, HandoffContext,
    InitialSyncMode, IntegrateHandoff, IntegrationContext, IntegrationStrategy, IssueContext,
    MidStageWorkspaceSnapshot, Notification, NotificationKind, NotificationSeverity, PermissionMode,
    PolicyContext, PriorAttemptHandoff, ProgressPayload, PromptRenderContext, RepoContext,
    ResumeTarget, SessionStrategy, StageAgentSpec, StageKind, StageRunStatus,
    SubmitDecisionsRequest, UploadGcReport, VerifyHandoff, WaitExternalRequest, WorkItem,
    WorkItemCleanupResult, WorkItemIntegration, WorkItemStatus, WorkspaceContext,
    compute_overall_progress, derive_problem_title, extract_referenced_upload_names_with_canonical,
    format_user_decisions_markdown, is_valid_stored_image_name, make_branch_name_for_source, new_id,
    plan_auto_resolved_blockers, prepare_worktree_attachments, remove_uploaded_image_if_safe,
    render_auto_continue_prompt, render_auto_finalize_prompt, render_rate_limit_handoff_section,
    render_stage_prompt, resolve_commit_conventions, spec_candidate_key, stage_output_json_schema,
    upload_file_age,
};
use flowbench_git::{
    CommitInfo, ExternalMergeCheck, LandOutcome, WorktreeDiff, abort_worktree_integration,
    check_branch_merged_into_default, cleanup_worktree_and_branch, collect_commit_range_diff,
    collect_diff, ensure_worktree_for_source, existing_default_branch_refs,
    find_rewritten_commits, format_hydration_summary, head_commit_sha, hydrate_worktree, is_ancestor, is_commit_ancestor_of_default,
    is_commit_on_remote_default_branch, is_merge_in_progress, is_path_targeting_main_repo,
    is_rebase_in_progress, land_worktree_to_default_branch, list_own_commits,
    prepare_worktree_integration, push_branch, push_commit_to_remote_branch,
    push_default_branch_only, read_repo_commit_conventions, read_repo_conventions,
    remove_path_blocking, squash_branch_commits_onto, verify_worktree_ready_to_land,
    worktree_uncommitted_files,
};
use flowbench_github::{GitHubClient, SearchIssuesResponse, parse_rfc3339_opt};
use flowbench_store::{
    ArchivedFilter, CreateProblemInput, NewNotification, NewStageRun, Store, StoreError,
    UpsertIssueInput, WorkItemFilter,
};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{error, info, warn};

pub mod imports;
mod sheet_status;

/// The commits a work item produced, newest first.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkItemCommits {
    /// `<default_branch>` or `origin/<default_branch>` once it contains these commits.
    pub merged_into: Option<String>,
    pub commits: Vec<CommitInfo>,
}

const MAX_REPLAY_EVENTS: usize = 500;
const MAX_AUTO_INTEGRATE_BRANCH_MOVED_RETRIES: u32 = 5;
/// Added to a decision whose option needs outside help when the user goes on without waiting.
/// Starts the summary of tasks that have to be handed over.
const NO_CHANGE_NEEDED: &str = "本仓库无需改动，";
const SKIP_ASSIST_NOTE: &str = "不等待外部协助，直接继续";

/// Local-time schedule for daily orphan upload GC (05:00).
pub const ORPHAN_UPLOAD_GC_HOUR: u32 = 5;
pub const ORPHAN_UPLOAD_GC_MINUTE: u32 = 0;
const DAILY_SCHEDULE_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// Computes the next wall-clock occurrence of `hour:minute:00` strictly after `now` in `Tz`.
/// Handles DST transitions without panicking (chooses earliest wall time for ambiguous fall-back
/// times and advances +1h past non-existent spring-forward gaps).
pub fn next_daily_run_at<Tz: TimeZone>(
    now: DateTime<Tz>,
    hour: u32,
    minute: u32,
) -> DateTime<Tz> {
    let tz = now.timezone();
    let target_time = NaiveTime::from_hms_opt(hour, minute, 0)
        .unwrap_or_else(|| NaiveTime::from_hms_opt(5, 0, 0).expect("valid 05:00:00"));

    let resolve_date = |date: chrono::NaiveDate| -> Option<DateTime<Tz>> {
        let naive = date.and_time(target_time);
        match tz.from_local_datetime(&naive) {
            LocalResult::Single(dt) => Some(dt),
            LocalResult::Ambiguous(earliest, _) => Some(earliest),
            LocalResult::None => {
                let shifted = naive + chrono::Duration::hours(1);
                match tz.from_local_datetime(&shifted) {
                    LocalResult::Single(dt) => Some(dt),
                    LocalResult::Ambiguous(earliest, _) => Some(earliest),
                    LocalResult::None => None,
                }
            }
        }
    };

    let today = now.date_naive();
    if let Some(today_target) = resolve_date(today)
        && today_target > now
    {
        return today_target;
    }
    if let Some(tomorrow) = today.succ_opt()
        && let Some(tomorrow_target) = resolve_date(tomorrow)
    {
        return tomorrow_target;
    }
    now + chrono::Duration::hours(24)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LandingAction {
    Done,
    AutoRetryIntegrate,
}

#[derive(Debug, Error)]
pub enum OrchestratorError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid request: {0}")]
    BadRequest(String),
    #[error("internal error: {0}")]
    Internal(#[from] anyhow::Error),
}

pub type OrchResult<T> = Result<T, OrchestratorError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PollSummary {
    pub repo_id: String,
    pub normalized_query: String,
    pub not_modified: bool,
    pub matched_count: usize,
    pub enqueued_ids: Vec<String>,
    #[serde(default)]
    pub woken_ids: Vec<String>,
    pub skipped_cancelled_ids: Vec<String>,
    pub etag: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliverAction {
    PushDraftPr,
    PushPr,
    PushBranch,
    PushDefaultBranch,
    CommentOnly,
    ArchiveLocal,
    RequestChanges,
    RebaseToDefault,
    MergeToDefault,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliverRequest {
    pub action: DeliverAction,
    #[serde(default)]
    pub pr_title: Option<String>,
    #[serde(default)]
    pub pr_body: Option<String>,
    #[serde(default)]
    pub comment_body: Option<String>,
    #[serde(default)]
    pub review_feedback: Option<String>,
    #[serde(default)]
    pub push_default_branch: bool,
    #[serde(default)]
    pub squash_commits: Option<bool>,
}

struct RunningTaskHandle {
    stop_tx: watch::Sender<StopReason>,
    active_stage_run_id: Option<String>,
}

struct DeletedItemCleanupJob {
    item: WorkItem,
    repo: Option<flowbench_core::Repository>,
    staged_worktree: Option<PathBuf>,
    staged_artifacts: Option<PathBuf>,
    artifact_root: PathBuf,
}

struct RunningGuard {
    work_item_id: String,
    running: Arc<Mutex<HashMap<String, RunningTaskHandle>>>,
    wake_tx: mpsc::UnboundedSender<()>,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.running.lock() {
            map.remove(&self.work_item_id);
        }
        let _ = self.wake_tx.send(());
    }
}

pub type DesktopNotifier = Arc<dyn Fn(&Notification) + Send + Sync>;

/// RAII guard tracking an active Web UI SSE subscriber so daemon desktop notifications only
/// fire as fallback when no Web UI client is actively connected.
pub struct SseClientGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for SseClientGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone)]
pub struct Orchestrator {
    store: Store,
    paths: FlowBenchPaths,
    github: Arc<GitHubClient>,
    event_tx: broadcast::Sender<FlowBenchEvent>,
    event_seq: Arc<AtomicU64>,
    replay_buffer: Arc<Mutex<VecDeque<FlowBenchEvent>>>,
    running: Arc<Mutex<HashMap<String, RunningTaskHandle>>>,
    manually_resumed: Arc<Mutex<HashSet<String>>>,
    wake_tx: mpsc::UnboundedSender<()>,
    wake_rx: Arc<tokio::sync::Mutex<Option<mpsc::UnboundedReceiver<()>>>>,
    cooldown_wake_tx: broadcast::Sender<()>,
    grace_period: Duration,
    sse_clients: Arc<AtomicUsize>,
    shutting_down: Arc<AtomicBool>,
    desktop_notifier: Option<DesktopNotifier>,
    uploads_gc_lock: Arc<tokio::sync::Mutex<()>>,
}

impl Orchestrator {
    pub fn new(store: Store, paths: FlowBenchPaths, github: GitHubClient) -> Self {
        let (event_tx, _) = broadcast::channel(1024);
        let (wake_tx, wake_rx) = mpsc::unbounded_channel();
        let (cooldown_wake_tx, _) = broadcast::channel(64);
        Self {
            store,
            paths,
            github: Arc::new(github),
            event_tx,
            event_seq: Arc::new(AtomicU64::new(1)),
            replay_buffer: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_REPLAY_EVENTS))),
            running: Arc::new(Mutex::new(HashMap::new())),
            manually_resumed: Arc::new(Mutex::new(HashSet::new())),
            wake_tx,
            wake_rx: Arc::new(tokio::sync::Mutex::new(Some(wake_rx))),
            cooldown_wake_tx,
            grace_period: Duration::from_secs(5),
            sse_clients: Arc::new(AtomicUsize::new(0)),
            shutting_down: Arc::new(AtomicBool::new(false)),
            desktop_notifier: None,
            uploads_gc_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub fn with_grace_period(mut self, grace: Duration) -> Self {
        self.grace_period = grace;
        self
    }

    pub fn with_desktop_notifier<F>(mut self, notifier: F) -> Self
    where
        F: Fn(&Notification) + Send + Sync + 'static,
    {
        self.desktop_notifier = Some(Arc::new(notifier));
        self
    }

    pub fn register_sse_client(&self) -> SseClientGuard {
        self.sse_clients.fetch_add(1, Ordering::AcqRel);
        SseClientGuard {
            counter: self.sse_clients.clone(),
        }
    }

    pub fn sse_client_count(&self) -> usize {
        self.sse_clients.load(Ordering::Acquire)
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn paths(&self) -> &FlowBenchPaths {
        &self.paths
    }

    pub fn github(&self) -> &GitHubClient {
        &self.github
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<FlowBenchEvent> {
        self.event_tx.subscribe()
    }

    pub fn replay_events_since(&self, last_event_id: u64) -> Vec<FlowBenchEvent> {
        let buf = self.replay_buffer.lock().expect("replay lock");
        buf.iter()
            .filter(|e| e.event_id > last_event_id)
            .cloned()
            .collect()
    }

    pub fn emit_event(
        &self,
        event_type: &str,
        work_item_id: Option<&str>,
        stage_run_id: Option<&str>,
        payload: Value,
    ) {
        let event_id = self.event_seq.fetch_add(1, Ordering::Relaxed);
        let ev = FlowBenchEvent {
            event_id,
            event_type: event_type.to_string(),
            work_item_id: work_item_id.map(str::to_string),
            stage_run_id: stage_run_id.map(str::to_string),
            timestamp: Utc::now(),
            payload,
        };
        {
            let mut buf = self.replay_buffer.lock().expect("replay lock");
            if buf.len() >= MAX_REPLAY_EVENTS {
                buf.pop_front();
            }
            buf.push_back(ev.clone());
        }
        let _ = self.event_tx.send(ev);
    }

    pub fn wake_dispatcher(&self) {
        let _ = self.wake_tx.send(());
    }

    pub fn subscribe_cooldown_wake(&self) -> broadcast::Receiver<()> {
        self.cooldown_wake_tx.subscribe()
    }

    pub fn notify_cooldowns_or_pipeline_changed(&self) {
        let now = Utc::now();
        let active = self
            .store
            .list_active_agent_cooldowns(now)
            .unwrap_or_default();
        self.emit_event(
            "agent_cooldowns_updated",
            None,
            None,
            json!({ "cooldowns": active }),
        );
        let _ = self.cooldown_wake_tx.send(());
        self.wake_dispatcher();
    }

    pub fn record_agent_rate_limit(
        &self,
        spec: &StageAgentSpec,
        rl: &RateLimitDiagnostics,
        work_item_id: Option<&str>,
    ) -> OrchResult<AgentCooldown> {
        let now = Utc::now();
        let (resets_at, exact) = match rl.resets_at {
            Some(ts) if ts > now => (ts, true),
            Some(_) => (now + ChronoDuration::seconds(60), false),
            None => (
                now + ChronoDuration::seconds(DEFAULT_RATE_LIMIT_COOLDOWN_SECS),
                false,
            ),
        };
        let saved = self.store.upsert_agent_cooldown(
            &spec.agent,
            rl.scope,
            spec.model.as_deref(),
            &rl.reason,
            resets_at,
            exact,
            work_item_id,
        )?;
        let active = self
            .store
            .list_active_agent_cooldowns(now)
            .unwrap_or_default();
        self.emit_event(
            "agent_cooldowns_updated",
            work_item_id,
            None,
            json!({ "cooldowns": active }),
        );
        Ok(saved)
    }

    pub fn clear_agent_cooldown(&self, key: &str) -> OrchResult<bool> {
        let cleared = self.store.delete_agent_cooldown(key)?;
        self.notify_cooldowns_or_pipeline_changed();
        Ok(cleared)
    }

    pub fn clear_all_agent_cooldowns(&self) -> OrchResult<usize> {
        let cleared = self.store.clear_all_agent_cooldowns()?;
        self.notify_cooldowns_or_pipeline_changed();
        Ok(cleared)
    }

    pub fn select_next_candidate<'a>(
        &self,
        candidates: &'a [StageAgentSpec],
        tried_keys: &HashSet<String>,
        cooldowns: &[AgentCooldown],
    ) -> Option<(usize, &'a StageAgentSpec)> {
        candidates.iter().enumerate().find(|(_, spec)| {
            let key = spec_candidate_key(spec);
            !tried_keys.contains(&key) && !cooldowns.iter().any(|c| c.matches_spec(spec))
        })
    }

    pub fn earliest_candidate_reset(
        &self,
        candidates: &[StageAgentSpec],
        cooldowns: &[AgentCooldown],
    ) -> DateTime<Utc> {
        cooldowns
            .iter()
            .filter(|c| candidates.iter().any(|spec| c.matches_spec(spec)))
            .map(|c| c.resets_at)
            .min()
            .unwrap_or_else(|| Utc::now() + ChronoDuration::seconds(60))
    }

    fn wake_ready_quota_work_items(&self, now: DateTime<Utc>) {
        let Ok(waiting_items) = self.store.list_waiting_quota_work_items() else {
            return;
        };
        if waiting_items.is_empty() {
            return;
        }
        let active_cooldowns = self
            .store
            .list_active_agent_cooldowns(now)
            .unwrap_or_default();
        let Ok(global_pipeline) = self.store.get_pipeline_config() else {
            return;
        };

        for item in waiting_items {
            let Ok(repo) = self.store.get_repository(&item.repo_id) else {
                continue;
            };
            let pipeline = global_pipeline.merge_override(repo.pipeline_override.as_ref());
            let target_stage = item
                .paused_from_stage
                .as_deref()
                .or(item.current_stage.as_deref())
                .and_then(StageKind::from_db_str)
                .or_else(|| pipeline.first_enabled_stage());
            let candidates = target_stage
                .map(|s| pipeline.stage(s).candidate_specs())
                .unwrap_or_default();
            let has_ready = candidates
                .iter()
                .any(|spec| !active_cooldowns.iter().any(|c| c.matches_spec(spec)));

            if has_ready {
                if let Ok(Some(woken)) = self.store.wake_waiting_quota_work_item(
                    &item.id,
                    "候选 Agent 限额冷却已恢复，自动重新入队继续执行",
                ) {
                    let stage_label = target_stage
                        .map(|s| s.display_name())
                        .unwrap_or("当前");
                    if let Ok(cp) = self.store.add_checkpoint(
                        &item.id,
                        None,
                        CheckpointSource::Orchestrator,
                        CheckpointKind::StateChange,
                        Some(woken.overall_progress),
                        "限额冷却已解除，自动唤醒任务继续执行",
                        Some(&format!("将自动从 {stage_label} 阶段接续执行")),
                    ) {
                        self.emit_event(
                            "checkpoint_created",
                            Some(&item.id),
                            None,
                            serde_json::to_value(&cp).unwrap_or(json!({})),
                        );
                    }
                    self.emit_event(
                        "work_item_updated",
                        Some(&item.id),
                        None,
                        serde_json::to_value(&woken).unwrap_or(json!({})),
                    );
                }
            } else if item.quota_wait_until.is_none_or(|t| t <= now) {
                let next_reset = self.earliest_candidate_reset(&candidates, &active_cooldowns);
                let stage_label = target_stage
                    .map(|s| s.display_name())
                    .unwrap_or("当前");
                let summary = format!(
                    "{stage_label} 阶段所有候选 Agent 均处于限额冷却，预计 {} 自动恢复继续执行",
                    format_local_reset_time(next_reset)
                );
                if let Ok(updated) = self.store.mark_work_item_waiting_quota(
                    &item.id,
                    target_stage.map(|s| s.as_str()),
                    item.overall_progress,
                    next_reset,
                    &summary,
                ) {
                    self.emit_event(
                        "work_item_updated",
                        Some(&item.id),
                        None,
                        serde_json::to_value(&updated).unwrap_or(json!({})),
                    );
                }
            }
        }
    }

    fn enter_waiting_quota(
        &self,
        work_item_id: &str,
        stage: StageKind,
        overall_progress: i32,
        wait_until: DateTime<Utc>,
        candidates: &[StageAgentSpec],
        cooldowns: &[AgentCooldown],
    ) -> OrchResult<WorkItem> {
        let reset_label = format_local_reset_time(wait_until);
        let summary = format!(
            "{} 阶段所有候选 Agent（共 {} 个）均处于限额冷却，预计 {} 自动恢复继续执行",
            stage.display_name(),
            candidates.len(),
            reset_label
        );
        let detail_lines: Vec<String> = candidates
            .iter()
            .enumerate()
            .map(|(i, spec)| {
                let model = spec.model.as_deref().unwrap_or("default");
                let matching = cooldowns.iter().find(|c| c.matches_spec(spec));
                match matching {
                    Some(cd) => format!(
                        "#{} {} ({}) — 冷却至 {}（{}）",
                        i + 1,
                        spec.agent.display_name(),
                        model,
                        format_local_reset_time(cd.resets_at),
                        cd.reason
                    ),
                    None => format!("#{} {} ({}) — 刚刚触发限额", i + 1, spec.agent.display_name(), model),
                }
            })
            .collect();
        let detail = detail_lines.join("\n");
        let updated = self.store.mark_work_item_waiting_quota(
            work_item_id,
            Some(stage.as_str()),
            overall_progress,
            wait_until,
            &summary,
        )?;
        if let Ok(cp) = self.store.add_checkpoint(
            work_item_id,
            None,
            CheckpointSource::Orchestrator,
            CheckpointKind::Warning,
            Some(overall_progress),
            &format!("全部候选 Agent 均已限额，预计 {reset_label} 自动恢复"),
            Some(&detail),
        ) {
            self.emit_event(
                "checkpoint_created",
                Some(work_item_id),
                None,
                serde_json::to_value(&cp).unwrap_or(json!({})),
            );
        }
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            None,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        Ok(updated)
    }

    /// Gracefully interrupts all running agent process groups before daemon shutdown/restart so
    /// no orphan agent subprocesses linger in worktrees and interrupted work items automatically
    /// resume from their interrupted stage when the daemon starts back up (strictly distinct from
    /// manual `paused_by_user` tasks).
    pub async fn graceful_shutdown(&self, timeout: Duration) {
        self.shutting_down.store(true, Ordering::Release);
        {
            let map = self.running.lock().expect("running lock");
            for handle in map.values() {
                let _ = handle.stop_tx.send(StopReason::DaemonRestart);
            }
        }

        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.running.lock().expect("running lock").is_empty() {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                warn!("timed out waiting for running agent tasks to exit during daemon shutdown");
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Starts the background dispatcher loop and the GitHub repository poller loop.
    pub async fn start_background_loops(&self) {
        // Recover any previously running items left interrupted across daemon restart:
        // keep user-paused (`paused_by_user`) items strictly untouched, and automatically
        // re-queue restart-interrupted items from their interrupted stage.
        let scheduler_paused = self.store.is_scheduler_paused().unwrap_or(false);
        let mut recovered_count = 0usize;
        if let Ok(items) = self.store.list_work_items(&Default::default()) {
            for item in items {
                if item.status.is_running()
                    && let Ok(requeued) = self
                        .store
                        .requeue_interrupted_work_item(&item.id, scheduler_paused)
                {
                    recovered_count += 1;
                    let stage_label = requeued
                        .current_stage
                        .as_deref()
                        .and_then(StageKind::from_db_str)
                        .map(|s| s.display_name().to_string())
                        .unwrap_or_else(|| "准备环境".to_string());
                    let (cp_title, cp_detail) = if scheduler_paused {
                        (
                            "守护进程重启中断，已重新入队等待调度恢复",
                            format!(
                                "上次执行在 {stage_label} 阶段被重启中断，待全局调度恢复后将自动从该阶段继续"
                            ),
                        )
                    } else {
                        (
                            "守护进程重启，已自动从中断阶段恢复继续",
                            format!(
                                "上次执行在 {stage_label} 阶段被重启中断，已自动重新入队并从该阶段继续执行"
                            ),
                        )
                    };
                    let _ = self.store.add_checkpoint(
                        &item.id,
                        None,
                        CheckpointSource::Orchestrator,
                        CheckpointKind::Warning,
                        Some(requeued.overall_progress),
                        cp_title,
                        Some(&cp_detail),
                    );
                }
            }
        }
        // Close any leftover orphaned `running` stage runs (e.g. from older daemon restarts)
        let _ = self
            .store
            .mark_running_stage_runs_interrupted(None, "Interrupted by daemon restart");
        if recovered_count > 0 && !scheduler_paused {
            self.wake_dispatcher();
        }

        // Sweep any staged `.trash` worktree/artifact directories left behind by an abrupt restart.
        let trash_dirs = [
            self.paths.worktrees_dir.join(".trash"),
            self.paths.artifacts_dir.join(".trash"),
        ];
        tokio::spawn(async move {
            for trash_dir in trash_dirs {
                if !trash_dir.exists() {
                    continue;
                }
                if let Err(err) = remove_path_blocking(trash_dir.clone()).await {
                    warn!(path = %trash_dir.display(), error = %err, "failed to sweep leftover trash dir on startup");
                }
            }
        });

        // Dispatcher task
        let maybe_rx = self.wake_rx.lock().await.take();
        if let Some(mut wake_rx) = maybe_rx {
            let orch = self.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                loop {
                    tokio::select! {
                        _ = wake_rx.recv() => {
                            orch.dispatch_pending().await;
                        }
                        _ = tick.tick() => {
                            orch.dispatch_pending().await;
                        }
                    }
                }
            });
        }

        // Staggered GitHub poller task
        let poller = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(5));
            loop {
                tick.tick().await;
                let Ok(repos) = poller.store.list_repositories() else {
                    continue;
                };
                let now = Utc::now();
                let backoff = poller
                    .github
                    .last_rate_limit()
                    .recommended_backoff(now.timestamp());
                if !backoff.is_zero() {
                    tokio::time::sleep(backoff.min(Duration::from_secs(15))).await;
                }
                for (idx, repo) in repos.into_iter().filter(|r| r.enabled).enumerate() {
                    let due = match repo.last_polled_at {
                        None => true,
                        Some(last) => {
                            let elapsed = (now - last).num_seconds().max(0) as u64;
                            elapsed >= repo.poll_interval_secs
                        }
                    };
                    if due {
                        if idx > 0 {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                        }
                        if let Err(err) = poller.poll_repository(&repo.id).await {
                            warn!(repo = %repo.full_name(), error = %err, "scheduled GitHub poll failed");
                        }
                    }
                }
            }
        });

        // Background reconciler detecting branches manually merged into default_branch outside FlowBench
        let reconciler = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(15));
            tick.tick().await;
            loop {
                tick.tick().await;
                if let Err(err) = reconciler.reconcile_manually_merged_work_items().await {
                    warn!(error = %err, "background merged-branch cleanup reconciliation failed");
                }
            }
        });

        // Daily 05:00 local-time orphan upload GC task.
        // Sleeps in <= 60s chunks and re-checks wall-clock `Local::now()` so macOS sleep/wake
        // or clock/timezone changes never drift the daily 05:00 schedule indefinitely.
        let upload_gc_orch = self.clone();
        tokio::spawn(async move {
            let mut next_run =
                next_daily_run_at(Local::now(), ORPHAN_UPLOAD_GC_HOUR, ORPHAN_UPLOAD_GC_MINUTE);
            info!(
                next_run = %next_run.to_rfc3339(),
                "scheduled daily orphan upload GC"
            );
            loop {
                if upload_gc_orch.shutting_down.load(Ordering::Acquire) {
                    break;
                }
                let now = Local::now();
                if now >= next_run {
                    match upload_gc_orch
                        .gc_orphan_uploads(DEFAULT_ORPHAN_UPLOAD_GRACE_PERIOD)
                        .await
                    {
                        Ok(report) => {
                            if !report.deleted_files.is_empty() || !report.errors.is_empty() {
                                info!(
                                    scanned = report.scanned_files,
                                    referenced = report.referenced_files,
                                    deleted = report.deleted_files.len(),
                                    skipped_recent = report.skipped_recent_files,
                                    reclaimed_bytes = report.reclaimed_bytes,
                                    errors = report.errors.len(),
                                    "daily orphan upload GC completed"
                                );
                            }
                        }
                        Err(err) => {
                            warn!(error = %err, "daily orphan upload GC failed");
                        }
                    }
                    next_run = next_daily_run_at(
                        Local::now(),
                        ORPHAN_UPLOAD_GC_HOUR,
                        ORPHAN_UPLOAD_GC_MINUTE,
                    );
                    continue;
                }

                // Re-anchor if the system clock jumped backwards significantly.
                let remaining = next_run.signed_duration_since(now);
                if remaining > chrono::Duration::hours(25) {
                    next_run = next_daily_run_at(
                        now,
                        ORPHAN_UPLOAD_GC_HOUR,
                        ORPHAN_UPLOAD_GC_MINUTE,
                    );
                    continue;
                }

                let sleep_dur = remaining
                    .to_std()
                    .unwrap_or(Duration::from_secs(1))
                    .min(DAILY_SCHEDULE_POLL_INTERVAL)
                    .max(Duration::from_millis(50));
                tokio::time::sleep(sleep_dur).await;
            }
        });
    }

    /// Dispatches queued work items up to `max_concurrency`. Independent items run concurrently!
    pub async fn dispatch_pending(&self) {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let now = Utc::now();
        if let Ok(pruned) = self.store.prune_expired_agent_cooldowns(now)
            && pruned > 0
        {
            let active = self
                .store
                .list_active_agent_cooldowns(now)
                .unwrap_or_default();
            self.emit_event(
                "agent_cooldowns_updated",
                None,
                None,
                json!({ "cooldowns": active }),
            );
            let _ = self.cooldown_wake_tx.send(());
        }
        let scheduler_paused = self.store.is_scheduler_paused().unwrap_or(false);
        if !scheduler_paused {
            self.wake_ready_quota_work_items(now);
        }
        let max_concurrency = self
            .store
            .get_general_settings()
            .map(|s| s.max_concurrency.max(1))
            .unwrap_or(3);
        let queued = match self.store.list_queued_work_items() {
            Ok(list) => list,
            Err(e) => {
                error!(error = %e, "failed to list queued work items");
                return;
            }
        };

        for item in queued {
            let allow_item = if !scheduler_paused {
                true
            } else {
                self.manually_resumed
                    .lock()
                    .expect("manual lock")
                    .contains(&item.id)
            };
            if !allow_item {
                continue;
            }

            let stop_rx = {
                let mut map = self.running.lock().expect("running lock");
                if map.len() >= max_concurrency {
                    break;
                }
                if map.contains_key(&item.id) {
                    continue;
                }
                let (stop_tx, stop_rx) = watch::channel(StopReason::None);
                map.insert(
                    item.id.clone(),
                    RunningTaskHandle {
                        stop_tx,
                        active_stage_run_id: None,
                    },
                );
                stop_rx
            };

            self.manually_resumed
                .lock()
                .expect("manual lock")
                .remove(&item.id);

            let orch = self.clone();
            let item_id = item.id.clone();
            tokio::spawn(async move {
                let _guard = RunningGuard {
                    work_item_id: item_id.clone(),
                    running: orch.running.clone(),
                    wake_tx: orch.wake_tx.clone(),
                };
                if let Err(err) = orch.run_work_item_pipeline(&item_id, stop_rx).await {
                    error!(work_item_id = %item_id, error = %err, "work item pipeline exited with error");
                }
            });
        }
    }

    pub async fn preview_filter_query(
        &self,
        owner: &str,
        name: &str,
        raw_query: &str,
    ) -> OrchResult<SearchIssuesResponse> {
        let general = self.store.get_general_settings()?;
        let res = self
            .github
            .search_issues(
                owner,
                name,
                raw_query,
                None,
                None,
                general.github_pat.as_deref(),
            )
            .await?;
        Ok(res)
    }

    /// Executes a repository's configured GitHub Filter Query, handles ETag 304, respects
    /// `initial_sync_mode`, and NEVER re-enqueues previously cancelled work items.
    pub async fn poll_repository(&self, repo_id: &str) -> OrchResult<PollSummary> {
        let repo = self.store.get_repository(repo_id)?;
        let general = self.store.get_general_settings()?;
        let search = self
            .github
            .search_issues(
                &repo.owner,
                &repo.name,
                &repo.issue_filter_query,
                repo.last_etag.as_deref(),
                None,
                general.github_pat.as_deref(),
            )
            .await?;

        let is_first_sync = repo.baseline_synced_at.is_none();
        self.store
            .update_repository_poll_state(&repo.id, search.etag.as_deref(), true)?;

        let mut waiting_map: HashMap<i64, WorkItem> = self
            .store
            .list_waiting_external_github_items(&repo.id)?
            .into_iter()
            .map(|wi| (wi.external_number, wi))
            .collect();
        let mut enqueued_ids = Vec::new();
        let mut woken_ids = Vec::new();
        let mut skipped_cancelled_ids = Vec::new();

        if search.not_modified {
            self.check_remaining_waiting_external_items(
                &repo,
                general.github_pat.as_deref(),
                &waiting_map,
                &mut woken_ids,
            )
            .await;
            if !woken_ids.is_empty() {
                self.wake_dispatcher();
            }
            self.emit_event(
                "repo_polled",
                None,
                None,
                json!({
                    "repo_id": repo.id,
                    "not_modified": true,
                    "woken_ids": woken_ids,
                }),
            );
            return Ok(PollSummary {
                repo_id: repo.id,
                normalized_query: search.normalized_query,
                not_modified: true,
                matched_count: 0,
                enqueued_ids: vec![],
                woken_ids,
                skipped_cancelled_ids: vec![],
                etag: search.etag,
            });
        }

        let matched_count = search.items.len();

        for gh_issue in search.items {
            let issue_num = gh_issue.number;
            let gh_state = gh_issue.state.clone();
            let gh_updated_at = gh_issue.updated_at.clone();

            // Even under ManualPick / NewOnly, an already tracked `waiting_external` item must
            // still refresh its metadata and wake automatically when the external issue updates.
            let is_tracked_waiting = waiting_map.contains_key(&issue_num);
            if !is_tracked_waiting {
                // Respect initial_sync_mode:
                // - NewOnly: on initial baseline sync, do not enqueue historic issues; afterwards
                //   enqueue issues created at or after baseline_synced_at.
                // - ManualPick: never auto-enqueue during polling.
                if repo.initial_sync_mode == InitialSyncMode::ManualPick {
                    continue;
                }
                if repo.initial_sync_mode == InitialSyncMode::NewOnly {
                    if is_first_sync {
                        continue;
                    }
                    if let (Some(baseline), Some(created)) = (
                        repo.baseline_synced_at,
                        parse_rfc3339_opt(&gh_issue.created_at),
                    ) && created < baseline
                    {
                        continue;
                    }
                }
            }

            let input = UpsertIssueInput {
                repo_id: repo.id.clone(),
                external_number: issue_num,
                title: gh_issue.title.clone(),
                body: gh_issue.body.clone().unwrap_or_default(),
                author: gh_issue.user.login.clone(),
                assignees: gh_issue.assignees.into_iter().map(|u| u.login).collect(),
                labels: gh_issue.labels.into_iter().map(|l| l.name).collect(),
                html_url: gh_issue.html_url.clone(),
                source_state: gh_state.clone(),
                source_updated_at: gh_updated_at.clone(),
            };

            let (item, created_new) = self.store.upsert_discovered_issue(
                input,
                WorkItemStatus::Queued,
                "匹配仓库过滤规则，已自动入队",
            )?;

            if created_new {
                enqueued_ids.push(item.id.clone());
                let _ = self.store.add_checkpoint(
                    &item.id,
                    None,
                    CheckpointSource::Orchestrator,
                    CheckpointKind::StateChange,
                    Some(0),
                    "已通过过滤规则自动发现并入队",
                    Some(&search.normalized_query),
                );
                self.emit_event(
                    "work_item_updated",
                    Some(&item.id),
                    None,
                    serde_json::to_value(&item).unwrap_or(json!({})),
                );
                self.record_work_item_notification(
                    &item,
                    Some(&repo),
                    NotificationKind::NewIssue,
                    NotificationSeverity::Info,
                    format!("发现新 Issue 任务 · {}", item.display_ref()),
                    format!("{} — 匹配仓库过滤规则，已自动入队处理", item.title),
                    None,
                );
            } else if item.status == WorkItemStatus::WaitingExternal {
                waiting_map.remove(&issue_num);
                if self
                    .maybe_wake_waiting_external_item(&repo, &item, &gh_state, &gh_updated_at)?
                {
                    woken_ids.push(item.id.clone());
                }
            } else if item.status == WorkItemStatus::Cancelled {
                skipped_cancelled_ids.push(item.id.clone());
            }
        }

        // Check any `waiting_external` items not returned by the search query (e.g., closed or
        // filtered out by label/assignee changes).
        self.check_remaining_waiting_external_items(
            &repo,
            general.github_pat.as_deref(),
            &waiting_map,
            &mut woken_ids,
        )
        .await;

        if !enqueued_ids.is_empty() || !woken_ids.is_empty() {
            self.wake_dispatcher();
        }

        let summary = PollSummary {
            repo_id: repo.id.clone(),
            normalized_query: search.normalized_query,
            not_modified: false,
            matched_count,
            enqueued_ids,
            woken_ids,
            skipped_cancelled_ids,
            etag: search.etag,
        };
        self.emit_event(
            "repo_polled",
            None,
            None,
            serde_json::to_value(&summary).unwrap_or(json!({})),
        );
        Ok(summary)
    }

    async fn check_remaining_waiting_external_items(
        &self,
        repo: &flowbench_core::Repository,
        global_pat: Option<&str>,
        waiting_map: &HashMap<i64, WorkItem>,
        woken_ids: &mut Vec<String>,
    ) {
        for waiting_item in waiting_map.values() {
            match self
                .github
                .get_issue(
                    &repo.owner,
                    &repo.name,
                    waiting_item.external_number,
                    None,
                    global_pat,
                )
                .await
            {
                Ok(gh_issue) => {
                    let gh_state = gh_issue.state.clone();
                    let gh_updated_at = gh_issue.updated_at.clone();
                    let input = UpsertIssueInput {
                        repo_id: repo.id.clone(),
                        external_number: gh_issue.number,
                        title: gh_issue.title,
                        body: gh_issue.body.unwrap_or_default(),
                        author: gh_issue.user.login,
                        assignees: gh_issue.assignees.into_iter().map(|u| u.login).collect(),
                        labels: gh_issue.labels.into_iter().map(|l| l.name).collect(),
                        html_url: gh_issue.html_url,
                        source_state: gh_state.clone(),
                        source_updated_at: gh_updated_at.clone(),
                    };
                    if let Ok((refreshed, _)) = self.store.upsert_discovered_issue(
                        input,
                        WorkItemStatus::WaitingExternal,
                        &waiting_item.status_summary,
                    ) && let Ok(true) = self.maybe_wake_waiting_external_item(
                        repo,
                        &refreshed,
                        &gh_state,
                        &gh_updated_at,
                    ) {
                        woken_ids.push(refreshed.id);
                    }
                }
                Err(err) => {
                    warn!(
                        work_item_id = %waiting_item.id,
                        issue_number = waiting_item.external_number,
                        error = %err,
                        "failed to refresh waiting_external GitHub issue state"
                    );
                }
            }
        }
    }

    fn maybe_wake_waiting_external_item(
        &self,
        repo: &flowbench_core::Repository,
        item: &WorkItem,
        latest_state: &str,
        latest_updated_at: &str,
    ) -> OrchResult<bool> {
        if item.status != WorkItemStatus::WaitingExternal {
            return Ok(false);
        }
        let baseline = item
            .waiting_external_baseline_updated_at
            .as_deref()
            .unwrap_or(&item.source_updated_at);
        if !is_external_update_newer(baseline, latest_updated_at) {
            return Ok(false);
        }

        if latest_state.eq_ignore_ascii_case("closed") {
            let summary = "外部 GitHub Issue 已关闭，保持挂起状态（可手动取消或重试）";
            let updated = self.store.update_waiting_external_baseline(
                &item.id,
                latest_updated_at,
                Some(summary),
            )?;
            let cp = self.store.add_checkpoint(
                &item.id,
                None,
                CheckpointSource::Orchestrator,
                CheckpointKind::Warning,
                Some(updated.overall_progress),
                "外部 Issue 已关闭，保持挂起",
                Some(&format!("Issue 状态变更为 closed（更新时间 {latest_updated_at}）")),
            )?;
            self.emit_event(
                "checkpoint_created",
                Some(&item.id),
                None,
                serde_json::to_value(&cp).unwrap_or(json!({})),
            );
            self.emit_event(
                "work_item_updated",
                Some(&item.id),
                None,
                serde_json::to_value(&updated).unwrap_or(json!({})),
            );
            return Ok(false);
        }

        let resume_stage_str = item
            .paused_from_stage
            .as_deref()
            .or(item.current_stage.as_deref())
            .unwrap_or(StageKind::Analysis.as_str());
        let resume_stage = StageKind::from_db_str(resume_stage_str).unwrap_or(StageKind::Analysis);
        let summary = format!(
            "检测到外部 Issue 新回复/更新，已自动唤醒重跑 {} 阶段",
            resume_stage.display_name()
        );
        let updated = self.store.mark_work_item_retry(
            &item.id,
            Some(resume_stage.as_str()),
            &summary,
        )?;
        let cp = self.store.add_checkpoint(
            &item.id,
            None,
            CheckpointSource::Orchestrator,
            CheckpointKind::StateChange,
            Some(updated.overall_progress),
            "检测到外部 Issue 新动态，已自动唤醒",
            Some(&format!(
                "Issue 更新时间由 {baseline} 推进至 {latest_updated_at}，将拉取最新评论并从 {} 阶段继续",
                resume_stage.display_name()
            )),
        )?;
        self.emit_event(
            "checkpoint_created",
            Some(&item.id),
            None,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );
        self.emit_event(
            "work_item_updated",
            Some(&item.id),
            None,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        self.record_work_item_notification(
            &updated,
            Some(repo),
            NotificationKind::NewIssue,
            NotificationSeverity::Info,
            format!("外部回复已到达，任务自动唤醒 · {}", updated.display_ref()),
            format!("{} — 检测到 Issue 更新，已自动重新入队处理", updated.title),
            Some(resume_stage.as_str()),
        );
        Ok(true)
    }

    /// Manually enqueues an issue directly (used by CLI `trigger`, API, and local tests).
    pub async fn enqueue_issue(&self, input: UpsertIssueInput) -> OrchResult<WorkItem> {
        let (item, created_new) = self.store.upsert_discovered_issue(
            input,
            WorkItemStatus::Queued,
            "已手动触发入队，等待执行",
        )?;
        let item = if !created_new
            && matches!(
                item.status,
                WorkItemStatus::Cancelled
                    | WorkItemStatus::Failed
                    | WorkItemStatus::ExternalHandling
                    | WorkItemStatus::HandedOver
            ) {
            self.store
                .mark_work_item_retry(&item.id, None, "已手动触发重新处理")?
        } else {
            item
        };
        let _ = self.store.add_checkpoint(
            &item.id,
            None,
            CheckpointSource::User,
            CheckpointKind::StateChange,
            Some(0),
            "手动触发进入自动化流水线",
            None,
        );
        self.emit_event(
            "work_item_updated",
            Some(&item.id),
            None,
            serde_json::to_value(&item).unwrap_or(json!({})),
        );
        self.wake_dispatcher();
        Ok(item)
    }

    /// Enqueues a user-provided problem description (without any GitHub issue) into the standard
    /// automated 4-stage processing pipeline.
    pub async fn enqueue_problem(&self, req: CreateProblemRequest) -> OrchResult<WorkItem> {
        let description = req.description.trim().to_string();
        if description.is_empty() {
            return Err(OrchestratorError::BadRequest(
                "问题描述不能为空".to_string(),
            ));
        }

        let repo = match self.store.get_repository(&req.repo) {
            Ok(r) => r,
            Err(_) => self
                .store
                .find_repository_by_full_name(&req.repo)?
                .ok_or_else(|| StoreError::NotFound(format!("repository {}", req.repo)))?,
        };

        let title = req
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| derive_problem_title(&description));

        let mut labels = Vec::new();
        for raw in req.labels {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !labels.iter().any(|l: &String| l == trimmed) {
                labels.push(trimmed.to_string());
            }
        }

        let author = req
            .author
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("local")
            .to_string();

        let item = self.store.create_problem_work_item(
            CreateProblemInput {
                repo_id: repo.id,
                title,
                body: description,
                author,
                labels,
            },
            WorkItemStatus::Queued,
            "已添加问题描述，等待进入自动化流水线",
        )?;

        self.announce_new_problem(&item, "已添加问题描述并进入自动化流水线");
        Ok(item)
    }

    /// Records and broadcasts a freshly created `problem` work item and wakes the dispatcher.
    fn announce_new_problem(&self, item: &WorkItem, checkpoint: &str) {
        let _ = self.store.add_checkpoint(
            &item.id,
            None,
            CheckpointSource::User,
            CheckpointKind::StateChange,
            Some(0),
            checkpoint,
            Some(&item.title),
        );
        self.emit_event(
            "work_item_updated",
            Some(&item.id),
            None,
            serde_json::to_value(item).unwrap_or(json!({})),
        );
        self.wake_dispatcher();
    }

    /// Triggers a GitHub issue by repository ID (or `owner/name`) and issue number.
    pub async fn trigger_github_issue(
        &self,
        repo_ref: &str,
        issue_number: i64,
    ) -> OrchResult<WorkItem> {
        let repo = match self.store.get_repository(repo_ref) {
            Ok(r) => r,
            Err(_) => self
                .store
                .find_repository_by_full_name(repo_ref)?
                .ok_or_else(|| StoreError::NotFound(format!("repository {repo_ref}")))?,
        };
        let general = self.store.get_general_settings()?;
        let gh_issue = self
            .github
            .get_issue(
                &repo.owner,
                &repo.name,
                issue_number,
                None,
                general.github_pat.as_deref(),
            )
            .await?;

        self.enqueue_issue(UpsertIssueInput {
            repo_id: repo.id,
            external_number: gh_issue.number,
            title: gh_issue.title,
            body: gh_issue.body.unwrap_or_default(),
            author: gh_issue.user.login,
            assignees: gh_issue.assignees.into_iter().map(|u| u.login).collect(),
            labels: gh_issue.labels.into_iter().map(|l| l.name).collect(),
            html_url: gh_issue.html_url,
            source_state: gh_issue.state,
            source_updated_at: gh_issue.updated_at,
        })
        .await
    }

    // --- Pause / Resume / Cancel / Decision Submission ---

    pub async fn pause_work_item(&self, work_item_id: &str) -> OrchResult<WorkItem> {
        let current = self.store.get_work_item(work_item_id)?;
        current
            .status
            .can_manual_pause()
            .map_err(|msg| OrchestratorError::Conflict(msg.to_string()))?;

        // Signal running process group to gracefully terminate
        if let Some(handle) = self.running.lock().expect("running lock").get(work_item_id) {
            let _ = handle.stop_tx.send(StopReason::PausedByUser);
        }

        let updated = self.store.mark_work_item_paused_by_user(work_item_id)?;
        let cp = self.store.add_checkpoint(
            work_item_id,
            None,
            CheckpointSource::User,
            CheckpointKind::StateChange,
            Some(updated.overall_progress),
            "用户已手动暂停当前任务",
            Some("所有历史日志、检查点与终端恢复命令已完整保留"),
        )?;
        self.emit_event(
            "checkpoint_created",
            Some(work_item_id),
            None,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            None,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        Ok(updated)
    }

    pub async fn resume_work_item(&self, work_item_id: &str) -> OrchResult<WorkItem> {
        let current = self.store.get_work_item(work_item_id)?;
        current
            .status
            .can_manual_resume()
            .map_err(|msg| OrchestratorError::Conflict(msg.to_string()))?;

        // If the user explicitly resumes a `waiting_quota` task early, clear active cooldowns
        // blocking that stage's candidates so the task actually retries immediately instead of
        // bouncing straight back to `waiting_quota`.
        if current.status == WorkItemStatus::WaitingQuota
            && let Ok(repo) = self.store.get_repository(&current.repo_id)
            && let Ok(global_pipeline) = self.store.get_pipeline_config()
        {
            let pipeline = global_pipeline.merge_override(repo.pipeline_override.as_ref());
            if let Some(stage) = current
                .paused_from_stage
                .as_deref()
                .or(current.current_stage.as_deref())
                .and_then(StageKind::from_db_str)
                .or_else(|| pipeline.first_enabled_stage())
            {
                let candidates = pipeline.stage(stage).candidate_specs();
                let active = self
                    .store
                    .list_active_agent_cooldowns(Utc::now())
                    .unwrap_or_default();
                let mut cleared_any = false;
                for cd in active {
                    if candidates.iter().any(|spec| cd.matches_spec(spec))
                        && self.store.delete_agent_cooldown(&cd.key).unwrap_or(false)
                    {
                        cleared_any = true;
                    }
                }
                if cleared_any {
                    self.notify_cooldowns_or_pipeline_changed();
                }
            }
        }

        let updated = self.store.mark_work_item_resumed_by_user(work_item_id)?;
        // Allow this single resumed task to execute even if global scheduler is currently paused.
        self.manually_resumed
            .lock()
            .expect("manual lock")
            .insert(work_item_id.to_string());

        let cp = self.store.add_checkpoint(
            work_item_id,
            None,
            CheckpointSource::User,
            CheckpointKind::StateChange,
            Some(updated.overall_progress),
            "用户已恢复任务执行",
            updated.current_stage.as_deref(),
        )?;
        self.emit_event(
            "checkpoint_created",
            Some(work_item_id),
            None,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            None,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        self.wake_dispatcher();
        Ok(updated)
    }

    pub async fn cancel_work_item(&self, work_item_id: &str) -> OrchResult<WorkItem> {
        let current = self.store.get_work_item(work_item_id)?;
        if !current.status.can_cancel() {
            return Err(OrchestratorError::Conflict(format!(
                "work item {} in status '{}' cannot be cancelled",
                work_item_id,
                current.status.as_str()
            )));
        }

        if let Some(handle) = self.running.lock().expect("running lock").get(work_item_id) {
            let _ = handle.stop_tx.send(StopReason::CancelledByUser);
        }

        let updated = self.store.mark_work_item_cancelled(work_item_id)?;
        let cp = self.store.add_checkpoint(
            work_item_id,
            None,
            CheckpointSource::User,
            CheckpointKind::StateChange,
            Some(updated.overall_progress),
            "用户已取消任务（所有历史记录与恢复命令已保留）",
            Some("后续轮询不会自动重新触发，需手动点击重新处理"),
        )?;
        self.emit_event(
            "checkpoint_created",
            Some(work_item_id),
            None,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            None,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        Ok(updated)
    }

    pub async fn pause_all(&self) -> OrchResult<BatchActionResult> {
        // Gracefully signal all running non-decision tasks
        {
            let map = self.running.lock().expect("running lock");
            for handle in map.values() {
                let _ = handle.stop_tx.send(StopReason::PausedByUser);
            }
        }
        self.manually_resumed.lock().expect("manual lock").clear();
        let res = self.store.pause_all_work_items()?;
        for id in &res.affected_ids {
            let _ = self.store.add_checkpoint(
                id,
                None,
                CheckpointSource::User,
                CheckpointKind::StateChange,
                None,
                "全局全部暂停生效",
                None,
            );
            if let Ok(item) = self.store.get_work_item(id) {
                self.emit_event(
                    "work_item_updated",
                    Some(id),
                    None,
                    serde_json::to_value(&item).unwrap_or(json!({})),
                );
            }
        }
        self.emit_event(
            "scheduler_state_changed",
            None,
            None,
            serde_json::to_value(&res).unwrap_or(json!({})),
        );
        Ok(res)
    }

    pub async fn resume_all(&self) -> OrchResult<BatchActionResult> {
        let res = self.store.resume_all_work_items()?;
        for id in &res.affected_ids {
            let _ = self.store.add_checkpoint(
                id,
                None,
                CheckpointSource::User,
                CheckpointKind::StateChange,
                None,
                "全局全部恢复生效",
                None,
            );
            if let Ok(item) = self.store.get_work_item(id) {
                self.emit_event(
                    "work_item_updated",
                    Some(id),
                    None,
                    serde_json::to_value(&item).unwrap_or(json!({})),
                );
            }
        }
        self.emit_event(
            "scheduler_state_changed",
            None,
            None,
            serde_json::to_value(&res).unwrap_or(json!({})),
        );
        self.wake_dispatcher();
        Ok(res)
    }

    pub async fn cancel_all(&self) -> OrchResult<BatchActionResult> {
        {
            let map = self.running.lock().expect("running lock");
            for handle in map.values() {
                let _ = handle.stop_tx.send(StopReason::CancelledByUser);
            }
        }
        self.manually_resumed.lock().expect("manual lock").clear();
        let res = self.store.cancel_all_work_items()?;
        for id in &res.affected_ids {
            let _ = self.store.add_checkpoint(
                id,
                None,
                CheckpointSource::User,
                CheckpointKind::StateChange,
                None,
                "已通过批量取消终止任务（保留全部记录）",
                None,
            );
            if let Ok(item) = self.store.get_work_item(id) {
                self.emit_event(
                    "work_item_updated",
                    Some(id),
                    None,
                    serde_json::to_value(&item).unwrap_or(json!({})),
                );
            }
        }
        self.emit_event(
            "scheduler_state_changed",
            None,
            None,
            serde_json::to_value(&res).unwrap_or(json!({})),
        );
        Ok(res)
    }

    fn signal_stop_for_items(&self, ids: &[String]) -> Vec<String> {
        let mut active_ids = Vec::new();
        {
            let map = self.running.lock().expect("running lock");
            for id in ids {
                if let Some(handle) = map.get(id) {
                    let _ = handle.stop_tx.send(StopReason::CancelledByUser);
                    active_ids.push(id.clone());
                }
            }
        }
        {
            let mut manual = self.manually_resumed.lock().expect("manual lock");
            for id in ids {
                manual.remove(id);
            }
        }
        active_ids
    }

    async fn wait_for_items_stopped(&self, active_ids: &[String]) {
        if active_ids.is_empty() {
            return;
        }
        let deadline =
            tokio::time::Instant::now() + self.grace_period + Duration::from_millis(500);
        while tokio::time::Instant::now() < deadline {
            let any_still_running = {
                let map = self.running.lock().expect("running lock");
                active_ids.iter().any(|id| map.contains_key(id))
            };
            if !any_still_running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Atomically moves `path` into `trash_root` (or a sibling hidden trash path on cross-device
    /// mounts) so the original location becomes immediately free in <1ms while recursive disk
    /// deletion proceeds asynchronously in the background.
    fn stage_path_for_background_removal(path: &Path, trash_root: &Path) -> Option<PathBuf> {
        if !path.exists() && path.symlink_metadata().is_err() {
            return None;
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("item");
        let staged_name = format!("{}-{}", new_id(), name);

        if fs::create_dir_all(trash_root).is_ok() {
            let dst = trash_root.join(&staged_name);
            if fs::rename(path, &dst).is_ok() {
                return Some(dst);
            }
        }

        if let Some(parent) = path.parent() {
            let sibling_dst = parent.join(format!(".flowbench-trash-{staged_name}"));
            if fs::rename(path, &sibling_dst).is_ok() {
                return Some(sibling_dst);
            }
        }

        Some(path.to_path_buf())
    }

    fn prepare_deleted_item_cleanup(
        &self,
        item: WorkItem,
        was_running: bool,
    ) -> DeletedItemCleanupJob {
        let repo = self.store.get_repository(&item.repo_id).ok();
        let artifact_root = self.paths.work_item_artifacts_dir(&item.id);

        // For non-running items, immediately rename the worktree and artifact directories out of
        // the way (<1ms) so callers see them gone immediately and re-creating the same issue never
        // collides with background removal. For running items, defer staging/removal until the
        // signalled agent process group exits cleanly.
        let (staged_worktree, staged_artifacts) = if was_running {
            (None, None)
        } else {
            let staged_wt = item
                .worktree_path
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(Path::new)
                .filter(|wt_path| {
                    !repo
                        .as_ref()
                        .is_some_and(|r| is_path_targeting_main_repo(Path::new(&r.local_repo_path), wt_path))
                })
                .and_then(|wt_path| {
                    Self::stage_path_for_background_removal(
                        wt_path,
                        &self.paths.worktrees_dir.join(".trash"),
                    )
                });
            let staged_art = Self::stage_path_for_background_removal(
                &artifact_root,
                &self.paths.artifacts_dir.join(".trash"),
            );
            (staged_wt, staged_art)
        };

        DeletedItemCleanupJob {
            item,
            repo,
            staged_worktree,
            staged_artifacts,
            artifact_root,
        }
    }

    async fn run_deleted_item_cleanup(&self, job: DeletedItemCleanupJob) {
        if let Some(staged_wt) = job.staged_worktree
            && let Err(err) = remove_path_blocking(staged_wt.clone()).await
        {
            warn!(
                work_item_id = %job.item.id,
                path = %staged_wt.display(),
                error = %err,
                "failed to remove staged worktree directory in background"
            );
        }

        if let Some(staged_art) = job.staged_artifacts
            && let Err(err) = remove_path_blocking(staged_art.clone()).await
        {
            warn!(
                work_item_id = %job.item.id,
                path = %staged_art.display(),
                error = %err,
                "failed to remove staged artifacts directory in background"
            );
        }

        let wt_opt = job
            .item
            .worktree_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(Path::new);
        let branch_opt = job
            .item
            .branch_name
            .as_deref()
            .filter(|s| !s.trim().is_empty());

        if let Some(repo) = job.repo {
            if let Err(err) = cleanup_worktree_and_branch(
                Path::new(&repo.local_repo_path),
                &repo.default_branch,
                wt_opt,
                branch_opt,
                Some(&self.paths.worktrees_dir),
                false,
            )
            .await
            {
                warn!(
                    work_item_id = %job.item.id,
                    error = %err,
                    "failed to cleanup worktree/branch during delete"
                );
            }
        } else if let Some(wt_path) = wt_opt
            && (wt_path.exists() || wt_path.symlink_metadata().is_ok())
        {
            let _ = remove_path_blocking(wt_path.to_path_buf()).await;
        }

        if job.artifact_root.exists() || job.artifact_root.symlink_metadata().is_ok() {
            let _ = remove_path_blocking(job.artifact_root).await;
        }

        // Best-effort tidy empty `.trash` containers.
        let _ = fs::remove_dir(self.paths.worktrees_dir.join(".trash"));
        let _ = fs::remove_dir(self.paths.artifacts_dir.join(".trash"));
    }

    fn spawn_background_delete_cleanup(
        &self,
        active_ids: Vec<String>,
        jobs: Vec<DeletedItemCleanupJob>,
    ) {
        if active_ids.is_empty() && jobs.is_empty() {
            return;
        }
        let orch = self.clone();
        tokio::spawn(async move {
            if !active_ids.is_empty() {
                orch.wait_for_items_stopped(&active_ids).await;
            }
            let uploads_dir = orch.paths.uploads_dir();
            let canonical_uploads = fs::canonicalize(&uploads_dir).ok();
            let mut candidate_uploads = HashSet::new();
            for job in &jobs {
                candidate_uploads.extend(extract_referenced_upload_names_with_canonical(
                    &job.item.body,
                    &uploads_dir,
                    canonical_uploads.as_deref(),
                ));
            }
            if !candidate_uploads.is_empty()
                && let Err(err) = orch.reclaim_unreferenced_uploads(&candidate_uploads).await
            {
                warn!(
                    error = %err,
                    "failed to reclaim unreferenced uploaded images during delete"
                );
            }
            for job in jobs {
                orch.run_deleted_item_cleanup(job).await;
            }
        });
    }

    fn collect_referenced_uploads_from_store(
        &self,
        uploads_dir: &Path,
        canonical_uploads: Option<&Path>,
    ) -> OrchResult<HashSet<String>> {
        let mut bodies = self.store.list_all_work_item_bodies()?;
        bodies.extend(self.store.list_open_import_row_documents()?);
        let mut referenced = HashSet::new();
        for body in bodies {
            referenced.extend(extract_referenced_upload_names_with_canonical(
                &body,
                uploads_dir,
                canonical_uploads,
            ));
        }
        Ok(referenced)
    }

    /// Reclaims any stored upload files in `candidate_names` that are no longer referenced by any
    /// remaining work item (active or archived) in SQLite.
    pub async fn reclaim_unreferenced_uploads(
        &self,
        candidate_names: &HashSet<String>,
    ) -> OrchResult<UploadGcReport> {
        if candidate_names.is_empty() {
            return Ok(UploadGcReport::default());
        }
        let uploads_dir = self.paths.uploads_dir();
        if !uploads_dir.is_dir() {
            return Ok(UploadGcReport::default());
        }

        let _guard = self.uploads_gc_lock.lock().await;
        let canonical_uploads = fs::canonicalize(&uploads_dir).ok();
        let referenced = self
            .collect_referenced_uploads_from_store(&uploads_dir, canonical_uploads.as_deref())?;

        let mut report = UploadGcReport {
            scanned_files: candidate_names.len(),
            ..Default::default()
        };
        let mut to_delete: Vec<String> = Vec::new();
        for name in candidate_names {
            if referenced.contains(name) {
                report.referenced_files += 1;
            } else {
                to_delete.push(name.clone());
            }
        }

        if to_delete.is_empty() {
            return Ok(report);
        }

        let (deleted_files, reclaimed_bytes, errors) = tokio::task::spawn_blocking(move || {
            let mut deleted_files = Vec::new();
            let mut reclaimed_bytes = 0u64;
            let mut errors = Vec::new();
            for name in to_delete {
                match remove_uploaded_image_if_safe(
                    &uploads_dir,
                    canonical_uploads.as_deref(),
                    &name,
                ) {
                    Ok(Some(bytes)) => {
                        deleted_files.push(name);
                        reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        errors.push(format!("{name}: {err}"));
                    }
                }
            }
            (deleted_files, reclaimed_bytes, errors)
        })
        .await
        .map_err(|e| {
            OrchestratorError::Internal(anyhow::anyhow!("upload reclaim task join error: {e}"))
        })?;

        report.deleted_files = deleted_files;
        report.reclaimed_bytes = reclaimed_bytes;
        report.errors = errors;

        if !report.deleted_files.is_empty() {
            info!(
                deleted = report.deleted_files.len(),
                reclaimed_bytes = report.reclaimed_bytes,
                "reclaimed unreferenced uploaded images after work item deletion"
            );
        }
        for err in &report.errors {
            warn!(error = %err, "failed to remove unreferenced uploaded image");
        }

        Ok(report)
    }

    /// Scans `<home>/uploads/` and deletes stored images that are not referenced by any remaining
    /// work item (active or archived) and are at least `min_age` old.
    ///
    /// Disk entries are snapshotted *before* reading SQLite work-item bodies so any task submitted
    /// concurrently during the scan is guaranteed to be seen as referenced.
    pub async fn gc_orphan_uploads(&self, min_age: Duration) -> OrchResult<UploadGcReport> {
        // Abandoned imports would otherwise keep their images alive forever.
        self.store
            .delete_import_sessions_before(Utc::now() - imports::IMPORT_SESSION_TTL)?;
        let uploads_dir = self.paths.uploads_dir();
        if !uploads_dir.is_dir() {
            return Ok(UploadGcReport::default());
        }

        let _guard = self.uploads_gc_lock.lock().await;
        let now = SystemTime::now();

        let scan_dir = uploads_dir.clone();
        let (
            canonical_uploads,
            scanned_files,
            skipped_non_upload_entries,
            recent_names,
            eligible_names,
        ) = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
            let canonical_uploads = fs::canonicalize(&scan_dir).ok();
            let mut scanned_files = 0usize;
            let mut skipped_non_upload_entries = 0usize;
            let mut recent_names: Vec<String> = Vec::new();
            let mut eligible_names: Vec<String> = Vec::new();

            for entry_res in fs::read_dir(&scan_dir)? {
                let Ok(entry) = entry_res else {
                    continue;
                };
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    skipped_non_upload_entries += 1;
                    continue;
                };
                if !is_valid_stored_image_name(name) {
                    skipped_non_upload_entries += 1;
                    continue;
                }
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if !meta.file_type().is_file() {
                    skipped_non_upload_entries += 1;
                    continue;
                }
                scanned_files += 1;

                if !min_age.is_zero() {
                    match upload_file_age(&path, name, now) {
                        Some(age) if age >= min_age => {}
                        _ => {
                            recent_names.push(name.to_string());
                            continue;
                        }
                    }
                }
                eligible_names.push(name.to_string());
            }

            Ok((
                canonical_uploads,
                scanned_files,
                skipped_non_upload_entries,
                recent_names,
                eligible_names,
            ))
        })
        .await
        .map_err(|e| {
            OrchestratorError::Internal(anyhow::anyhow!("upload gc scan task join error: {e}"))
        })?
        .map_err(|e| OrchestratorError::Internal(anyhow::anyhow!("upload gc scan failed: {e}")))?;

        let mut report = UploadGcReport {
            scanned_files,
            skipped_non_upload_entries,
            ..Default::default()
        };

        if eligible_names.is_empty() {
            report.skipped_recent_files = recent_names.len();
            return Ok(report);
        }

        let referenced = self
            .collect_referenced_uploads_from_store(&uploads_dir, canonical_uploads.as_deref())?;

        let mut to_delete = Vec::new();
        for name in eligible_names {
            if referenced.contains(&name) {
                report.referenced_files += 1;
            } else {
                to_delete.push(name);
            }
        }
        for name in recent_names {
            if referenced.contains(&name) {
                report.referenced_files += 1;
            } else {
                report.skipped_recent_files += 1;
            }
        }

        if to_delete.is_empty() {
            return Ok(report);
        }

        let (deleted_files, reclaimed_bytes, errors) = tokio::task::spawn_blocking(move || {
            let mut deleted_files = Vec::new();
            let mut reclaimed_bytes = 0u64;
            let mut errors = Vec::new();
            for name in to_delete {
                match remove_uploaded_image_if_safe(
                    &uploads_dir,
                    canonical_uploads.as_deref(),
                    &name,
                ) {
                    Ok(Some(bytes)) => {
                        deleted_files.push(name);
                        reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        errors.push(format!("{name}: {err}"));
                    }
                }
            }
            (deleted_files, reclaimed_bytes, errors)
        })
        .await
        .map_err(|e| {
            OrchestratorError::Internal(anyhow::anyhow!("upload gc delete task join error: {e}"))
        })?;

        report.deleted_files = deleted_files;
        report.reclaimed_bytes = reclaimed_bytes;
        report.errors = errors;

        for err in &report.errors {
            warn!(error = %err, "orphan upload GC failed to remove file");
        }

        Ok(report)
    }

    fn collect_temp_artifact_dirs(&self, work_item_id: &str) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let artifact_root = self.paths.work_item_artifacts_dir(work_item_id);
        if artifact_root.exists() {
            dirs.push(artifact_root);
        }

        let canonical_artifacts_root = fs::canonicalize(&self.paths.artifacts_dir)
            .unwrap_or_else(|_| self.paths.artifacts_dir.clone());
        if let Ok(runs) = self.store.list_stage_runs(work_item_id) {
            for run in runs {
                let p = PathBuf::from(&run.artifact_dir);
                if !p.exists() {
                    continue;
                }
                let p_abs = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
                if p_abs != canonical_artifacts_root
                    && p_abs.starts_with(&canonical_artifacts_root)
                    && !dirs.iter().any(|existing| {
                        let e_abs = fs::canonicalize(existing).unwrap_or_else(|_| existing.clone());
                        p_abs == e_abs || p_abs.starts_with(&e_abs)
                    })
                {
                    dirs.push(p);
                }
            }
        }
        dirs
    }

    /// Cleans up a work item's isolated worktree (including `.flowbench/`), git worktree admin
    /// metadata, empty managed repo worktree dir, local task branch, and temporary execution
    /// artifact directories while retaining DB history (stage runs, handoff JSON, checkpoints).
    async fn cleanup_work_item_workspace(
        &self,
        work_item_id: &str,
        repo: &flowbench_core::Repository,
        stage_run_id: Option<&str>,
        require_merged_into_default: bool,
        auto_triggered: bool,
        update_item_summary: bool,
    ) -> OrchResult<WorkItemCleanupResult> {
        let item = self.store.get_work_item(work_item_id)?;
        let wt_opt = item
            .worktree_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(Path::new);
        let branch_opt = item.branch_name.as_deref().filter(|s| !s.trim().is_empty());

        let git_report = cleanup_worktree_and_branch(
            Path::new(&repo.local_repo_path),
            &repo.default_branch,
            wt_opt,
            branch_opt,
            Some(&self.paths.worktrees_dir),
            require_merged_into_default,
        )
        .await?;

        let mut warnings = git_report.warnings.clone();
        let mut temp_dirs_removed = Vec::new();
        for dir in self.collect_temp_artifact_dirs(work_item_id) {
            if !dir.exists() && dir.symlink_metadata().is_err() {
                continue;
            }
            match remove_path_blocking(dir.clone()).await {
                Ok(()) => temp_dirs_removed.push(dir.to_string_lossy().to_string()),
                Err(err) => warnings.push(format!("删除临时产物目录 {} 失败: {err}", dir.display())),
            }
        }

        let clear_worktree = item.worktree_path.is_some()
            && (git_report.worktree_removed
                || wt_opt.map(|p| !p.exists()).unwrap_or(true));
        let clear_branch = item.branch_name.is_some()
            && (git_report.branch_deleted
                || (git_report.branch_skipped_reason.is_none()
                    && !warnings.iter().any(|w| w.contains("删除本地分支"))));

        let mut parts: Vec<String> = Vec::new();
        if git_report.worktree_removed {
            parts.push("Worktree（含 .flowbench/ 临时目录）".to_string());
        }
        if git_report.branch_deleted
            && let Some(br) = &git_report.branch_name
        {
            parts.push(format!("本地分支 {br}"));
        }
        if !temp_dirs_removed.is_empty() {
            parts.push(format!("{} 个执行临时产物目录", temp_dirs_removed.len()));
        }
        if git_report.empty_worktree_parent_removed {
            parts.push("空仓库 Worktree 父目录".to_string());
        }

        let mut summary = if parts.is_empty() {
            "无可清理的残留 Worktree、分支或临时产物目录".to_string()
        } else {
            format!("已清理 {}", parts.join("、"))
        };
        if let Some(reason) = &git_report.branch_skipped_reason {
            summary.push_str(&format!("；分支未删：{reason}"));
        }
        if !warnings.is_empty() {
            summary.push_str(&format!("；注意：{}", warnings.join(" | ")));
        }

        let _ = self
            .store
            .mark_work_item_integration_cleaned(work_item_id, &summary);

        let next_status_summary = if update_item_summary {
            let base = item.status_summary.trim();
            if base.contains("已清理") || base.contains("已自动清理") {
                None
            } else if base.is_empty() {
                Some(summary.clone())
            } else {
                Some(format!("{base} · {summary}"))
            }
        } else {
            None
        };

        let updated = self.store.clear_work_item_workspace_refs(
            work_item_id,
            clear_worktree,
            clear_branch,
            next_status_summary.as_deref(),
        )?;

        let has_issues = !warnings.is_empty() || git_report.branch_skipped_reason.is_some();
        let cp_title = if auto_triggered {
            "已自动清理 Worktree、分支及执行临时目录"
        } else {
            "已手动清理 Worktree、分支及执行临时目录"
        };
        let cp = self.store.add_checkpoint(
            work_item_id,
            stage_run_id,
            if auto_triggered {
                CheckpointSource::Orchestrator
            } else {
                CheckpointSource::User
            },
            if has_issues {
                CheckpointKind::Warning
            } else {
                CheckpointKind::Milestone
            },
            Some(updated.overall_progress),
            cp_title,
            Some(&summary),
        )?;
        self.emit_event(
            "checkpoint_created",
            Some(work_item_id),
            stage_run_id,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            stage_run_id,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );

        Ok(WorkItemCleanupResult {
            work_item_id: work_item_id.to_string(),
            worktree_removed: git_report.worktree_removed,
            worktree_path: git_report.worktree_path,
            worktree_pruned: git_report.worktree_pruned,
            empty_worktree_parent_removed: git_report.empty_worktree_parent_removed,
            branch_deleted: git_report.branch_deleted,
            branch_name: git_report.branch_name,
            branch_skipped_reason: git_report.branch_skipped_reason,
            temp_dirs_removed,
            warnings,
            summary,
        })
    }

    /// On-demand cleanup endpoint handler: removes a work item's worktree, branch, and temp
    /// artifact directories. Unless `force` is true, refuses to delete an unmerged branch.
    pub async fn cleanup_work_item(
        &self,
        work_item_id: &str,
        force: bool,
    ) -> OrchResult<WorkItemCleanupResult> {
        let item = self.store.get_work_item(work_item_id)?;
        if item.status.is_running()
            || item.status == WorkItemStatus::Queued
            || item.status == WorkItemStatus::PausedForDecision
        {
            return Err(OrchestratorError::Conflict(format!(
                "work item {} in status '{}' cannot be cleaned up right now",
                work_item_id,
                item.status.as_str()
            )));
        }
        if self
            .running
            .lock()
            .expect("running lock")
            .contains_key(work_item_id)
        {
            return Err(OrchestratorError::Conflict(format!(
                "work item {} is currently running",
                work_item_id
            )));
        }

        let repo = self.store.get_repository(&item.repo_id)?;
        if !force {
            let already_landed = item.status == WorkItemStatus::Completed
                && self
                    .store
                    .get_work_item_integration(work_item_id)?
                    .and_then(|i| i.verified_head_sha)
                    .is_some();
            if !already_landed {
                let merge_check = check_branch_merged_into_default(
                    Path::new(&repo.local_repo_path),
                    &repo.default_branch,
                    item.worktree_path.as_deref().map(Path::new),
                    item.branch_name.as_deref(),
                    item.base_commit_sha.as_deref(),
                    item.head_commit_sha.as_deref(),
                )
                .await?;
                match merge_check {
                    // Nothing was fixed here, so an unchanged branch does not make it completed.
                    ExternalMergeCheck::MergedIntoDefault { .. }
                        if matches!(
                            item.status,
                            WorkItemStatus::ExternalHandling | WorkItemStatus::HandedOver
                        ) => {}
                    ExternalMergeCheck::MergedIntoDefault {
                        target_ref,
                        branch_tip_sha,
                    } => {
                        let existing = self.store.get_work_item_integration(work_item_id)?;
                        let integ = WorkItemIntegration {
                            work_item_id: work_item_id.to_string(),
                            strategy: existing
                                .as_ref()
                                .map(|e| e.strategy)
                                .unwrap_or(IntegrationStrategy::Merge),
                            target_branch: repo.default_branch.clone(),
                            push_default_branch: existing
                                .as_ref()
                                .map(|e| e.push_default_branch)
                                .unwrap_or(false),
                            squash_commits: existing
                                .as_ref()
                                .map(|e| e.squash_commits)
                                .unwrap_or(true),
                            target_base_sha: existing
                                .as_ref()
                                .and_then(|e| e.target_base_sha.clone())
                                .or_else(|| item.base_commit_sha.clone()),
                            had_conflicts: existing
                                .as_ref()
                                .map(|e| e.had_conflicts)
                                .unwrap_or(false),
                            conflict_files: existing
                                .as_ref()
                                .map(|e| e.conflict_files.clone())
                                .unwrap_or_default(),
                            verified_head_sha: Some(branch_tip_sha),
                            last_error: None,
                            cleaned_at: None,
                            cleanup_summary: None,
                            updated_at: Utc::now(),
                        };
                        let _ = self.store.upsert_work_item_integration(&integ);
                        if item.status != WorkItemStatus::Completed {
                            let _ = self.store.update_work_item_delivery(
                                work_item_id,
                                WorkItemStatus::Completed,
                                None,
                                None,
                                &format!("检测到分支已手动合入 {target_ref}"),
                            );
                        }
                    }
                    ExternalMergeCheck::WorktreeHasUncommittedChanges => {
                        return Err(OrchestratorError::Conflict(
                            "隔离 Worktree 存在未提交改动，已阻止清理以防丢失工作成果".to_string(),
                        ));
                    }
                    ExternalMergeCheck::NotMerged => {
                        return Err(OrchestratorError::Conflict(format!(
                            "当前任务分支尚未合入默认分支 '{}'，请先完成合入或使用强制清理",
                            repo.default_branch
                        )));
                    }
                }
            }
        }

        self.cleanup_work_item_workspace(work_item_id, &repo, None, !force, false, true)
            .await
    }

    /// Scans non-running work items whose repositories enable `auto_cleanup_after_merge` to detect
    /// branches manually merged into `default_branch` outside FlowBench (e.g. via terminal git
    /// merge/rebase or merged PR), marks them completed, and cleans up their worktrees, branches,
    /// and temporary execution directories.
    pub async fn reconcile_manually_merged_work_items(
        &self,
    ) -> OrchResult<Vec<WorkItemCleanupResult>> {
        let global_pipeline = self.store.get_pipeline_config()?;
        let items = self.store.list_work_items(&WorkItemFilter {
            archived: ArchivedFilter::All,
            ..Default::default()
        })?;
        let mut results = Vec::new();

        for item in items {
            if !matches!(
                item.status,
                WorkItemStatus::AwaitingApproval
                    | WorkItemStatus::Delivered
                    | WorkItemStatus::Completed
            ) {
                continue;
            }
            let has_workspace = item
                .worktree_path
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
                || item
                    .branch_name
                    .as_deref()
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false);
            if !has_workspace {
                continue;
            }
            if self
                .running
                .lock()
                .expect("running lock")
                .contains_key(&item.id)
            {
                continue;
            }

            let Ok(repo) = self.store.get_repository(&item.repo_id) else {
                continue;
            };
            let pipeline = global_pipeline.merge_override(repo.pipeline_override.as_ref());
            if !pipeline.integration_policy.auto_cleanup_after_merge {
                continue;
            }

            let Ok(ExternalMergeCheck::MergedIntoDefault {
                target_ref,
                branch_tip_sha,
            }) = check_branch_merged_into_default(
                Path::new(&repo.local_repo_path),
                &repo.default_branch,
                item.worktree_path.as_deref().map(Path::new),
                item.branch_name.as_deref(),
                item.base_commit_sha.as_deref(),
                item.head_commit_sha.as_deref(),
            )
            .await
            else {
                continue;
            };

            // Re-check state to avoid racing with a concurrent user action (deliver/retry/delete)
            if self
                .running
                .lock()
                .expect("running lock")
                .contains_key(&item.id)
            {
                continue;
            }
            let Ok(fresh) = self.store.get_work_item(&item.id) else {
                continue;
            };
            if !matches!(
                fresh.status,
                WorkItemStatus::AwaitingApproval
                    | WorkItemStatus::Delivered
                    | WorkItemStatus::Completed
            ) {
                continue;
            }

            let existing = self
                .store
                .get_work_item_integration(&item.id)
                .ok()
                .flatten();
            let integ = WorkItemIntegration {
                work_item_id: item.id.clone(),
                strategy: existing
                    .as_ref()
                    .map(|e| e.strategy)
                    .unwrap_or(IntegrationStrategy::Merge),
                target_branch: repo.default_branch.clone(),
                push_default_branch: existing
                    .as_ref()
                    .map(|e| e.push_default_branch)
                    .unwrap_or(false),
                squash_commits: existing
                    .as_ref()
                    .map(|e| e.squash_commits)
                    .unwrap_or(true),
                target_base_sha: existing
                    .as_ref()
                    .and_then(|e| e.target_base_sha.clone())
                    .or_else(|| fresh.base_commit_sha.clone()),
                had_conflicts: existing.as_ref().map(|e| e.had_conflicts).unwrap_or(false),
                conflict_files: existing
                    .as_ref()
                    .map(|e| e.conflict_files.clone())
                    .unwrap_or_default(),
                verified_head_sha: Some(branch_tip_sha.clone()),
                last_error: None,
                cleaned_at: None,
                cleanup_summary: None,
                updated_at: Utc::now(),
            };
            let _ = self.store.upsert_work_item_integration(&integ);
            let _ = self
                .store
                .update_work_item_head_sha(&item.id, &branch_tip_sha);

            match self
                .cleanup_work_item_workspace(&item.id, &repo, None, true, true, false)
                .await
            {
                Ok(res) => {
                    let final_summary = format!(
                        "检测到分支已手动合入 {target_ref} · {}",
                        res.summary
                    );
                    if let Ok(updated) = self.store.update_work_item_delivery(
                        &item.id,
                        WorkItemStatus::Completed,
                        None,
                        None,
                        &final_summary,
                    ) {
                        self.emit_event(
                            "work_item_updated",
                            Some(&item.id),
                            None,
                            serde_json::to_value(&updated).unwrap_or(json!({})),
                        );
                        if fresh.status != WorkItemStatus::Completed {
                            self.record_work_item_notification(
                                &updated,
                                Some(&repo),
                                NotificationKind::TaskCompleted,
                                NotificationSeverity::Success,
                                format!("检测到分支已合入，任务已完成 · {}", updated.display_ref()),
                                format!("{} — {}", updated.title, final_summary),
                                Some("deliver"),
                            );
                        }
                    }
                    results.push(res);
                }
                Err(err) => {
                    warn!(work_item_id = %item.id, error = %err, "auto cleanup after manual merge failed");
                }
            }
        }

        Ok(results)
    }

    /// Permanently deletes a single work item, signaling any running Agent process to stop,
    /// removing its database record, atomically staging idle worktree/artifact directories out
    /// of the way for immediate response, and completing recursive disk & git cleanup asynchronously.
    pub async fn delete_work_item(&self, work_item_id: &str) -> OrchResult<WorkItem> {
        let _ = self.store.get_work_item(work_item_id)?;
        let active_ids = self.signal_stop_for_items(&[work_item_id.to_string()]);
        let was_running = !active_ids.is_empty();
        let deleted = self.store.delete_work_item(work_item_id)?;
        let cleanup_job = self.prepare_deleted_item_cleanup(deleted.clone(), was_running);
        self.emit_event(
            "work_item_deleted",
            Some(&deleted.id),
            None,
            json!({ "id": deleted.id }),
        );
        self.spawn_background_delete_cleanup(active_ids, vec![cleanup_job]);
        Ok(deleted)
    }

    /// Permanently deletes multiple work items in batch, signaling any running Agent processes,
    /// deleting their DB rows in a single transaction, staging idle directories out of the way,
    /// and running recursive disk & git cleanup asynchronously in the background.
    pub async fn delete_work_items(&self, ids: &[String]) -> OrchResult<BatchDeleteResult> {
        let mut unique_ids = Vec::new();
        for raw in ids {
            let id = raw.trim();
            if !id.is_empty() && !unique_ids.iter().any(|existing: &String| existing == id) {
                unique_ids.push(id.to_string());
            }
        }
        if unique_ids.is_empty() {
            return Err(OrchestratorError::BadRequest(
                "请至少选择一个要删除的工作任务".to_string(),
            ));
        }

        let active_ids = self.signal_stop_for_items(&unique_ids);
        let active_set: HashSet<&str> = active_ids.iter().map(String::as_str).collect();
        let (deleted_items, not_found_ids) = self.store.delete_work_items(&unique_ids)?;
        let mut deleted_ids = Vec::with_capacity(deleted_items.len());
        let mut cleanup_jobs = Vec::with_capacity(deleted_items.len());
        for item in deleted_items {
            let id = item.id.clone();
            let was_running = active_set.contains(id.as_str());
            cleanup_jobs.push(self.prepare_deleted_item_cleanup(item, was_running));
            self.emit_event(
                "work_item_deleted",
                Some(&id),
                None,
                json!({ "id": id }),
            );
            deleted_ids.push(id);
        }

        self.spawn_background_delete_cleanup(active_ids, cleanup_jobs);

        Ok(BatchDeleteResult {
            deleted_ids,
            not_found_ids,
        })
    }

    /// Archives a single completed or delivered work item so it moves into the archive list
    /// and no longer appears in the console task list.
    pub async fn archive_work_item(&self, work_item_id: &str) -> OrchResult<WorkItem> {
        let updated = self.store.mark_work_item_archived(work_item_id)?;
        let cp = self.store.add_checkpoint(
            work_item_id,
            None,
            CheckpointSource::User,
            CheckpointKind::StateChange,
            Some(updated.overall_progress),
            "已归档任务",
            Some("已收纳至归档列表，不再显示在工作台任务列表"),
        )?;
        self.emit_event(
            "checkpoint_created",
            Some(work_item_id),
            None,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            None,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        Ok(updated)
    }

    /// Unarchives a single archived work item so it returns to the console task list.
    pub async fn unarchive_work_item(&self, work_item_id: &str) -> OrchResult<WorkItem> {
        let updated = self.store.mark_work_item_unarchived(work_item_id)?;
        let cp = self.store.add_checkpoint(
            work_item_id,
            None,
            CheckpointSource::User,
            CheckpointKind::StateChange,
            Some(updated.overall_progress),
            "已取消归档",
            Some("已移回工作台任务列表"),
        )?;
        self.emit_event(
            "checkpoint_created",
            Some(work_item_id),
            None,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            None,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        Ok(updated)
    }

    /// Archives multiple completed or delivered work items in batch.
    pub async fn archive_work_items(&self, ids: &[String]) -> OrchResult<BatchArchiveResult> {
        let mut unique_ids = Vec::new();
        for raw in ids {
            let id = raw.trim();
            if !id.is_empty() && !unique_ids.iter().any(|existing: &String| existing == id) {
                unique_ids.push(id.to_string());
            }
        }
        if unique_ids.is_empty() {
            return Err(OrchestratorError::BadRequest(
                "请至少选择一个要归档的工作任务".to_string(),
            ));
        }

        let (archived_items, skipped_ids, not_found_ids) =
            self.store.archive_work_items(&unique_ids)?;
        let mut archived_ids = Vec::with_capacity(archived_items.len());
        for item in archived_items {
            let _ = self.store.add_checkpoint(
                &item.id,
                None,
                CheckpointSource::User,
                CheckpointKind::StateChange,
                Some(item.overall_progress),
                "已归档任务",
                Some("已收纳至归档列表，不再显示在工作台任务列表"),
            );
            self.emit_event(
                "work_item_updated",
                Some(&item.id),
                None,
                serde_json::to_value(&item).unwrap_or(json!({})),
            );
            archived_ids.push(item.id);
        }

        Ok(BatchArchiveResult {
            archived_ids,
            skipped_ids,
            not_found_ids,
        })
    }

    /// Unarchives multiple archived work items in batch.
    pub async fn unarchive_work_items(&self, ids: &[String]) -> OrchResult<BatchUnarchiveResult> {
        let mut unique_ids = Vec::new();
        for raw in ids {
            let id = raw.trim();
            if !id.is_empty() && !unique_ids.iter().any(|existing: &String| existing == id) {
                unique_ids.push(id.to_string());
            }
        }
        if unique_ids.is_empty() {
            return Err(OrchestratorError::BadRequest(
                "请至少选择一个要取消归档的工作任务".to_string(),
            ));
        }

        let (unarchived_items, skipped_ids, not_found_ids) =
            self.store.unarchive_work_items(&unique_ids)?;
        let mut unarchived_ids = Vec::with_capacity(unarchived_items.len());
        for item in unarchived_items {
            let _ = self.store.add_checkpoint(
                &item.id,
                None,
                CheckpointSource::User,
                CheckpointKind::StateChange,
                Some(item.overall_progress),
                "已取消归档",
                Some("已移回工作台任务列表"),
            );
            self.emit_event(
                "work_item_updated",
                Some(&item.id),
                None,
                serde_json::to_value(&item).unwrap_or(json!({})),
            );
            unarchived_ids.push(item.id);
        }

        Ok(BatchUnarchiveResult {
            unarchived_ids,
            skipped_ids,
            not_found_ids,
        })
    }

    pub async fn submit_decisions(
        &self,
        work_item_id: &str,
        mut req: SubmitDecisionsRequest,
    ) -> OrchResult<WorkItem> {
        let item = self.store.get_work_item(work_item_id)?;
        if item.status != WorkItemStatus::PausedForDecision {
            return Err(OrchestratorError::Conflict(format!(
                "work item {} is in status '{}', not 'paused_for_decision'",
                work_item_id,
                item.status.as_str()
            )));
        }
        if req.decisions.is_empty() {
            return Err(OrchestratorError::BadRequest(
                "at least one blocker decision is required".to_string(),
            ));
        }

        let open_before = self.store.list_blockers(work_item_id, true)?;
        if req.resume_target_override.is_some() {
            // Later stages are told to report unfinished outside work again, unless the user
            // chose to go on without it.
            for decision in &mut req.decisions {
                let skips_assist = open_before
                    .iter()
                    .find(|b| b.id == decision.blocker_id)
                    .and_then(|b| b.external_assist_of(decision.selected_option_id.as_deref()))
                    .is_some();
                if skips_assist {
                    let note = decision.custom_instruction.as_deref().unwrap_or("").trim();
                    decision.custom_instruction =
                        Some(format!("{note}\n{SKIP_ASSIST_NOTE}").trim().to_string());
                }
            }
        }
        let all_after = self.store.resolve_blockers(work_item_id, &req.decisions)?;
        let remaining_open: Vec<&DecisionBlocker> = all_after
            .iter()
            .filter(|b| b.status == flowbench_core::BlockerStatus::Open)
            .collect();

        let cp = self.store.add_checkpoint(
            work_item_id,
            None,
            CheckpointSource::User,
            CheckpointKind::DecisionSubmitted,
            Some(item.overall_progress),
            &format!("已提交 {} 项卡点决策", req.decisions.len()),
            Some(&format!("剩余未决卡点: {}", remaining_open.len())),
        )?;
        self.emit_event(
            "decision_submitted",
            Some(work_item_id),
            None,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );

        // Only resume pipeline once ALL open blockers for this work item are resolved
        if !remaining_open.is_empty() {
            let refreshed = self.store.get_work_item(work_item_id)?;
            self.emit_event(
                "work_item_updated",
                Some(work_item_id),
                None,
                serde_json::to_value(&refreshed).unwrap_or(json!({})),
            );
            return Ok(refreshed);
        }

        let repo = self.store.get_repository(&item.repo_id)?;
        let global_pipeline = self.store.get_pipeline_config()?;
        let pipeline = global_pipeline.merge_override(repo.pipeline_override.as_ref());

        // Determine resume target: user override > if ANY resolved blocker needs current_stage_rerun > next_stage_with_decision
        let resolved_in_batch: Vec<&DecisionBlocker> = open_before
            .iter()
            .filter(|b| req.decisions.iter().any(|d| d.blocker_id == b.id))
            .collect();

        let effective_target = req.resume_target_override.unwrap_or_else(|| {
            if resolved_in_batch
                .iter()
                .any(|b| b.resume_target == ResumeTarget::CurrentStageRerun)
            {
                ResumeTarget::CurrentStageRerun
            } else {
                ResumeTarget::NextStageWithDecision
            }
        });

        let blocker_stage_str = resolved_in_batch
            .last()
            .map(|b| b.stage.as_str())
            .or(item.current_stage.as_deref())
            .unwrap_or("analysis");

        if blocker_stage_str == "preparing" {
            let updated = self.store.mark_work_item_retry(
                work_item_id,
                None,
                "已收到卡点决策，重新初始化 Worktree 并继续流水线",
            )?;
            self.manually_resumed
                .lock()
                .expect("manual lock")
                .insert(work_item_id.to_string());
            self.emit_event(
                "work_item_updated",
                Some(work_item_id),
                None,
                serde_json::to_value(&updated).unwrap_or(json!({})),
            );
            self.wake_dispatcher();
            return Ok(updated);
        }

        let blocker_stage =
            StageKind::from_db_str(blocker_stage_str).unwrap_or(StageKind::Analysis);

        if req.resume_target_override.is_none() {
            // Decisions of one run may arrive in several requests, so look at all of them.
            let run_ids: Vec<&str> = resolved_in_batch
                .iter()
                .filter_map(|b| b.stage_run_id.as_deref())
                .collect();
            let decided: Vec<&DecisionBlocker> = all_after
                .iter()
                .filter(|b| {
                    resolved_in_batch.iter().any(|r| r.id == b.id)
                        || b.stage_run_id
                            .as_deref()
                            .is_some_and(|run| run_ids.contains(&run))
                })
                .collect();
            // Later stages may have changed code already, which must not be dropped silently.
            let closes = matches!(blocker_stage, StageKind::Analysis | StageKind::Plan)
                && decided.iter().all(|b| {
                    b.external_assist_of(b.selected_option_id.as_deref())
                        .is_some_and(|assist| assist.closes_task)
                });
            let assists: Vec<String> = decided
                .iter()
                .filter_map(|b| {
                    let assist = b.external_assist_of(b.selected_option_id.as_deref())?;
                    let party = assist.party.trim();
                    Some(if party.is_empty() {
                        b.title.clone()
                    } else {
                        format!("{party}：{}", b.title)
                    })
                })
                .collect();
            if !assists.is_empty() {
                if blocker_stage == StageKind::Integrate {
                    // The outside work may change what was verified.
                    let _ = self
                        .store
                        .clear_work_item_integration_verified_sha(work_item_id);
                }
                let note = assists.join("；");
                if closes {
                    return self.enter_external_handling(
                        work_item_id,
                        None,
                        blocker_stage,
                        CheckpointSource::User,
                        item.overall_progress,
                        &format!("{NO_CHANGE_NEEDED}需外部处理：{note}"),
                    );
                }
                let summary = if item.is_github_issue() {
                    format!("已挂起等待外部协助（检测到 Issue 新动态后自动唤醒）：{note}")
                } else {
                    format!("已挂起等待外部协助：{note}")
                };
                // The current stage runs again afterwards: its findings predate the outside work.
                return self.suspend_waiting_external(
                    work_item_id,
                    blocker_stage.as_str(),
                    &note,
                    &item.source_updated_at,
                    &summary,
                    "已挂起等待外部协助",
                    &note,
                );
            }
        }

        if blocker_stage == StageKind::Integrate {
            let selected_ids: Vec<&str> = req
                .decisions
                .iter()
                .filter_map(|d| d.selected_option_id.as_deref())
                .collect();

            if selected_ids.contains(&"opt-back-to-implement") {
                if let Some(wt) = item.worktree_path.as_deref() {
                    let _ = abort_worktree_integration(Path::new(wt)).await;
                }
                let _ = self
                    .store
                    .clear_work_item_integration_verified_sha(work_item_id);
                let updated = self.store.mark_work_item_retry(
                    work_item_id,
                    Some(StageKind::Implement.as_str()),
                    "已带着合入校验失败原因打回 Implement 阶段修复",
                )?;
                self.manually_resumed
                    .lock()
                    .expect("manual lock")
                    .insert(work_item_id.to_string());
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&updated).unwrap_or(json!({})),
                );
                self.wake_dispatcher();
                return Ok(updated);
            }

            if selected_ids.contains(&"opt-back-to-approval") {
                if let Some(wt) = item.worktree_path.as_deref() {
                    let _ = abort_worktree_integration(Path::new(wt)).await;
                }
                let _ = self
                    .store
                    .clear_work_item_integration_verified_sha(work_item_id);
                let updated = self.store.update_work_item_state(
                    work_item_id,
                    WorkItemStatus::AwaitingApproval,
                    Some("deliver"),
                    100,
                    "已放弃本次合入，返回待审批交付状态",
                )?;
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&updated).unwrap_or(json!({})),
                );
                return Ok(updated);
            }

            if selected_ids.contains(&"opt-complete-local-only") {
                let mut final_summary =
                    format!("已合入本地默认分支 {}（未推送远端）", repo.default_branch);
                if pipeline.integration_policy.auto_cleanup_after_merge {
                    match self
                        .cleanup_work_item_workspace(work_item_id, &repo, None, true, true, false)
                        .await
                    {
                        Ok(res) => {
                            final_summary = format!("{final_summary} · {}", res.summary);
                        }
                        Err(err) => {
                            warn!(work_item_id = %work_item_id, error = %err, "auto cleanup after local-only completion failed");
                        }
                    }
                }
                let updated = self.store.update_work_item_delivery(
                    work_item_id,
                    WorkItemStatus::Completed,
                    None,
                    None,
                    &final_summary,
                )?;
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&updated).unwrap_or(json!({})),
                );
                self.record_work_item_notification(
                    &updated,
                    Some(&repo),
                    NotificationKind::TaskCompleted,
                    NotificationSeverity::Success,
                    format!("任务已完成 · {}", updated.display_ref()),
                    format!("{} — {}", updated.title, final_summary),
                    Some(StageKind::Integrate.as_str()),
                );
                return Ok(updated);
            }

            // Preserve verified_head_sha only when retrying local landing or remote push;
            // clear it when re-running verification so the Agent check genuinely re-executes.
            let keep_verified =
                selected_ids.contains(&"opt-retry-land") || selected_ids.contains(&"opt-retry-push");
            if !keep_verified {
                let _ = self
                    .store
                    .clear_work_item_integration_verified_sha(work_item_id);
            }

            let summary = if selected_ids.contains(&"opt-retry-push") {
                format!("已收到确认，重试推送 {} 到 origin", repo.default_branch)
            } else if selected_ids.contains(&"opt-retry-land") {
                format!("已收到确认，重试落地已校验提交到本地 {}", repo.default_branch)
            } else {
                format!("已收到卡点决策，重新执行 {} 合入检查校验", repo.default_branch)
            };

            let updated = self.store.mark_work_item_retry(
                work_item_id,
                Some(StageKind::Integrate.as_str()),
                &summary,
            )?;
            self.manually_resumed
                .lock()
                .expect("manual lock")
                .insert(work_item_id.to_string());
            self.emit_event(
                "work_item_updated",
                Some(work_item_id),
                None,
                serde_json::to_value(&updated).unwrap_or(json!({})),
            );
            self.wake_dispatcher();
            return Ok(updated);
        }

        let selected_ids: Vec<&str> = req
            .decisions
            .iter()
            .filter_map(|d| d.selected_option_id.as_deref())
            .collect();

        let next_stage = match effective_target {
            ResumeTarget::CurrentStageRerun => Some(blocker_stage),
            ResumeTarget::NextStageWithDecision => pipeline.next_enabled_stage(blocker_stage),
        };

        let updated = match next_stage {
            Some(target) => {
                let u = self.store.mark_work_item_retry(
                    work_item_id,
                    Some(target.as_str()),
                    &format!(
                        "已收到卡点决策，自动继续执行 {} 阶段",
                        target.display_name()
                    ),
                )?;
                self.manually_resumed
                    .lock()
                    .expect("manual lock")
                    .insert(work_item_id.to_string());
                self.wake_dispatcher();
                u
            }
            None => {
                if !selected_ids.contains(&"opt-proceed-approval")
                    && let Some(strategy) = pipeline
                        .integration_policy
                        .auto_mode
                        .integration_strategy()
                {
                    let integration = WorkItemIntegration {
                        work_item_id: work_item_id.to_string(),
                        strategy,
                        target_branch: repo.default_branch.clone(),
                        push_default_branch: pipeline.integration_policy.auto_push_default_branch,
                        squash_commits: pipeline.integration_policy.squash_commits,
                        target_base_sha: None,
                        had_conflicts: false,
                        conflict_files: vec![],
                        verified_head_sha: None,
                        last_error: None,
                        cleaned_at: None,
                        cleanup_summary: None,
                        updated_at: Utc::now(),
                    };
                    self.store.upsert_work_item_integration(&integration)?;
                    let u = self.store.mark_work_item_retry(
                        work_item_id,
                        Some(StageKind::Integrate.as_str()),
                        &format!(
                            "已确认最终阶段卡点决策，自动执行 {} 到 {}",
                            strategy.display_label(),
                            repo.default_branch
                        ),
                    )?;
                    self.manually_resumed
                        .lock()
                        .expect("manual lock")
                        .insert(work_item_id.to_string());
                    self.wake_dispatcher();
                    u
                } else {
                    let completed_to_approval = self.store.update_work_item_state(
                        work_item_id,
                        WorkItemStatus::AwaitingApproval,
                        Some("deliver"),
                        100,
                        "已确认最终阶段卡点决策，等待人工审批交付",
                    )?;
                    self.record_work_item_notification(
                        &completed_to_approval,
                        Some(&repo),
                        NotificationKind::TaskCompleted,
                        NotificationSeverity::Success,
                        format!(
                            "任务处理完成，待审批交付 · {}",
                            completed_to_approval.display_ref()
                        ),
                        format!(
                            "{} — 已确认最终阶段卡点决策，等待人工审批交付",
                            completed_to_approval.title
                        ),
                        Some("deliver"),
                    );
                    completed_to_approval
                }
            }
        };

        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            None,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        Ok(updated)
    }

    /// Suspends a `paused_for_decision` work item in `waiting_external` status (e.g., awaiting
    /// QA retest logs or author clarification), optionally posting a follow-up comment to the
    /// linked GitHub Issue first. Dismisses current open blockers so they do not pollute future
    /// runs, and records the baseline external `updated_at` timestamp so polling/webhooks wake
    /// the work item automatically when new external replies arrive.
    pub async fn wait_external_work_item(
        &self,
        work_item_id: &str,
        req: WaitExternalRequest,
    ) -> OrchResult<WorkItem> {
        let item = self.store.get_work_item(work_item_id)?;
        if item.status != WorkItemStatus::PausedForDecision {
            return Err(OrchestratorError::Conflict(format!(
                "work item {} is in status '{}', only 'paused_for_decision' items can wait for external reply",
                work_item_id,
                item.status.as_str()
            )));
        }

        let open_blockers = self.store.list_blockers(work_item_id, true)?;
        let repo = self.store.get_repository(&item.repo_id)?;
        let general = self.store.get_general_settings()?;

        let resume_stage_str = open_blockers
            .last()
            .map(|b| b.stage.as_str())
            .or(item.current_stage.as_deref())
            .filter(|s| *s != "preparing")
            .unwrap_or(StageKind::Analysis.as_str())
            .to_string();

        let note = req
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                let titles: Vec<&str> = open_blockers.iter().map(|b| b.title.as_str()).collect();
                if titles.is_empty() {
                    "等待外部回复或补充复现信息".to_string()
                } else {
                    titles.join("；")
                }
            });

        let mut baseline_updated_at = item.source_updated_at.clone();
        let mut posted_comment_url: Option<String> = None;

        if req.post_comment {
            if !item.is_github_issue() {
                return Err(OrchestratorError::BadRequest(
                    "手动提交的问题描述没有关联 GitHub Issue，不支持自动发表 GitHub 评论"
                        .to_string(),
                ));
            }
            let comment_body = req
                .comment_body
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    OrchestratorError::BadRequest(
                        "勾选发表 GitHub 追问评论时，评论正文不能为空".to_string(),
                    )
                })?;

            let (url, comment_ts) = self
                .github
                .create_issue_comment_detailed(
                    &repo.owner,
                    &repo.name,
                    item.external_number,
                    comment_body,
                    None,
                    general.github_pat.as_deref(),
                )
                .await
                .map_err(OrchestratorError::Internal)?;
            if !url.is_empty() {
                posted_comment_url = Some(url);
            }

            // Refresh issue updated_at immediately after our own comment so our own follow-up
            // comment never self-triggers a false automatic wake-up on the next poll!
            if let Ok(fresh_issue) = self
                .github
                .get_issue(
                    &repo.owner,
                    &repo.name,
                    item.external_number,
                    None,
                    general.github_pat.as_deref(),
                )
                .await
            {
                baseline_updated_at =
                    max_rfc3339_timestamp(&baseline_updated_at, &fresh_issue.updated_at);
            } else if let Some(ts) = comment_ts {
                baseline_updated_at = max_rfc3339_timestamp(&baseline_updated_at, &ts);
            } else {
                baseline_updated_at = max_rfc3339_timestamp(&baseline_updated_at, &Utc::now().to_rfc3339());
            }
        }

        let summary = if item.is_github_issue() {
            if posted_comment_url.is_some() {
                format!("已发表追问评论并挂起等待外部回复：{note}")
            } else {
                format!("已挂起等待外部回复（检测到 Issue 新动态后自动唤醒）：{note}")
            }
        } else {
            format!("已挂起等待补充信息：{note}")
        };

        let cp_detail = match &posted_comment_url {
            Some(url) => format!("{note} · 已发表 GitHub 追问评论：{url}"),
            None => note.clone(),
        };
        self.suspend_waiting_external(
            work_item_id,
            &resume_stage_str,
            &note,
            &baseline_updated_at,
            &summary,
            "已挂起等待外部回复",
            &cp_detail,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn suspend_waiting_external(
        &self,
        work_item_id: &str,
        resume_stage: &str,
        note: &str,
        baseline_updated_at: &str,
        summary: &str,
        checkpoint_title: &str,
        checkpoint_detail: &str,
    ) -> OrchResult<WorkItem> {
        let updated = self.store.mark_work_item_waiting_external(
            work_item_id,
            Some(resume_stage),
            note,
            baseline_updated_at,
            summary,
        )?;
        let cp = self.store.add_checkpoint(
            work_item_id,
            None,
            CheckpointSource::User,
            CheckpointKind::StateChange,
            Some(updated.overall_progress),
            checkpoint_title,
            Some(checkpoint_detail),
        )?;
        self.emit_event(
            "checkpoint_created",
            Some(work_item_id),
            None,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            None,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        Ok(updated)
    }

    /// Stops a task whose problem has to be solved outside this repository, until the user has
    /// handed it over.
    fn enter_external_handling(
        &self,
        work_item_id: &str,
        stage_run_id: Option<&str>,
        stage: StageKind,
        source: CheckpointSource,
        overall_progress: i32,
        summary: &str,
    ) -> OrchResult<WorkItem> {
        let updated = self.store.update_work_item_state(
            work_item_id,
            WorkItemStatus::ExternalHandling,
            Some(stage.as_str()),
            overall_progress,
            summary,
        )?;
        let cp = self.store.add_checkpoint(
            work_item_id,
            stage_run_id,
            source,
            CheckpointKind::StateChange,
            Some(overall_progress),
            "需外部处理，等待转交",
            Some(summary),
        )?;
        self.emit_event(
            "checkpoint_created",
            Some(work_item_id),
            stage_run_id,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            stage_run_id,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        Ok(updated)
    }

    /// Finishes an `external_handling` task once the user has told whoever is responsible.
    pub async fn complete_handover(&self, work_item_id: &str) -> OrchResult<WorkItem> {
        let item = self.store.get_work_item(work_item_id)?;
        if item.status != WorkItemStatus::ExternalHandling {
            return Err(OrchestratorError::Conflict(format!(
                "work item {} is in status '{}', not 'external_handling'",
                work_item_id,
                item.status.as_str()
            )));
        }
        let what = item
            .status_summary
            .strip_prefix(NO_CHANGE_NEEDED)
            .unwrap_or(&item.status_summary);
        let updated = self.store.update_work_item_state(
            work_item_id,
            WorkItemStatus::HandedOver,
            item.current_stage.as_deref(),
            item.overall_progress,
            &format!("已完成转交，{what}"),
        )?;
        let cp = self.store.add_checkpoint(
            work_item_id,
            None,
            CheckpointSource::User,
            CheckpointKind::StateChange,
            Some(updated.overall_progress),
            "已完成转交",
            Some(what),
        )?;
        self.emit_event(
            "checkpoint_created",
            Some(work_item_id),
            None,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            None,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        Ok(updated)
    }

    pub async fn retry_work_item(
        &self,
        work_item_id: &str,
        start_stage: Option<StageKind>,
        feedback: Option<String>,
    ) -> OrchResult<WorkItem> {
        let item = self.store.get_work_item(work_item_id)?;
        let effective_start_stage = start_stage.or_else(|| {
            if item.status == WorkItemStatus::WaitingExternal {
                item.paused_from_stage
                    .as_deref()
                    .or(item.current_stage.as_deref())
                    .and_then(StageKind::from_db_str)
            } else {
                None
            }
        });
        if let Some(fb) = feedback.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let feedback_stage = effective_start_stage.unwrap_or(StageKind::Implement);
            let (title, context, impact) = if item.status == WorkItemStatus::WaitingExternal {
                (
                    "用户补充外部回复信息".to_string(),
                    "任务处于等待外部回复状态期间，用户补充了新的上下文或复测信息并恢复处理。"
                        .to_string(),
                    "请结合该补充信息继续分析或实施。".to_string(),
                )
            } else {
                (
                    "人工审阅补充修改意见".to_string(),
                    "用户在审阅阶段打回修改并提供了明确指令。".to_string(),
                    "需按审阅意见修改代码并重新验证。".to_string(),
                )
            };
            // Record reviewer / external feedback as a resolved decision so subsequent stages receive it via {{handoff.user_decisions}}
            let created = self.store.create_blockers(
                work_item_id,
                None,
                feedback_stage.as_str(),
                &[BlockerSpec {
                    id: format!("review-{}", Utc::now().timestamp()),
                    category: BlockerCategory::Ambiguity,
                    severity: BlockerSeverity::ConfirmationRequired,
                    title,
                    brief: String::new(),
                    context,
                    impact,
                    resume_target: ResumeTarget::CurrentStageRerun,
                    recommended_option_id: None,
                    recommendation_reason: None,
                    options: vec![],
                    allow_custom_input: true,
                }],
            )?;
            if let Some(blk) = created.first() {
                let _ = self.store.resolve_blockers(
                    work_item_id,
                    &[flowbench_core::BlockerDecisionInput {
                        blocker_id: blk.id.clone(),
                        selected_option_id: Some("__custom__".to_string()),
                        custom_instruction: Some(fb.to_string()),
                    }],
                );
            }
        }

        let target_stage = effective_start_stage.map(|s| s.as_str());
        let retry_summary = if item.status == WorkItemStatus::WaitingExternal {
            "已收到外部补充信息，重新加入自动化处理队列"
        } else {
            "已手动重新加入自动化处理队列"
        };
        let updated = self.store.mark_work_item_retry(
            work_item_id,
            target_stage,
            retry_summary,
        )?;
        self.manually_resumed
            .lock()
            .expect("manual lock")
            .insert(work_item_id.to_string());
        let _ = self.store.add_checkpoint(
            work_item_id,
            None,
            CheckpointSource::User,
            CheckpointKind::StateChange,
            Some(item.overall_progress),
            "用户触发重新处理",
            feedback.as_deref(),
        );
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            None,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        self.wake_dispatcher();
        Ok(updated)
    }

    pub async fn get_work_item_diff(&self, work_item_id: &str) -> OrchResult<WorktreeDiff> {
        let item = self.store.get_work_item(work_item_id)?;
        if let Some(wt) = item.worktree_path.as_deref()
            && Path::new(wt).exists()
        {
            let diff = collect_diff(Path::new(wt), item.base_commit_sha.as_deref()).await?;
            return Ok(diff);
        }

        // Worktree has been cleaned up after merge: fall back to read-only commit-range diff
        // directly from the main repository so users can still inspect what landed.
        if let Some(integ) = self.store.get_work_item_integration(work_item_id)?
            && let (Some(base_sha), Some(head_sha)) = (
                integ.target_base_sha.as_deref(),
                integ.verified_head_sha.as_deref(),
            )
            && let Ok(repo) = self.store.get_repository(&item.repo_id)
        {
            let diff = collect_commit_range_diff(
                Path::new(&repo.local_repo_path),
                base_sha,
                head_sha,
                &integ.target_branch,
            )
            .await?;
            return Ok(diff);
        }

        Err(OrchestratorError::BadRequest(
            "work item does not have an active worktree".to_string(),
        ))
    }

    /// Lists the commits a work item produced. Once `merged_into` is set, these are the ones found
    /// on the default branch now, even if it has been rebased since they landed.
    pub async fn get_work_item_commits(&self, work_item_id: &str) -> OrchResult<WorkItemCommits> {
        let item = self.store.get_work_item(work_item_id)?;
        let repo = self.store.get_repository(&item.repo_id)?;
        let integration = self.store.get_work_item_integration(work_item_id)?;
        let local_repo = Path::new(&repo.local_repo_path);

        // The live worktree HEAD wins over the recorded one, which lags behind manual commits.
        let live_head = match item.worktree_path.as_deref().map(Path::new) {
            Some(wt) if wt.exists() => head_commit_sha(wt).await.ok(),
            _ => None,
        };
        let verified_head = integration
            .as_ref()
            .and_then(|i| i.verified_head_sha.clone());
        let Some(head) = live_head
            .or_else(|| item.head_commit_sha.clone())
            .or_else(|| verified_head.clone())
        else {
            return Ok(WorkItemCommits::default());
        };

        // Where the work starts, most precise first. A later range is only used when the earlier
        // ones are empty, e.g. because the default branch already contains the work.
        let default_refs = existing_default_branch_refs(local_repo, &repo.default_branch).await;
        let base = item.base_commit_sha.as_deref();
        let mut ranges: Vec<Vec<&str>> = Vec::new();
        if verified_head.as_deref() == Some(head.as_str())
            && let Some(target_base) = integration
                .as_ref()
                .and_then(|i| i.target_base_sha.as_deref())
        {
            ranges.push(vec![target_base]);
        }
        if !default_refs.is_empty() {
            ranges.push(default_refs.iter().map(String::as_str).chain(base).collect());
        }
        ranges.extend(base.map(|b| vec![b]));

        let mut commits = Vec::new();
        for exclude in &ranges {
            commits = list_own_commits(local_repo, &head, exclude).await?;
            if !commits.is_empty() {
                break;
            }
        }
        // An Agent may rebase again while verifying, onto work that landed after `target_base_sha`
        // was recorded. Everything from there on down belongs to other work items.
        let landed_heads = self.store.list_verified_head_shas(&item.repo_id)?;
        if let Some(end) = commits
            .iter()
            .skip(1)
            .position(|c| landed_heads.contains(&c.sha))
        {
            commits.truncate(end + 1);
        }
        if commits.is_empty() {
            return Ok(WorkItemCommits::default());
        }

        let mut merged_into =
            is_commit_ancestor_of_default(local_repo, &repo.default_branch, &head).await;
        if merged_into.is_none() {
            for target_ref in &default_refs {
                if let Some(current) =
                    find_rewritten_commits(local_repo, target_ref, &commits).await?
                {
                    commits = current;
                    merged_into = Some(
                        target_ref
                            .trim_start_matches("refs/heads/")
                            .trim_start_matches("refs/remotes/")
                            .to_string(),
                    );
                    break;
                }
            }
        }
        Ok(WorkItemCommits {
            merged_into,
            commits,
        })
    }

    pub async fn deliver_work_item(
        &self,
        work_item_id: &str,
        req: DeliverRequest,
    ) -> OrchResult<WorkItem> {
        let item = self.store.get_work_item(work_item_id)?;
        let repo = self.store.get_repository(&item.repo_id)?;
        let general = self.store.get_general_settings()?;

        match req.action {
            DeliverAction::ArchiveLocal => {
                let updated = self.store.update_work_item_delivery(
                    work_item_id,
                    WorkItemStatus::Completed,
                    None,
                    None,
                    "已人工归档并仅在本地 Worktree 保留改动",
                )?;
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&updated).unwrap_or(json!({})),
                );
                Ok(updated)
            }
            DeliverAction::RequestChanges => {
                self.retry_work_item(
                    work_item_id,
                    Some(StageKind::Implement),
                    req.review_feedback,
                )
                .await
            }
            DeliverAction::CommentOnly => {
                if !item.is_github_issue() {
                    return Err(OrchestratorError::BadRequest(
                        "当前任务来自问题描述而非 GitHub Issue，不支持回复 Issue 评论".to_string(),
                    ));
                }
                let body = req
                    .comment_body
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        OrchestratorError::BadRequest("comment_body is required".to_string())
                    })?;
                let url = self
                    .github
                    .create_issue_comment(
                        &repo.owner,
                        &repo.name,
                        item.external_number,
                        &body,
                        None,
                        general.github_pat.as_deref(),
                    )
                    .await?;
                let next_status = if item.status == WorkItemStatus::Completed {
                    WorkItemStatus::Completed
                } else {
                    WorkItemStatus::Delivered
                };
                let updated = self.store.update_work_item_delivery(
                    work_item_id,
                    next_status,
                    None,
                    None,
                    &format!("已发送 Issue 评论: {url}"),
                )?;
                let cp = self.store.add_checkpoint(
                    work_item_id,
                    None,
                    CheckpointSource::User,
                    CheckpointKind::StateChange,
                    Some(updated.overall_progress),
                    "已发送 GitHub Issue 评论",
                    Some(&url),
                )?;
                self.emit_event(
                    "checkpoint_created",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&cp).unwrap_or(json!({})),
                );
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&updated).unwrap_or(json!({})),
                );
                Ok(updated)
            }
            DeliverAction::PushDefaultBranch => {
                if item.status.is_running() || item.status == WorkItemStatus::PausedForDecision {
                    return Err(OrchestratorError::Conflict(format!(
                        "work item {} is currently in status '{}' and cannot push default branch",
                        work_item_id,
                        item.status.as_str()
                    )));
                }
                let integ = self.store.get_work_item_integration(work_item_id)?;
                let target_branch = integ
                    .as_ref()
                    .map(|i| i.target_branch.clone())
                    .unwrap_or_else(|| repo.default_branch.clone());

                push_default_branch_only(Path::new(&repo.local_repo_path), &target_branch).await?;

                if let Some(mut rec) = integ {
                    rec.push_default_branch = true;
                    rec.last_error = None;
                    let _ = self.store.upsert_work_item_integration(&rec);
                }

                let next_status = if item.status == WorkItemStatus::Completed {
                    WorkItemStatus::Completed
                } else {
                    item.status
                };
                let summary = format!("已推送本地默认分支 {target_branch} 至 origin/{target_branch}");
                let updated = self.store.update_work_item_delivery(
                    work_item_id,
                    next_status,
                    None,
                    None,
                    &summary,
                )?;
                let cp = self.store.add_checkpoint(
                    work_item_id,
                    None,
                    CheckpointSource::User,
                    CheckpointKind::StateChange,
                    Some(updated.overall_progress),
                    &format!("已推送默认分支 {target_branch} 到 origin"),
                    Some(&summary),
                )?;
                self.emit_event(
                    "checkpoint_created",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&cp).unwrap_or(json!({})),
                );
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&updated).unwrap_or(json!({})),
                );
                Ok(updated)
            }
            DeliverAction::PushBranch => {
                if item.status.is_running() || item.status == WorkItemStatus::PausedForDecision {
                    return Err(OrchestratorError::Conflict(format!(
                        "work item {} is currently in status '{}' and cannot push branch",
                        work_item_id,
                        item.status.as_str()
                    )));
                }
                let branch = self.push_work_item_branch_to_origin(&item, &repo, false).await?;
                let next_status = if item.status == WorkItemStatus::Completed {
                    WorkItemStatus::Completed
                } else {
                    item.status
                };
                let summary = format!("已推送分支 {branch} 到 origin");
                let updated = self.store.update_work_item_delivery(
                    work_item_id,
                    next_status,
                    None,
                    None,
                    &summary,
                )?;
                let cp = self.store.add_checkpoint(
                    work_item_id,
                    None,
                    CheckpointSource::User,
                    CheckpointKind::StateChange,
                    Some(updated.overall_progress),
                    &format!("已推送分支 {branch} 到 origin"),
                    None,
                )?;
                self.emit_event(
                    "checkpoint_created",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&cp).unwrap_or(json!({})),
                );
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&updated).unwrap_or(json!({})),
                );
                Ok(updated)
            }
            DeliverAction::RebaseToDefault | DeliverAction::MergeToDefault => {
                if item.status.is_running() || item.status == WorkItemStatus::PausedForDecision {
                    return Err(OrchestratorError::Conflict(format!(
                        "work item {} is currently in status '{}' and cannot start integration",
                        work_item_id,
                        item.status.as_str()
                    )));
                }
                let wt = item.worktree_path.as_deref().ok_or_else(|| {
                    OrchestratorError::BadRequest("worktree path missing".to_string())
                })?;
                if !Path::new(wt).exists() {
                    return Err(OrchestratorError::BadRequest(format!(
                        "worktree path does not exist: {wt}"
                    )));
                }
                let _branch = item.branch_name.as_deref().ok_or_else(|| {
                    OrchestratorError::BadRequest("branch name missing".to_string())
                })?;

                let strategy = if matches!(req.action, DeliverAction::RebaseToDefault) {
                    IntegrationStrategy::Rebase
                } else {
                    IntegrationStrategy::Merge
                };
                let effective_pipeline = self
                    .store
                    .get_pipeline_config()?
                    .merge_override(repo.pipeline_override.as_ref());
                let squash_commits = req
                    .squash_commits
                    .unwrap_or(effective_pipeline.integration_policy.squash_commits);

                let integration = WorkItemIntegration {
                    work_item_id: work_item_id.to_string(),
                    strategy,
                    target_branch: repo.default_branch.clone(),
                    push_default_branch: req.push_default_branch,
                    squash_commits,
                    target_base_sha: None,
                    had_conflicts: false,
                    conflict_files: vec![],
                    verified_head_sha: None,
                    last_error: None,
                    cleaned_at: None,
                    cleanup_summary: None,
                    updated_at: Utc::now(),
                };
                self.store.upsert_work_item_integration(&integration)?;

                let push_hint = if req.push_default_branch {
                    format!("（校验通过后将同步 push 到 origin/{}）", repo.default_branch)
                } else {
                    "（仅合并到本地默认分支，不自动 push）".to_string()
                };
                let summary = format!(
                    "已发起 {} 到 {}，排队执行集成与 Agent 检查校验{}",
                    strategy.display_label(),
                    repo.default_branch,
                    push_hint
                );
                let updated = self.store.mark_work_item_retry(
                    work_item_id,
                    Some(StageKind::Integrate.as_str()),
                    &summary,
                )?;
                let cp = self.store.add_checkpoint(
                    work_item_id,
                    None,
                    CheckpointSource::User,
                    CheckpointKind::StateChange,
                    Some(90),
                    &format!("发起 {} 到 {}", strategy.display_label(), repo.default_branch),
                    Some(&push_hint),
                )?;
                self.manually_resumed
                    .lock()
                    .expect("manual lock")
                    .insert(work_item_id.to_string());
                self.emit_event(
                    "checkpoint_created",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&cp).unwrap_or(json!({})),
                );
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&updated).unwrap_or(json!({})),
                );
                self.wake_dispatcher();
                Ok(updated)
            }
            DeliverAction::PushDraftPr | DeliverAction::PushPr => {
                if item.status.is_running() || item.status == WorkItemStatus::PausedForDecision {
                    return Err(OrchestratorError::Conflict(format!(
                        "work item {} is currently in status '{}' and cannot create PR",
                        work_item_id,
                        item.status.as_str()
                    )));
                }
                let branch = self.push_work_item_branch_to_origin(&item, &repo, true).await?;

                let title = req
                    .pr_title
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| {
                        if item.is_problem() {
                            format!("fix: {}", item.title)
                        } else {
                            format!("fix: {} (#{})", item.title, item.external_number)
                        }
                    });
                let body = req
                    .pr_body
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| {
                        if item.is_problem() {
                            format!("## Summary\n\n{}", item.body)
                        } else {
                            format!("Closes #{}", item.external_number)
                        }
                    });
                let draft = matches!(req.action, DeliverAction::PushDraftPr);

                let pr = self
                    .github
                    .create_pull_request(
                        &repo.owner,
                        &repo.name,
                        &title,
                        &branch,
                        &repo.default_branch,
                        &body,
                        draft,
                        None,
                        general.github_pat.as_deref(),
                    )
                    .await?;

                let next_status = if item.status == WorkItemStatus::Completed {
                    WorkItemStatus::Completed
                } else {
                    WorkItemStatus::Delivered
                };
                let updated = self.store.update_work_item_delivery(
                    work_item_id,
                    next_status,
                    Some(&pr.html_url),
                    Some(pr.number),
                    &format!(
                        "已推送分支 {} 并创建{} PR #{}",
                        branch,
                        if draft { " Draft" } else { "" },
                        pr.number
                    ),
                )?;
                let cp = self.store.add_checkpoint(
                    work_item_id,
                    None,
                    CheckpointSource::User,
                    CheckpointKind::StateChange,
                    Some(100),
                    &format!("已推送分支 {} 并创建 PR #{}", branch, pr.number),
                    Some(&pr.html_url),
                )?;
                self.emit_event(
                    "checkpoint_created",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&cp).unwrap_or(json!({})),
                );
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&updated).unwrap_or(json!({})),
                );
                Ok(updated)
            }
        }
    }

    /// Pushes a work item's branch to `origin`, supporting BOTH an active worktree branch AND
    /// a post-merge cleaned-up work item (pushing the landed commit SHA directly from the main
    /// repository's object database without recreating any local branch or worktree).
    async fn push_work_item_branch_to_origin(
        &self,
        item: &WorkItem,
        repo: &flowbench_core::Repository,
        for_pull_request: bool,
    ) -> OrchResult<String> {
        if let (Some(wt), Some(branch)) = (
            item.worktree_path.as_deref().filter(|s| !s.trim().is_empty()),
            item.branch_name.as_deref().filter(|s| !s.trim().is_empty()),
        ) && Path::new(wt).exists()
        {
            push_branch(Path::new(wt), branch).await?;
            return Ok(branch.to_string());
        }

        let integ = self.store.get_work_item_integration(&item.id)?;
        let commit_sha = integ
            .as_ref()
            .and_then(|i| i.verified_head_sha.clone())
            .or_else(|| item.head_commit_sha.clone())
            .ok_or_else(|| {
                OrchestratorError::BadRequest(
                    "当前任务缺少可用 Worktree 或已合入提交记录，无法推送到远端".to_string(),
                )
            })?;

        let local_repo = Path::new(&repo.local_repo_path);
        if for_pull_request
            && is_commit_on_remote_default_branch(local_repo, &repo.default_branch, &commit_sha)
                .await
        {
            return Err(OrchestratorError::Conflict(format!(
                "提交 {} 已存在于远端 origin/{} 中，相对默认分支无新增差异，无需重复创建 PR",
                &commit_sha[..commit_sha.len().min(8)],
                repo.default_branch
            )));
        }

        let branch_name = item
            .branch_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                make_branch_name_for_source(&item.source_kind, item.external_number, &item.title)
            });

        push_commit_to_remote_branch(local_repo, &commit_sha, &branch_name).await?;
        Ok(branch_name)
    }

    // --- Core 4-Stage Pipeline State Machine ---

    async fn run_work_item_pipeline(
        &self,
        work_item_id: &str,
        stop_rx: watch::Receiver<StopReason>,
    ) -> Result<()> {
        let work_item = self.store.get_work_item(work_item_id)?;
        let repo = self.store.get_repository(&work_item.repo_id)?;
        let global_pipeline = self.store.get_pipeline_config()?;
        let mut pipeline = global_pipeline.merge_override(repo.pipeline_override.as_ref());
        let templates = self.store.get_prompt_templates()?;
        let general = self.store.get_general_settings()?;

        if *stop_rx.borrow() != StopReason::None {
            return Ok(());
        }

        // Step 0: Preparing (Worktree isolation)
        let (wt_path, branch_name) = match (&work_item.worktree_path, &work_item.branch_name) {
            (Some(wt), Some(br)) if Path::new(wt).exists() => {
                let wt_buf = PathBuf::from(wt);
                match hydrate_worktree(
                    Path::new(&repo.local_repo_path),
                    &wt_buf,
                    &pipeline.worktree_bootstrap,
                )
                .await
                {
                    Ok(entries) => {
                        if let Some(summary) = format_hydration_summary(&entries) {
                            let _ = self.store.add_checkpoint(
                                work_item_id,
                                None,
                                CheckpointSource::Orchestrator,
                                CheckpointKind::Milestone,
                                None,
                                "已补充同步 Worktree 依赖",
                                Some(&summary),
                            );
                        }
                    }
                    Err(err) => {
                        warn!(
                            work_item_id = %work_item_id,
                            error = %err,
                            "worktree hydration on resume encountered error"
                        );
                    }
                }
                (wt_buf, br.clone())
            }
            _ => {
                let updated = self.store.update_work_item_state(
                    work_item_id,
                    WorkItemStatus::Preparing,
                    Some("preparing"),
                    2,
                    "正在初始化隔离 Git Worktree 与分支...",
                )?;
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&updated).unwrap_or(json!({})),
                );

                let wt_root = repo
                    .worktree_root
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        self.paths
                            .worktrees_dir
                            .join(format!("{}-{}", repo.owner, repo.name))
                    });

                match ensure_worktree_for_source(
                    Path::new(&repo.local_repo_path),
                    &repo.default_branch,
                    &wt_root,
                    &work_item.source_kind,
                    work_item.external_number,
                    &work_item.title,
                    pipeline.post_worktree_create_hook.as_deref(),
                    &pipeline.worktree_bootstrap,
                )
                .await
                {
                    Ok(info) => {
                        self.store.update_work_item_worktree(
                            work_item_id,
                            &info.worktree_path.to_string_lossy(),
                            &info.branch_name,
                            Some(&info.base_commit_sha),
                            Some(&info.head_commit_sha),
                        )?;
                        let detail = match format_hydration_summary(&info.hydrated_entries) {
                            Some(hydrated) => format!(
                                "分支 {} ({}) · 已同步: {}",
                                info.branch_name,
                                info.worktree_path.display(),
                                hydrated
                            ),
                            None => format!(
                                "分支 {} ({})",
                                info.branch_name,
                                info.worktree_path.display()
                            ),
                        };
                        let _ = self.store.add_checkpoint(
                            work_item_id,
                            None,
                            CheckpointSource::Orchestrator,
                            CheckpointKind::Milestone,
                            Some(5),
                            "隔离 Worktree 已就绪",
                            Some(&detail),
                        );
                        (info.worktree_path, info.branch_name)
                    }
                    Err(err) => {
                        let blocker = synthesize_prepare_blocker(&repo.local_repo_path, &err);
                        self.enter_paused_for_decision(
                            work_item_id,
                            None,
                            "preparing",
                            2,
                            &[blocker],
                            &format!("Worktree 初始化遇到卡点: {err}"),
                        )?;
                        return Ok(());
                    }
                }
            }
        };

        let conventions_summary = read_repo_conventions(&wt_path);
        let detected_commit_conventions = read_repo_commit_conventions(&wt_path).await;
        let (commit_conventions, commit_conventions_source) = resolve_commit_conventions(
            repo.commit_conventions.as_deref(),
            &detected_commit_conventions,
            general.default_commit_conventions.as_deref(),
        );

        // Determine starting stage (supporting seamless resume from paused_from_stage / decision target)
        let mut current_stage = work_item
            .paused_from_stage
            .as_deref()
            .and_then(StageKind::from_db_str)
            .or_else(|| {
                work_item
                    .current_stage
                    .as_deref()
                    .and_then(StageKind::from_db_str)
            })
            .or_else(|| pipeline.first_enabled_stage());

        // Track stages already completed before our starting stage
        let mut completed_stages: Vec<StageKind> = Vec::new();
        if let Some(start) = current_stage {
            for s in pipeline.enabled_stages() {
                if s == start {
                    break;
                }
                completed_stages.push(s);
            }
        }

        let mut last_verify_failure = String::new();
        let mut last_same_agent_session: Option<(flowbench_core::AgentKind, String)> = None;
        let mut auto_branch_moved_retries: u32 = 0;
        let mut in_auto_branch_moved_retry = false;

        // Fetch GitHub comments once for GitHub Issues only (never query unrelated issues for problem tasks)
        let issue_comments_text = if work_item.is_github_issue() {
            match self
                .github
                .list_issue_comments(
                    &repo.owner,
                    &repo.name,
                    work_item.external_number,
                    None,
                    general.github_pat.as_deref(),
                )
                .await
            {
                Ok(comments) if !comments.is_empty() => comments
                    .into_iter()
                    .map(|c| format!("@{} ({}):\n{}", c.user.login, c.created_at, c.body))
                    .collect::<Vec<_>>()
                    .join("\n\n---\n\n"),
                _ => String::new(),
            }
        } else {
            String::new()
        };

        while let Some(stage) = current_stage {
            if *stop_rx.borrow() != StopReason::None {
                return Ok(());
            }

            // Refresh effective pipeline config on each stage so live Agent priority edits apply immediately
            let fresh_repo = self.store.get_repository(&repo.id)?;
            pipeline = self
                .store
                .get_pipeline_config()?
                .merge_override(fresh_repo.pipeline_override.as_ref());

            let stage_cfg_pre = pipeline.stage(stage).clone();
            if stage != StageKind::Integrate && !stage_cfg_pre.enabled {
                current_stage = pipeline.next_enabled_stage(stage);
                continue;
            }

            let latest_item = self.store.get_work_item(work_item_id)?;
            if matches!(
                latest_item.status,
                WorkItemStatus::PausedByUser | WorkItemStatus::Cancelled
            ) {
                return Ok(());
            }

            // Pre-check candidate availability before running Integrate git prep or spawning
            {
                let initial_candidates = stage_cfg_pre.candidate_specs();
                let active_cooldowns = self.store.list_active_agent_cooldowns(Utc::now())?;
                let empty_tried = HashSet::new();
                if self
                    .select_next_candidate(&initial_candidates, &empty_tried, &active_cooldowns)
                    .is_none()
                {
                    let wait_until =
                        self.earliest_candidate_reset(&initial_candidates, &active_cooldowns);
                    let overall_wait = compute_overall_progress(
                        &pipeline,
                        true,
                        &completed_stages,
                        Some(stage),
                        0,
                    );
                    self.enter_waiting_quota(
                        work_item_id,
                        stage,
                        overall_wait,
                        wait_until,
                        &initial_candidates,
                        &active_cooldowns,
                    )?;
                    return Ok(());
                }
            }

            // Stage 5 (Integrate): prepare git rebase/merge in isolated worktree (or fast-path land retry)
            let mut active_integration: Option<WorkItemIntegration> = None;
            let mut integration_ctx = IntegrationContext::default();
            if stage == StageKind::Integrate {
                let mut integration = self
                    .store
                    .get_work_item_integration(work_item_id)?
                    .unwrap_or_else(|| WorkItemIntegration {
                        work_item_id: work_item_id.to_string(),
                        strategy: IntegrationStrategy::Rebase,
                        target_branch: repo.default_branch.clone(),
                        push_default_branch: false,
                        squash_commits: pipeline.integration_policy.squash_commits,
                        target_base_sha: None,
                        had_conflicts: false,
                        conflict_files: vec![],
                        verified_head_sha: None,
                        last_error: None,
                        cleaned_at: None,
                        cleanup_summary: None,
                        updated_at: Utc::now(),
                    });

                // Fast-path: if Agent verification already passed on this exact HEAD and we are
                // retrying local landing or remote push after resolving an operational blocker.
                if let Some(verified_sha) = integration.verified_head_sha.clone()
                    && head_commit_sha(&wt_path).await.ok().as_deref()
                        == Some(verified_sha.as_str())
                    && verify_worktree_ready_to_land(
                        &wt_path,
                        integration.target_base_sha.as_deref().unwrap_or(""),
                    )
                    .await
                    .is_ok()
                {
                    let updated = self.store.update_work_item_state(
                        work_item_id,
                        WorkItemStatus::Integrating,
                        Some(StageKind::Integrate.as_str()),
                        98,
                        &format!(
                            "已校验提交 {} 就绪，正在落地到 {}...",
                            &verified_sha[..verified_sha.len().min(8)],
                            integration.target_branch
                        ),
                    )?;
                    self.emit_event(
                        "work_item_updated",
                        Some(work_item_id),
                        None,
                        serde_json::to_value(&updated).unwrap_or(json!({})),
                    );
                    if self
                        .finish_integration_landing(
                            work_item_id,
                            &repo,
                            &wt_path,
                            &mut integration,
                            &verified_sha,
                            None,
                            &mut auto_branch_moved_retries,
                            &stop_rx,
                        )
                        .await?
                        == LandingAction::AutoRetryIntegrate
                    {
                        in_auto_branch_moved_retry = true;
                        current_stage = Some(StageKind::Integrate);
                        continue;
                    }
                    return Ok(());
                }

                let prep_item = self.store.update_work_item_state(
                    work_item_id,
                    WorkItemStatus::Integrating,
                    Some(StageKind::Integrate.as_str()),
                    91,
                    &format!(
                        "正在隔离 Worktree 中执行 {} 到 {}...",
                        integration.strategy.display_label(),
                        integration.target_branch
                    ),
                )?;
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&prep_item).unwrap_or(json!({})),
                );

                let prep = match prepare_worktree_integration(
                    Path::new(&repo.local_repo_path),
                    &wt_path,
                    &integration.target_branch,
                    integration.strategy,
                    integration.push_default_branch,
                    integration.squash_commits,
                )
                .await
                {
                    Ok(p) => p,
                    Err(err) => {
                        integration.last_error = Some(err.to_string());
                        let _ = self.store.upsert_work_item_integration(&integration);
                        let blocker = synthesize_integrate_prep_blocker(
                            integration.strategy,
                            &integration.target_branch,
                            &err,
                        );
                        self.enter_paused_for_decision(
                            work_item_id,
                            None,
                            StageKind::Integrate.as_str(),
                            91,
                            &[blocker],
                            &format!(
                                "{} 前置准备失败，已暂停等待决策: {err}",
                                integration.strategy.display_label()
                            ),
                        )?;
                        return Ok(());
                    }
                };

                integration.target_base_sha = Some(prep.target_base_sha.clone());
                integration.had_conflicts = prep.had_conflicts;
                integration.conflict_files = prep.conflict_files.clone();
                integration.verified_head_sha = None;
                integration.last_error = None;
                let mut saved_integration = self.store.upsert_work_item_integration(&integration)?;

                // During an automatic re-rebase triggered by `DefaultBranchMoved`, pause
                // immediately on real merge/rebase conflicts instead of silently resolving them.
                let was_auto_retry = in_auto_branch_moved_retry;
                in_auto_branch_moved_retry = false;
                if was_auto_retry && prep.had_conflicts {
                    let conflict_list = if prep.conflict_files.is_empty() {
                        "（未枚举出具体文件，请查看 Worktree git status）".to_string()
                    } else {
                        prep.conflict_files.join(", ")
                    };
                    saved_integration.last_error = Some(format!(
                        "自动重新 {} ({}/{}) 遇到真实冲突: {}",
                        prep.strategy.display_label(),
                        auto_branch_moved_retries,
                        MAX_AUTO_INTEGRATE_BRANCH_MOVED_RETRIES,
                        conflict_list
                    ));
                    let _ = self.store.upsert_work_item_integration(&saved_integration);
                    let blocker = synthesize_integrate_branch_moved_conflict_blocker(
                        prep.strategy,
                        &prep.target_branch,
                        &prep.target_base_sha,
                        auto_branch_moved_retries,
                        MAX_AUTO_INTEGRATE_BRANCH_MOVED_RETRIES,
                        &prep.conflict_files,
                        &prep.git_status_summary,
                    );
                    self.enter_paused_for_decision(
                        work_item_id,
                        None,
                        StageKind::Integrate.as_str(),
                        92,
                        &[blocker],
                        &format!(
                            "自动重新 {} 到 {} ({}/{}) 遇到真实冲突，已暂停等待决策",
                            prep.strategy.display_label(),
                            prep.target_branch,
                            auto_branch_moved_retries,
                            MAX_AUTO_INTEGRATE_BRANCH_MOVED_RETRIES
                        ),
                    )?;
                    return Ok(());
                }

                let prep_title = if prep.had_conflicts {
                    format!(
                        "{} 检测到 {} 个冲突文件，交由 Agent 自动解决并校验",
                        prep.strategy.display_label(),
                        prep.conflict_files.len()
                    )
                } else if prep.already_up_to_date {
                    format!(
                        "分支已包含最新 {}，开始 Agent 检查校验",
                        prep.target_ref
                    )
                } else {
                    format!(
                        "已在隔离 Worktree 完成 {}（无冲突），开始 Agent 检查校验",
                        prep.strategy.display_label()
                    )
                };
                let squash_note = if prep.squashed_commit_count > 1 {
                    format!(
                        " · 已将 {} 个提交自动压缩为 1 个提交",
                        prep.squashed_commit_count
                    )
                } else {
                    String::new()
                };
                let prep_detail = if prep.conflict_files.is_empty() {
                    format!(
                        "目标基线: {} ({}){squash_note}",
                        prep.target_ref,
                        &prep.target_base_sha[..prep.target_base_sha.len().min(8)]
                    )
                } else {
                    format!("冲突文件: {}{squash_note}", prep.conflict_files.join(", "))
                };
                let cp = self.store.add_checkpoint(
                    work_item_id,
                    None,
                    CheckpointSource::Orchestrator,
                    CheckpointKind::Milestone,
                    Some(92),
                    &prep_title,
                    Some(&prep_detail),
                )?;
                self.emit_event(
                    "checkpoint_created",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&cp).unwrap_or(json!({})),
                );

                integration_ctx = IntegrationContext {
                    strategy: prep.strategy.as_str().to_string(),
                    target_branch: prep.target_branch,
                    target_ref: prep.target_ref,
                    had_conflicts: prep.had_conflicts,
                    conflict_files: prep.conflict_files,
                    git_status_summary: prep.git_status_summary,
                    push_default_branch: saved_integration.push_default_branch,
                    squashed_commit_count: prep.squashed_commit_count,
                    squashed_commit_subjects: prep.squashed_commit_subjects,
                    single_commit: saved_integration.squash_commits,
                };
                active_integration = Some(saved_integration);
            }

            let mut tried_candidate_keys: HashSet<String> = HashSet::new();
            let (run_id, attempt, res, auto_finalize_failure, stage_cfg) = 'candidate_attempt: loop {
                if *stop_rx.borrow() != StopReason::None {
                    return Ok(());
                }

                let fresh_repo = self.store.get_repository(&repo.id)?;
                pipeline = self
                    .store
                    .get_pipeline_config()?
                    .merge_override(fresh_repo.pipeline_override.as_ref());
                let stage_cfg = pipeline.stage(stage).clone();
                let candidates = stage_cfg.candidate_specs();
                let active_cooldowns = self.store.list_active_agent_cooldowns(Utc::now())?;

                let Some((cand_idx, chosen_spec)) = self.select_next_candidate(
                    &candidates,
                    &tried_candidate_keys,
                    &active_cooldowns,
                ) else {
                    let wait_until = self.earliest_candidate_reset(&candidates, &active_cooldowns);
                    let overall_wait = compute_overall_progress(
                        &pipeline,
                        true,
                        &completed_stages,
                        Some(stage),
                        0,
                    );
                    self.enter_waiting_quota(
                        work_item_id,
                        stage,
                        overall_wait,
                        wait_until,
                        &candidates,
                        &active_cooldowns,
                    )?;
                    return Ok(());
                };
                let active_spec = chosen_spec.clone();
                let active_cand_key = spec_candidate_key(&active_spec);
                let total_candidates = candidates.len();

                let overall_start =
                    compute_overall_progress(&pipeline, true, &completed_stages, Some(stage), 0);
                let running_summary = if cand_idx > 0 {
                    let model_note = active_spec
                        .model
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|m| format!(" / {m}"))
                        .unwrap_or_default();
                    format!(
                        "正在执行 {} 阶段（备选 #{}: {}{}）...",
                        stage.display_name(),
                        cand_idx + 1,
                        active_spec.agent.display_name(),
                        model_note
                    )
                } else {
                    format!("正在执行 {} 阶段...", stage.display_name())
                };
                let updated = self.store.update_work_item_state(
                    work_item_id,
                    stage.active_status(),
                    Some(stage.as_str()),
                    overall_start,
                    &running_summary,
                )?;
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    None,
                    serde_json::to_value(&updated).unwrap_or(json!({})),
                );

                // Prepare stage run metadata & artifact paths
                let run_id = new_id();
                let attempt = self.store.next_stage_attempt(work_item_id, stage)?;
                let artifact_dir = self
                    .paths
                    .work_item_artifacts_dir(work_item_id)
                    .join(&run_id);
                fs::create_dir_all(&artifact_dir)?;

                let l3_run_dir = wt_path.join(".flowbench").join("runs").join(&run_id);
                fs::create_dir_all(&l3_run_dir)?;
                let progress_file = l3_run_dir.join("progress.json");

                // Assemble HandoffContext including ALL resolved user decisions!
                let all_blockers = self.store.list_blockers(work_item_id, false)?;
                let user_decisions_md = format_user_decisions_markdown(&all_blockers);

                let analysis_handoff = self
                    .store
                    .latest_succeeded_handoff(work_item_id, StageKind::Analysis)?
                    .map(|v| serde_json::to_string_pretty(&v).unwrap_or_default())
                    .unwrap_or_default();
                let plan_handoff = self
                    .store
                    .latest_succeeded_handoff(work_item_id, StageKind::Plan)?
                    .map(|v| serde_json::to_string_pretty(&v).unwrap_or_default())
                    .unwrap_or_default();
                let implement_handoff = self
                    .store
                    .latest_succeeded_handoff(work_item_id, StageKind::Implement)?
                    .map(|v| serde_json::to_string_pretty(&v).unwrap_or_default())
                    .unwrap_or_default();

                let allow_code_edits = matches!(
                    active_spec.permission_mode,
                    PermissionMode::WorkspaceWrite | PermissionMode::AutoApprove
                );

                let prepared_attachments = prepare_worktree_attachments(
                    &latest_item.body,
                    &self.paths.uploads_dir(),
                    &wt_path,
                );
                let attachment_rel_paths: Vec<String> = prepared_attachments
                    .attachments
                    .iter()
                    .map(|a| a.worktree_rel_path.clone())
                    .collect();
                let attachment_abs_paths: Vec<PathBuf> = prepared_attachments
                    .attachments
                    .iter()
                    .map(|a| a.worktree_abs_path.clone())
                    .collect();

                let mut stage_integration_ctx = integration_ctx.clone();
                if stage == StageKind::Integrate && !tried_candidate_keys.is_empty() {
                    stage_integration_ctx.git_status_summary =
                        git_stdout_trimmed(&wt_path, &["status", "--short"]).await;
                }

                let render_ctx = PromptRenderContext {
                    issue: IssueContext {
                        source_kind: latest_item.source_kind.clone(),
                        display_ref: latest_item.display_ref(),
                        is_problem: latest_item.is_problem(),
                        number: latest_item.external_number,
                        title: latest_item.title.clone(),
                        body: prepared_attachments.rewritten_body,
                        author: latest_item.author.clone(),
                        assignees: latest_item.assignees.clone(),
                        labels: latest_item.labels.clone(),
                        url: latest_item.html_url.clone(),
                        comments: issue_comments_text.clone(),
                        attachments: attachment_rel_paths,
                    },
                    repo: RepoContext {
                        full_name: repo.full_name(),
                        default_branch: repo.default_branch.clone(),
                        local_path: repo.local_repo_path.clone(),
                        conventions_summary: conventions_summary.clone(),
                        commit_conventions: commit_conventions.clone(),
                        commit_conventions_source: commit_conventions_source.clone(),
                    },
                    workspace: WorkspaceContext {
                        worktree_path: wt_path.to_string_lossy().to_string(),
                        branch_name: branch_name.clone(),
                        progress_file: progress_file.to_string_lossy().to_string(),
                        artifact_dir: artifact_dir.to_string_lossy().to_string(),
                    },
                    handoff: HandoffContext {
                        analysis: analysis_handoff,
                        plan: plan_handoff,
                        implement: implement_handoff,
                        last_verify_failure: last_verify_failure.clone(),
                        user_decisions: user_decisions_md,
                    },
                    policy: PolicyContext {
                        allow_code_edits,
                        allow_git_commit: pipeline.allow_git_commit,
                        max_fix_loops: pipeline.max_fix_loops,
                        current_fix_loop: latest_item.fix_loop_count.max(0) as u32,
                        auto_resolve_low_risk: pipeline.blocker_policy.auto_resolve_low_risk,
                        fix_summary_limit: general.fix_summary_limit,
                        squash_commits: pipeline.integration_policy.squash_commits,
                    },
                    integration: stage_integration_ctx,
                };

                let mut rendered_prompt = render_stage_prompt(
                    &templates,
                    stage,
                    stage_cfg.prompt_override.as_deref(),
                    &render_ctx,
                )?;

                // Attach cross-Agent session handoff context if one or more prior attempts of this
                // stage made meaningful progress before hitting a rate limit.
                let mid_stage_handoff_md = self
                    .collect_mid_stage_rate_limit_handoff(
                        work_item_id,
                        stage,
                        &wt_path,
                        latest_item.base_commit_sha.as_deref(),
                    )
                    .await?;
                let has_mid_stage_handoff = !mid_stage_handoff_md.is_empty();
                if has_mid_stage_handoff {
                    rendered_prompt.push_str(&mid_stage_handoff_md);
                }

                let schema_json = stage_output_json_schema(stage, general.fix_summary_limit);
                let prev_sid = if tried_candidate_keys.is_empty() && !has_mid_stage_handoff {
                    last_same_agent_session
                        .as_ref()
                        .filter(|(a, _)| a == &active_spec.agent)
                        .map(|(_, s)| s.clone())
                } else {
                    None
                };

                let built_cmd = build_agent_command(&CommandBuildInput {
                    spec: active_spec.clone(),
                    worktree_path: wt_path.clone(),
                    artifact_dir: artifact_dir.clone(),
                    prompt_text: rendered_prompt.clone(),
                    schema_json: Some(schema_json.clone()),
                    previous_session_id: prev_sid,
                    global_binary_overrides: general.agent_binary_overrides.clone(),
                    attachment_paths: attachment_abs_paths,
                });

                let stage_run = self.store.create_stage_run(NewStageRun {
                    id: run_id.clone(),
                    work_item_id: work_item_id.to_string(),
                    stage,
                    attempt,
                    agent_kind: active_spec.agent.clone(),
                    model: active_spec.model.clone(),
                    thinking_level: active_spec.thinking_level,
                    permission_mode: active_spec.permission_mode,
                    cli_command_redacted: built_cmd.cli_command_redacted.clone(),
                    artifact_dir: artifact_dir.to_string_lossy().to_string(),
                })?;

                if let Some(handle) = self
                    .running
                    .lock()
                    .expect("running lock")
                    .get_mut(work_item_id)
                {
                    handle.active_stage_run_id = Some(run_id.clone());
                }

                self.emit_event(
                    "stage_run_updated",
                    Some(work_item_id),
                    Some(&run_id),
                    serde_json::to_value(&stage_run).unwrap_or(json!({})),
                );
                let start_title = if total_candidates > 1 {
                    format!(
                        "开始 {} (第 {} 次尝试 · 优先级 #{}/{}: {})",
                        stage.display_name(),
                        attempt,
                        cand_idx + 1,
                        total_candidates,
                        active_spec.agent.display_name()
                    )
                } else {
                    format!("开始 {} (第 {} 次尝试)", stage.display_name(), attempt)
                };
                let _ = self.store.add_checkpoint(
                    work_item_id,
                    Some(&run_id),
                    CheckpointSource::Orchestrator,
                    CheckpointKind::StateChange,
                    Some(overall_start),
                    &start_title,
                    Some(&built_cmd.cli_command_redacted),
                );

                // Start L3 progress.json file watcher
                let (l3_tx, mut l3_rx) = mpsc::unbounded_channel::<ProgressPayload>();
                let l3_watch_file = progress_file.clone();
                let _l3_watcher: Option<RecommendedWatcher> =
                    notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
                        if res.is_ok()
                            && let Ok(raw) = fs::read_to_string(&l3_watch_file)
                            && let Ok(p) = serde_json::from_str::<ProgressPayload>(&raw)
                        {
                            let _ = l3_tx.send(p);
                        }
                    })
                    .ok()
                    .and_then(|mut w| {
                        w.watch(&l3_run_dir, RecursiveMode::NonRecursive).ok()?;
                        Some(w)
                    });

                // Forward runner notifications and L3 progress updates in real time
                let (notify_tx, mut notify_rx) = mpsc::unbounded_channel::<RunnerNotification>();
                let orch_stream = self.clone();
                let wi_id_stream = work_item_id.to_string();
                let run_id_stream = run_id.clone();
                let agent_stream = active_spec.agent.clone();
            let pipeline_stream = pipeline.clone();
            let completed_stream = completed_stages.clone();

            let stream_task = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        Some(note) = notify_rx.recv() => {
                            match note {
                                RunnerNotification::Pid(pid) => {
                                    let _ = orch_stream.store.update_stage_run_pid(&run_id_stream, pid);
                                }
                                RunnerNotification::SessionCaptured { session_id, resume_command } => {
                                    let _ = orch_stream.store.update_stage_run_session(
                                        &run_id_stream,
                                        &wi_id_stream,
                                        &agent_stream,
                                        &session_id,
                                        &resume_command,
                                    );
                                    if let Ok(sr) = orch_stream.store.get_stage_run(&run_id_stream) {
                                        orch_stream.emit_event(
                                            "stage_run_updated",
                                            Some(&wi_id_stream),
                                            Some(&run_id_stream),
                                            serde_json::to_value(&sr).unwrap_or(json!({})),
                                        );
                                    }
                                    if let Ok(wi) = orch_stream.store.get_work_item(&wi_id_stream) {
                                        orch_stream.emit_event(
                                            "work_item_updated",
                                            Some(&wi_id_stream),
                                            Some(&run_id_stream),
                                            serde_json::to_value(&wi).unwrap_or(json!({})),
                                        );
                                    }
                                }
                                RunnerNotification::Progress(p) => {
                                    let overall = compute_overall_progress(
                                        &pipeline_stream,
                                        true,
                                        &completed_stream,
                                        Some(stage),
                                        p.percent,
                                    );
                                    let _ = orch_stream.store.update_stage_run_progress(
                                        &run_id_stream,
                                        p.percent,
                                        &p.step,
                                    );
                                    let summary = format!("[{}] {}", stage.display_name(), p.step);
                                    let _ = orch_stream.store.update_work_item_progress(
                                        &wi_id_stream,
                                        overall,
                                        &summary,
                                    );
                                    if let Ok(cp) = orch_stream.store.add_checkpoint(
                                        &wi_id_stream,
                                        Some(&run_id_stream),
                                        CheckpointSource::StreamParser,
                                        CheckpointKind::Milestone,
                                        Some(overall),
                                        &p.step,
                                        p.detail.as_deref(),
                                    ) {
                                        orch_stream.emit_event(
                                            "checkpoint_created",
                                            Some(&wi_id_stream),
                                            Some(&run_id_stream),
                                            serde_json::to_value(&cp).unwrap_or(json!({})),
                                        );
                                    }
                                    if let Ok(wi) = orch_stream.store.get_work_item(&wi_id_stream) {
                                        orch_stream.emit_event(
                                            "work_item_updated",
                                            Some(&wi_id_stream),
                                            Some(&run_id_stream),
                                            serde_json::to_value(&wi).unwrap_or(json!({})),
                                        );
                                    }
                                }
                                RunnerNotification::Event(ev) => {
                                    orch_stream.emit_event(
                                        "stream_log",
                                        Some(&wi_id_stream),
                                        Some(&run_id_stream),
                                        serde_json::to_value(&ev).unwrap_or(json!({})),
                                    );
                                }
                            }
                        }
                        Some(p) = l3_rx.recv() => {
                            let overall = compute_overall_progress(
                                &pipeline_stream,
                                true,
                                &completed_stream,
                                Some(stage),
                                p.percent,
                            );
                            let _ = orch_stream.store.update_stage_run_progress(
                                &run_id_stream,
                                p.percent,
                                &p.step,
                            );
                            let summary = format!("[{}] {}", stage.display_name(), p.step);
                            let _ = orch_stream.store.update_work_item_progress(
                                &wi_id_stream,
                                overall,
                                &summary,
                            );
                            if let Ok(cp) = orch_stream.store.add_checkpoint(
                                &wi_id_stream,
                                Some(&run_id_stream),
                                CheckpointSource::AgentContract,
                                CheckpointKind::Milestone,
                                Some(overall),
                                &p.step,
                                p.detail.as_deref(),
                            ) {
                                orch_stream.emit_event(
                                    "checkpoint_created",
                                    Some(&wi_id_stream),
                                    Some(&run_id_stream),
                                    serde_json::to_value(&cp).unwrap_or(json!({})),
                                );
                            }
                        }
                        else => break,
                    }
                }
            });

            // Inject helpful FlowBench context env vars (useful for hooks and test harnesses)
            let mut extra_env = HashMap::new();
            extra_env.insert("FLOWBENCH_STAGE".to_string(), stage.as_str().to_string());
            extra_env.insert(
                "FLOWBENCH_WORK_ITEM_ID".to_string(),
                work_item_id.to_string(),
            );
            extra_env.insert(
                "FLOWBENCH_SOURCE_KIND".to_string(),
                latest_item.source_kind.clone(),
            );
            extra_env.insert(
                "FLOWBENCH_ISSUE_NUMBER".to_string(),
                latest_item.external_number.to_string(),
            );
            extra_env.insert(
                "FLOWBENCH_PROGRESS_FILE".to_string(),
                progress_file.to_string_lossy().to_string(),
            );

            let effective_proxy = general
                .effective_proxy_for_agent(&active_spec.agent)
                .clone();
            let stage_timeout = Duration::from_secs(active_spec.timeout_secs.max(5));
            let stage_started = std::time::Instant::now();

            let run_result = run_agent_process(
                AgentRunOptions {
                    agent: active_spec.agent.clone(),
                    expected_stage: Some(stage),
                    output_matcher: None,
                    command: built_cmd,
                    prompt_text: rendered_prompt,
                    schema_json: Some(schema_json.clone()),
                    timeout: stage_timeout,
                    grace_period: self.grace_period,
                    extra_env: extra_env.clone(),
                    proxy: effective_proxy.clone(),
                },
                stop_rx.clone(),
                notify_tx,
            )
            .await;

            // Stop L3 watcher and let stream task drain
            drop(_l3_watcher);
            let _ = tokio::time::timeout(Duration::from_secs(2), stream_task).await;

            let mut res = match run_result {
                Ok(r) => r,
                Err(spawn_err) => {
                    let sr = self.store.finish_stage_run(
                        &run_id,
                        StageRunStatus::Failed,
                        0,
                        "启动 Agent 失败",
                        None,
                        0,
                        0,
                        0.0,
                        None,
                        Some(&spawn_err.to_string()),
                    )?;
                    self.emit_event(
                        "stage_run_updated",
                        Some(work_item_id),
                        Some(&run_id),
                        serde_json::to_value(&sr).unwrap_or(json!({})),
                    );
                    let blocker = synthesize_runtime_blocker(
                        stage,
                        &format!("无法启动 Agent 进程: {spawn_err}"),
                        None,
                    );
                    self.enter_paused_for_decision(
                        work_item_id,
                        Some(&run_id),
                        stage.as_str(),
                        overall_start,
                        &[blocker],
                        &format!("{} 阶段启动异常，已暂停等待决策", stage.display_name()),
                    )?;
                    return Ok(());
                }
            };

            // Persist captured session / usage / head sha
            if let (Some(sid), Some(rcmd)) = (&res.session_id, &res.resume_command) {
                let _ = self.store.update_stage_run_session(
                    &run_id,
                    work_item_id,
                    &active_spec.agent,
                    sid,
                    rcmd,
                );
                if res.diagnostics.rate_limit.is_none() {
                    last_same_agent_session = Some((active_spec.agent.clone(), sid.clone()));
                }
            }
            if res.input_tokens > 0 || res.output_tokens > 0 || res.cost_usd > 0.0 {
                let _ = self.store.add_work_item_usage(
                    work_item_id,
                    res.input_tokens,
                    res.output_tokens,
                    res.cost_usd,
                );
            }
            if let Ok(head) = head_commit_sha(&wt_path).await {
                let _ = self.store.update_work_item_head_sha(work_item_id, &head);
            }

            // Evaluate run outcome strictly
            match res.outcome {
                RunOutcomeKind::PausedByUser => {
                    let sr = self.store.finish_stage_run(
                        &run_id,
                        StageRunStatus::Paused,
                        self.store
                            .get_stage_run(&run_id)
                            .map(|s| s.stage_progress)
                            .unwrap_or(0),
                        "用户已暂停",
                        res.exit_code,
                        res.input_tokens,
                        res.output_tokens,
                        res.cost_usd,
                        res.structured_output.as_ref(),
                        res.error_message.as_deref(),
                    )?;
                    self.emit_event(
                        "stage_run_updated",
                        Some(work_item_id),
                        Some(&run_id),
                        serde_json::to_value(&sr).unwrap_or(json!({})),
                    );
                    return Ok(());
                }
                RunOutcomeKind::CancelledByUser => {
                    match self.store.finish_stage_run(
                        &run_id,
                        StageRunStatus::Cancelled,
                        self.store
                            .get_stage_run(&run_id)
                            .map(|s| s.stage_progress)
                            .unwrap_or(0),
                        "用户已取消",
                        res.exit_code,
                        res.input_tokens,
                        res.output_tokens,
                        res.cost_usd,
                        res.structured_output.as_ref(),
                        res.error_message.as_deref(),
                    ) {
                        Ok(sr) => {
                            self.emit_event(
                                "stage_run_updated",
                                Some(work_item_id),
                                Some(&run_id),
                                serde_json::to_value(&sr).unwrap_or(json!({})),
                            );
                        }
                        Err(StoreError::NotFound(_)) => {
                            // Work item was deleted while stopping; exit cleanly.
                        }
                        Err(err) => return Err(err.into()),
                    }
                    return Ok(());
                }
                RunOutcomeKind::InterruptedByRestart => {
                    let sr = self.store.finish_stage_run(
                        &run_id,
                        StageRunStatus::Interrupted,
                        self.store
                            .get_stage_run(&run_id)
                            .map(|s| s.stage_progress)
                            .unwrap_or(0),
                        "守护进程重启中断",
                        res.exit_code,
                        res.input_tokens,
                        res.output_tokens,
                        res.cost_usd,
                        res.structured_output.as_ref(),
                        res.error_message.as_deref(),
                    )?;
                    self.emit_event(
                        "stage_run_updated",
                        Some(work_item_id),
                        Some(&run_id),
                        serde_json::to_value(&sr).unwrap_or(json!({})),
                    );
                    let scheduler_paused = self.store.is_scheduler_paused().unwrap_or(false);
                    if let Ok(requeued) = self
                        .store
                        .requeue_interrupted_work_item(work_item_id, scheduler_paused)
                    {
                        let _ = self.store.add_checkpoint(
                            work_item_id,
                            Some(&run_id),
                            CheckpointSource::Orchestrator,
                            CheckpointKind::Warning,
                            Some(requeued.overall_progress),
                            "守护进程重启中断，重启后将自动从中断阶段继续",
                            Some(&format!(
                                "已在 {} 阶段安全终止子进程并保留现场，守护进程重启后将自动继续执行",
                                stage.display_name()
                            )),
                        );
                        self.emit_event(
                            "work_item_updated",
                            Some(work_item_id),
                            Some(&run_id),
                            serde_json::to_value(&requeued).unwrap_or(json!({})),
                        );
                    }
                    return Ok(());
                }
                RunOutcomeKind::TimedOut | RunOutcomeKind::Failed => {
                    // Automatic Agent failover triggers STRICTLY on rate-limit / quota exhaustion.
                    // Timeouts, permission denials, and general failures stay paused for decision.
                    if res.outcome == RunOutcomeKind::Failed
                        && let Some(rl) = res.diagnostics.rate_limit.clone()
                    {
                        let err_msg = res
                            .error_message
                            .clone()
                            .unwrap_or_else(|| rl.reason.clone());
                        tried_candidate_keys.insert(active_cand_key);
                        self.handle_rate_limited_stage_run(
                            work_item_id,
                            &run_id,
                            stage,
                            attempt,
                            &active_spec,
                            &candidates,
                            &tried_candidate_keys,
                            &rl,
                            &err_msg,
                            res.exit_code,
                            res.input_tokens,
                            res.output_tokens,
                            res.cost_usd,
                            &artifact_dir,
                            &wt_path,
                            &progress_file,
                            latest_item.base_commit_sha.as_deref(),
                            &pipeline,
                            &completed_stages,
                        )
                        .await?;
                        continue 'candidate_attempt;
                    }

                    let st = if res.outcome == RunOutcomeKind::TimedOut {
                        StageRunStatus::TimedOut
                    } else {
                        StageRunStatus::Failed
                    };
                    let err_msg = res
                        .error_message
                        .clone()
                        .unwrap_or_else(|| "Agent stage execution failed".to_string());
                    let (step_label, summary_msg) = if res.outcome == RunOutcomeKind::TimedOut {
                        (
                            "阶段执行超时",
                            format!("{} 阶段执行超时，已暂停等待决策", stage.display_name()),
                        )
                    } else if res.diagnostics.has_permission_denial() {
                        (
                            "工具权限被拒绝",
                            format!(
                                "{} 阶段工具权限被拒绝，已暂停等待决策",
                                stage.display_name()
                            ),
                        )
                    } else {
                        (
                            "阶段执行失败",
                            format!("{} 阶段遇到运行卡点，已暂停等待决策", stage.display_name()),
                        )
                    };
                    let sr = self.store.finish_stage_run(
                        &run_id,
                        st,
                        self.store
                            .get_stage_run(&run_id)
                            .map(|s| s.stage_progress)
                            .unwrap_or(0),
                        step_label,
                        res.exit_code,
                        res.input_tokens,
                        res.output_tokens,
                        res.cost_usd,
                        res.structured_output.as_ref(),
                        Some(&err_msg),
                    )?;
                    self.emit_event(
                        "stage_run_updated",
                        Some(work_item_id),
                        Some(&run_id),
                        serde_json::to_value(&sr).unwrap_or(json!({})),
                    );

                    let blocker = if stage == StageKind::Integrate {
                        let integ = active_integration.as_ref();
                        synthesize_integrate_runtime_blocker(
                            integ.map(|i| i.strategy).unwrap_or(IntegrationStrategy::Rebase),
                            integ
                                .map(|i| i.target_branch.as_str())
                                .unwrap_or(&repo.default_branch),
                            attempt,
                            res.outcome == RunOutcomeKind::TimedOut,
                            &err_msg,
                            res.resume_command.as_deref(),
                        )
                    } else {
                        synthesize_runtime_blocker(stage, &err_msg, res.resume_command.as_deref())
                    };
                    let overall = compute_overall_progress(
                        &pipeline,
                        true,
                        &completed_stages,
                        Some(stage),
                        sr.stage_progress,
                    );
                    self.enter_paused_for_decision(
                        work_item_id,
                        Some(&run_id),
                        stage.as_str(),
                        overall,
                        &[blocker],
                        &summary_msg,
                    )?;
                    return Ok(());
                }
                RunOutcomeKind::Completed => {
                    let mut auto_finalize_failure: Option<String> = None;

                    // If the agent exited cleanly (exit_code == 0, no stream error, no unhandled
                    // permission denial) without emitting a valid structured JSON matching this
                    // stage's schema, automatically resume the same session ONCE:
                    // - If objective signals indicate premature mid-stage exit (e.g. explicit
                    //   progress < 95%, uncommitted worktree changes needing git commit, or an
                    //   in-progress git rebase/merge), run `Auto-Continue` with the remaining stage
                    //   timeout budget so tests & commit finish cleanly.
                    // - Otherwise run lightweight `Auto-Finalize` (120s cap) to collect only the
                    //   missing terminal JSON without re-editing or re-running long tests.
                    if res.structured_output.is_none()
                        && *stop_rx.borrow() == StopReason::None
                        && agent_supports_session_resume(&active_spec.agent)
                        && let Some(sid) = res
                            .session_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    {
                        let db_stage_progress = self
                            .store
                            .get_stage_run(&run_id)
                            .map(|s| s.stage_progress)
                            .unwrap_or(0);
                        let explicit_progress = res.diagnostics.last_explicit_progress;
                        let uncommitted_files =
                            if matches!(stage, StageKind::Implement | StageKind::Integrate) {
                                worktree_uncommitted_files(&wt_path)
                                    .await
                                    .unwrap_or_default()
                            } else {
                                Vec::new()
                            };
                        let git_op_in_progress = stage == StageKind::Integrate
                            && (is_rebase_in_progress(&wt_path).await
                                || is_merge_in_progress(&wt_path).await);
                        let needs_git_commit = stage == StageKind::Implement
                            && pipeline.allow_git_commit
                            && !uncommitted_files.is_empty();
                        let reported_mid_stage =
                            explicit_progress.is_some_and(|p| p > 0 && p < 95);
                        let is_continue_mode = needs_git_commit
                            || git_op_in_progress
                            || (stage == StageKind::Integrate && !uncommitted_files.is_empty())
                            || reported_mid_stage;

                        let remaining_budget = stage_timeout.saturating_sub(stage_started.elapsed());
                        let finalize_timeout = if is_continue_mode {
                            remaining_budget
                                .max(Duration::from_secs(180).min(stage_timeout))
                                .min(stage_timeout)
                        } else {
                            Duration::from_secs(120).min(stage_timeout)
                        };

                        let fin_stage_progress = if is_continue_mode {
                            explicit_progress
                                .unwrap_or(db_stage_progress)
                                .clamp(10, 94)
                        } else {
                            96
                        };
                        let overall_fin = compute_overall_progress(
                            &pipeline,
                            true,
                            &completed_stages,
                            Some(stage),
                            fin_stage_progress,
                        );
                        let step_title = if is_continue_mode {
                            "中途断轮自动续跑剩余步骤"
                        } else {
                            "自动补齐终态结构化输出"
                        };
                        let _ = self.store.update_stage_run_progress(
                            &run_id,
                            fin_stage_progress,
                            step_title,
                        );
                        let _ = self.store.update_work_item_progress(
                            work_item_id,
                            overall_fin,
                            &format!("[{}] {}", stage.display_name(), step_title),
                        );
                        let short_sid = &sid[..sid.len().min(12)];
                        let (cp_title, cp_detail) = if is_continue_mode {
                            let mut clues: Vec<String> = Vec::new();
                            if let Some(pct) = explicit_progress {
                                clues.push(format!("上次进度 {pct}%"));
                            }
                            if !uncommitted_files.is_empty() {
                                clues.push(format!("工作区仍有 {} 个未提交改动", uncommitted_files.len()));
                            }
                            if git_op_in_progress {
                                clues.push("存在进行中的 Git 合并/变基操作".to_string());
                            }
                            if let Some(note) = res.diagnostics.rejected_structured_output.as_deref()
                            {
                                clues.push(note.to_string());
                            }
                            (
                                "检测到阶段中途提前断轮，正在自动续跑剩余步骤",
                                format!(
                                    "{}；复用会话 {short_sid} 续跑剩余验证/提交并输出终态 JSON（超时预算 {}s）",
                                    clues.join(" · "),
                                    finalize_timeout.as_secs()
                                ),
                            )
                        } else {
                            let detail = match res.diagnostics.rejected_structured_output.as_deref()
                            {
                                Some(note) => format!(
                                    "{note}；复用会话 {short_sid} 执行单次轻量收尾续问（不重复编码或重跑长测试）"
                                ),
                                None => format!(
                                    "复用会话 {short_sid} 执行单次轻量收尾续问（不重复编码或重跑长测试）"
                                ),
                            };
                            ("终态结构化 JSON 缺失，正在自动补齐收尾输出", detail)
                        };
                        if let Ok(cp) = self.store.add_checkpoint(
                            work_item_id,
                            Some(&run_id),
                            CheckpointSource::Orchestrator,
                            CheckpointKind::Milestone,
                            Some(overall_fin),
                            cp_title,
                            Some(&cp_detail),
                        ) {
                            self.emit_event(
                                "checkpoint_created",
                                Some(work_item_id),
                                Some(&run_id),
                                serde_json::to_value(&cp).unwrap_or(json!({})),
                            );
                        }

                        let mut finalize_spec = active_spec.clone();
                        finalize_spec.session_strategy =
                            SessionStrategy::ContinuePreviousIfSameAgent;
                        let finalize_prompt = if is_continue_mode {
                            render_auto_continue_prompt(
                                stage,
                                res.diagnostics.rejected_structured_output.as_deref(),
                                explicit_progress.or_else(|| {
                                    (db_stage_progress > 0).then_some(db_stage_progress)
                                }),
                                res.diagnostics.last_explicit_progress_step.as_deref(),
                                &uncommitted_files,
                                needs_git_commit,
                                general.fix_summary_limit,
                            )
                        } else {
                            render_auto_finalize_prompt(
                                stage,
                                res.diagnostics.rejected_structured_output.as_deref(),
                                general.fix_summary_limit,
                            )
                        };
                        let finalize_artifact_dir = artifact_dir.join("finalize");
                        let finalize_cmd = build_agent_command(&CommandBuildInput {
                            spec: finalize_spec,
                            worktree_path: wt_path.clone(),
                            artifact_dir: finalize_artifact_dir.clone(),
                            prompt_text: finalize_prompt.clone(),
                            schema_json: Some(schema_json.clone()),
                            previous_session_id: Some(sid.clone()),
                            global_binary_overrides: general.agent_binary_overrides.clone(),
                            attachment_paths: vec![],
                        });

                        let mut finalize_env = extra_env.clone();
                        finalize_env
                            .insert("FLOWBENCH_AUTO_FINALIZE".to_string(), "1".to_string());
                        finalize_env.insert(
                            "FLOWBENCH_AUTO_FINALIZE_MODE".to_string(),
                            if is_continue_mode {
                                "continue".to_string()
                            } else {
                                "finalize_only".to_string()
                            },
                        );

                        let (fin_notify_tx, mut fin_notify_rx) =
                            mpsc::unbounded_channel::<RunnerNotification>();
                        let orch_fin = self.clone();
                        let wi_id_fin = work_item_id.to_string();
                        let run_id_fin = run_id.clone();
                        let pipeline_fin = pipeline.clone();
                        let completed_fin = completed_stages.clone();
                        let fin_stream_task = tokio::spawn(async move {
                            while let Some(note) = fin_notify_rx.recv().await {
                                match note {
                                    RunnerNotification::Pid(pid) => {
                                        let _ = orch_fin
                                            .store
                                            .update_stage_run_pid(&run_id_fin, pid);
                                    }
                                    RunnerNotification::Progress(p) => {
                                        let overall = compute_overall_progress(
                                            &pipeline_fin,
                                            true,
                                            &completed_fin,
                                            Some(stage),
                                            p.percent,
                                        );
                                        let _ = orch_fin.store.update_stage_run_progress(
                                            &run_id_fin,
                                            p.percent,
                                            &p.step,
                                        );
                                        let _ = orch_fin.store.update_work_item_progress(
                                            &wi_id_fin,
                                            overall,
                                            &format!("[{}] {}", stage.display_name(), p.step),
                                        );
                                    }
                                    RunnerNotification::Event(ev) => {
                                        orch_fin.emit_event(
                                            "stream_log",
                                            Some(&wi_id_fin),
                                            Some(&run_id_fin),
                                            serde_json::to_value(&ev).unwrap_or(json!({})),
                                        );
                                    }
                                    _ => {}
                                }
                            }
                        });

                        let fin_result = run_agent_process(
                            AgentRunOptions {
                                agent: active_spec.agent.clone(),
                                expected_stage: Some(stage),
                                output_matcher: None,
                                command: finalize_cmd,
                                prompt_text: finalize_prompt,
                                schema_json: Some(schema_json.clone()),
                                timeout: finalize_timeout,
                                grace_period: self.grace_period,
                                extra_env: finalize_env,
                                proxy: effective_proxy.clone(),
                            },
                            stop_rx.clone(),
                            fin_notify_tx,
                        )
                        .await;

                        let _ = tokio::time::timeout(Duration::from_secs(2), fin_stream_task).await;
                        append_artifact_logs(&finalize_artifact_dir, &artifact_dir);

                        match fin_result {
                            Ok(fin) => {
                                if fin.input_tokens > 0
                                    || fin.output_tokens > 0
                                    || fin.cost_usd > 0.0
                                {
                                    let _ = self.store.add_work_item_usage(
                                        work_item_id,
                                        fin.input_tokens,
                                        fin.output_tokens,
                                        fin.cost_usd,
                                    );
                                }
                                res.input_tokens += fin.input_tokens;
                                res.output_tokens += fin.output_tokens;
                                res.cost_usd += fin.cost_usd;
                                if let (Some(new_sid), Some(new_rcmd)) =
                                    (&fin.session_id, &fin.resume_command)
                                {
                                    let _ = self.store.update_stage_run_session(
                                        &run_id,
                                        work_item_id,
                                        &active_spec.agent,
                                        new_sid,
                                        new_rcmd,
                                    );
                                    if fin.diagnostics.rate_limit.is_none() {
                                        last_same_agent_session =
                                            Some((active_spec.agent.clone(), new_sid.clone()));
                                    }
                                    res.session_id = Some(new_sid.clone());
                                    res.resume_command = Some(new_rcmd.clone());
                                }
                                if let Ok(head) = head_commit_sha(&wt_path).await {
                                    let _ =
                                        self.store.update_work_item_head_sha(work_item_id, &head);
                                }

                                match fin.outcome {
                                    RunOutcomeKind::PausedByUser => {
                                        let sr = self.store.finish_stage_run(
                                            &run_id,
                                            StageRunStatus::Paused,
                                            96,
                                            "用户已暂停",
                                            fin.exit_code.or(res.exit_code),
                                            res.input_tokens,
                                            res.output_tokens,
                                            res.cost_usd,
                                            None,
                                            fin.error_message.as_deref(),
                                        )?;
                                        self.emit_event(
                                            "stage_run_updated",
                                            Some(work_item_id),
                                            Some(&run_id),
                                            serde_json::to_value(&sr).unwrap_or(json!({})),
                                        );
                                        return Ok(());
                                    }
                                    RunOutcomeKind::CancelledByUser => {
                                        match self.store.finish_stage_run(
                                            &run_id,
                                            StageRunStatus::Cancelled,
                                            96,
                                            "用户已取消",
                                            fin.exit_code.or(res.exit_code),
                                            res.input_tokens,
                                            res.output_tokens,
                                            res.cost_usd,
                                            None,
                                            fin.error_message.as_deref(),
                                        ) {
                                            Ok(sr) => {
                                                self.emit_event(
                                                    "stage_run_updated",
                                                    Some(work_item_id),
                                                    Some(&run_id),
                                                    serde_json::to_value(&sr).unwrap_or(json!({})),
                                                );
                                            }
                                            Err(StoreError::NotFound(_)) => {}
                                            Err(err) => return Err(err.into()),
                                        }
                                        return Ok(());
                                    }
                                    RunOutcomeKind::InterruptedByRestart => {
                                        let sr = self.store.finish_stage_run(
                                            &run_id,
                                            StageRunStatus::Interrupted,
                                            fin_stage_progress,
                                            "守护进程重启中断",
                                            fin.exit_code.or(res.exit_code),
                                            res.input_tokens,
                                            res.output_tokens,
                                            res.cost_usd,
                                            None,
                                            fin.error_message.as_deref(),
                                        )?;
                                        self.emit_event(
                                            "stage_run_updated",
                                            Some(work_item_id),
                                            Some(&run_id),
                                            serde_json::to_value(&sr).unwrap_or(json!({})),
                                        );
                                        let scheduler_paused =
                                            self.store.is_scheduler_paused().unwrap_or(false);
                                        if let Ok(requeued) = self
                                            .store
                                            .requeue_interrupted_work_item(
                                                work_item_id,
                                                scheduler_paused,
                                            )
                                        {
                                            let _ = self.store.add_checkpoint(
                                                work_item_id,
                                                Some(&run_id),
                                                CheckpointSource::Orchestrator,
                                                CheckpointKind::Warning,
                                                Some(requeued.overall_progress),
                                                "守护进程重启中断，重启后将自动从中断阶段继续",
                                                Some(&format!(
                                                    "已在 {} 阶段自动续跑期间安全终止子进程，守护进程重启后将自动继续执行",
                                                    stage.display_name()
                                                )),
                                            );
                                            self.emit_event(
                                                "work_item_updated",
                                                Some(work_item_id),
                                                Some(&run_id),
                                                serde_json::to_value(&requeued)
                                                    .unwrap_or(json!({})),
                                            );
                                        }
                                        return Ok(());
                                    }
                                    RunOutcomeKind::Completed => {
                                        if let Some(recovered) = fin.structured_output {
                                            res.structured_output = Some(recovered);
                                            let overall_done = compute_overall_progress(
                                                &pipeline,
                                                true,
                                                &completed_stages,
                                                Some(stage),
                                                99,
                                            );
                                            let done_title = if is_continue_mode {
                                                "已自动续跑并完成终态结构化输出"
                                            } else {
                                                "已自动补齐终态结构化输出"
                                            };
                                            if let Ok(cp) = self.store.add_checkpoint(
                                                work_item_id,
                                                Some(&run_id),
                                                CheckpointSource::Orchestrator,
                                                CheckpointKind::Milestone,
                                                Some(overall_done),
                                                done_title,
                                                Some("已通过本阶段 JSON Schema 校验，继续流水线"),
                                            ) {
                                                self.emit_event(
                                                    "checkpoint_created",
                                                    Some(work_item_id),
                                                    Some(&run_id),
                                                    serde_json::to_value(&cp).unwrap_or(json!({})),
                                                );
                                            }
                                        } else {
                                            auto_finalize_failure = Some(
                                                fin.diagnostics
                                                    .rejected_structured_output
                                                    .unwrap_or_else(|| {
                                                        if is_continue_mode {
                                                            "自动续跑轮次仍未输出符合本阶段契约的终态 JSON"
                                                                .to_string()
                                                        } else {
                                                            "补齐轮次仍未输出符合本阶段契约的终态 JSON"
                                                                .to_string()
                                                        }
                                                    }),
                                            );
                                        }
                                    }
                                    RunOutcomeKind::TimedOut => {
                                        auto_finalize_failure = Some(if is_continue_mode {
                                            format!(
                                                "自动续跑超时 ({}s)",
                                                finalize_timeout.as_secs()
                                            )
                                        } else {
                                            format!(
                                                "自动补齐收尾超时 ({}s)",
                                                finalize_timeout.as_secs()
                                            )
                                        });
                                    }
                                    RunOutcomeKind::Failed => {
                                        if let Some(rl) = fin.diagnostics.rate_limit.clone() {
                                            let err_msg = fin
                                                .error_message
                                                .clone()
                                                .unwrap_or_else(|| rl.reason.clone());
                                            tried_candidate_keys.insert(active_cand_key);
                                            self.handle_rate_limited_stage_run(
                                                work_item_id,
                                                &run_id,
                                                stage,
                                                attempt,
                                                &active_spec,
                                                &candidates,
                                                &tried_candidate_keys,
                                                &rl,
                                                &err_msg,
                                                fin.exit_code.or(res.exit_code),
                                                res.input_tokens,
                                                res.output_tokens,
                                                res.cost_usd,
                                                &artifact_dir,
                                                &wt_path,
                                                &progress_file,
                                                latest_item.base_commit_sha.as_deref(),
                                                &pipeline,
                                                &completed_stages,
                                            )
                                            .await?;
                                            continue 'candidate_attempt;
                                        }
                                        auto_finalize_failure = Some(
                                            fin.error_message.unwrap_or_else(|| {
                                                if is_continue_mode {
                                                    "自动续跑进程执行失败".to_string()
                                                } else {
                                                    "自动补齐进程执行失败".to_string()
                                                }
                                            }),
                                        );
                                    }
                                }
                            }
                            Err(err) => {
                                auto_finalize_failure = Some(format!("启动自动补齐进程失败: {err}"));
                            }
                        }
                    }

                    break 'candidate_attempt (
                        run_id,
                        attempt,
                        res,
                        auto_finalize_failure,
                        stage_cfg,
                    );
                }
            }
            };

                    let Some(output_val) = res.structured_output.clone() else {
                        let tool_err_note = res.diagnostics.format_tool_errors_summary();
                        let mismatch_note = res.diagnostics.rejected_structured_output.as_deref();
                        let mut err_details: Vec<String> = Vec::new();
                        if let Some(m) = mismatch_note {
                            err_details.push(m.to_string());
                        }
                        if let Some(te) = &tool_err_note {
                            err_details.push(format!("tool errors: {te}"));
                        }
                        if let Some(af) = &auto_finalize_failure {
                            err_details.push(format!("auto-finalize failed: {af}"));
                        }
                        let run_err = if err_details.is_empty() {
                            "Agent completed without valid structured JSON handoff".to_string()
                        } else {
                            format!(
                                "Agent completed without valid structured JSON handoff ({})",
                                err_details.join("; ")
                            )
                        };

                        let mut reason_parts: Vec<String> = Vec::new();
                        if let Some(m) = mismatch_note {
                            reason_parts.push(m.to_string());
                        }
                        if let Some(te) = &tool_err_note {
                            reason_parts.push(format!("执行期间观察到工具报错：{te}"));
                        }
                        if let Some(af) = &auto_finalize_failure {
                            reason_parts.push(format!("已自动复用会话尝试补齐 1 次仍失败：{af}"));
                        }
                        let blocker_reason = if reason_parts.is_empty() {
                            "Agent 未输出符合契约的终态 JSON 结构，需要人工确认或重跑。"
                                .to_string()
                        } else {
                            format!(
                                "Agent 未输出符合契约的终态 JSON 结构（{}），需要人工确认或重跑。",
                                reason_parts.join("；")
                            )
                        };
                        let sr = self.store.finish_stage_run(
                            &run_id,
                            StageRunStatus::PausedWithBlockers,
                            95,
                            "终态输出缺失结构化 JSON",
                            res.exit_code,
                            res.input_tokens,
                            res.output_tokens,
                            res.cost_usd,
                            None,
                            Some(&run_err),
                        )?;
                        self.emit_event(
                            "stage_run_updated",
                            Some(work_item_id),
                            Some(&run_id),
                            serde_json::to_value(&sr).unwrap_or(json!({})),
                        );
                        let blocker = if stage == StageKind::Integrate {
                            let integ = active_integration.as_ref();
                            synthesize_integrate_runtime_blocker(
                                integ.map(|i| i.strategy).unwrap_or(IntegrationStrategy::Rebase),
                                integ
                                    .map(|i| i.target_branch.as_str())
                                    .unwrap_or(&repo.default_branch),
                                attempt,
                                false,
                                &blocker_reason,
                                res.resume_command.as_deref(),
                            )
                        } else {
                            synthesize_runtime_blocker(
                                stage,
                                &blocker_reason,
                                res.resume_command.as_deref(),
                            )
                        };
                        let overall = compute_overall_progress(
                            &pipeline,
                            true,
                            &completed_stages,
                            Some(stage),
                            95,
                        );
                        self.enter_paused_for_decision(
                            work_item_id,
                            Some(&run_id),
                            stage.as_str(),
                            overall,
                            &[blocker],
                            &format!("{} 阶段输出解析卡点，已暂停等待决策", stage.display_name()),
                        )?;
                        return Ok(());
                    };

                    // Extract structured blockers from output JSON
                    let mut blockers = extract_blockers(&output_val);
                    let explicit_blocker_flag = has_explicit_blocker_status(stage, &output_val);

                    if !blockers.is_empty() || explicit_blocker_flag {
                        if pipeline.blocker_policy.auto_resolve_low_risk
                            && let Some(auto_plan) = plan_auto_resolved_blockers(&blockers, stage)
                        {
                            let created = self.store.create_blockers(
                                work_item_id,
                                Some(&run_id),
                                stage.as_str(),
                                &blockers,
                            )?;
                            let decisions: Vec<flowbench_core::BlockerDecisionInput> = created
                                .iter()
                                .zip(auto_plan.iter())
                                .map(|(blk, (_spec, opt))| flowbench_core::BlockerDecisionInput {
                                    blocker_id: blk.id.clone(),
                                    selected_option_id: Some(opt.id.clone()),
                                    custom_instruction: Some(
                                        "[FlowBench 自动抉择] 已按低风险推荐策略自动采纳该方案；请实现完成后在交付审阅阶段重点核对最终效果。"
                                            .to_string(),
                                    ),
                                })
                                .collect();
                            let _ = self.store.resolve_blockers(work_item_id, &decisions)?;
                            let summary_lines: Vec<String> = auto_plan
                                .iter()
                                .map(|(spec, opt)| {
                                    format!(
                                        "「{}」→ 自动采纳推荐方案 `{}`（{}）",
                                        spec.title, opt.id, opt.label
                                    )
                                })
                                .collect();
                            let overall = compute_overall_progress(
                                &pipeline,
                                true,
                                &completed_stages,
                                Some(stage),
                                100,
                            );
                            let cp = self.store.add_checkpoint(
                                work_item_id,
                                Some(&run_id),
                                CheckpointSource::Orchestrator,
                                CheckpointKind::DecisionSubmitted,
                                Some(overall),
                                &format!(
                                    "已自动采纳 {} 项低风险推荐方案，继续推进下一阶段",
                                    auto_plan.len()
                                ),
                                Some(&summary_lines.join("；")),
                            )?;
                            self.emit_event(
                                "decision_submitted",
                                Some(work_item_id),
                                Some(&run_id),
                                serde_json::to_value(&cp).unwrap_or(json!({})),
                            );
                            self.emit_event(
                                "checkpoint_created",
                                Some(work_item_id),
                                Some(&run_id),
                                serde_json::to_value(&cp).unwrap_or(json!({})),
                            );
                        } else {
                            if blockers.is_empty() {
                                blockers.push(synthesize_runtime_blocker(
                                    stage,
                                    "Agent 标记本阶段存在卡点但未列出具体方案，请在终端或下方自定义说明中提供决策。",
                                    res.resume_command.as_deref(),
                                ));
                            }

                            let sr = self.store.finish_stage_run(
                                &run_id,
                                StageRunStatus::PausedWithBlockers,
                                100,
                                &format!("检出 {} 个待决策卡点", blockers.len()),
                                res.exit_code,
                                res.input_tokens,
                                res.output_tokens,
                                res.cost_usd,
                                Some(&output_val),
                                None,
                            )?;
                            self.emit_event(
                                "stage_run_updated",
                                Some(work_item_id),
                                Some(&run_id),
                                serde_json::to_value(&sr).unwrap_or(json!({})),
                            );

                            let overall = compute_overall_progress(
                                &pipeline,
                                true,
                                &completed_stages,
                                Some(stage),
                                100,
                            );
                            self.enter_paused_for_decision(
                                work_item_id,
                                Some(&run_id),
                                stage.as_str(),
                                overall,
                                &blockers,
                                &format!(
                                    "{} 阶段检出 {} 个卡点，已自动暂停后续阶段等待决策",
                                    stage.display_name(),
                                    blockers.len()
                                ),
                            )?;
                            // CRITICAL: Stop immediately! Never run subsequent stages of this Issue.
                            return Ok(());
                        }
                    }

                    // Stage 5 (Integrate): evaluate IntegrateHandoff verdict, guard git state, and land
                    if stage == StageKind::Integrate {
                        let integrate_out: IntegrateHandoff =
                            serde_json::from_value(output_val.clone()).unwrap_or_default();
                        let mut integration = active_integration.unwrap_or_else(|| {
                            WorkItemIntegration {
                                work_item_id: work_item_id.to_string(),
                                strategy: IntegrationStrategy::Rebase,
                                target_branch: repo.default_branch.clone(),
                                push_default_branch: false,
                                squash_commits: pipeline.integration_policy.squash_commits,
                                target_base_sha: None,
                                had_conflicts: false,
                                conflict_files: vec![],
                                verified_head_sha: None,
                                last_error: None,
                                cleaned_at: None,
                                cleanup_summary: None,
                                updated_at: Utc::now(),
                            }
                        });

                        if integrate_out.verdict != "approve" {
                            let detail = format_integrate_rejection_detail(&integrate_out);
                            integration.last_error = Some(detail.clone());
                            integration.verified_head_sha = None;
                            let _ = self.store.upsert_work_item_integration(&integration);

                            let sr = self.store.finish_stage_run(
                                &run_id,
                                StageRunStatus::PausedWithBlockers,
                                100,
                                "合入检查校验未通过",
                                res.exit_code,
                                res.input_tokens,
                                res.output_tokens,
                                res.cost_usd,
                                Some(&output_val),
                                Some(&detail),
                            )?;
                            self.emit_event(
                                "stage_run_updated",
                                Some(work_item_id),
                                Some(&run_id),
                                serde_json::to_value(&sr).unwrap_or(json!({})),
                            );

                            let blocker = synthesize_integrate_reject_blocker(
                                integration.strategy,
                                &integration.target_branch,
                                attempt,
                                &detail,
                                res.resume_command.as_deref(),
                            );
                            self.enter_paused_for_decision(
                                work_item_id,
                                Some(&run_id),
                                StageKind::Integrate.as_str(),
                                98,
                                &[blocker],
                                &format!(
                                    "{} 后 Agent 检查校验未通过，已保留在 Worktree 并暂停（未修改 {}）",
                                    integration.strategy.display_label(),
                                    integration.target_branch
                                ),
                            )?;
                            return Ok(());
                        }

                        // Programmatic Git readiness guard BEFORE touching default_branch
                        let mut verified_sha = match verify_worktree_ready_to_land(
                            &wt_path,
                            integration.target_base_sha.as_deref().unwrap_or(""),
                        )
                        .await
                        {
                            Ok(sha) => sha,
                            Err(guard_err) => {
                                let detail = format!(
                                    "Agent 返回 approve，但程序化 Git 安全检查未通过：{guard_err}"
                                );
                                integration.last_error = Some(detail.clone());
                                integration.verified_head_sha = None;
                                let _ = self.store.upsert_work_item_integration(&integration);

                                let sr = self.store.finish_stage_run(
                                    &run_id,
                                    StageRunStatus::PausedWithBlockers,
                                    100,
                                    "Worktree Git 安全检查未通过",
                                    res.exit_code,
                                    res.input_tokens,
                                    res.output_tokens,
                                    res.cost_usd,
                                    Some(&output_val),
                                    Some(&detail),
                                )?;
                                self.emit_event(
                                    "stage_run_updated",
                                    Some(work_item_id),
                                    Some(&run_id),
                                    serde_json::to_value(&sr).unwrap_or(json!({})),
                                );

                                let blocker = synthesize_integrate_reject_blocker(
                                    integration.strategy,
                                    &integration.target_branch,
                                    attempt,
                                    &detail,
                                    res.resume_command.as_deref(),
                                );
                                self.enter_paused_for_decision(
                                    work_item_id,
                                    Some(&run_id),
                                    StageKind::Integrate.as_str(),
                                    98,
                                    &[blocker],
                                    &format!(
                                        "合入前 Git 安全检查未通过，已保留在 Worktree 并暂停（未修改 {}）",
                                        integration.target_branch
                                    ),
                                )?;
                                return Ok(());
                            }
                        };

                        // Final single-commit safeguard for Rebase integrations: if the Integrate
                        // Agent added extra commits on top of the target base during verification,
                        // collapse them into one commit while keeping the verified tree identical.
                        if integration.squash_commits
                            && integration.strategy == IntegrationStrategy::Rebase
                            && let Some(effective_base) = resolve_latest_ancestor_base_sha(
                                Path::new(&repo.local_repo_path),
                                &wt_path,
                                &integration.target_branch,
                                integration.target_base_sha.as_deref(),
                                &verified_sha,
                            )
                            .await
                            && let Ok(Some(squashed)) =
                                squash_branch_commits_onto(&wt_path, &effective_base).await
                        {
                            verified_sha = squashed.new_head_sha;
                            integration.target_base_sha = Some(effective_base);
                            let short_new = &verified_sha[..verified_sha.len().min(8)];
                            if let Ok(cp) = self.store.add_checkpoint(
                                work_item_id,
                                Some(&run_id),
                                CheckpointSource::Orchestrator,
                                CheckpointKind::Milestone,
                                Some(99),
                                &format!(
                                    "落地前已将 {} 个提交自动压缩为单个提交",
                                    squashed.original_count
                                ),
                                Some(&format!(
                                    "新提交 {short_new}（代码内容与校验通过版本完全一致）"
                                )),
                            ) {
                                self.emit_event(
                                    "checkpoint_created",
                                    Some(work_item_id),
                                    Some(&run_id),
                                    serde_json::to_value(&cp).unwrap_or(json!({})),
                                );
                            }
                        }

                        let sr = self.store.finish_stage_run(
                            &run_id,
                            StageRunStatus::Succeeded,
                            100,
                            "合入检查校验通过",
                            res.exit_code,
                            res.input_tokens,
                            res.output_tokens,
                            res.cost_usd,
                            Some(&output_val),
                            None,
                        )?;
                        self.emit_event(
                            "stage_run_updated",
                            Some(work_item_id),
                            Some(&run_id),
                            serde_json::to_value(&sr).unwrap_or(json!({})),
                        );

                        let _ = self
                            .store
                            .update_work_item_head_sha(work_item_id, &verified_sha);
                        integration.verified_head_sha = Some(verified_sha.clone());
                        integration.last_error = None;
                        let mut saved_integration =
                            self.store.upsert_work_item_integration(&integration)?;

                        let cp = self.store.add_checkpoint(
                            work_item_id,
                            Some(&run_id),
                            CheckpointSource::Orchestrator,
                            CheckpointKind::Milestone,
                            Some(99),
                            "合入检查校验已通过，正在安全落地到默认分支",
                            Some(&integrate_out.summary),
                        )?;
                        self.emit_event(
                            "checkpoint_created",
                            Some(work_item_id),
                            Some(&run_id),
                            serde_json::to_value(&cp).unwrap_or(json!({})),
                        );

                        if self
                            .finish_integration_landing(
                                work_item_id,
                                &repo,
                                &wt_path,
                                &mut saved_integration,
                                &verified_sha,
                                Some(&run_id),
                                &mut auto_branch_moved_retries,
                                &stop_rx,
                            )
                            .await?
                            == LandingAction::AutoRetryIntegrate
                        {
                            in_auto_branch_moved_retry = true;
                            current_stage = Some(StageKind::Integrate);
                            continue;
                        }
                        return Ok(());
                    }

                    // Stage completed cleanly without explicit blockers
                    let sr = self.store.finish_stage_run(
                        &run_id,
                        StageRunStatus::Succeeded,
                        100,
                        "阶段完成",
                        res.exit_code,
                        res.input_tokens,
                        res.output_tokens,
                        res.cost_usd,
                        Some(&output_val),
                        None,
                    )?;
                    self.emit_event(
                        "stage_run_updated",
                        Some(work_item_id),
                        Some(&run_id),
                        serde_json::to_value(&sr).unwrap_or(json!({})),
                    );

                    if stage == StageKind::Analysis
                        && output_val.get("decision").and_then(Value::as_str)
                            == Some(DECISION_OUT_OF_SCOPE)
                    {
                        if *stop_rx.borrow() != StopReason::None {
                            return Ok(());
                        }
                        let analysis: AnalysisHandoff =
                            serde_json::from_value(output_val.clone()).unwrap_or_default();
                        let overall = compute_overall_progress(
                            &pipeline,
                            true,
                            &completed_stages,
                            Some(stage),
                            100,
                        );
                        // Processing the task again means the user did not agree the first time.
                        let concluded_before =
                            self.store.list_stage_runs(work_item_id)?.iter().any(|r| {
                                r.id != run_id
                                    && r.handoff_json
                                        .as_ref()
                                        .and_then(|h| h.get("decision"))
                                        .and_then(Value::as_str)
                                        == Some(DECISION_OUT_OF_SCOPE)
                            }) || self.store.list_blockers(work_item_id, false)?.iter().any(|b| {
                                b.external_assist_of(b.selected_option_id.as_deref())
                                    .is_some_and(|assist| assist.closes_task)
                            });
                        let assist = analysis
                            .external_handling
                            .as_ref()
                            .filter(|assist| assist.is_complete());
                        let Some(assist) = assist
                            .filter(|_| !stage_cfg.require_approval_gate && !concluded_before)
                        else {
                            self.enter_paused_for_decision(
                                work_item_id,
                                Some(&run_id),
                                stage.as_str(),
                                overall,
                                &[synthesize_external_handling_blocker(&analysis)],
                                "分析认为问题不属于本仓库，等待确认",
                            )?;
                            return Ok(());
                        };
                        let party = assist.party.trim();
                        let updated = self.enter_external_handling(
                            work_item_id,
                            Some(&run_id),
                            stage,
                            CheckpointSource::Orchestrator,
                            overall,
                            &format!("{NO_CHANGE_NEEDED}需由「{party}」处理"),
                        )?;
                        self.record_work_item_notification(
                            &updated,
                            Some(&repo),
                            NotificationKind::BlockerRaised,
                            NotificationSeverity::Warning,
                            format!("任务需外部处理，等待转交 · {}", updated.display_ref()),
                            format!(
                                "{} — {NO_CHANGE_NEEDED}请转交给「{party}」",
                                updated.title
                            ),
                            Some(stage.as_str()),
                        );
                        return Ok(());
                    }

                    // Optional manual approval gate after stage completion
                    if stage_cfg.require_approval_gate {
                        let gate = synthesize_approval_gate_blocker(stage, &output_val);
                        let overall = compute_overall_progress(
                            &pipeline,
                            true,
                            &completed_stages,
                            Some(stage),
                            100,
                        );
                        self.enter_paused_for_decision(
                            work_item_id,
                            Some(&run_id),
                            stage.as_str(),
                            overall,
                            &[gate],
                            &format!("{} 阶段已完成，等待人工门禁确认", stage.display_name()),
                        )?;
                        return Ok(());
                    }

                    // Verify stage `request_changes` -> Fix-Loop or escalate to human decision
                    if stage == StageKind::Verify {
                        let verify: VerifyHandoff =
                            serde_json::from_value(output_val.clone()).unwrap_or_default();
                        if verify.verdict == "request_changes" {
                            let new_loops = self.store.increment_fix_loop_count(work_item_id)?;
                            if (new_loops as u32) <= pipeline.max_fix_loops {
                                last_verify_failure =
                                    serde_json::to_string_pretty(&output_val).unwrap_or_default();
                                let _ = self.store.add_checkpoint(
                                    work_item_id,
                                    Some(&run_id),
                                    CheckpointSource::Orchestrator,
                                    CheckpointKind::Warning,
                                    Some(compute_overall_progress(
                                        &pipeline,
                                        true,
                                        &completed_stages,
                                        Some(StageKind::Implement),
                                        50,
                                    )),
                                    &format!(
                                        "验证未通过，自动回炉修复 ({}/{})",
                                        new_loops, pipeline.max_fix_loops
                                    ),
                                    Some(&verify.summary),
                                );
                                completed_stages.retain(|s| *s != StageKind::Implement);
                                current_stage = Some(StageKind::Implement);
                                continue;
                            } else {
                                let blocker = synthesize_max_fix_loop_blocker(
                                    pipeline.max_fix_loops,
                                    &verify.summary,
                                    res.resume_command.as_deref(),
                                );
                                let overall = compute_overall_progress(
                                    &pipeline,
                                    true,
                                    &completed_stages,
                                    Some(stage),
                                    100,
                                );
                                self.enter_paused_for_decision(
                                    work_item_id,
                                    Some(&run_id),
                                    stage.as_str(),
                                    overall,
                                    &[blocker],
                                    &format!(
                                        "已达最大自动修复次数 ({}) 仍未通过验证，已暂停等待决策",
                                        pipeline.max_fix_loops
                                    ),
                                )?;
                                return Ok(());
                            }
                        }
                    }

                    if !completed_stages.contains(&stage) {
                        completed_stages.push(stage);
                    }
                    let next = pipeline.next_enabled_stage(stage);
                    if next.is_none()
                        && stage != StageKind::Integrate
                        && *stop_rx.borrow() == StopReason::None
                        && let Some(strategy) = pipeline
                            .integration_policy
                            .auto_mode
                            .integration_strategy()
                    {
                        let integration = WorkItemIntegration {
                            work_item_id: work_item_id.to_string(),
                            strategy,
                            target_branch: repo.default_branch.clone(),
                            push_default_branch: pipeline
                                .integration_policy
                                .auto_push_default_branch,
                            squash_commits: pipeline.integration_policy.squash_commits,
                            target_base_sha: None,
                            had_conflicts: false,
                            conflict_files: vec![],
                            verified_head_sha: None,
                            last_error: None,
                            cleaned_at: None,
                            cleanup_summary: None,
                            updated_at: Utc::now(),
                        };
                        self.store.upsert_work_item_integration(&integration)?;
                        let push_hint = if integration.push_default_branch {
                            format!("校验通过后将同步 push 到 origin/{}", repo.default_branch)
                        } else {
                            "仅合入本地默认分支，不自动 push".to_string()
                        };
                        let cleanup_hint = if pipeline.integration_policy.auto_cleanup_after_merge {
                            "；合入完成后自动清理 Worktree、分支与临时文件"
                        } else {
                            ""
                        };
                        let cp = self.store.add_checkpoint(
                            work_item_id,
                            Some(&run_id),
                            CheckpointSource::Orchestrator,
                            CheckpointKind::StateChange,
                            Some(90),
                            &format!(
                                "核心阶段已完成，自动发起 {} 到 {}",
                                strategy.display_label(),
                                repo.default_branch
                            ),
                            Some(&format!("{push_hint}{cleanup_hint}")),
                        )?;
                        self.emit_event(
                            "checkpoint_created",
                            Some(work_item_id),
                            Some(&run_id),
                            serde_json::to_value(&cp).unwrap_or(json!({})),
                        );
                        current_stage = Some(StageKind::Integrate);
                    } else {
                        current_stage = next;
                    }
        }

        // All stages finished cleanly -> Awaiting Approval (or optional auto Draft PR)
        let final_item = self.store.update_work_item_state(
            work_item_id,
            WorkItemStatus::AwaitingApproval,
            Some("deliver"),
            100,
            "全阶段流水线已通过，等待人工审阅 Diff 并确认交付",
        )?;
        let cp = self.store.add_checkpoint(
            work_item_id,
            None,
            CheckpointSource::Orchestrator,
            CheckpointKind::StateChange,
            Some(100),
            "进入待人工确认（Awaiting Approval）",
            Some("请在代码变更与审批页审阅 Diff、PR 草稿后一键交付"),
        )?;
        self.emit_event(
            "checkpoint_created",
            Some(work_item_id),
            None,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            None,
            serde_json::to_value(&final_item).unwrap_or(json!({})),
        );

        // Optional per-repo automatic Draft PR delivery
        let mut auto_pr_delivered: Option<WorkItem> = None;
        if repo.delivery_policy.auto_draft_pr {
            let verify_handoff: Option<VerifyHandoff> = self
                .store
                .latest_succeeded_handoff(work_item_id, StageKind::Verify)?
                .and_then(|v| serde_json::from_value(v).ok());
            let draft_pr = verify_handoff.and_then(|v| v.draft_pr);
            match self
                .deliver_work_item(
                    work_item_id,
                    DeliverRequest {
                        action: DeliverAction::PushDraftPr,
                        pr_title: draft_pr.as_ref().map(|d| d.title.clone()),
                        pr_body: draft_pr.as_ref().map(|d| d.body_markdown.clone()),
                        comment_body: None,
                        review_feedback: None,
                        push_default_branch: false,
                        squash_commits: None,
                    },
                )
                .await
            {
                Ok(delivered) => {
                    auto_pr_delivered = Some(delivered);
                }
                Err(e) => {
                    info!(work_item_id = %work_item_id, error = %e, "auto draft PR skipped/failed; keeping awaiting_approval");
                }
            }
        }

        if let Some(delivered_item) = auto_pr_delivered {
            self.record_work_item_notification(
                &delivered_item,
                Some(&repo),
                NotificationKind::TaskCompleted,
                NotificationSeverity::Success,
                format!(
                    "任务处理完成并已创建 Draft PR · {}",
                    delivered_item.display_ref()
                ),
                format!("{} — {}", delivered_item.title, delivered_item.status_summary),
                Some("deliver"),
            );
        } else {
            self.record_work_item_notification(
                &final_item,
                Some(&repo),
                NotificationKind::TaskCompleted,
                NotificationSeverity::Success,
                format!("任务处理完成，待审批交付 · {}", final_item.display_ref()),
                format!(
                    "{} — 全阶段流水线已通过，可审阅 Diff 并确认交付",
                    final_item.title
                ),
                Some("deliver"),
            );
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_integration_landing(
        &self,
        work_item_id: &str,
        repo: &flowbench_core::Repository,
        wt_path: &Path,
        integration: &mut WorkItemIntegration,
        verified_sha: &str,
        stage_run_id: Option<&str>,
        auto_branch_moved_retries: &mut u32,
        stop_rx: &watch::Receiver<StopReason>,
    ) -> Result<LandingAction> {
        let local_repo = Path::new(&repo.local_repo_path);
        let short_sha = &verified_sha[..verified_sha.len().min(8)];

        // Check if local default_branch is already at verified_sha and we are only retrying push
        let default_sha_before = tokio::process::Command::new("git")
            .args([
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", integration.target_branch),
            ])
            .current_dir(local_repo)
            .output()
            .await
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        let already_landed_locally = default_sha_before.as_deref() == Some(verified_sha);

        let outcome = if already_landed_locally && integration.push_default_branch {
            match push_default_branch_only(local_repo, &integration.target_branch).await {
                Ok(_) => LandOutcome::Landed {
                    landed_sha: verified_sha.to_string(),
                    pushed: true,
                    auto_merged_files: vec![],
                },
                Err(err) => LandOutcome::LandedLocalButPushFailed {
                    landed_sha: verified_sha.to_string(),
                    push_error: err.to_string(),
                },
            }
        } else {
            match land_worktree_to_default_branch(
                local_repo,
                wt_path,
                &integration.target_branch,
                verified_sha,
                integration.push_default_branch,
            )
            .await
            {
                Ok(out) => out,
                Err(err) => {
                    integration.last_error = Some(err.to_string());
                    let _ = self.store.upsert_work_item_integration(integration);
                    let blocker = synthesize_integrate_prep_blocker(
                        integration.strategy,
                        &integration.target_branch,
                        &err,
                    );
                    self.enter_paused_for_decision(
                        work_item_id,
                        stage_run_id,
                        StageKind::Integrate.as_str(),
                        99,
                        &[blocker],
                        &format!("落地到 {} 失败，已暂停等待决策: {err}", integration.target_branch),
                    )?;
                    return Ok(LandingAction::Done);
                }
            }
        };

        match outcome {
            LandOutcome::Landed {
                landed_sha,
                pushed,
                auto_merged_files,
            } => {
                integration.last_error = None;
                // The Agent may have rebased onto a newer default branch than the one prepared;
                // the recorded base must not leave other landed work in this item's range.
                if let (Some(before), Some(base)) = (
                    default_sha_before.filter(|sha| *sha != landed_sha),
                    integration.target_base_sha.as_deref(),
                ) && is_ancestor(local_repo, base, &before).await
                {
                    integration.target_base_sha = Some(before);
                }
                let _ = self.store.upsert_work_item_integration(integration);
                let _ = self.store.update_work_item_head_sha(work_item_id, &landed_sha);
                let landed_short = &landed_sha[..landed_sha.len().min(8)];
                let overlap_note = if auto_merged_files.is_empty() {
                    String::new()
                } else {
                    format!(
                        " · 已自动无冲突合并 {} 个主仓重叠文件（{}）",
                        auto_merged_files.len(),
                        auto_merged_files.join(", ")
                    )
                };
                let base_summary = if pushed {
                    format!(
                        "已通过 {} 与 Agent 校验，合入 {} ({}) 并已推送至 origin/{}{}",
                        integration.strategy.display_label(),
                        integration.target_branch,
                        landed_short,
                        integration.target_branch,
                        overlap_note
                    )
                } else {
                    format!(
                        "已通过 {} 与 Agent 校验，合入本地 {} ({})（未自动推送远端）{}",
                        integration.strategy.display_label(),
                        integration.target_branch,
                        landed_short,
                        overlap_note
                    )
                };
                let cp = self.store.add_checkpoint(
                    work_item_id,
                    stage_run_id,
                    CheckpointSource::Orchestrator,
                    CheckpointKind::StateChange,
                    Some(100),
                    &format!(
                        "已完成 {} 合入到 {}",
                        integration.strategy.display_label(),
                        integration.target_branch
                    ),
                    Some(&base_summary),
                )?;
                self.emit_event(
                    "checkpoint_created",
                    Some(work_item_id),
                    stage_run_id,
                    serde_json::to_value(&cp).unwrap_or(json!({})),
                );

                // Automatically clean up worktree, branch, and temporary execution directories
                // BEFORE marking the work item Completed so observers see a consistent final state.
                let mut final_summary = base_summary;
                let effective_pipeline = self
                    .store
                    .get_pipeline_config()
                    .map(|g| g.merge_override(repo.pipeline_override.as_ref()))
                    .unwrap_or_default();
                if effective_pipeline
                    .integration_policy
                    .auto_cleanup_after_merge
                {
                    match self
                        .cleanup_work_item_workspace(
                            work_item_id,
                            repo,
                            stage_run_id,
                            true,
                            true,
                            false,
                        )
                        .await
                    {
                        Ok(cleanup) => {
                            final_summary = format!("{final_summary} · {}", cleanup.summary);
                        }
                        Err(err) => {
                            warn!(
                                work_item_id = %work_item_id,
                                error = %err,
                                "auto cleanup after integration landing failed"
                            );
                        }
                    }
                }

                let updated = self.store.update_work_item_delivery(
                    work_item_id,
                    WorkItemStatus::Completed,
                    None,
                    None,
                    &final_summary,
                )?;
                self.emit_event(
                    "work_item_updated",
                    Some(work_item_id),
                    stage_run_id,
                    serde_json::to_value(&updated).unwrap_or(json!({})),
                );
                self.record_work_item_notification(
                    &updated,
                    Some(repo),
                    NotificationKind::TaskCompleted,
                    NotificationSeverity::Success,
                    format!(
                        "任务已完成并合入 {} · {}",
                        integration.target_branch,
                        updated.display_ref()
                    ),
                    format!("{} — {}", updated.title, final_summary),
                    Some(StageKind::Integrate.as_str()),
                );
            }
            LandOutcome::MainRepoDirty { dirty_summary } => {
                integration.last_error = Some(format!("主仓落地受阻: {dirty_summary}"));
                let _ = self.store.upsert_work_item_integration(integration);
                let blocker = synthesize_integrate_land_dirty_blocker(
                    &repo.local_repo_path,
                    &integration.target_branch,
                    short_sha,
                    &dirty_summary,
                );
                self.enter_paused_for_decision(
                    work_item_id,
                    stage_run_id,
                    StageKind::Integrate.as_str(),
                    99,
                    &[blocker],
                    &format!(
                        "校验已通过（{short_sha}），但主仓 {} 存在冲突改动或进行中的 Git 操作，已安全暂停等待处理",
                        integration.target_branch
                    ),
                )?;
            }
            LandOutcome::DefaultBranchMoved { current_default_sha } => {
                integration.verified_head_sha = None;
                let short_default = &current_default_sha[..current_default_sha.len().min(8)];

                if *stop_rx.borrow() != StopReason::None {
                    let _ = self.store.upsert_work_item_integration(integration);
                    return Ok(LandingAction::Done);
                }

                if *auto_branch_moved_retries < MAX_AUTO_INTEGRATE_BRANCH_MOVED_RETRIES {
                    *auto_branch_moved_retries += 1;
                    let retry_idx = *auto_branch_moved_retries;
                    integration.last_error = None;
                    let _ = self.store.upsert_work_item_integration(integration);
                    let cp = self.store.add_checkpoint(
                        work_item_id,
                        stage_run_id,
                        CheckpointSource::Orchestrator,
                        CheckpointKind::Warning,
                        Some(92),
                        &format!(
                            "校验期间 {} 出现新提交 ({short_default})，自动重新 {} ({}/{})",
                            integration.target_branch,
                            integration.strategy.display_label(),
                            retry_idx,
                            MAX_AUTO_INTEGRATE_BRANCH_MOVED_RETRIES
                        ),
                        Some("将基于最新默认分支自动重新变基/合并并校验；如遇真实冲突或达到上限再暂停"),
                    )?;
                    self.emit_event(
                        "checkpoint_created",
                        Some(work_item_id),
                        stage_run_id,
                        serde_json::to_value(&cp).unwrap_or(json!({})),
                    );
                    return Ok(LandingAction::AutoRetryIntegrate);
                }

                integration.last_error = Some(format!(
                    "已自动重新 {} {}/{} 次，默认分支仍推进到 {}",
                    integration.strategy.display_label(),
                    *auto_branch_moved_retries,
                    MAX_AUTO_INTEGRATE_BRANCH_MOVED_RETRIES,
                    short_default
                ));
                let _ = self.store.upsert_work_item_integration(integration);
                let blocker = synthesize_integrate_branch_moved_blocker(
                    integration.strategy,
                    &integration.target_branch,
                    &current_default_sha,
                    *auto_branch_moved_retries,
                    MAX_AUTO_INTEGRATE_BRANCH_MOVED_RETRIES,
                );
                self.enter_paused_for_decision(
                    work_item_id,
                    stage_run_id,
                    StageKind::Integrate.as_str(),
                    98,
                    &[blocker],
                    &format!(
                        "已自动重新 {} {}/{} 次，{} 仍持续推进至 {}，已暂停等待确认",
                        integration.strategy.display_label(),
                        *auto_branch_moved_retries,
                        MAX_AUTO_INTEGRATE_BRANCH_MOVED_RETRIES,
                        integration.target_branch,
                        short_default
                    ),
                )?;
            }
            LandOutcome::LandedLocalButPushFailed {
                landed_sha,
                push_error,
            } => {
                integration.last_error = Some(format!("本地已合入，推送失败: {push_error}"));
                let _ = self.store.upsert_work_item_integration(integration);
                let blocker = synthesize_integrate_push_failed_blocker(
                    &integration.target_branch,
                    &landed_sha,
                    &push_error,
                );
                self.enter_paused_for_decision(
                    work_item_id,
                    stage_run_id,
                    StageKind::Integrate.as_str(),
                    99,
                    &[blocker],
                    &format!(
                        "已合入本地 {} ({})，但推送至 origin 失败",
                        integration.target_branch,
                        &landed_sha[..landed_sha.len().min(8)]
                    ),
                )?;
            }
        }

        Ok(LandingAction::Done)
    }

    fn enter_paused_for_decision(
        &self,
        work_item_id: &str,
        stage_run_id: Option<&str>,
        stage: &str,
        overall_progress: i32,
        specs: &[BlockerSpec],
        summary: &str,
    ) -> Result<()> {
        let created = self
            .store
            .create_blockers(work_item_id, stage_run_id, stage, specs)?;
        let updated = self.store.update_work_item_state(
            work_item_id,
            WorkItemStatus::PausedForDecision,
            Some(stage),
            overall_progress,
            summary,
        )?;
        let cp = self.store.add_checkpoint(
            work_item_id,
            stage_run_id,
            CheckpointSource::Orchestrator,
            CheckpointKind::BlockerRaised,
            Some(overall_progress),
            summary,
            Some(
                &created
                    .iter()
                    .map(|b| b.title.as_str())
                    .collect::<Vec<_>>()
                    .join("；"),
            ),
        )?;
        self.emit_event(
            "blocker_raised",
            Some(work_item_id),
            stage_run_id,
            serde_json::to_value(&created).unwrap_or(json!({})),
        );
        self.emit_event(
            "checkpoint_created",
            Some(work_item_id),
            stage_run_id,
            serde_json::to_value(&cp).unwrap_or(json!({})),
        );
        self.emit_event(
            "work_item_updated",
            Some(work_item_id),
            stage_run_id,
            serde_json::to_value(&updated).unwrap_or(json!({})),
        );
        let blocker_titles = created
            .iter()
            .map(|b| b.title.as_str())
            .collect::<Vec<_>>()
            .join("；");
        let notif_body = if blocker_titles.is_empty() {
            format!("{} — {}", updated.title, summary)
        } else {
            format!("{} — {}", updated.title, blocker_titles)
        };
        self.record_work_item_notification(
            &updated,
            None,
            NotificationKind::BlockerRaised,
            NotificationSeverity::Warning,
            format!("任务遇到卡点，等待决策 · {}", updated.display_ref()),
            notif_body,
            Some(stage),
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record_work_item_notification(
        &self,
        item: &WorkItem,
        repo: Option<&flowbench_core::Repository>,
        kind: NotificationKind,
        severity: NotificationSeverity,
        title: impl Into<String>,
        body: impl Into<String>,
        stage: Option<&str>,
    ) {
        let repo_full_name = repo.map(|r| r.full_name()).or_else(|| {
            self.store
                .get_repository(&item.repo_id)
                .ok()
                .map(|r| r.full_name())
        });
        let input = NewNotification {
            kind,
            severity,
            title: title.into(),
            body: body.into(),
            work_item_id: Some(item.id.clone()),
            repo_id: Some(item.repo_id.clone()),
            repo_full_name,
            work_item_ref: Some(item.display_ref()),
            work_item_title: Some(item.title.clone()),
            stage: stage.map(str::to_string),
        };
        match self.store.create_notification(input) {
            Ok(notification) => {
                self.emit_event(
                    "notification_created",
                    notification.work_item_id.as_deref(),
                    None,
                    serde_json::to_value(&notification).unwrap_or(json!({})),
                );
                self.maybe_dispatch_desktop_notification(&notification);
            }
            Err(err) => {
                warn!(
                    work_item_id = %item.id,
                    error = %err,
                    "failed to persist notification"
                );
            }
        }
    }

    fn maybe_dispatch_desktop_notification(&self, notification: &Notification) {
        let Some(notifier) = self.desktop_notifier.clone() else {
            return;
        };
        if self.sse_client_count() > 0 {
            return;
        }
        let Ok(general) = self.store.get_general_settings() else {
            return;
        };
        if !general
            .notifications
            .should_send_system_notification(notification.kind)
        {
            return;
        }
        let notif = notification.clone();
        tokio::task::spawn_blocking(move || {
            notifier(&notif);
        });
    }
}

fn is_external_update_newer(baseline: &str, latest: &str) -> bool {
    let base = baseline.trim();
    let curr = latest.trim();
    if curr.is_empty() {
        return false;
    }
    if base.is_empty() {
        return true;
    }
    match (parse_rfc3339_opt(base), parse_rfc3339_opt(curr)) {
        (Some(b), Some(c)) => c > b,
        _ => curr != base,
    }
}

fn max_rfc3339_timestamp(a: &str, b: &str) -> String {
    match (parse_rfc3339_opt(a.trim()), parse_rfc3339_opt(b.trim())) {
        (Some(da), Some(db)) => {
            if db >= da {
                b.trim().to_string()
            } else {
                a.trim().to_string()
            }
        }
        (_, Some(_)) => b.trim().to_string(),
        (Some(_), None) => a.trim().to_string(),
        (None, None) => {
            if !b.trim().is_empty() {
                b.trim().to_string()
            } else {
                a.trim().to_string()
            }
        }
    }
}

fn agent_supports_session_resume(agent: &AgentKind) -> bool {
    matches!(
        agent,
        AgentKind::Claude | AgentKind::Codex | AgentKind::Agy | AgentKind::Opencode
    )
}

fn append_artifact_logs(src_dir: &Path, dst_dir: &Path) {
    for filename in ["run_events.jsonl", "raw_stdout.ndjson", "raw_stderr.log"] {
        let src = src_dir.join(filename);
        let Ok(bytes) = fs::read(&src) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dst_dir.join(filename))
        {
            let _ = file.write_all(&bytes);
        }
    }
}

fn extract_blockers(output: &Value) -> Vec<BlockerSpec> {
    let Some(arr) = output.get("blockers").and_then(Value::as_array) else {
        return vec![];
    };
    arr.iter()
        .filter_map(|v| serde_json::from_value::<BlockerSpec>(v.clone()).ok())
        .collect()
}

fn has_explicit_blocker_status(stage: StageKind, output: &Value) -> bool {
    match stage {
        StageKind::Analysis => matches!(
            output.get("decision").and_then(Value::as_str),
            Some("paused_with_blockers" | "needs_info")
        ),
        StageKind::Plan => false,
        StageKind::Implement => matches!(
            output.get("status").and_then(Value::as_str),
            Some("blocked")
        ),
        StageKind::Verify => matches!(
            output.get("verdict").and_then(Value::as_str),
            Some("paused_with_blockers" | "escalate_to_human")
        ),
        StageKind::Integrate => matches!(
            output.get("verdict").and_then(Value::as_str),
            Some("paused_with_blockers")
        ),
    }
}

fn format_integrate_rejection_detail(out: &IntegrateHandoff) -> String {
    let mut lines = Vec::new();
    if !out.summary.trim().is_empty() {
        lines.push(format!("校验摘要：{}", out.summary.trim()));
    }
    let failed_checks: Vec<String> = out
        .checks
        .iter()
        .filter(|c| !c.passed)
        .map(|c| format!("- [失败检查] {} (`{}`): {}", c.name, c.command, c.output_excerpt))
        .collect();
    if !failed_checks.is_empty() {
        lines.push(failed_checks.join("\n"));
    }
    let issues: Vec<String> = out
        .blocking_issues
        .iter()
        .map(|b| {
            let loc = match b.line {
                Some(l) => format!("{}:{l}", b.file),
                None => b.file.clone(),
            };
            format!(
                "- [{}] {}: {}（建议：{}）",
                b.severity, loc, b.issue, b.suggestion
            )
        })
        .collect();
    if !issues.is_empty() {
        lines.push(issues.join("\n"));
    }
    if lines.is_empty() {
        "合入校验 Agent 未批准本次合并，请检查日志详情。".to_string()
    } else {
        lines.join("\n")
    }
}

fn synthesize_integrate_prep_blocker(
    strategy: IntegrationStrategy,
    target_branch: &str,
    err: &anyhow::Error,
) -> BlockerSpec {
    BlockerSpec {
        id: "blk-integrate-ops-prep".to_string(),
        category: BlockerCategory::Environment,
        severity: BlockerSeverity::Blocking,
        title: format!(
            "{} 到 {} 前置准备失败，默认分支未受影响",
            strategy.display_label(),
            target_branch
        ),
        brief: String::new(),
        context: format!("无法在隔离 Worktree 内准备集成操作：{err}"),
        impact: format!("当前改动安全保留在隔离 Worktree 中，未修改默认分支 `{target_branch}`。"),
        resume_target: ResumeTarget::CurrentStageRerun,
        recommended_option_id: Some("opt-rerun-integrate".to_string()),
        recommendation_reason: Some("修正本地 Git 状态后重试集成与校验即可继续。".to_string()),
        options: vec![
            BlockerOption {
                id: "opt-rerun-integrate".to_string(),
                label: "方案 A：人工修正后重跑合入校验".to_string(),
                effect: String::new(),
                description: "在 Worktree 或主仓修正 Git 状态后，重新执行 Rebase/Merge 与 Agent 校验。"
                    .to_string(),
                pros: vec!["不丢失已完成代码，原地续跑校验".to_string()],
                cons: vec!["需先确认报错原因已排除".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-back-to-implement".to_string(),
                label: "方案 B：打回 Implement 阶段修复".to_string(),
                effect: String::new(),
                description: "中止进行中的集成状态，带失败信息回到 Implement → Verify 阶段重新整理提交。"
                    .to_string(),
                pros: vec!["由编码 Agent 自动整理代码与提交".to_string()],
                cons: vec!["需额外执行一轮编码与验证".to_string()],
                effort: EffortRiskLevel::Medium,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-back-to-approval".to_string(),
                label: "方案 C：放弃本次合入，返回待审批交付".to_string(),
                effect: String::new(),
                description: "恢复 Worktree 到合并前状态，回到审批交付面板选择 PR 或本地归档。"
                    .to_string(),
                pros: vec!["零风险回退到其他交付方式".to_string()],
                cons: vec!["尚未合并到默认分支".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    }
}

/// Picks the newest ancestor of `head_sha` among `recorded_base_sha` and the repository's
/// default branch refs so post-verification squashing never absorbs upstream commits if the
/// Integrate Agent rebased onto a newer default branch tip.
async fn resolve_latest_ancestor_base_sha(
    local_repo: &Path,
    wt_path: &Path,
    default_branch: &str,
    recorded_base_sha: Option<&str>,
    head_sha: &str,
) -> Option<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(sha) = recorded_base_sha.map(str::trim).filter(|s| !s.is_empty()) {
        candidates.push(sha.to_string());
    }
    for ref_name in existing_default_branch_refs(local_repo, default_branch).await {
        let out = tokio::process::Command::new("git")
            .args(["rev-parse", "--verify", &ref_name])
            .current_dir(local_repo)
            .output()
            .await
            .ok();
        if let Some(out) = out
            && out.status.success()
        {
            let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !sha.is_empty() && sha != head_sha && !candidates.contains(&sha) {
                candidates.push(sha);
            }
        }
    }

    let mut best: Option<String> = None;
    for cand in candidates {
        if !is_ancestor(wt_path, &cand, head_sha).await {
            continue;
        }
        match &best {
            None => best = Some(cand),
            Some(prev) => {
                if is_ancestor(wt_path, prev, &cand).await {
                    best = Some(cand);
                }
            }
        }
    }
    best
}

fn synthesize_integrate_runtime_blocker(
    strategy: IntegrationStrategy,
    target_branch: &str,
    attempt: i32,
    timed_out: bool,
    detail: &str,
    resume_cmd: Option<&str>,
) -> BlockerSpec {
    let terminal_hint = resume_cmd
        .map(|c| format!("\n终端接管命令：{c}"))
        .unwrap_or_default();
    let title = if timed_out {
        format!(
            "{} 合入校验执行超时，已暂停（未修改 {target_branch}）",
            strategy.display_label()
        )
    } else {
        format!(
            "{} 合入校验执行异常，已暂停（未修改 {target_branch}）",
            strategy.display_label()
        )
    };
    BlockerSpec {
        id: format!("blk-integrate-ops-runtime-{attempt}"),
        category: BlockerCategory::Environment,
        severity: BlockerSeverity::Blocking,
        title,
        brief: String::new(),
        context: format!("{detail}{terminal_hint}"),
        impact: format!(
            "改动保留在隔离 Worktree 内，默认分支 `{target_branch}` 完全未受污染。本次暂停由超时或运行异常引起，并非代码校验不通过。"
        ),
        resume_target: ResumeTarget::CurrentStageRerun,
        recommended_option_id: Some("opt-rerun-integrate".to_string()),
        recommendation_reason: Some(
            "本次暂停由校验执行超时或运行异常引起，并非代码逻辑被拒。优先直接重跑合入校验（必要时可先在配置页调高 Integrate 超时时间），避免无谓打回编码阶段。"
                .to_string(),
        ),
        options: vec![
            BlockerOption {
                id: "opt-rerun-integrate".to_string(),
                label: "方案 A：直接重跑合入校验".to_string(),
                effect: String::new(),
                description: "保留当前隔离 Worktree 状态（可先在配置页调高超时或切换模型），直接重新执行合入检查校验并在通过后落地默认分支。"
                    .to_string(),
                pros: vec![
                    "避免无谓打回编码阶段与重复产生提交".to_string(),
                    "最快完成校验并直接落地默认分支".to_string(),
                ],
                cons: vec!["若超时预算仍不足可能再次超时".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-back-to-implement".to_string(),
                label: "方案 B：带着异常信息打回 Implement 修复".to_string(),
                effect: String::new(),
                description: "安全中止未完成的 rebase/merge（如有），退回 Implement 阶段重新整理并重跑 Verify。"
                    .to_string(),
                pros: vec!["适合确认需要改代码才能解决的场景".to_string()],
                cons: vec!["需要重跑一整轮编码与验证".to_string()],
                effort: EffortRiskLevel::Medium,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-back-to-approval".to_string(),
                label: "方案 C：放弃本次合入，返回待审批交付".to_string(),
                effect: String::new(),
                description: "中止未完成的 rebase/merge 并返回待审批交付状态，可改用 PR 或仅本地归档。"
                    .to_string(),
                pros: vec!["立即恢复待交付面板，不影响现有分支".to_string()],
                cons: vec!["尚未合入默认分支".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    }
}

fn synthesize_integrate_reject_blocker(
    strategy: IntegrationStrategy,
    target_branch: &str,
    attempt: i32,
    detail: &str,
    resume_cmd: Option<&str>,
) -> BlockerSpec {
    let terminal_hint = resume_cmd
        .map(|c| format!("\n终端接管命令：{c}"))
        .unwrap_or_default();
    BlockerSpec {
        id: format!("blk-integrate-reject-{attempt}"),
        category: BlockerCategory::VerificationFailure,
        severity: BlockerSeverity::Blocking,
        title: format!(
            "{} 后检查校验未通过，已暂停（未修改 {}）",
            strategy.display_label(),
            target_branch
        ),
        brief: String::new(),
        context: format!("{detail}{terminal_hint}"),
        impact: format!(
            "改动保留在隔离 Worktree 内，默认分支 `{target_branch}` 完全未受污染。你可以一键打回编码阶段自动修复，或在 Worktree 手动修正后重跑校验。"
        ),
        resume_target: ResumeTarget::CurrentStageRerun,
        recommended_option_id: Some("opt-back-to-implement".to_string()),
        recommendation_reason: Some(
            "将本次合入校验失败详情直接带回 Implement 阶段，由 Agent 自动修复并重新验证通常最高效。"
                .to_string(),
        ),
        options: vec![
            BlockerOption {
                id: "opt-back-to-implement".to_string(),
                label: "方案 A：一键带着校验失败原因打回 Implement 修复".to_string(),
                effect: String::new(),
                description: "安全中止未完成的 rebase/merge（如有），将上述校验失败细节注入 Implement 阶段自动修复并重跑 Verify。"
                    .to_string(),
                pros: vec![
                    "全自动带错误上下文修复，无需手工排障".to_string(),
                    "完整经过 Implement → Verify 质量闭环".to_string(),
                ],
                cons: vec!["需要一轮编码与验证时间".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-rerun-integrate".to_string(),
                label: "方案 B：人工修正后重跑合入校验".to_string(),
                effect: String::new(),
                description: "在隔离 Worktree 内手工解决冲突或修复问题并提交后，立即重跑合入校验 Agent。"
                    .to_string(),
                pros: vec!["最快完成最终校验并直接落地默认分支".to_string()],
                cons: vec!["需要人工先在 Worktree 内完成修正".to_string()],
                effort: EffortRiskLevel::Medium,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-back-to-approval".to_string(),
                label: "方案 C：放弃本次合入，返回待审批交付".to_string(),
                effect: String::new(),
                description: "中止未完成的 rebase/merge 并返回待审批交付状态，可改用 PR 或仅本地归档。"
                    .to_string(),
                pros: vec!["立即恢复待交付面板，不影响现有分支".to_string()],
                cons: vec!["尚未合入默认分支".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    }
}

fn synthesize_integrate_land_dirty_blocker(
    local_repo_path: &str,
    target_branch: &str,
    short_sha: &str,
    dirty_summary: &str,
) -> BlockerSpec {
    BlockerSpec {
        id: "blk-integrate-ops-land-dirty".to_string(),
        category: BlockerCategory::Environment,
        severity: BlockerSeverity::Blocking,
        title: format!("主仓 `{target_branch}` 存在冲突改动或进行中的 Git 操作，已暂停落地"),
        brief: String::new(),
        context: format!(
            "隔离 Worktree 的集成与 Agent 检查校验已全部通过（已验证提交 `{short_sha}`）。FlowBench 已自动跳过不重叠的脏文件并尝试安全合并，但主仓 `{local_repo_path}` 检出 `{target_branch}` 且存在以下无法自动安全合入的冲突项：\n{dirty_summary}"
        ),
        impact: "主仓所有文件与分支均保持原封不动（未写入冲突标记、未动 stash）。处理上述冲突项或完成进行中的 Git 操作后点击确认即可秒级落地，无需重跑 Agent 校验。".to_string(),
        resume_target: ResumeTarget::CurrentStageRerun,
        recommended_option_id: Some("opt-retry-land".to_string()),
        recommendation_reason: Some("在主仓仅处理上述冲突文件（或提交/暂存/结束进行中的 Git 操作）后直接重试落地，无需重跑校验。".to_string()),
        options: vec![
            BlockerOption {
                id: "opt-retry-land".to_string(),
                label: "方案 A：我已处理主仓冲突项，立即落地到默认分支".to_string(),
                effect: String::new(),
                description: format!("直接将已校验提交 {short_sha} 落地到本地 `{target_branch}`。"),
                pros: vec!["复用已完成校验结果，无需重跑 Agent".to_string()],
                cons: vec!["需先在主仓处理上述冲突文件或 Git 状态".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-back-to-approval".to_string(),
                label: "方案 B：暂不落地，返回待审批交付".to_string(),
                effect: String::new(),
                description: "保留 Worktree 中已校验的提交，返回审批交付页稍后处理。".to_string(),
                pros: vec!["不打断主仓当前开发工作".to_string()],
                cons: vec!["尚未更新主仓默认分支".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    }
}

fn synthesize_integrate_branch_moved_blocker(
    strategy: IntegrationStrategy,
    target_branch: &str,
    current_default_sha: &str,
    retries_used: u32,
    max_retries: u32,
) -> BlockerSpec {
    let short_default = &current_default_sha[..current_default_sha.len().min(8)];
    BlockerSpec {
        id: "blk-integrate-ops-branch-moved".to_string(),
        category: BlockerCategory::Environment,
        severity: BlockerSeverity::Blocking,
        title: format!(
            "默认分支 `{target_branch}` 持续推进至 {short_default}（已达自动重新 {} 上限 {retries_used}/{max_retries}）",
            strategy.display_label()
        ),
        brief: String::new(),
        context: format!(
            "FlowBench 已连续自动重新 {} 并校验 {retries_used}/{max_retries} 次，但期间本地默认分支 `{target_branch}` 仍推进到新提交 `{short_default}`，因此无法直接 fast-forward。",
            strategy.display_label()
        ),
        impact: format!("已阻止非 fast-forward 写入并暂停自动重试，保护 `{target_branch}` 历史完整且避免无限循环。"),
        resume_target: ResumeTarget::CurrentStageRerun,
        recommended_option_id: Some("opt-rerun-integrate".to_string()),
        recommendation_reason: Some("待主干提交稳定后，基于最新默认分支重新集成并运行 Agent 校验即可完成落地。".to_string()),
        options: vec![
            BlockerOption {
                id: "opt-rerun-integrate".to_string(),
                label: format!("方案 A：基于最新 `{target_branch}` 重新 {} 并校验", strategy.display_label()),
                effect: String::new(),
                description: "以当前最新的默认分支为基线重新执行集成与 Agent 检查校验（重置自动重试计数）。".to_string(),
                pros: vec!["确保与最新主干提交完全兼容".to_string()],
                cons: vec!["需重新执行一次校验阶段".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-back-to-approval".to_string(),
                label: "方案 B：取消本次合入，返回待审批交付".to_string(),
                effect: String::new(),
                description: "保持当前 Worktree 不动，返回审批交付面板。".to_string(),
                pros: vec!["可先手工检查主干新提交或改提 PR".to_string()],
                cons: vec!["尚未合入默认分支".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    }
}

fn synthesize_integrate_branch_moved_conflict_blocker(
    strategy: IntegrationStrategy,
    target_branch: &str,
    target_base_sha: &str,
    retry_idx: u32,
    max_retries: u32,
    conflict_files: &[String],
    git_status_summary: &str,
) -> BlockerSpec {
    let short_base = &target_base_sha[..target_base_sha.len().min(8)];
    let files_str = if conflict_files.is_empty() {
        "（请检查 Worktree git status）".to_string()
    } else {
        conflict_files
            .iter()
            .map(|f| format!("  - {f}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let status_note = if git_status_summary.trim().is_empty() {
        String::new()
    } else {
        format!("\n\nWorktree 状态摘要：\n{}", git_status_summary.trim())
    };
    BlockerSpec {
        id: "blk-integrate-ops-branch-moved-conflict".to_string(),
        category: BlockerCategory::Architecture,
        severity: BlockerSeverity::Blocking,
        title: format!(
            "自动重新 {} 到 `{target_branch}` ({short_base}) 时遇到真实冲突，已暂停",
            strategy.display_label()
        ),
        brief: String::new(),
        context: format!(
            "由于默认分支 `{target_branch}` 在校验期间推进至 `{short_base}`，FlowBench 在第 {retry_idx}/{max_retries} 次自动重新 {} 时在隔离 Worktree 中遇到以下真实合并冲突：\n{files_str}{status_note}",
            strategy.display_label()
        ),
        impact: format!("冲突被隔离在独立 Worktree 内，主仓 `{target_branch}` 完全未受影响。你可以一键交由 Agent 自动解决冲突并校验，或在打回/放弃合入之间抉择。"),
        resume_target: ResumeTarget::CurrentStageRerun,
        recommended_option_id: Some("opt-rerun-integrate".to_string()),
        recommendation_reason: Some("当前冲突已清晰定位在隔离 Worktree 内，交由合入校验 Agent 自动解决冲突并实跑验证通常最高效。".to_string()),
        options: vec![
            BlockerOption {
                id: "opt-rerun-integrate".to_string(),
                label: "方案 A：交由 Agent 自动解决冲突并校验落地".to_string(),
                effect: String::new(),
                description: "由合入校验 Agent 在隔离 Worktree 内解决上述冲突、完成 rebase/merge 并实跑构建与测试，通过后自动落地默认分支。".to_string(),
                pros: vec![
                    "全自动消解冲突并执行完整回归校验".to_string(),
                    "主仓在校验通过前完全不受影响".to_string(),
                ],
                cons: vec!["需执行一轮 Agent 冲突处理与验证".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-back-to-implement".to_string(),
                label: "方案 B：中止本次合入，打回 Implement 阶段重新整理".to_string(),
                effect: String::new(),
                description: "中止进行中的 rebase/merge，退回 Implement → Verify 重新基于最新代码整理实现。".to_string(),
                pros: vec!["适合新主干提交与当前方案存在较大结构冲突的场景".to_string()],
                cons: vec!["需重跑一轮编码与验证".to_string()],
                effort: EffortRiskLevel::Medium,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-back-to-approval".to_string(),
                label: "方案 C：放弃本次合入，返回待审批交付".to_string(),
                effect: String::new(),
                description: "中止进行中的 rebase/merge，保留原分支并返回审批交付面板。".to_string(),
                pros: vec!["零风险回退，可改为推送 PR 或稍后处理".to_string()],
                cons: vec!["尚未合入默认分支".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    }
}

fn synthesize_integrate_push_failed_blocker(
    target_branch: &str,
    landed_sha: &str,
    push_error: &str,
) -> BlockerSpec {
    let short_sha = &landed_sha[..landed_sha.len().min(8)];
    BlockerSpec {
        id: "blk-integrate-ops-push-failed".to_string(),
        category: BlockerCategory::Environment,
        severity: BlockerSeverity::Blocking,
        title: format!("已合入本地 `{target_branch}` ({short_sha})，但推送远端失败"),
        brief: String::new(),
        context: format!("本地 `{target_branch}` 已成功 fast-forward 到 `{short_sha}`，执行 `git push origin {target_branch}` 失败：\n{push_error}"),
        impact: "本地默认分支已完整更新且校验通过，仅远端同步未完成。".to_string(),
        resume_target: ResumeTarget::CurrentStageRerun,
        recommended_option_id: Some("opt-retry-push".to_string()),
        recommendation_reason: Some("检查网络/权限后重试推送，或先按仅本地合入结束任务。".to_string()),
        options: vec![
            BlockerOption {
                id: "opt-retry-push".to_string(),
                label: format!("方案 A：重试推送 `{target_branch}` 到 origin"),
                effect: String::new(),
                description: format!("不重跑校验，直接重试 `git push origin {target_branch}`。"),
                pros: vec!["秒级完成远端同步".to_string()],
                cons: vec!["需确保网络、凭据或分支保护权限正常".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-complete-local-only".to_string(),
                label: "方案 B：保持仅本地合入并标记任务完成".to_string(),
                effect: String::new(),
                description: format!("保留本地 `{target_branch}` 合入结果，后续由你自行决定推送时机。"),
                pros: vec!["立即完结任务，完全自主控制远端推送".to_string()],
                cons: vec!["远端 origin 暂未更新".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    }
}

fn synthesize_prepare_blocker(local_repo_path: &str, err: &anyhow::Error) -> BlockerSpec {
    BlockerSpec {
        id: "blk-prepare-env".to_string(),
        category: BlockerCategory::Environment,
        severity: BlockerSeverity::Blocking,
        title: "Git Worktree 初始化失败，需确认本地仓库与分支状态".to_string(),
        brief: String::new(),
        context: format!("尝试在 {local_repo_path} 创建隔离 Worktree 失败: {err}"),
        impact: "在隔离工作区就绪前，所有后续分析与编码阶段已安全暂停。".to_string(),
        resume_target: ResumeTarget::CurrentStageRerun,
        recommended_option_id: Some("opt-retry".to_string()),
        recommendation_reason: Some(
            "检查仓库路径、默认分支名或网络权限后重跑初始化即可恢复。".to_string(),
        ),
        options: vec![
            BlockerOption {
                id: "opt-retry".to_string(),
                label: "方案 A：修复本地 Git 状态后重试初始化".to_string(),
                effect: String::new(),
                description: "确认仓库路径可读且默认分支存在后，重新执行 Preparing 阶段。"
                    .to_string(),
                pros: vec!["完整恢复标准隔离流水线".to_string()],
                cons: vec!["需先确认本地仓库路径与分支配置正确".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-manual".to_string(),
                label: "方案 B：手动创建 Worktree 后再继续".to_string(),
                effect: String::new(),
                description: "在终端手动执行 git worktree add，然后在下方输入自定义说明恢复。"
                    .to_string(),
                pros: vec!["可应对特殊 submodule 或自定义远程配置".to_string()],
                cons: vec!["需要一次手动终端操作".to_string()],
                effort: EffortRiskLevel::Medium,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    }
}

fn synthesize_runtime_blocker(
    stage: StageKind,
    reason: &str,
    resume_cmd: Option<&str>,
) -> BlockerSpec {
    let terminal_hint = resume_cmd
        .map(|c| format!("可直接复制恢复命令接管现场：{c}"))
        .unwrap_or_else(|| "可在隔离 Worktree 中手动检查上下文。".to_string());
    BlockerSpec {
        id: format!("blk-runtime-{}", stage.as_str()),
        category: BlockerCategory::Environment,
        severity: BlockerSeverity::Blocking,
        title: format!("{} 阶段执行异常，需要决策恢复方式", stage.display_name()),
        brief: String::new(),
        context: format!("{reason}\n{terminal_hint}"),
        impact: "已立即暂停当前 Issue 的后续阶段，避免基于不完整产物继续编码。".to_string(),
        resume_target: ResumeTarget::CurrentStageRerun,
        recommended_option_id: Some("opt-rerun".to_string()),
        recommendation_reason: Some(
            "优先在保留现场的前提下重试本阶段，若为瞬时波动可直接恢复。".to_string(),
        ),
        options: vec![
            BlockerOption {
                id: "opt-rerun".to_string(),
                label: "方案 A：带补充提示重新执行当前阶段".to_string(),
                effect: String::new(),
                description: "使用当前配置（或已在配置页调整更高超时/模型）重跑本阶段。"
                    .to_string(),
                pros: vec!["自动续跑，无需手工介入代码".to_string()],
                cons: vec!["若是确定性环境缺陷可能再次触发卡点".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-takeover".to_string(),
                label: "方案 B：终端接管修复后跳至下一阶段".to_string(),
                effect: String::new(),
                description: format!("在终端完成排障后选择“进入下一阶段”。{terminal_hint}"),
                pros: vec!["人类直接把控复杂环境问题，解决最彻底".to_string()],
                cons: vec!["需要人工终端操作".to_string()],
                effort: EffortRiskLevel::Medium,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    }
}

/// Asks whether a task is `external_handling` when that must not happen by itself.
fn synthesize_external_handling_blocker(analysis: &AnalysisHandoff) -> BlockerSpec {
    let mut assist = analysis.external_handling.clone().unwrap_or_default();
    if assist.request.trim().is_empty() {
        // An option without a request would not count as outside help.
        assist.request = format!("请协助处理以下问题：{}", analysis.summary.trim());
    }
    assist.closes_task = true;
    BlockerSpec {
        id: "blk-external-handling".to_string(),
        category: BlockerCategory::Architecture,
        severity: BlockerSeverity::ConfirmationRequired,
        title: "确认问题是否应由外部处理".to_string(),
        brief: "分析认为这个问题不属于本仓库，本仓库不需要改动。请确认是转交外部处理，还是继续在本仓库处理。"
            .to_string(),
        context: format!("{}\n\n{}", analysis.summary, analysis.root_cause)
            .trim()
            .to_string(),
        impact: "转交后不会再执行后续阶段，需要时可以重新处理。".to_string(),
        resume_target: ResumeTarget::NextStageWithDecision,
        recommended_option_id: Some("opt-external".to_string()),
        recommendation_reason: Some("分析没有发现本仓库需要改动的地方。".to_string()),
        options: vec![
            BlockerOption {
                id: "opt-external".to_string(),
                label: "转交外部处理".to_string(),
                effect: "任务搁置，由你把内容发给对方后确认完成转交。".to_string(),
                description: "本仓库不改动代码，任务标记为需外部处理。".to_string(),
                pros: vec!["不产生无意义的改动".to_string()],
                cons: vec!["需要人工联系对方并跟进".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: Some(assist),
            },
            BlockerOption {
                id: "opt-continue".to_string(),
                label: "继续在本仓库处理".to_string(),
                effect: "进入规划阶段，请在补充说明中写明要改什么。".to_string(),
                description: "用户确认本仓库需要改动，按用户的补充说明制定方案，不要再以不属于本仓库为由结束。"
                    .to_string(),
                pros: vec!["可以在本仓库先行适配".to_string()],
                cons: vec!["可能无法解决根本问题".to_string()],
                effort: EffortRiskLevel::Medium,
                risk: EffortRiskLevel::Medium,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    }
}

fn synthesize_approval_gate_blocker(stage: StageKind, output: &Value) -> BlockerSpec {
    let summary = output
        .get("summary")
        .or_else(|| output.get("plan_summary"))
        .and_then(Value::as_str)
        .unwrap_or("当前阶段已完成");
    BlockerSpec {
        id: format!("blk-gate-{}", stage.as_str()),
        category: BlockerCategory::Architecture,
        severity: BlockerSeverity::ConfirmationRequired,
        title: format!("{} 阶段人工审批门禁确认", stage.display_name()),
        brief: String::new(),
        context: summary.to_string(),
        impact: "该阶段启用了人工审批门禁，确认后自动推进下一阶段。".to_string(),
        resume_target: ResumeTarget::NextStageWithDecision,
        recommended_option_id: Some("opt-approve".to_string()),
        recommendation_reason: Some("审阅产物无误后即可放行进入下一阶段。".to_string()),
        options: vec![
            BlockerOption {
                id: "opt-approve".to_string(),
                label: "方案 A：批准产物，继续下一阶段".to_string(),
                effect: String::new(),
                description: "保留当前阶段结论并立即推进流水线。".to_string(),
                pros: vec!["无需重跑，直接推进".to_string()],
                cons: vec!["需确认当前产物符合预期".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-revise".to_string(),
                label: "方案 B：按补充意见重跑当前阶段".to_string(),
                effect: String::new(),
                description: "在下方输入修改意见，并选择“重跑当前阶段”。".to_string(),
                pros: vec!["可在进入编码前先修正设计偏差".to_string()],
                cons: vec!["额外消耗一次阶段运行时间".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    }
}

fn synthesize_max_fix_loop_blocker(
    max_loops: u32,
    verify_summary: &str,
    resume_cmd: Option<&str>,
) -> BlockerSpec {
    BlockerSpec {
        id: "blk-max-fix-loops".to_string(),
        category: BlockerCategory::VerificationFailure,
        severity: BlockerSeverity::Blocking,
        title: format!("已达到最大自动修复次数 ({max_loops}) 仍未通过验证"),
        brief: String::new(),
        context: format!(
            "验证阶段结论：{verify_summary}\n{}",
            resume_cmd
                .map(|c| format!("终端恢复命令：{c}"))
                .unwrap_or_default()
        ),
        impact: "防止无限自修循环浪费额度，已暂停等待人工决定后续处置策略。".to_string(),
        resume_target: ResumeTarget::CurrentStageRerun,
        recommended_option_id: Some("opt-guide-fix".to_string()),
        recommendation_reason: Some(
            "给出明确排障提示或切换更强模型后再次回炉通常可一次修复。".to_string(),
        ),
        options: vec![
            BlockerOption {
                id: "opt-guide-fix".to_string(),
                label: "方案 A：补充排障指导并重新编码验证".to_string(),
                effect: String::new(),
                description: "在下方补充关键提示，提交后重新执行修复与验证。".to_string(),
                pros: vec!["保持全自动流水线验证闭环".to_string()],
                cons: vec!["需额外一轮 Implement + Verify 耗时".to_string()],
                effort: EffortRiskLevel::Low,
                risk: EffortRiskLevel::Low,
                external_assist: None,
            },
            BlockerOption {
                id: "opt-proceed-approval".to_string(),
                label: "方案 B：保留当前改动直接进入待审批交付".to_string(),
                effect: String::new(),
                description: "选择“进入下一阶段”，将当前改动交由人工在 Diff 面板审阅处理。"
                    .to_string(),
                pros: vec!["立即可审阅并手工收尾".to_string()],
                cons: vec!["存在未通过的审查项，需人工兜底".to_string()],
                effort: EffortRiskLevel::Medium,
                risk: EffortRiskLevel::Medium,
                external_assist: None,
            },
        ],
        allow_custom_input: true,
    }
}

impl Orchestrator {
    #[allow(clippy::too_many_arguments)]
    async fn handle_rate_limited_stage_run(
        &self,
        work_item_id: &str,
        run_id: &str,
        stage: StageKind,
        attempt: i32,
        active_spec: &StageAgentSpec,
        candidates: &[StageAgentSpec],
        tried_candidate_keys: &HashSet<String>,
        rl: &RateLimitDiagnostics,
        err_msg: &str,
        exit_code: Option<i32>,
        input_tokens: i64,
        output_tokens: i64,
        cost_usd: f64,
        artifact_dir: &Path,
        wt_path: &Path,
        progress_file: &Path,
        base_commit_sha: Option<&str>,
        pipeline: &flowbench_core::PipelineConfig,
        completed_stages: &[StageKind],
    ) -> OrchResult<()> {
        let stage_progress = self
            .store
            .get_stage_run(run_id)
            .map(|s| s.stage_progress)
            .unwrap_or(0);
        let _ = self.store.finish_stage_run(
            run_id,
            StageRunStatus::Failed,
            stage_progress,
            "触发限额，已冷却",
            exit_code,
            input_tokens,
            output_tokens,
            cost_usd,
            None,
            Some(err_msg),
        )?;
        let sr = self.store.mark_stage_run_rate_limited(run_id)?;
        self.emit_event(
            "stage_run_updated",
            Some(work_item_id),
            Some(run_id),
            serde_json::to_value(&sr).unwrap_or(json!({})),
        );

        let cooldown = self.record_agent_rate_limit(active_spec, rl, Some(work_item_id))?;

        // Persist a cross-Agent handoff transcript inside `.flowbench/runs/<run_id>/` when this
        // attempt made meaningful progress or left worktree edits.
        let extracted = extract_run_handoff_from_artifacts(
            &active_spec.agent,
            active_spec.model.as_deref(),
            stage,
            attempt,
            artifact_dir,
            Some(progress_file),
        );
        let has_ws_edits = if matches!(stage, StageKind::Implement | StageKind::Integrate) {
            let ws = collect_mid_stage_workspace_snapshot(wt_path, base_commit_sha).await;
            !ws.new_commits.is_empty()
                || !ws.git_status_short.trim().is_empty()
                || ws.rebase_or_merge_in_progress
        } else {
            false
        };
        let handoff_saved = if extracted.meaningful_progress || has_ws_edits {
            write_worktree_handoff_transcript(wt_path, run_id, &extracted.transcript_markdown)
                .ok()
        } else {
            None
        };

        let active_cooldowns = self
            .store
            .list_active_agent_cooldowns(Utc::now())
            .unwrap_or_default();
        if let Some((next_idx, next_spec)) =
            self.select_next_candidate(candidates, tried_candidate_keys, &active_cooldowns)
        {
            let overall = compute_overall_progress(
                pipeline,
                true,
                completed_stages,
                Some(stage),
                stage_progress,
            );
            let next_model = next_spec
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|m| format!(" ({m})"))
                .unwrap_or_default();
            let handoff_note = handoff_saved
                .as_deref()
                .map(|p| format!("；已保存中途会话交接摘录（{p}）供新 Agent 续跑"))
                .unwrap_or_default();
            let title = format!(
                "{} 触发限额，自动切换至备选 #{}: {}{}",
                active_spec.agent.display_name(),
                next_idx + 1,
                next_spec.agent.display_name(),
                next_model
            );
            let detail = format!(
                "限额原因：{}（冷却至 {}）{}",
                cooldown.reason,
                format_local_reset_time(cooldown.resets_at),
                handoff_note
            );
            if let Ok(cp) = self.store.add_checkpoint(
                work_item_id,
                Some(run_id),
                CheckpointSource::Orchestrator,
                CheckpointKind::Warning,
                Some(overall),
                &title,
                Some(&detail),
            ) {
                self.emit_event(
                    "checkpoint_created",
                    Some(work_item_id),
                    Some(run_id),
                    serde_json::to_value(&cp).unwrap_or(json!({})),
                );
            }
        }
        Ok(())
    }

    async fn collect_mid_stage_rate_limit_handoff(
        &self,
        work_item_id: &str,
        stage: StageKind,
        wt_path: &Path,
        base_commit_sha: Option<&str>,
    ) -> OrchResult<String> {
        let all_runs = self.store.list_stage_runs(work_item_id)?;
        let stage_runs: Vec<_> = all_runs.into_iter().filter(|r| r.stage == stage).collect();
        if stage_runs.is_empty() {
            return Ok(String::new());
        }

        // Only consider rate-limited runs since the last completed attempt of this stage.
        let start_idx = stage_runs
            .iter()
            .rposition(|r| {
                matches!(
                    r.status,
                    StageRunStatus::Succeeded | StageRunStatus::PausedWithBlockers
                )
            })
            .map(|i| i + 1)
            .unwrap_or(0);

        let mut prior_attempts: Vec<PriorAttemptHandoff> = Vec::new();
        for run in &stage_runs[start_idx..] {
            if !run.rate_limited {
                continue;
            }
            let rel = format!(".flowbench/runs/{}/handoff_transcript.md", run.id);
            let full = wt_path.join(&rel);
            let extracted = extract_run_handoff_from_artifacts(
                &run.agent_kind,
                run.model.as_deref(),
                stage,
                run.attempt,
                Path::new(&run.artifact_dir),
                Some(&wt_path.join(".flowbench").join("runs").join(&run.id).join("progress.json")),
            );
            let has_transcript = if full.exists() {
                true
            } else if extracted.meaningful_progress {
                write_worktree_handoff_transcript(wt_path, &run.id, &extracted.transcript_markdown)
                    .is_ok()
            } else {
                false
            };
            if !has_transcript {
                continue;
            }
            prior_attempts.push(PriorAttemptHandoff {
                attempt: run.attempt,
                agent_label: run.agent_kind.display_name(),
                model: run.model.clone(),
                last_progress: extracted.last_progress.max(run.stage_progress),
                last_step: extracted.last_step.or_else(|| {
                    let s = run.current_step.trim();
                    (!s.is_empty() && s != "触发限额，已冷却").then(|| s.to_string())
                }),
                transcript_rel_path: rel,
                recent_summary: extracted.recent_summary,
                key_actions: extracted.key_actions,
            });
        }

        if prior_attempts.is_empty() {
            return Ok(String::new());
        }

        let workspace = if matches!(stage, StageKind::Implement | StageKind::Integrate) {
            Some(collect_mid_stage_workspace_snapshot(wt_path, base_commit_sha).await)
        } else {
            None
        };

        Ok(render_rate_limit_handoff_section(
            stage,
            &prior_attempts,
            workspace.as_ref(),
        ))
    }
}

pub(crate) fn format_local_reset_time(ts: DateTime<Utc>) -> String {
    let local = ts.with_timezone(&Local);
    let now_local = Local::now();
    if local.date_naive() == now_local.date_naive() {
        local.format("%H:%M").to_string()
    } else {
        local.format("%m-%d %H:%M").to_string()
    }
}

async fn git_stdout_trimmed(wt_path: &Path, args: &[&str]) -> String {
    match tokio::process::Command::new("git")
        .args(args)
        .current_dir(wt_path)
        .output()
        .await
    {
        Ok(out) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }
        _ => String::new(),
    }
}

async fn collect_mid_stage_workspace_snapshot(
    wt_path: &Path,
    base_commit_sha: Option<&str>,
) -> MidStageWorkspaceSnapshot {
    let new_commits = if let Some(base) = base_commit_sha.filter(|s| !s.trim().is_empty()) {
        let range = format!("{base}..HEAD");
        git_stdout_trimmed(wt_path, &["log", &range, "--oneline"])
            .await
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        Vec::new()
    };
    let git_status_short = git_stdout_trimmed(wt_path, &["status", "--short"]).await;
    let git_diff_stat = git_stdout_trimmed(wt_path, &["diff", "--stat"]).await;
    let rebase_or_merge_in_progress =
        is_rebase_in_progress(wt_path).await || is_merge_in_progress(wt_path).await;

    MidStageWorkspaceSnapshot {
        new_commits,
        git_status_short,
        git_diff_stat,
        rebase_or_merge_in_progress,
    }
}
