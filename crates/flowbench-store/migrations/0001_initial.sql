-- FlowBench SQLite WAL initial schema

CREATE TABLE IF NOT EXISTS repositories (
    id TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    name TEXT NOT NULL,
    github_url TEXT NOT NULL,
    local_repo_path TEXT NOT NULL,
    default_branch TEXT NOT NULL DEFAULT 'main',
    worktree_root TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    poll_interval_secs INTEGER NOT NULL DEFAULT 60,
    issue_filter_query TEXT NOT NULL DEFAULT 'is:issue state:open -label:Fixed -label:wontfix assignee:@me',
    initial_sync_mode TEXT NOT NULL DEFAULT 'new_only',
    baseline_synced_at TEXT,
    last_etag TEXT,
    last_polled_at TEXT,
    delivery_policy_json TEXT NOT NULL,
    pipeline_override_json TEXT,
    commit_conventions TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(owner, name)
);

CREATE TABLE IF NOT EXISTS work_items (
    id TEXT PRIMARY KEY,
    source_kind TEXT NOT NULL DEFAULT 'github_issue',
    repo_id TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    external_number INTEGER NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    author TEXT NOT NULL,
    assignees_json TEXT NOT NULL DEFAULT '[]',
    labels_json TEXT NOT NULL DEFAULT '[]',
    html_url TEXT NOT NULL,
    source_state TEXT NOT NULL,
    source_updated_at TEXT NOT NULL,
    status TEXT NOT NULL,
    current_stage TEXT,
    paused_from_stage TEXT,
    paused_at TEXT,
    cancelled_at TEXT,
    archived_at TEXT,
    waiting_external_since TEXT,
    waiting_external_note TEXT,
    waiting_external_baseline_updated_at TEXT,
    quota_wait_until TEXT,
    overall_progress INTEGER NOT NULL DEFAULT 0,
    status_summary TEXT NOT NULL DEFAULT '',
    open_blocker_count INTEGER NOT NULL DEFAULT 0,
    worktree_path TEXT,
    branch_name TEXT,
    base_commit_sha TEXT,
    head_commit_sha TEXT,
    fix_loop_count INTEGER NOT NULL DEFAULT 0,
    pr_url TEXT,
    pr_number INTEGER,
    latest_agent TEXT,
    latest_session_id TEXT,
    latest_resume_command TEXT,
    total_input_tokens INTEGER NOT NULL DEFAULT 0,
    total_output_tokens INTEGER NOT NULL DEFAULT 0,
    total_cost_usd REAL NOT NULL DEFAULT 0.0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(repo_id, source_kind, external_number)
);

CREATE TABLE IF NOT EXISTS stage_runs (
    id TEXT PRIMARY KEY,
    work_item_id TEXT NOT NULL REFERENCES work_items(id) ON DELETE CASCADE,
    stage TEXT NOT NULL,
    attempt INTEGER NOT NULL DEFAULT 1,
    agent_kind TEXT NOT NULL,
    model TEXT,
    thinking_level TEXT NOT NULL,
    permission_mode TEXT NOT NULL,
    status TEXT NOT NULL,
    stage_progress INTEGER NOT NULL DEFAULT 0,
    current_step TEXT NOT NULL DEFAULT '',
    session_id TEXT,
    resume_command TEXT,
    cli_command_redacted TEXT NOT NULL,
    pid INTEGER,
    exit_code INTEGER,
    input_tokens INTEGER DEFAULT 0,
    output_tokens INTEGER DEFAULT 0,
    cost_usd REAL DEFAULT 0.0,
    handoff_json TEXT,
    artifact_dir TEXT NOT NULL,
    error_message TEXT,
    rate_limited INTEGER NOT NULL DEFAULT 0,
    started_at TEXT NOT NULL,
    finished_at TEXT
);

