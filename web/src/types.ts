export type AgentKind = 'claude' | 'codex' | 'agy' | 'opencode' | { custom: string };

export type ThinkingLevel = 'default' | 'none' | 'low' | 'medium' | 'high' | 'xhigh' | 'max';

export type PermissionMode = 'read_only' | 'workspace_write' | 'auto_approve';

export type SessionStrategy = 'fresh' | 'continue_previous_if_same_agent';

export type StageKind = 'analysis' | 'plan' | 'implement' | 'verify' | 'integrate';

export type WorkItemStatus =
  | 'queued'
  | 'preparing'
  | 'analyzing'
  | 'planning'
  | 'implementing'
  | 'verifying'
  | 'integrating'
  | 'paused_by_user'
  | 'paused_for_decision'
  | 'waiting_external'
  | 'waiting_quota'
  | 'awaiting_approval'
  | 'delivered'
  | 'completed'
  | 'failed'
  | 'cancelled'
  | 'external_handling'
  | 'handed_over';

export type IntegrationStrategy = 'rebase' | 'merge';

export type AutoIntegrationMode = 'manual' | 'rebase' | 'merge';

export interface IntegrationPolicy {
  auto_mode: AutoIntegrationMode;
  auto_push_default_branch: boolean;
  auto_cleanup_after_merge: boolean;
  squash_commits: boolean;
}

export interface BlockerPolicy {
  auto_resolve_low_risk: boolean;
}

export interface WaitExternalPayload {
  note?: string;
  comment_body?: string;
  post_comment?: boolean;
}

export interface WorkItemIntegration {
  work_item_id: string;
  strategy: IntegrationStrategy;
  target_branch: string;
  push_default_branch: boolean;
  squash_commits?: boolean;
  target_base_sha?: string | null;
  had_conflicts: boolean;
  conflict_files: string[];
  verified_head_sha?: string | null;
  last_error?: string | null;
  cleaned_at?: string | null;
  cleanup_summary?: string | null;
  updated_at: string;
}

export interface WorkItemCleanupResult {
  work_item_id: string;
  worktree_removed: boolean;
  worktree_path?: string | null;
  worktree_pruned: boolean;
  empty_worktree_parent_removed: boolean;
  branch_deleted: boolean;
  branch_name?: string | null;
  branch_skipped_reason?: string | null;
  temp_dirs_removed: string[];
  warnings: string[];
  summary: string;
}

export type StageRunStatus =
  | 'running'
  | 'succeeded'
  | 'paused'
  | 'interrupted'
  | 'paused_with_blockers'
  | 'failed'
  | 'cancelled'
  | 'timed_out';

export type BlockerCategory =
  | 'ambiguity'
  | 'architecture'
  | 'breaking_change'
  | 'missing_info'
  | 'environment'
  | 'security'
  | 'verification_failure';

export type BlockerSeverity = 'blocking' | 'confirmation_required';
export type ResumeTarget = 'current_stage_rerun' | 'next_stage_with_decision';
export type EffortRiskLevel = 'low' | 'medium' | 'high';
export type BlockerStatus = 'open' | 'resolved' | 'dismissed';

export type ProxyMode = 'system' | 'direct' | 'custom';

export interface ProxyConfig {
  mode: ProxyMode;
  http_proxy?: string | null;
  https_proxy?: string | null;
  all_proxy?: string | null;
  no_proxy?: string | null;
}

export interface DetectedSystemProxy {
  source: string;
  http_proxy?: string | null;
  https_proxy?: string | null;
  all_proxy?: string | null;
  no_proxy?: string | null;
}

export interface EffectiveProxySummary {
  mode: ProxyMode;
  source: string;
  http_proxy?: string | null;
  https_proxy?: string | null;
  all_proxy?: string | null;
  no_proxy?: string | null;
}

export type CooldownScope = 'agent' | 'model';

export interface AgentCooldown {
  key: string;
  agent_kind: AgentKind;
  scope: CooldownScope;
  model?: string | null;
  reason: string;
  resets_at: string;
  reset_time_exact: boolean;
  triggered_by_work_item_id?: string | null;
  created_at: string;
  updated_at: string;
}