CREATE TABLE IF NOT EXISTS decision_blockers (
    id TEXT PRIMARY KEY,
    work_item_id TEXT NOT NULL REFERENCES work_items(id) ON DELETE CASCADE,
    stage_run_id TEXT REFERENCES stage_runs(id) ON DELETE CASCADE,
    stage TEXT NOT NULL,
    local_key TEXT NOT NULL,
    category TEXT NOT NULL,
    severity TEXT NOT NULL,
    title TEXT NOT NULL,
    context TEXT NOT NULL,
    impact TEXT NOT NULL,
    resume_target TEXT NOT NULL DEFAULT 'current_stage_rerun',
    options_json TEXT NOT NULL,
    recommended_option_id TEXT,
    recommendation_reason TEXT,
    status TEXT NOT NULL DEFAULT 'open',
    selected_option_id TEXT,
    custom_instruction TEXT,
    resolved_at TEXT,
    created_at TEXT NOT NULL,
    brief TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS progress_checkpoints (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    work_item_id TEXT NOT NULL REFERENCES work_items(id) ON DELETE CASCADE,
    stage_run_id TEXT REFERENCES stage_runs(id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    kind TEXT NOT NULL,
    percent INTEGER,
    title TEXT NOT NULL,
    detail TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS work_item_integrations (
    work_item_id TEXT PRIMARY KEY REFERENCES work_items(id) ON DELETE CASCADE,
    strategy TEXT NOT NULL,
    target_branch TEXT NOT NULL,
    push_default_branch INTEGER NOT NULL DEFAULT 0,
    squash_commits INTEGER NOT NULL DEFAULT 1,
    target_base_sha TEXT,
    had_conflicts INTEGER NOT NULL DEFAULT 0,
    conflict_files_json TEXT NOT NULL DEFAULT '[]',
    verified_head_sha TEXT,
    last_error TEXT,
    cleaned_at TEXT,
    cleanup_summary TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS notifications (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    severity TEXT NOT NULL DEFAULT 'info',
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    work_item_id TEXT REFERENCES work_items(id) ON DELETE CASCADE,
    repo_id TEXT,
    repo_full_name TEXT,
    work_item_ref TEXT,
    work_item_title TEXT,
    stage TEXT,
    read_at TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_work_items_repo_status ON work_items(repo_id, status);
CREATE INDEX IF NOT EXISTS idx_work_items_status ON work_items(status, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_stage_runs_work_item ON stage_runs(work_item_id, started_at ASC);
CREATE INDEX IF NOT EXISTS idx_decision_blockers_work_item ON decision_blockers(work_item_id, status, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_checkpoints_work_item ON progress_checkpoints(work_item_id, id ASC);
CREATE INDEX IF NOT EXISTS idx_notifications_created ON notifications(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_notifications_unread ON notifications(read_at, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_notifications_work_item ON notifications(work_item_id, created_at DESC);

-- Spreadsheet imports. Sessions and rows are documents owned by the import wizard; the records
-- outlive them so a later import can recognise rows that were imported before.
CREATE TABLE IF NOT EXISTS import_sessions (
    id TEXT PRIMARY KEY,
    repo_id TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    session_json TEXT NOT NULL,
    finished_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS import_rows (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES import_sessions(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    row_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS import_records (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    repo_id TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    doc_token TEXT NOT NULL,
    sheet_id TEXT NOT NULL,
    row_number INTEGER NOT NULL,
    -- Sheet and row number at import time. For reference only: rows move, so never compare it.
    prefix TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    -- Problem numbers are reused after a delete, so a dangling id would point at another task.
    work_item_id TEXT REFERENCES work_items(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    -- Status cell that follows the task; NULL when the import did not choose a status column.
    status_target TEXT,
    -- Last phase to report. Pending until it was written or found not to apply.
    status_phase TEXT,
    status_pending INTEGER NOT NULL DEFAULT 0,
    status_attempts INTEGER NOT NULL DEFAULT 0,
    status_next_at TEXT,
    status_result TEXT,
    -- Texts of the row at import time, to recognise it after rows moved or were edited.
    row_key TEXT
);

CREATE TABLE IF NOT EXISTS import_profiles (
    header_signature TEXT PRIMARY KEY,
    config_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_import_rows_session ON import_rows(session_id, position);
CREATE INDEX IF NOT EXISTS idx_import_records_doc ON import_records(repo_id, doc_token);
CREATE INDEX IF NOT EXISTS idx_import_records_work_item ON import_records(work_item_id);

CREATE TABLE IF NOT EXISTS agent_cooldowns (
    cooldown_key TEXT PRIMARY KEY,
    agent_kind TEXT NOT NULL,
    scope TEXT NOT NULL,
    model TEXT,
    reason TEXT NOT NULL,
    resets_at TEXT NOT NULL,
    reset_time_exact INTEGER NOT NULL DEFAULT 0,
    triggered_by_work_item_id TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_agent_cooldowns_resets_at ON agent_cooldowns(resets_at ASC);