export interface StageAgentSpec {
  agent: AgentKind;
  binary_override?: string | null;
  model?: string | null;
  thinking_level: ThinkingLevel;
  permission_mode: PermissionMode;
  session_strategy: SessionStrategy;
  timeout_secs: number;
  max_budget_usd?: number | null;
  extra_args: string[];
  custom_command_template?: string | null;
}

export interface PipelineStageConfig {
  enabled: boolean;
  spec: StageAgentSpec;
  fallback_specs?: StageAgentSpec[];
  require_approval_gate: boolean;
  prompt_override?: string | null;
}

export type WorktreeSyncMode = 'copy_cow' | 'shallow_symlink' | 'symlink' | 'copy';

export interface WorktreeSyncRule {
  path: string;
  mode: WorktreeSyncMode;
}

export interface WorktreeBootstrapConfig {
  auto_hydrate: boolean;
  respect_worktreeinclude: boolean;
  sync_rules: WorktreeSyncRule[];
  exclude_names: string[];
}

export interface PipelineConfig {
  analysis: PipelineStageConfig;
  plan: PipelineStageConfig;
  implement: PipelineStageConfig;
  verify: PipelineStageConfig;
  integrate?: PipelineStageConfig;
  max_fix_loops: number;
  allow_git_commit: boolean;
  post_worktree_create_hook?: string | null;
  worktree_bootstrap?: WorktreeBootstrapConfig;
  integration_policy?: IntegrationPolicy;
  blocker_policy?: BlockerPolicy;
  /** Completes vague rows of a spreadsheet import; follows `analysis` when unset. */
  import_enrich?: StageAgentSpec | null;
  import_enrich_fallbacks?: StageAgentSpec[];
}

export interface DeliveryPolicy {
  auto_push: boolean;
  auto_draft_pr: boolean;
  auto_comment_analysis: boolean;
}

export type InitialSyncMode = 'new_only' | 'import_all' | 'manual_pick';

export interface Repository {
  id: string;
  owner: string;
  name: string;
  github_url: string;
  local_repo_path: string;
  default_branch: string;
  worktree_root?: string | null;
  enabled: boolean;
  poll_interval_secs: number;
  issue_filter_query: string;
  initial_sync_mode: InitialSyncMode;
  baseline_synced_at?: string | null;
  last_etag?: string | null;
  last_polled_at?: string | null;
  delivery_policy: DeliveryPolicy;
  pipeline_override?: PipelineConfig | null;
  commit_conventions?: string | null;
  created_at: string;
  updated_at: string;
}

export interface CreateRepositoryPayload {
  owner: string;
  name: string;
  github_url?: string | null;
  local_repo_path: string;
  default_branch?: string;
  worktree_root?: string | null;
  enabled?: boolean;
  poll_interval_secs?: number;
  issue_filter_query?: string;
  initial_sync_mode?: InitialSyncMode;
  delivery_policy?: DeliveryPolicy;
  pipeline_override?: PipelineConfig | null;
  commit_conventions?: string | null;
}

export interface UpdateRepositoryPayload {
  owner?: string;
  name?: string;
  github_url?: string;
  local_repo_path?: string;
  default_branch?: string;
  worktree_root?: string | null;
  enabled?: boolean;
  poll_interval_secs?: number;
  issue_filter_query?: string;
  initial_sync_mode?: InitialSyncMode;
  delivery_policy?: DeliveryPolicy;
  pipeline_override?: PipelineConfig | null;
  commit_conventions?: string | null;
}

export type WorkItemSourceKind = 'github_issue' | 'problem';

export type WorkspaceResourceState = 'not_created' | 'present' | 'missing' | 'cleaned';

/** What is left on this machine; `missing` means deleted outside FlowBench. */
export interface WorkspaceState {
  worktree: WorkspaceResourceState;
  branch: WorkspaceResourceState;
  /** Run logs and temporary outputs. */
  files: WorkspaceResourceState;
}

export interface WorkItem {
  id: string;
  source_kind: WorkItemSourceKind | string;
  repo_id: string;
  external_number: number;
  title: string;
  body: string;
  author: string;
  assignees: string[];
  labels: string[];
  html_url: string;
  source_state: string;
  source_updated_at: string;
  status: WorkItemStatus;
  current_stage?: string | null;
  paused_from_stage?: string | null;
  paused_at?: string | null;
  cancelled_at?: string | null;
  archived_at?: string | null;
  waiting_external_since?: string | null;
  waiting_external_note?: string | null;
  waiting_external_baseline_updated_at?: string | null;
  quota_wait_until?: string | null;
  overall_progress: number;
  status_summary: string;
  open_blocker_count: number;
  worktree_path?: string | null;
  branch_name?: string | null;
  base_commit_sha?: string | null;
  head_commit_sha?: string | null;
  fix_loop_count: number;
  pr_url?: string | null;
  pr_number?: number | null;
  latest_agent?: string | null;
  latest_session_id?: string | null;
  latest_resume_command?: string | null;
  /** Present on list and detail responses only. */
  workspace?: WorkspaceState;
  /** Present on list responses only; stages that never ran are absent. */
  stage_timings?: StageTiming[];
  total_input_tokens: number;
  total_output_tokens: number;
  total_cost_usd: number;
  created_at: string;
  updated_at: string;
}

/** Problems imported from an online spreadsheet link back to the sheet they came from. */
export function isSheetWorkItem(item: Pick<WorkItem, 'source_kind' | 'html_url'>): boolean {
  return isProblemWorkItem(item) && Boolean(item.html_url);
}

export function isProblemWorkItem(item: Pick<WorkItem, 'source_kind'>): boolean {
  return item.source_kind === 'problem';
}

export function formatWorkItemRef(
  item: Pick<WorkItem, 'source_kind' | 'external_number'>,
): string {
  return isProblemWorkItem(item) ? `P-${item.external_number}` : `#${item.external_number}`;
}

/** Finished for good, so the task can be put out of sight. */
export const ARCHIVABLE_STATUSES = [
  'completed',
  'delivered',
  'handed_over',
] as const satisfies readonly WorkItemStatus[];

export function canArchiveWorkItem(
  item: Pick<WorkItem, 'status' | 'archived_at'>,
): boolean {
  return !item.archived_at && ARCHIVABLE_STATUSES.some((status) => status === item.status);
}

export interface StageRun {
  id: string;
  work_item_id: string;
  stage: StageKind;
  attempt: number;
  agent_kind: AgentKind;
  model?: string | null;
  thinking_level: ThinkingLevel;
  permission_mode: PermissionMode;
  status: StageRunStatus;
  stage_progress: number;
  current_step: string;
  session_id?: string | null;
  resume_command?: string | null;
  cli_command_redacted: string;
  pid?: number | null;
  exit_code?: number | null;
  input_tokens: number;
  output_tokens: number;
  cost_usd: number;
  handoff_json?: Record<string, unknown> | null;
  artifact_dir: string;
  error_message?: string | null;
  rate_limited?: boolean;
  started_at: string;
  finished_at?: string | null;
}

/** Time spent in one stage over all of its runs, retries and rework included. */
export interface StageTiming {
  stage: StageKind;
  runs: number;
  finished_ms: number;
  /** Start of the run still in progress, not counted in `finished_ms`. */
  running_since?: string | null;
}

/** Work someone outside the repository has to do first, written to be forwarded as it is. */
export interface ExternalAssist {
  party: string;
  request: string;
  evidence: string;
  done_when: string;
  /** Nothing is left to do in this repository, so picking the option leaves only the handover to do. */
  closes_task?: boolean;
}

export interface BlockerOption {
  id: string;
  label: string;
  /** What picking it leads to, in one plain sentence. Missing on older blockers. */
  effect?: string;
  description: string;
  pros: string[];
  cons: string[];
  effort: EffortRiskLevel;
  risk: EffortRiskLevel;
  /** Picking an option that has this suspends the task until the outside work is done or handed over. */
  external_assist?: ExternalAssist | null;
}

export interface DecisionBlocker {
  id: string;
  work_item_id: string;
  stage_run_id?: string | null;
  stage: string;
  local_key: string;
  category: BlockerCategory;
  severity: BlockerSeverity;
  title: string;
  /** Plain summary for the person deciding. Missing on older blockers. */
  brief?: string;
  context: string;
  impact: string;
  resume_target: ResumeTarget;
  options: BlockerOption[];
  recommended_option_id?: string | null;
  recommendation_reason?: string | null;
  status: BlockerStatus;
  selected_option_id?: string | null;
  custom_instruction?: string | null;
  resolved_at?: string | null;
  created_at: string;
}

export interface ProgressCheckpoint {
  id: number;
  work_item_id: string;
  stage_run_id?: string | null;
  source: string;
  kind: string;
  percent?: number | null;
  title: string;
  detail?: string | null;
  created_at: string;
}

export interface WorkItemDetail {
  work_item: WorkItem;
  repository?: Repository | null;
  stage_runs: StageRun[];
  blockers: DecisionBlocker[];
  checkpoints: ProgressCheckpoint[];
  integration?: WorkItemIntegration | null;
  sheet_status?: SheetStatus | null;
}

/** The status cell of the spreadsheet row a task was imported from. */
export interface SheetStatus {
  column: number;
  header: string;
  row_number: number;
  phase: 'in_progress' | 'ready_for_acceptance' | null;
  /** Not written yet, or waiting for another attempt. */
  pending: boolean;
  result: {
    phase: 'in_progress' | 'ready_for_acceptance';
    outcome: 'updated' | 'unchanged' | 'skipped' | 'failed';
    message: string;
    at: string;
  } | null;
}

export interface BatchActionResult {
  affected_ids: string[];
  skipped_decision_ids: string[];
  scheduler_paused: boolean;
}

export interface BatchDeleteResult {
  deleted_ids: string[];
  not_found_ids: string[];
}

export interface BatchArchiveResult {
  archived_ids: string[];
  skipped_ids: string[];
  not_found_ids: string[];
}

export interface BatchUnarchiveResult {
  unarchived_ids: string[];
  skipped_ids: string[];
  not_found_ids: string[];
}

export interface HealthResponse {
  status: string;
  version: string;
  host: string;
  port: number;
  base_url: string;
  requires_auth: boolean;
  scheduler_paused: boolean;
  counts: {
    total: number;
    archived?: number;
    running: number;
    paused_for_decision: number;
    waiting_external?: number;
    external_handling?: number;
    waiting_quota?: number;
    paused_by_user: number;
    awaiting_approval: number;
    unread_notifications?: number;
    active_cooldowns?: number;
  };
  timestamp: string;
}

export type NotificationKind = 'new_issue' | 'blocker_raised' | 'task_completed';

export type NotificationSeverity = 'info' | 'warning' | 'success' | 'error';

export interface AppNotification {
  id: string;
  kind: NotificationKind;
  severity: NotificationSeverity;
  title: string;
  body: string;
  work_item_id?: string | null;
  repo_id?: string | null;
  repo_full_name?: string | null;
  work_item_ref?: string | null;
  work_item_title?: string | null;
  stage?: string | null;
  read_at?: string | null;
  created_at: string;
}

export interface NotificationsListResponse {
  notifications: AppNotification[];
  unread_count: number;
}

export interface NotificationSettings {
  system_notifications_enabled: boolean;
  on_new_issue: boolean;
  on_blocker: boolean;
  on_completed: boolean;
}

export const DEFAULT_NOTIFICATION_SETTINGS: NotificationSettings = {
  system_notifications_enabled: false,
  on_new_issue: true,
  on_blocker: true,
  on_completed: true,
};

export function normalizeNotificationSettings(
  raw?: Partial<NotificationSettings> | null,
): NotificationSettings {
  return {
    system_notifications_enabled: Boolean(raw?.system_notifications_enabled ?? false),
    on_new_issue: raw?.on_new_issue ?? true,
    on_blocker: raw?.on_blocker ?? true,
    on_completed: raw?.on_completed ?? true,
  };
}

export interface ModelCatalogItem {
  id: string;
  display_name?: string | null;
  supported_efforts: string[];
}

export interface AgentCatalogEntry {
  agent: AgentKind;
  id: string;
  display_name: string;
  available: boolean;
  resolved_path?: string | null;
  skipped_shims: string[];
  version?: string | null;
  models: string[];
  model_entries?: ModelCatalogItem[];
  default_model?: string | null;
  supports_thinking: boolean;
  effort_note?: string | null;
  notes?: string | null;
}

export interface BuiltAgentCommand {
  program: string;
  args: string[];
  cwd: string;
  preassigned_session_id?: string | null;
  warnings: string[];
  cli_command_redacted: string;
  preview_resume_command: string;
  effective_proxy?: EffectiveProxySummary | null;
}

export interface DiffFileStat {
  path: string;
  additions: number;
  deletions: number;
  status: string;
}

export interface CommitInfo {
  sha: string;
  subject: string;
  /** Message below the subject line. */
  body: string;
  authored_at: string;
  committed_at: string;
}

export interface WorkItemCommits {
  /** The default branch, local or on origin, once it contains the commits. */
  merged_into?: string | null;
  /** Newest first. */
  commits: CommitInfo[];
}

export interface WorktreeDiff {
  branch_name: string;
  base_commit_sha: string;
  head_commit_sha: string;
  diff_text: string;
  files: DiffFileStat[];
  total_additions: number;
  total_deletions: number;
  untracked_files: string[];
}

export interface SearchIssuesResponse {
  normalized_query: string;
  not_modified: boolean;
  etag?: string | null;
  total_count: number;
  items: Array<{
    number: number;
    title: string;
    html_url: string;
    state: string;
    user: { login: string };
    labels: Array<{ name: string }>;
    assignees: Array<{ login: string }>;
    updated_at: string;
  }>;
}

export interface PromptTemplates {
  global_guardrails: string;
  analysis: string;
  plan: string;
  implement: string;
  verify: string;
  integrate?: string;
}

export interface ServerSettings {
  host: string;
  port: number;
  base_url: string;
  requires_auth: boolean;
  auth_token?: string | null;
  config_file?: string;
  saved?: boolean;
  rebind_scheduled?: boolean;
}

export interface GeneralSettings {
  max_concurrency: number;
  github_pat?: string | null;
  webhook_secret?: string | null;
  agent_binary_overrides: Record<string, string>;
  worktree_retention_days: number;
  agent_proxy: ProxyConfig;
  agent_proxy_overrides: Record<string, ProxyConfig>;
  notifications?: NotificationSettings;
  default_commit_conventions?: string | null;
  /** Longest fix summary; an English word or a path counts as one character. */
  fix_summary_limit?: number;
}

export interface ServiceStatus {
  platform: string;
  label: string;
  installed: boolean;
  running: boolean;
  autostart_enabled: boolean;
  service_file: string;
  log_file: string;
  daemon_binary: string;
  detail?: string | null;
}

export interface DoctorReport {
  server: {
    host: string;
    port: number;
    base_url: string;
    requires_auth: boolean;
  };
  storage: {
    home_dir: string;
    db_file: string;
    journal_mode: string;
  };
  github: {
    installed: boolean;
    resolved_path?: string | null;
    version?: string | null;
    authenticated: boolean;
    login?: string | null;
    scopes: string[];
    detail?: string | null;
  };
  feishu?: FeishuStatus | null;
  agents: AgentCatalogEntry[];
  system_proxy?: DetectedSystemProxy | null;
  agent_proxy?: ProxyConfig | null;
  agent_proxy_overrides?: Record<string, ProxyConfig> | null;
  service?: ServiceStatus | null;
}

export interface AgentRunEvent {
  timestamp: string;
  kind: string;
  title: string;
  detail?: string | null;
  percent?: number | null;
  session_id?: string | null;
  /** The agent's own JSON event; absent for plain-text output. */
  raw?: unknown;
}

export interface RunLogsResponse {
  run_id: string;
  cleaned?: boolean;
  events: AgentRunEvent[];
  stderr: string;
  raw_stdout_tail: string;
}

export interface FlowBenchEvent {
  event_id: number;
  event_type: string;
  work_item_id?: string | null;
  stage_run_id?: string | null;
  timestamp: string;
  payload: Record<string, unknown>;
}

export interface UploadedImage {
  id: string;
  filename: string;
  stored_name: string;
  path: string;
  url: string;
  mime_type: string;
  size_bytes: number;
}

// --- Spreadsheet import ---

export type SheetIdentity = 'user' | 'bot';

export interface FeishuStatus {
  installed: boolean;
  resolved_path?: string | null;
  version?: string | null;
  user: { available: boolean; name?: string | null };
  bot: { available: boolean; name?: string | null };
  login_command: string;
}

export interface SheetCell {
  text: string;
  mentions?: string[];
  images?: Array<{ token: string }>;
  attachments?: Array<{ token: string; name: string }>;
}

export interface SheetRow {
  /** Row number as shown in the spreadsheet. */
  row: number;
  cells: SheetCell[];
}

export interface SheetData {
  sheet_id: string;
  sheet_name: string;
  revision: number;
  column_count: number;
  rows: SheetRow[];
}

export interface SheetSummary {
  sheet_id: string;
  sheet_name: string;
  row_count: number;
  column_count: number;
  hidden: boolean;
}

export type ImportFieldRole = 'problem' | 'steps' | 'media' | 'expected' | 'other';

export interface ImportField {
  column: number;
  role: ImportFieldRole;
  heading?: string | null;
}

export interface ImportSheetConfig {
  sheet_id: string;
  header_row: number;
  title_column: number | null;
  fields: ImportField[];
  /** Selected values per column; an empty string stands for empty cells. */
  filters: Array<{ column: number; values: string[] }>;
  /** Column updated while the task is worked on; the sheet is left alone without one. */
  status_column?: number | null;
}

export type ImportStep = 'columns' | 'rows' | 'duplicates' | 'incomplete' | 'review' | 'commit';
export type ImportStartMode = 'queue' | 'paused';
export type IncompleteReason = 'title_missing' | 'title_too_short' | 'steps_and_expected_missing';
export type DuplicateAction = 'pending' | 'import' | 'skip';
export type IncompleteAction = 'pending' | 'enrich' | 'import' | 'skip';
export type EnrichStatus =
  | 'idle'
  | 'queued'
  | 'running'
  | 'waiting_quota'
  | 'succeeded'
  | 'failed'
  | 'cancelled'
  | 'interrupted';
export type EnrichReview = 'pending' | 'accepted' | 'keep_original' | 'skip';

export interface ImportRowFields {
  title: string;
  problem: string;
  steps: string;
  expected: string;
}

export interface ImportRow {
  id: string;
  sheet_id: string;
  sheet_name: string;
  row_number: number;
  content: {
    title: string;
    sections: Array<{ role: ImportFieldRole; heading: string; text: string }>;
  };
  selected: boolean;
  images: Array<{
    token: string;
    status: 'pending' | 'ready' | 'failed';
    filename: string;
    url: string;
    error?: string | null;
  }>;
  duplicate: {
    kind: 'imported' | 'same_problem' | 'same_details' | 'similar' | 'imported_then_deleted';
    tasks: Array<{ id: string; title: string; status: WorkItemStatus; archived: boolean }>;
    /** Other rows of this import that resemble the same earlier import. */
    other_rows: string[];
  } | null;
  duplicate_action: DuplicateAction;
  incomplete: IncompleteReason[];
  incomplete_action: IncompleteAction;
  enrichment: {
    status: EnrichStatus;
    output:
      | (ImportRowFields & {
          inferred: string[];
          cannot_determine: string[];
          confidence: string;
        })
      | null;
    error: string | null;
    waiting_until?: string | null;
    review: EnrichReview;
    reviewed: ImportRowFields | null;
    input_tokens: number;
    output_tokens: number;
    cost_usd: number;
  };
  work_item_id: string | null;
  imported: boolean;
  error: string | null;
  prefix: string;
  skipped: boolean;
  blocking_reason: string | null;
  task_title: string;
  task_body: string;
}

export interface ImportSession {
  id: string;
  repo_id: string;
  doc_url: string;
  doc_title: string;
  identity: SheetIdentity;
  sheets: SheetSummary[];
  configs: ImportSheetConfig[];
  step: ImportStep;
  start_mode: ImportStartMode;
  updated_at: string;
  finished_at: string | null;
}

export interface ImportDetail {
  session: ImportSession;
  rows: ImportRow[];
  enriching: boolean;
  enrich_spec: StageAgentSpec;
  enrich_fallback_specs?: StageAgentSpec[];
}

export interface UpdateImportRowsPayload {
  row_ids: string[];
  selected?: boolean;
  duplicate_action?: DuplicateAction;
  incomplete_action?: IncompleteAction;
  review?: EnrichReview;
  fields?: ImportRowFields;
}
