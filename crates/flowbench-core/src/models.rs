use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DEFAULT_ISSUE_FILTER_QUERY: &str =
    "is:issue state:open -label:Fixed -label:wontfix assignee:@me";

pub const PROGRESS_MARKER_PREFIX: &str = "[FLOWBENCH_PROGRESS]";

pub const SOURCE_KIND_GITHUB_ISSUE: &str = "github_issue";
pub const SOURCE_KIND_PROBLEM: &str = "problem";

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Claude,
    Codex,
    Agy,
    Opencode,
    Custom(String),
}

impl AgentKind {
    pub fn as_db_str(&self) -> String {
        match self {
            AgentKind::Claude => "claude".to_string(),
            AgentKind::Codex => "codex".to_string(),
            AgentKind::Agy => "agy".to_string(),
            AgentKind::Opencode => "opencode".to_string(),
            AgentKind::Custom(name) => format!("custom:{name}"),
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "claude" => AgentKind::Claude,
            "codex" => AgentKind::Codex,
            "agy" => AgentKind::Agy,
            "opencode" => AgentKind::Opencode,
            other => {
                if let Some(rest) = other.strip_prefix("custom:") {
                    AgentKind::Custom(rest.to_string())
                } else {
                    AgentKind::Custom(other.to_string())
                }
            }
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            AgentKind::Claude => "Claude Code".to_string(),
            AgentKind::Codex => "Codex".to_string(),
            AgentKind::Agy => "Antigravity (agy)".to_string(),
            AgentKind::Opencode => "OpenCode".to_string(),
            AgentKind::Custom(name) => format!("Custom ({name})"),
        }
    }

    pub fn builtin_all() -> [AgentKind; 4] {
        [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::Agy,
            AgentKind::Opencode,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingLevel {
    #[default]
    Default,
    None,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ThinkingLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            ThinkingLevel::Default => "default",
            ThinkingLevel::None => "none",
            ThinkingLevel::Low => "low",
            ThinkingLevel::Medium => "medium",
            ThinkingLevel::High => "high",
            ThinkingLevel::Xhigh => "xhigh",
            ThinkingLevel::Max => "max",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "none" => ThinkingLevel::None,
            "low" => ThinkingLevel::Low,
            "medium" => ThinkingLevel::Medium,
            "high" => ThinkingLevel::High,
            "xhigh" => ThinkingLevel::Xhigh,
            "max" => ThinkingLevel::Max,
            _ => ThinkingLevel::Default,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    ReadOnly,
    WorkspaceWrite,
    AutoApprove,
}

impl PermissionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            PermissionMode::ReadOnly => "read_only",
            PermissionMode::WorkspaceWrite => "workspace_write",
            PermissionMode::AutoApprove => "auto_approve",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "workspace_write" => PermissionMode::WorkspaceWrite,
            "auto_approve" => PermissionMode::AutoApprove,
            _ => PermissionMode::ReadOnly,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStrategy {
    #[default]
    Fresh,
    ContinuePreviousIfSameAgent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageKind {
    Analysis,
    Plan,
    Implement,
    Verify,
    Integrate,
}

impl StageKind {
    /// Core 4-stage pipeline that runs automatically up to `AwaitingApproval`.
    pub const ALL: [StageKind; 4] = [
        StageKind::Analysis,
        StageKind::Plan,
        StageKind::Implement,
        StageKind::Verify,
    ];

    /// All stage kinds including the on-demand post-merge/rebase integration check stage.
    pub const ALL_WITH_INTEGRATE: [StageKind; 5] = [
        StageKind::Analysis,
        StageKind::Plan,
        StageKind::Implement,
        StageKind::Verify,
        StageKind::Integrate,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            StageKind::Analysis => "analysis",
            StageKind::Plan => "plan",
            StageKind::Implement => "implement",
            StageKind::Verify => "verify",
            StageKind::Integrate => "integrate",
        }
    }

    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "analysis" => Some(StageKind::Analysis),
            "plan" => Some(StageKind::Plan),
            "implement" => Some(StageKind::Implement),
            "verify" => Some(StageKind::Verify),
            "integrate" => Some(StageKind::Integrate),
            _ => None,
        }
    }

    pub fn next(&self) -> Option<Self> {
        match self {
            StageKind::Analysis => Some(StageKind::Plan),
            StageKind::Plan => Some(StageKind::Implement),
            StageKind::Implement => Some(StageKind::Verify),
            StageKind::Verify => None,
            StageKind::Integrate => None,
        }
    }

    pub fn active_status(&self) -> WorkItemStatus {
        match self {
            StageKind::Analysis => WorkItemStatus::Analyzing,
            StageKind::Plan => WorkItemStatus::Planning,
            StageKind::Implement => WorkItemStatus::Implementing,
            StageKind::Verify => WorkItemStatus::Verifying,
            StageKind::Integrate => WorkItemStatus::Integrating,
        }
    }

    pub fn default_weight(&self) -> f64 {
        match self {
            StageKind::Analysis => 20.0,
            StageKind::Plan => 15.0,
            StageKind::Implement => 40.0,
            StageKind::Verify => 20.0,
            StageKind::Integrate => 0.0,
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            StageKind::Analysis => "Triage & Analysis",
            StageKind::Plan => "Implementation Plan",
            StageKind::Implement => "Implement",
            StageKind::Verify => "Verify & Review",
            StageKind::Integrate => "Merge / Rebase Check",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationStrategy {
    #[default]
    Rebase,
    Merge,
}

impl IntegrationStrategy {
    pub fn as_str(&self) -> &'static str {
        match self {
            IntegrationStrategy::Rebase => "rebase",
            IntegrationStrategy::Merge => "merge",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "merge" => IntegrationStrategy::Merge,
            _ => IntegrationStrategy::Rebase,
        }
    }

    pub fn display_label(&self) -> &'static str {
        match self {
            IntegrationStrategy::Rebase => "Rebase 变基",
            IntegrationStrategy::Merge => "Merge 合并",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoIntegrationMode {
    /// Wait at `awaiting_approval` for manual delivery (default).
    #[default]
    Manual,
    /// Automatically rebase onto the configured default branch and run Stage 5 Integrate check.
    Rebase,
    /// Automatically merge the configured default branch (`--no-ff`) and run Stage 5 Integrate check.
    Merge,
}

impl AutoIntegrationMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            AutoIntegrationMode::Manual => "manual",
            AutoIntegrationMode::Rebase => "rebase",
            AutoIntegrationMode::Merge => "merge",
        }
    }

    pub fn integration_strategy(&self) -> Option<IntegrationStrategy> {
        match self {
            AutoIntegrationMode::Manual => None,
            AutoIntegrationMode::Rebase => Some(IntegrationStrategy::Rebase),
            AutoIntegrationMode::Merge => Some(IntegrationStrategy::Merge),
        }
    }

    pub fn display_label(&self) -> &'static str {
        match self {
            AutoIntegrationMode::Manual => "手动触发",
            AutoIntegrationMode::Rebase => "自动 Rebase",
            AutoIntegrationMode::Merge => "自动 Merge",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationPolicy {
    /// Automatically execute rebase or merge to the repository's configured default branch
    /// once core stages (Analysis -> Plan -> Implement -> Verify) complete cleanly.
    #[serde(default)]
    pub auto_mode: AutoIntegrationMode,
    /// When auto-integration lands locally, also push the default branch to `origin`.
    #[serde(default)]
    pub auto_push_default_branch: bool,
    /// Automatically remove the isolated worktree, task branch, git worktree admin metadata,
    /// and temporary execution directories/artifacts after code is merged into the default branch
    /// (whether merged automatically or manually).
    #[serde(default = "default_true")]
    pub auto_cleanup_after_merge: bool,
    /// Squash multiple commits on the task branch into a single commit before integrating into
    /// the default branch, and instruct agents to keep each task to a single commit.
    #[serde(default = "default_true")]
    pub squash_commits: bool,
}

impl Default for IntegrationPolicy {
    fn default() -> Self {
        Self {
            auto_mode: AutoIntegrationMode::Manual,
            auto_push_default_branch: false,
            auto_cleanup_after_merge: true,
            squash_commits: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItemIntegration {
    pub work_item_id: String,
    pub strategy: IntegrationStrategy,
    pub target_branch: String,
    #[serde(default)]
    pub push_default_branch: bool,
    #[serde(default = "default_true")]
    pub squash_commits: bool,
    #[serde(default)]
    pub target_base_sha: Option<String>,
    #[serde(default)]
    pub had_conflicts: bool,
    #[serde(default)]
    pub conflict_files: Vec<String>,
    #[serde(default)]
    pub verified_head_sha: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub cleaned_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub cleanup_summary: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItemCleanupResult {
    pub work_item_id: String,
    pub worktree_removed: bool,
    #[serde(default)]
    pub worktree_path: Option<String>,
    pub worktree_pruned: bool,
    pub empty_worktree_parent_removed: bool,
    pub branch_deleted: bool,
    #[serde(default)]
    pub branch_name: Option<String>,
    #[serde(default)]
    pub branch_skipped_reason: Option<String>,
    #[serde(default)]
    pub temp_dirs_removed: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub summary: String,
}

/// What is left on this machine of one local resource of a work item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceResourceState {
    NotCreated,
    Present,
    /// Still recorded, but gone from disk without FlowBench having cleaned it up.
    Missing,
    Cleaned,
}

/// Cleanup state of a work item's worktree, task branch, and run logs / temporary files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceState {
    pub worktree: WorkspaceResourceState,
    pub branch: WorkspaceResourceState,
    pub files: WorkspaceResourceState,
}

impl WorkspaceState {
    /// Cleanup clears `worktree_path` and `branch_name` but keeps `base_commit_sha`, which is only
    /// ever set together with them, so it tells "cleaned" apart from "never created".
    ///
    /// The branch follows the record alone: asking git would cost a process per item on every
    /// list refresh.
    pub fn inspect(item: &WorkItem, artifacts_dir: &Path) -> Self {
        use WorkspaceResourceState::{Cleaned, Missing, NotCreated, Present};

        let recorded = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let gone = |was_created: bool| if was_created { Cleaned } else { NotCreated };
        let had_workspace = item.base_commit_sha.is_some();

        Self {
            worktree: match recorded(&item.worktree_path) {
                Some(path) if Path::new(&path).exists() => Present,
                Some(_) => Missing,
                None => gone(had_workspace),
            },
            branch: match recorded(&item.branch_name) {
                Some(_) => Present,
                None => gone(had_workspace),
            },
            files: if artifacts_dir.exists() {
                Present
            } else {
                gone(item.latest_agent.is_some())
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// Automatically use OS system proxy (e.g., macOS `scutil --proxy`) or inherited env vars.
    #[default]
    System,
    /// Strip all proxy environment variables and connect directly.
    Direct,
    /// Inject user-configured custom proxy URLs into Agent subprocesses.
    Custom,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyConfig {
    #[serde(default)]
    pub mode: ProxyMode,
    #[serde(default)]
    pub http_proxy: Option<String>,
    #[serde(default)]
    pub https_proxy: Option<String>,
    #[serde(default)]
    pub all_proxy: Option<String>,
    #[serde(default)]
    pub no_proxy: Option<String>,
}

impl ProxyConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.mode != ProxyMode::Custom {
            return Ok(());
        }
        let urls = [
            ("http_proxy", self.http_proxy.as_deref()),
            ("https_proxy", self.https_proxy.as_deref()),
            ("all_proxy", self.all_proxy.as_deref()),
        ];
        let mut has_any = false;
        for (field, maybe) in urls {
            if let Some(raw) = maybe.map(str::trim).filter(|s| !s.is_empty()) {
                has_any = true;
                validate_proxy_url(field, raw)?;
            }
        }
        if !has_any {
            return Err(
                "自定义代理模式至少需要填写 HTTP Proxy、HTTPS Proxy 或 ALL/SOCKS Proxy 之一"
                    .to_string(),
            );
        }
        Ok(())
    }
}

pub fn validate_proxy_url(field: &str, raw: &str) -> Result<(), String> {
    let lower = raw.to_ascii_lowercase();
    let allowed = [
        "http://",
        "https://",
        "socks5://",
        "socks5h://",
        "socks4://",
        "socks4a://",
    ];
    let Some(scheme_prefix) = allowed.iter().find(|p| lower.starts_with(*p)) else {
        return Err(format!(
            "{field} 必须以 http://、https://、socks5:// 或 socks5h:// 开头"
        ));
    };
    let rest = &raw[scheme_prefix.len()..];
    if rest.trim().is_empty() || rest.contains(char::is_whitespace) {
        return Err(format!("{field} 格式无效，请检查主机与端口"));
    }
    Ok(())
}

/// Redacts embedded credentials in proxy URLs (`http://user:pass@host:port` -> `http://user:***@host:port`).
pub fn redact_proxy_url(raw: &str) -> String {
    let Some(scheme_end) = raw.find("://") else {
        return raw.to_string();
    };
    let rest = &raw[scheme_end + 3..];
    let Some(at_idx) = rest.find('@') else {
        return raw.to_string();
    };
    let creds = &rest[..at_idx];
    let host_part = &rest[at_idx + 1..];
    let scheme = &raw[..scheme_end + 3];
    if let Some((user, _pass)) = creds.split_once(':') {
        format!("{scheme}{user}:***@{host_part}")
    } else {
        format!("{scheme}***@{host_part}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CooldownScope {
    /// Account-wide cooldown affecting all models of the Agent (e.g. Claude 5-hour / 7-day plan limit).
    Agent,
    /// Model-specific cooldown affecting only the same `(agent, model)` pair.
    Model,
}

impl CooldownScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            CooldownScope::Agent => "agent",
            CooldownScope::Model => "model",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "agent" => CooldownScope::Agent,
            _ => CooldownScope::Model,
        }
    }
}

/// Fallback cooldown duration (15 minutes) when an Agent reports quota/rate-limit exhaustion
/// without an explicit reset timestamp.
pub const DEFAULT_RATE_LIMIT_COOLDOWN_SECS: i64 = 900;

pub fn normalized_model_name(model: Option<&str>) -> Option<String> {
    model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn agent_cooldown_key(agent: &AgentKind, scope: CooldownScope, model: Option<&str>) -> String {
    let agent_key = agent.as_db_str();
    match scope {
        CooldownScope::Agent => format!("{agent_key}:*"),
        CooldownScope::Model => {
            let model_key = normalized_model_name(model).unwrap_or_else(|| "__default__".to_string());
            format!("{agent_key}:{model_key}")
        }
    }
}

pub fn spec_candidate_key(spec: &StageAgentSpec) -> String {
    agent_cooldown_key(&spec.agent, CooldownScope::Model, spec.model.as_deref())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCooldown {
    pub key: String,
    pub agent_kind: AgentKind,
    pub scope: CooldownScope,
    #[serde(default)]
    pub model: Option<String>,
    pub reason: String,
    pub resets_at: DateTime<Utc>,
    #[serde(default)]
    pub reset_time_exact: bool,
    #[serde(default)]
    pub triggered_by_work_item_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl AgentCooldown {
    pub fn is_active_at(&self, now: DateTime<Utc>) -> bool {
        self.resets_at > now
    }

    pub fn matches_spec(&self, spec: &StageAgentSpec) -> bool {
        if self.agent_kind != spec.agent {
            return false;
        }
        match self.scope {
            CooldownScope::Agent => true,
            CooldownScope::Model => {
                normalized_model_name(self.model.as_deref())
                    == normalized_model_name(spec.model.as_deref())
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageAgentSpec {
    pub agent: AgentKind,
    #[serde(default)]
    pub binary_override: Option<PathBuf>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub thinking_level: ThinkingLevel,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    #[serde(default)]
    pub session_strategy: SessionStrategy,
    #[serde(default = "default_stage_timeout")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub max_budget_usd: Option<f64>,
    #[serde(default)]
    pub extra_args: Vec<String>,
    /// Optional command template for Custom agents, e.g. `my-agent --dir {{worktree}} --prompt-file {{prompt_file}}`.
    #[serde(default)]
    pub custom_command_template: Option<String>,
}

fn default_stage_timeout() -> u64 {
    900
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineStageConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub spec: StageAgentSpec,
    /// Ordered fallback Agents (priority #2, #3, ...) used ONLY when higher-priority Agents hit
    /// rate limits or quota exhaustion.
    #[serde(default)]
    pub fallback_specs: Vec<StageAgentSpec>,
    #[serde(default)]
    pub require_approval_gate: bool,
    #[serde(default)]
    pub prompt_override: Option<String>,
}

impl PipelineStageConfig {
    /// Returns the ordered Agent priority chain `[#1, #2, #3, ...]` for this stage.
    /// Fallbacks inherit stage-level `permission_mode`, `session_strategy`, and `timeout_secs`
    /// from the primary spec so stage safety boundaries stay uniform across failover hops.
    pub fn candidate_specs(&self) -> Vec<StageAgentSpec> {
        let mut out = Vec::with_capacity(1 + self.fallback_specs.len());
        out.push(self.spec.clone());
        for fb in &self.fallback_specs {
            let mut merged = fb.clone();
            merged.permission_mode = self.spec.permission_mode;
            merged.session_strategy = self.spec.session_strategy;
            merged.timeout_secs = self.spec.timeout_secs;
            out.push(merged);
        }
        out
    }
}

pub(crate) fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeSyncMode {
    /// Copy-on-Write clone (APFS clonefile / Linux reflink), falling back to standard copy.
    #[default]
    CopyCow,
    /// Create a real directory in the worktree and symlink direct children (skipping mutable build dirs).
    ShallowSymlink,
    /// Symlink the path directly to the main repository checkout.
    Symlink,
    /// Standard recursive copy.
    Copy,
}

impl WorktreeSyncMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            WorktreeSyncMode::CopyCow => "copy_cow",
            WorktreeSyncMode::ShallowSymlink => "shallow_symlink",
            WorktreeSyncMode::Symlink => "symlink",
            WorktreeSyncMode::Copy => "copy",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeSyncRule {
    pub path: String,
    #[serde(default)]
    pub mode: WorktreeSyncMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeBootstrapConfig {
    /// Automatically hydrate common gitignored local configs (`copy_cow`) and vendored dependency
    /// directories (`shallow_symlink`, skipping mutable build subdirectories).
    #[serde(default = "default_true")]
    pub auto_hydrate: bool,
    /// Respect repo-root `.worktreeinclude` manifests (plain relative paths or `<mode>:<path>`).
    #[serde(default = "default_true")]
    pub respect_worktreeinclude: bool,
    /// Explicit relative path sync rules (highest priority over `.worktreeinclude` and `auto_hydrate`).
    #[serde(default)]
    pub sync_rules: Vec<WorktreeSyncRule>,
    /// Additional entry names/paths to skip during `auto_hydrate` and `shallow_symlink`.
    #[serde(default)]
    pub exclude_names: Vec<String>,
}

impl Default for WorktreeBootstrapConfig {
    fn default() -> Self {
        Self {
            auto_hydrate: true,
            respect_worktreeinclude: true,
            sync_rules: Vec::new(),
            exclude_names: Vec::new(),
        }
    }
}

pub fn default_integrate_stage_config() -> PipelineStageConfig {
    PipelineStageConfig {
        enabled: true,
        spec: StageAgentSpec {
            agent: AgentKind::Claude,
            binary_override: None,
            model: Some("claude-opus-5-6".to_string()),
            thinking_level: ThinkingLevel::High,
            permission_mode: PermissionMode::WorkspaceWrite,
            session_strategy: SessionStrategy::Fresh,
            timeout_secs: 1200,
            max_budget_usd: None,
            extra_args: vec![],
            custom_command_template: None,
        },
        fallback_specs: vec![],
        require_approval_gate: false,
        prompt_override: None,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockerPolicy {
    /// Automatically adopt clearly recommended low-effort, low-risk options on
    /// non-blocking ambiguity confirmation blockers instead of pausing the pipeline,
    /// recording full decision history and checkpoints for pre-delivery review.
    #[serde(default)]
    pub auto_resolve_low_risk: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineConfig {
    pub analysis: PipelineStageConfig,
    pub plan: PipelineStageConfig,
    pub implement: PipelineStageConfig,
    pub verify: PipelineStageConfig,
    #[serde(default = "default_integrate_stage_config")]
    pub integrate: PipelineStageConfig,
    #[serde(default = "default_max_fix_loops")]
    pub max_fix_loops: u32,
    #[serde(default = "default_true")]
    pub allow_git_commit: bool,
    #[serde(default)]
    pub post_worktree_create_hook: Option<String>,
    #[serde(default)]
    pub worktree_bootstrap: WorktreeBootstrapConfig,
    #[serde(default)]
    pub integration_policy: IntegrationPolicy,
    #[serde(default)]
    pub blocker_policy: BlockerPolicy,
    /// Agent that completes vague rows of a spreadsheet import. Follows `analysis` when unset.
    #[serde(default)]
    pub import_enrich: Option<StageAgentSpec>,
    /// Ordered fallback Agents for `import_enrich` when explicitly configured.
    /// When `import_enrich` is `None`, follows `analysis.candidate_specs()` instead.
    #[serde(default)]
    pub import_enrich_fallbacks: Vec<StageAgentSpec>,
}

fn default_max_fix_loops() -> u32 {
    2
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            analysis: PipelineStageConfig {
                enabled: true,
                spec: StageAgentSpec {
                    agent: AgentKind::Claude,
                    binary_override: None,
                    model: Some("claude-sonnet-5-6".to_string()),
                    thinking_level: ThinkingLevel::High,
                    permission_mode: PermissionMode::ReadOnly,
                    session_strategy: SessionStrategy::Fresh,
                    timeout_secs: 600,
                    max_budget_usd: None,
                    extra_args: vec![],
                    custom_command_template: None,
                },
                fallback_specs: vec![],
                require_approval_gate: false,
                prompt_override: None,
            },
            plan: PipelineStageConfig {
                enabled: true,
                spec: StageAgentSpec {
                    agent: AgentKind::Claude,
                    binary_override: None,
                    model: Some("claude-opus-5-6".to_string()),
                    thinking_level: ThinkingLevel::High,
                    permission_mode: PermissionMode::ReadOnly,
                    session_strategy: SessionStrategy::Fresh,
                    timeout_secs: 600,
                    max_budget_usd: None,
                    extra_args: vec![],
                    custom_command_template: None,
                },
                fallback_specs: vec![],
                require_approval_gate: false,
                prompt_override: None,
            },
            implement: PipelineStageConfig {
                enabled: true,
                spec: StageAgentSpec {
                    agent: AgentKind::Codex,
                    binary_override: None,
                    model: None,
                    thinking_level: ThinkingLevel::High,
                    permission_mode: PermissionMode::WorkspaceWrite,
                    session_strategy: SessionStrategy::Fresh,
                    timeout_secs: 1200,
                    max_budget_usd: None,
                    extra_args: vec![],
                    custom_command_template: None,
                },
                fallback_specs: vec![],
                require_approval_gate: false,
                prompt_override: None,
            },
            verify: PipelineStageConfig {
                enabled: true,
                spec: StageAgentSpec {
                    agent: AgentKind::Claude,
                    binary_override: None,
                    model: Some("claude-opus-5-6".to_string()),
                    thinking_level: ThinkingLevel::High,
                    permission_mode: PermissionMode::ReadOnly,
                    session_strategy: SessionStrategy::Fresh,
                    timeout_secs: 900,
                    max_budget_usd: None,
                    extra_args: vec![],
                    custom_command_template: None,
                },
                fallback_specs: vec![],
                require_approval_gate: false,
                prompt_override: None,
            },
            integrate: default_integrate_stage_config(),
            max_fix_loops: default_max_fix_loops(),
            allow_git_commit: true,
            post_worktree_create_hook: None,
            worktree_bootstrap: WorktreeBootstrapConfig::default(),
            integration_policy: IntegrationPolicy::default(),
            blocker_policy: BlockerPolicy::default(),
            import_enrich: None,
            import_enrich_fallbacks: vec![],
        }
    }
}

impl PipelineConfig {
    pub fn import_enrich_candidates(&self) -> Vec<StageAgentSpec> {
        match &self.import_enrich {
            Some(primary) => {
                let mut out = Vec::with_capacity(1 + self.import_enrich_fallbacks.len());
                out.push(primary.clone());
                out.extend(self.import_enrich_fallbacks.iter().cloned());
                out
            }
            None => self.analysis.candidate_specs(),
        }
    }

    pub fn stage(&self, kind: StageKind) -> &PipelineStageConfig {
        match kind {
            StageKind::Analysis => &self.analysis,
            StageKind::Plan => &self.plan,
            StageKind::Implement => &self.implement,
            StageKind::Verify => &self.verify,
            StageKind::Integrate => &self.integrate,
        }
    }

    pub fn stage_mut(&mut self, kind: StageKind) -> &mut PipelineStageConfig {
        match kind {
            StageKind::Analysis => &mut self.analysis,
            StageKind::Plan => &mut self.plan,
            StageKind::Implement => &mut self.implement,
            StageKind::Verify => &mut self.verify,
            StageKind::Integrate => &mut self.integrate,
        }
    }

    pub fn enabled_stages(&self) -> Vec<StageKind> {
        StageKind::ALL
            .into_iter()
            .filter(|s| self.stage(*s).enabled)
            .collect()
    }

    pub fn next_enabled_stage(&self, current: StageKind) -> Option<StageKind> {
        let mut cursor = current.next();
        while let Some(stage) = cursor {
            if self.stage(stage).enabled {
                return Some(stage);
            }
            cursor = stage.next();
        }
        None
    }

    pub fn first_enabled_stage(&self) -> Option<StageKind> {
        self.enabled_stages().into_iter().next()
    }

    pub fn merge_override(&self, override_cfg: Option<&PipelineConfig>) -> PipelineConfig {
        match override_cfg {
            Some(ov) => ov.clone(),
            None => self.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeliveryPolicy {
    #[serde(default)]
    pub auto_push: bool,
    #[serde(default)]
    pub auto_draft_pr: bool,
    #[serde(default)]
    pub auto_comment_analysis: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InitialSyncMode {
    #[default]
    NewOnly,
    ImportAll,
    ManualPick,
}

impl InitialSyncMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            InitialSyncMode::NewOnly => "new_only",
            InitialSyncMode::ImportAll => "import_all",
            InitialSyncMode::ManualPick => "manual_pick",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "import_all" => InitialSyncMode::ImportAll,
            "manual_pick" => InitialSyncMode::ManualPick,
            _ => InitialSyncMode::NewOnly,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Repository {
    pub id: String,
    pub owner: String,
    pub name: String,
    pub github_url: String,
    pub local_repo_path: String,
    pub default_branch: String,
    pub worktree_root: Option<String>,
    pub enabled: bool,
    pub poll_interval_secs: u64,
    pub issue_filter_query: String,
    pub initial_sync_mode: InitialSyncMode,
    pub baseline_synced_at: Option<DateTime<Utc>>,
    pub last_etag: Option<String>,
    pub last_polled_at: Option<DateTime<Utc>>,
    pub delivery_policy: DeliveryPolicy,
    pub pipeline_override: Option<PipelineConfig>,
    #[serde(default)]
    pub commit_conventions: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Repository {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRepositoryRequest {
    pub owner: String,
    pub name: String,
    #[serde(default)]
    pub github_url: Option<String>,
    pub local_repo_path: String,
    #[serde(default = "default_branch_main")]
    pub default_branch: String,
    #[serde(default)]
    pub worktree_root: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_poll_interval")]
    pub poll_interval_secs: u64,
    #[serde(default = "default_issue_filter_query")]
    pub issue_filter_query: String,
    #[serde(default)]
    pub initial_sync_mode: InitialSyncMode,
    #[serde(default)]
    pub delivery_policy: DeliveryPolicy,
    #[serde(default)]
    pub pipeline_override: Option<PipelineConfig>,
    #[serde(default)]
    pub commit_conventions: Option<String>,
}

fn default_branch_main() -> String {
    "main".to_string()
}

fn default_poll_interval() -> u64 {
    60
}

fn default_issue_filter_query() -> String {
    DEFAULT_ISSUE_FILTER_QUERY.to_string()
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateRepositoryRequest {
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub github_url: Option<String>,
    #[serde(default)]
    pub local_repo_path: Option<String>,
    #[serde(default)]
    pub default_branch: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub worktree_root: Option<Option<String>>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub poll_interval_secs: Option<u64>,
    #[serde(default)]
    pub issue_filter_query: Option<String>,
    #[serde(default)]
    pub initial_sync_mode: Option<InitialSyncMode>,
    #[serde(default)]
    pub delivery_policy: Option<DeliveryPolicy>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub pipeline_override: Option<Option<PipelineConfig>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub commit_conventions: Option<Option<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkItemStatus {
    Queued,
    Preparing,
    Analyzing,
    Planning,
    Implementing,
    Verifying,
    Integrating,
    PausedByUser,
    PausedForDecision,
    WaitingExternal,
    WaitingQuota,
    AwaitingApproval,
    Delivered,
    Completed,
    Failed,
    Cancelled,
    /// Needs no change here: the problem has to be solved outside this repository, and the user
    /// still has to tell whoever is responsible.
    ExternalHandling,
    /// The user confirmed that an `external_handling` task was handed over. Finished.
    HandedOver,
}

impl WorkItemStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            WorkItemStatus::Queued => "queued",
            WorkItemStatus::Preparing => "preparing",
            WorkItemStatus::Analyzing => "analyzing",
            WorkItemStatus::Planning => "planning",
            WorkItemStatus::Implementing => "implementing",
            WorkItemStatus::Verifying => "verifying",
            WorkItemStatus::Integrating => "integrating",
            WorkItemStatus::PausedByUser => "paused_by_user",
            WorkItemStatus::PausedForDecision => "paused_for_decision",
            WorkItemStatus::WaitingExternal => "waiting_external",
            WorkItemStatus::WaitingQuota => "waiting_quota",
            WorkItemStatus::AwaitingApproval => "awaiting_approval",
            WorkItemStatus::Delivered => "delivered",
            WorkItemStatus::Completed => "completed",
            WorkItemStatus::Failed => "failed",
            WorkItemStatus::Cancelled => "cancelled",
            WorkItemStatus::ExternalHandling => "external_handling",
            WorkItemStatus::HandedOver => "handed_over",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "queued" => WorkItemStatus::Queued,
            "preparing" => WorkItemStatus::Preparing,
            "analyzing" => WorkItemStatus::Analyzing,
            "planning" => WorkItemStatus::Planning,
            "implementing" => WorkItemStatus::Implementing,
            "verifying" => WorkItemStatus::Verifying,
            "integrating" => WorkItemStatus::Integrating,
            "paused_by_user" => WorkItemStatus::PausedByUser,
            "paused_for_decision" => WorkItemStatus::PausedForDecision,
            "waiting_external" => WorkItemStatus::WaitingExternal,
            "waiting_quota" => WorkItemStatus::WaitingQuota,
            "awaiting_approval" => WorkItemStatus::AwaitingApproval,
            "delivered" => WorkItemStatus::Delivered,
            "completed" => WorkItemStatus::Completed,
            "failed" => WorkItemStatus::Failed,
            "cancelled" => WorkItemStatus::Cancelled,
            "external_handling" => WorkItemStatus::ExternalHandling,
            "handed_over" => WorkItemStatus::HandedOver,
            _ => WorkItemStatus::Queued,
        }
    }

    pub fn is_paused_for_decision(&self) -> bool {
        matches!(self, WorkItemStatus::PausedForDecision)
    }

    pub fn is_waiting_external(&self) -> bool {
        matches!(self, WorkItemStatus::WaitingExternal)
    }

    pub fn is_waiting_quota(&self) -> bool {
        matches!(self, WorkItemStatus::WaitingQuota)
    }

    pub fn is_running(&self) -> bool {
        matches!(
            self,
            WorkItemStatus::Preparing
                | WorkItemStatus::Analyzing
                | WorkItemStatus::Planning
                | WorkItemStatus::Implementing
                | WorkItemStatus::Verifying
                | WorkItemStatus::Integrating
        )
    }

    pub fn is_pausable(&self) -> bool {
        matches!(
            self,
            WorkItemStatus::Queued
                | WorkItemStatus::WaitingQuota
                | WorkItemStatus::Preparing
                | WorkItemStatus::Analyzing
                | WorkItemStatus::Planning
                | WorkItemStatus::Implementing
                | WorkItemStatus::Verifying
                | WorkItemStatus::Integrating
        )
    }

    pub fn can_manual_pause(&self) -> Result<(), &'static str> {
        if self.is_paused_for_decision() {
            return Err(
                "Work item is paused_for_decision; manual pause is forbidden. Please resolve decision blockers or cancel.",
            );
        }
        if self.is_pausable() {
            Ok(())
        } else {
            Err("Work item is not in a pausable state.")
        }
    }

    pub fn can_manual_resume(&self) -> Result<(), &'static str> {
        if self.is_paused_for_decision() {
            return Err(
                "Work item is paused_for_decision; manual resume is forbidden. Please submit blocker decisions instead.",
            );
        }
        if matches!(
            self,
            WorkItemStatus::PausedByUser
                | WorkItemStatus::WaitingExternal
                | WorkItemStatus::WaitingQuota
        ) {
            Ok(())
        } else {
            Err("Work item is not paused_by_user, waiting_external, or waiting_quota.")
        }
    }

    pub fn can_cancel(&self) -> bool {
        matches!(
            self,
            WorkItemStatus::Queued
                | WorkItemStatus::Preparing
                | WorkItemStatus::Analyzing
                | WorkItemStatus::Planning
                | WorkItemStatus::Implementing
                | WorkItemStatus::Verifying
                | WorkItemStatus::Integrating
                | WorkItemStatus::PausedByUser
                | WorkItemStatus::PausedForDecision
                | WorkItemStatus::WaitingExternal
                | WorkItemStatus::WaitingQuota
                | WorkItemStatus::AwaitingApproval
                | WorkItemStatus::ExternalHandling
        )
    }

    /// Only work items that have finished processing (`completed`, `delivered` or
    /// `handed_over`) can be archived.
    pub fn can_archive(&self) -> bool {
        matches!(
            self,
            WorkItemStatus::Completed
                | WorkItemStatus::Delivered
                | WorkItemStatus::HandedOver
        )
    }

    pub fn stage_for_status(&self) -> Option<StageKind> {
        match self {
            WorkItemStatus::Analyzing => Some(StageKind::Analysis),
            WorkItemStatus::Planning => Some(StageKind::Plan),
            WorkItemStatus::Implementing => Some(StageKind::Implement),
            WorkItemStatus::Verifying => Some(StageKind::Verify),
            WorkItemStatus::Integrating => Some(StageKind::Integrate),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkItem {
    pub id: String,
    pub source_kind: String,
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
    pub status: WorkItemStatus,
    pub current_stage: Option<String>,
    pub paused_from_stage: Option<String>,
    pub paused_at: Option<DateTime<Utc>>,
    pub cancelled_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub archived_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub waiting_external_since: Option<DateTime<Utc>>,
    #[serde(default)]
    pub waiting_external_note: Option<String>,
    #[serde(default)]
    pub waiting_external_baseline_updated_at: Option<String>,
    #[serde(default)]
    pub quota_wait_until: Option<DateTime<Utc>>,
    pub overall_progress: i32,
    pub status_summary: String,
    pub open_blocker_count: i32,
    pub worktree_path: Option<String>,
    pub branch_name: Option<String>,
    pub base_commit_sha: Option<String>,
    pub head_commit_sha: Option<String>,
    pub fix_loop_count: i32,
    pub pr_url: Option<String>,
    pub pr_number: Option<i64>,
    pub latest_agent: Option<String>,
    pub latest_session_id: Option<String>,
    pub latest_resume_command: Option<String>,
    pub total_input_tokens: i64,
    pub total_output_tokens: i64,
    pub total_cost_usd: f64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl WorkItem {
    pub fn is_github_issue(&self) -> bool {
        self.source_kind == SOURCE_KIND_GITHUB_ISSUE
    }

    pub fn is_problem(&self) -> bool {
        self.source_kind == SOURCE_KIND_PROBLEM
    }

    pub fn display_ref(&self) -> String {
        if self.is_problem() {
            format!("P-{}", self.external_number)
        } else {
            format!("#{}", self.external_number)
        }
    }

    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateProblemRequest {
    /// Repository ID or `owner/name`
    pub repo: String,
    /// Optional concise title; auto-derived from the first non-empty line of `description` if omitted
    #[serde(default)]
    pub title: Option<String>,
    /// Detailed problem or requirement description
    #[serde(alias = "body")]
    pub description: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub author: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageRunStatus {
    Running,
    Succeeded,
    Paused,
    Interrupted,
    PausedWithBlockers,
    Failed,
    Cancelled,
    TimedOut,
}

impl StageRunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            StageRunStatus::Running => "running",
            StageRunStatus::Succeeded => "succeeded",
            StageRunStatus::Paused => "paused",
            StageRunStatus::Interrupted => "interrupted",
            StageRunStatus::PausedWithBlockers => "paused_with_blockers",
            StageRunStatus::Failed => "failed",
            StageRunStatus::Cancelled => "cancelled",
            StageRunStatus::TimedOut => "timed_out",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "running" => StageRunStatus::Running,
            "succeeded" => StageRunStatus::Succeeded,
            "paused" => StageRunStatus::Paused,
            "interrupted" => StageRunStatus::Interrupted,
            "paused_with_blockers" => StageRunStatus::PausedWithBlockers,
            "failed" => StageRunStatus::Failed,
            "cancelled" => StageRunStatus::Cancelled,
            "timed_out" => StageRunStatus::TimedOut,
            _ => StageRunStatus::Failed,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageRun {
    pub id: String,
    pub work_item_id: String,
    pub stage: StageKind,
    pub attempt: i32,
    pub agent_kind: AgentKind,
    pub model: Option<String>,
    pub thinking_level: ThinkingLevel,
    pub permission_mode: PermissionMode,
    pub status: StageRunStatus,
    pub stage_progress: i32,
    pub current_step: String,
    pub session_id: Option<String>,
    pub resume_command: Option<String>,
    pub cli_command_redacted: String,
    pub pid: Option<i64>,
    pub exit_code: Option<i32>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
    pub handoff_json: Option<Value>,
    pub artifact_dir: String,
    pub error_message: Option<String>,
    #[serde(default)]
    pub rate_limited: bool,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// Time a work item has spent in one stage, over all of its runs (retries and rework included).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageTiming {
    pub stage: StageKind,
    pub runs: u32,
    /// Total length of the runs that have ended.
    pub finished_ms: i64,
    /// Start of the run still in progress, whose time is not part of `finished_ms`.
    pub running_since: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockerCategory {
    #[default]
    Ambiguity,
    Architecture,
    BreakingChange,
    MissingInfo,
    Environment,
    Security,
    VerificationFailure,
}

impl BlockerCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            BlockerCategory::Ambiguity => "ambiguity",
            BlockerCategory::Architecture => "architecture",
            BlockerCategory::BreakingChange => "breaking_change",
            BlockerCategory::MissingInfo => "missing_info",
            BlockerCategory::Environment => "environment",
            BlockerCategory::Security => "security",
            BlockerCategory::VerificationFailure => "verification_failure",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "architecture" => BlockerCategory::Architecture,
            "breaking_change" => BlockerCategory::BreakingChange,
            "missing_info" => BlockerCategory::MissingInfo,
            "environment" => BlockerCategory::Environment,
            "security" => BlockerCategory::Security,
            "verification_failure" => BlockerCategory::VerificationFailure,
            _ => BlockerCategory::Ambiguity,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockerSeverity {
    #[default]
    Blocking,
    ConfirmationRequired,
}

impl BlockerSeverity {
    pub fn as_str(&self) -> &'static str {
        match self {
            BlockerSeverity::Blocking => "blocking",
            BlockerSeverity::ConfirmationRequired => "confirmation_required",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "confirmation_required" => BlockerSeverity::ConfirmationRequired,
            _ => BlockerSeverity::Blocking,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumeTarget {
    #[default]
    CurrentStageRerun,
    NextStageWithDecision,
}

impl ResumeTarget {
    pub fn as_str(&self) -> &'static str {
        match self {
            ResumeTarget::CurrentStageRerun => "current_stage_rerun",
            ResumeTarget::NextStageWithDecision => "next_stage_with_decision",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "next_stage_with_decision" => ResumeTarget::NextStageWithDecision,
            _ => ResumeTarget::CurrentStageRerun,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffortRiskLevel {
    Low,
    #[default]
    Medium,
    High,
}

/// What someone outside this repository has to do before an option can be carried out. Written so
/// that it can be forwarded as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalAssist {
    /// Who has to help, e.g. a team or a role.
    #[serde(default)]
    pub party: String,
    #[serde(default)]
    pub request: String,
    /// Facts backing the request: endpoints, parameters, actual responses, reproduction steps.
    #[serde(default)]
    pub evidence: String,
    /// How to tell that the work is done.
    #[serde(default)]
    pub done_when: String,
    /// The whole problem is solved outside, so picking the option leaves only the handover
    /// to do (`external_handling`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closes_task: bool,
}

impl ExternalAssist {
    /// Whether it can be forwarded without anyone having to fill in something first.
    pub fn is_complete(&self) -> bool {
        [&self.party, &self.request, &self.evidence, &self.done_when]
            .iter()
            .all(|text| !text.trim().is_empty())
    }
}

/// Agents may fill in an empty object where nothing is needed; without a request there is nothing
/// to wait for.
fn deserialize_external_assist<'de, D>(deserializer: D) -> Result<Option<ExternalAssist>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<ExternalAssist>::deserialize(deserializer)?
        .filter(|assist| !assist.request.trim().is_empty()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockerOption {
    pub id: String,
    pub label: String,
    /// One plain sentence for the person deciding: what happens when this option is picked.
    /// Empty for options recorded before the field existed.
    #[serde(default)]
    pub effect: String,
    /// How to carry the option out. Handed to the following stages, so it stays detailed.
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub pros: Vec<String>,
    #[serde(default)]
    pub cons: Vec<String>,
    #[serde(default)]
    pub effort: EffortRiskLevel,
    #[serde(default)]
    pub risk: EffortRiskLevel,
    /// Set when the option depends on work outside this repository. Picking it suspends the task
    /// until then, or until it is handed over if nothing is left to do here.
    #[serde(
        default,
        deserialize_with = "deserialize_external_assist",
        skip_serializing_if = "Option::is_none"
    )]
    pub external_assist: Option<ExternalAssist>,
}

/// Raw blocker specification emitted by an Agent or synthesized by the Orchestrator.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockerSpec {
    #[serde(default = "default_blocker_key")]
    pub id: String,
    #[serde(default)]
    pub category: BlockerCategory,
    #[serde(default)]
    pub severity: BlockerSeverity,
    pub title: String,
    /// Plain summary for the person deciding: what is wrong and what has to be settled.
    #[serde(default)]
    pub brief: String,
    /// Evidence with paths and line numbers. Handed to the following stages.
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub impact: String,
    #[serde(default)]
    pub resume_target: ResumeTarget,
    #[serde(default)]
    pub recommended_option_id: Option<String>,
    #[serde(default)]
    pub recommendation_reason: Option<String>,
    #[serde(default)]
    pub options: Vec<BlockerOption>,
    #[serde(default = "default_true")]
    pub allow_custom_input: bool,
}

fn default_blocker_key() -> String {
    "blk-1".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockerStatus {
    #[default]
    Open,
    Resolved,
    Dismissed,
}

impl BlockerStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            BlockerStatus::Open => "open",
            BlockerStatus::Resolved => "resolved",
            BlockerStatus::Dismissed => "dismissed",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "resolved" => BlockerStatus::Resolved,
            "dismissed" => BlockerStatus::Dismissed,
            _ => BlockerStatus::Open,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionBlocker {
    pub id: String,
    pub work_item_id: String,
    pub stage_run_id: Option<String>,
    pub stage: String,
    pub local_key: String,
    pub category: BlockerCategory,
    pub severity: BlockerSeverity,
    pub title: String,
    /// Empty for blockers recorded before the field existed.
    pub brief: String,
    pub context: String,
    pub impact: String,
    pub resume_target: ResumeTarget,
    pub options: Vec<BlockerOption>,
    pub recommended_option_id: Option<String>,
    pub recommendation_reason: Option<String>,
    pub status: BlockerStatus,
    pub selected_option_id: Option<String>,
    pub custom_instruction: Option<String>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

impl DecisionBlocker {
    /// The outside help required by option `option_id`, if any.
    pub fn external_assist_of(&self, option_id: Option<&str>) -> Option<&ExternalAssist> {
        let option_id = option_id?;
        self.options
            .iter()
            .find(|o| o.id == option_id)?
            .external_assist
            .as_ref()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockerDecisionInput {
    pub blocker_id: String,
    #[serde(default)]
    pub selected_option_id: Option<String>,
    #[serde(default)]
    pub custom_instruction: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmitDecisionsRequest {
    pub decisions: Vec<BlockerDecisionInput>,
    /// Where to continue. Also means not to wait for the outside help a picked option asks for.
    #[serde(default)]
    pub resume_target_override: Option<ResumeTarget>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WaitExternalRequest {
    /// Human-readable description of what external feedback/update is being awaited.
    #[serde(default)]
    pub note: Option<String>,
    /// Optional follow-up comment body for GitHub Issues.
    #[serde(default)]
    pub comment_body: Option<String>,
    /// Explicit opt-in to post `comment_body` to the GitHub Issue before suspending.
    #[serde(default)]
    pub post_comment: bool,
}

fn is_synthetic_blocker_local_key(local_key: &str) -> bool {
    local_key.starts_with("blk-runtime-")
        || local_key.starts_with("blk-prepare-")
        || local_key.starts_with("blk-gate-")
        || local_key.starts_with("blk-integrate-")
}

/// Evaluates whether a single blocker satisfies all strict safety guardrails for automatic
/// low-risk adoption (when `BlockerPolicy::auto_resolve_low_risk` is enabled).
pub fn evaluate_auto_resolvable_blocker(
    blocker: &BlockerSpec,
    stage: StageKind,
) -> Option<&BlockerOption> {
    if !matches!(
        stage,
        StageKind::Analysis | StageKind::Plan | StageKind::Implement
    ) || is_synthetic_blocker_local_key(&blocker.id)
    {
        return None;
    }
    if blocker.category != BlockerCategory::Ambiguity
        || blocker.severity != BlockerSeverity::ConfirmationRequired
        || blocker.resume_target != ResumeTarget::NextStageWithDecision
    {
        return None;
    }
    let rec_id = blocker
        .recommended_option_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let has_reason = blocker
        .recommendation_reason
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if !has_reason {
        return None;
    }
    let opt = blocker.options.iter().find(|o| o.id == rec_id)?;
    if opt.effort == EffortRiskLevel::Low
        && opt.risk == EffortRiskLevel::Low
        && opt.external_assist.is_none()
    {
        Some(opt)
    } else {
        None
    }
}

/// Returns auto-resolved `(blocker, option)` pairs ONLY when the batch is non-empty and EVERY
/// blocker in the stage output passes strict low-risk guardrails. If any blocker requires human
/// judgment (e.g. `missing_info`, `architecture`, `blocking`), returns `None` so the stage pauses
/// with full context intact.
pub fn plan_auto_resolved_blockers(
    blockers: &[BlockerSpec],
    stage: StageKind,
) -> Option<Vec<(&BlockerSpec, &BlockerOption)>> {
    if blockers.is_empty() {
        return None;
    }
    let mut plan = Vec::with_capacity(blockers.len());
    for blocker in blockers {
        let opt = evaluate_auto_resolvable_blocker(blocker, stage)?;
        plan.push((blocker, opt));
    }
    Some(plan)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointSource {
    Orchestrator,
    AgentContract,
    StreamParser,
    User,
}

impl CheckpointSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            CheckpointSource::Orchestrator => "orchestrator",
            CheckpointSource::AgentContract => "agent_contract",
            CheckpointSource::StreamParser => "stream_parser",
            CheckpointSource::User => "user",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "agent_contract" => CheckpointSource::AgentContract,
            "stream_parser" => CheckpointSource::StreamParser,
            "user" => CheckpointSource::User,
            _ => CheckpointSource::Orchestrator,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointKind {
    StateChange,
    Milestone,
    ToolSummary,
    FileChanged,
    TestResult,
    BlockerRaised,
    DecisionSubmitted,
    Warning,
}

impl CheckpointKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            CheckpointKind::StateChange => "state_change",
            CheckpointKind::Milestone => "milestone",
            CheckpointKind::ToolSummary => "tool_summary",
            CheckpointKind::FileChanged => "file_changed",
            CheckpointKind::TestResult => "test_result",
            CheckpointKind::BlockerRaised => "blocker_raised",
            CheckpointKind::DecisionSubmitted => "decision_submitted",
            CheckpointKind::Warning => "warning",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "milestone" => CheckpointKind::Milestone,
            "tool_summary" => CheckpointKind::ToolSummary,
            "file_changed" => CheckpointKind::FileChanged,
            "test_result" => CheckpointKind::TestResult,
            "blocker_raised" => CheckpointKind::BlockerRaised,
            "decision_submitted" => CheckpointKind::DecisionSubmitted,
            "warning" => CheckpointKind::Warning,
            _ => CheckpointKind::StateChange,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressCheckpoint {
    pub id: i64,
    pub work_item_id: String,
    pub stage_run_id: Option<String>,
    pub source: CheckpointSource,
    pub kind: CheckpointKind,
    pub percent: Option<i32>,
    pub title: String,
    pub detail: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkItemDetail {
    pub work_item: WorkItem,
    pub repository: Option<Repository>,
    pub stage_runs: Vec<StageRun>,
    pub blockers: Vec<DecisionBlocker>,
    pub checkpoints: Vec<ProgressCheckpoint>,
    #[serde(default)]
    pub integration: Option<WorkItemIntegration>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IntegrateConflictResolution {
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub resolution: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IntegrateCheckResult {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub passed: bool,
    #[serde(default)]
    pub output_excerpt: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IntegrateBlockingIssue {
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub line: Option<i64>,
    #[serde(default)]
    pub issue: String,
    #[serde(default)]
    pub suggestion: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IntegrateHandoff {
    #[serde(default)]
    pub verdict: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub conflicts_resolved: Vec<IntegrateConflictResolution>,
    #[serde(default)]
    pub checks: Vec<IntegrateCheckResult>,
    #[serde(default)]
    pub blocking_issues: Vec<IntegrateBlockingIssue>,
    #[serde(default)]
    pub blockers: Vec<BlockerSpec>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatchActionResult {
    pub affected_ids: Vec<String>,
    pub skipped_decision_ids: Vec<String>,
    pub scheduler_paused: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatchDeleteWorkItemsRequest {
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatchDeleteResult {
    pub deleted_ids: Vec<String>,
    pub not_found_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatchArchiveWorkItemsRequest {
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatchArchiveResult {
    pub archived_ids: Vec<String>,
    pub skipped_ids: Vec<String>,
    pub not_found_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatchUnarchiveResult {
    pub unarchived_ids: Vec<String>,
    pub skipped_ids: Vec<String>,
    pub not_found_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressPayload {
    pub percent: i32,
    pub step: String,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Normalized L2 JSONL run event stored in `run_events.jsonl` and broadcast via SSE.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedRunEvent {
    pub timestamp: DateTime<Utc>,
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub percent: Option<i32>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub input_tokens: Option<i64>,
    #[serde(default)]
    pub output_tokens: Option<i64>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub raw: Option<Value>,
}

/// Global SSE event envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowBenchEvent {
    pub event_id: u64,
    pub event_type: String,
    pub work_item_id: Option<String>,
    pub stage_run_id: Option<String>,
    pub timestamp: DateTime<Utc>,
    pub payload: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationKind {
    NewIssue,
    BlockerRaised,
    TaskCompleted,
}

impl NotificationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            NotificationKind::NewIssue => "new_issue",
            NotificationKind::BlockerRaised => "blocker_raised",
            NotificationKind::TaskCompleted => "task_completed",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "blocker_raised" => NotificationKind::BlockerRaised,
            "task_completed" => NotificationKind::TaskCompleted,
            _ => NotificationKind::NewIssue,
        }
    }

    pub fn parse_opt(s: &str) -> Option<Self> {
        match s {
            "new_issue" => Some(NotificationKind::NewIssue),
            "blocker_raised" => Some(NotificationKind::BlockerRaised),
            "task_completed" => Some(NotificationKind::TaskCompleted),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationSeverity {
    #[default]
    Info,
    Warning,
    Success,
    Error,
}

impl NotificationSeverity {
    pub fn as_str(&self) -> &'static str {
        match self {
            NotificationSeverity::Info => "info",
            NotificationSeverity::Warning => "warning",
            NotificationSeverity::Success => "success",
            NotificationSeverity::Error => "error",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "warning" => NotificationSeverity::Warning,
            "success" => NotificationSeverity::Success,
            "error" => NotificationSeverity::Error,
            _ => NotificationSeverity::Info,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub id: String,
    pub kind: NotificationKind,
    pub severity: NotificationSeverity,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub work_item_id: Option<String>,
    #[serde(default)]
    pub repo_id: Option<String>,
    #[serde(default)]
    pub repo_full_name: Option<String>,
    #[serde(default)]
    pub work_item_ref: Option<String>,
    #[serde(default)]
    pub work_item_title: Option<String>,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub read_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationSettings {
    /// Master switch for system/desktop notifications.
    #[serde(default)]
    pub system_notifications_enabled: bool,
    /// Trigger system notification when polling discovers a new Issue task.
    #[serde(default = "default_true")]
    pub on_new_issue: bool,
    /// Trigger system notification when a task pauses on a decision blocker.
    #[serde(default = "default_true")]
    pub on_blocker: bool,
    /// Trigger system notification when a task completes processing.
    #[serde(default = "default_true")]
    pub on_completed: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            system_notifications_enabled: false,
            on_new_issue: true,
            on_blocker: true,
            on_completed: true,
        }
    }
}

impl NotificationSettings {
    pub fn should_send_system_notification(&self, kind: NotificationKind) -> bool {
        if !self.system_notifications_enabled {
            return false;
        }
        match kind {
            NotificationKind::NewIssue => self.on_new_issue,
            NotificationKind::BlockerRaised => self.on_blocker,
            NotificationKind::TaskCompleted => self.on_completed,
        }
    }
}

// --- Structured Stage Handoff Schemas ---

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalysisHandoff {
    #[serde(default)]
    pub decision: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub priority: String,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub root_cause: String,
    #[serde(default)]
    pub affected_files: Vec<String>,
    #[serde(default)]
    pub reproduction_steps: Vec<String>,
    #[serde(default)]
    pub risks_and_edge_cases: Vec<String>,
    #[serde(default)]
    pub recommended_approach: String,
    /// What to forward when `decision` is `out_of_scope`.
    #[serde(
        default,
        deserialize_with = "deserialize_external_assist",
        skip_serializing_if = "Option::is_none"
    )]
    pub external_handling: Option<ExternalAssist>,
    #[serde(default)]
    pub blockers: Vec<BlockerSpec>,
}

/// `AnalysisHandoff::decision` for problems that need no change in this repository.
pub const DECISION_OUT_OF_SCOPE: &str = "out_of_scope";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileChangePlan {
    pub path: String,
    pub action: String,
    pub purpose: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TestPlanCase {
    pub case_name: String,
    #[serde(default)]
    pub test_file: String,
    #[serde(default)]
    pub expected: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlanHandoff {
    #[serde(default)]
    pub plan_summary: String,
    #[serde(default)]
    pub file_changes: Vec<FileChangePlan>,
    #[serde(default)]
    pub test_plan: Vec<TestPlanCase>,
    #[serde(default)]
    pub verification_commands: Vec<String>,
    #[serde(default)]
    pub rollback_and_risk_notes: Vec<String>,
    #[serde(default)]
    pub blockers: Vec<BlockerSpec>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CommandExecutionRecord {
    pub command: String,
    #[serde(default)]
    pub exit_code: i32,
    #[serde(default)]
    pub summary: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManualVerificationStep {
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub expected: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImplementHandoff {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub summary: String,
    /// Short summary of the whole fix for people; missing from runs before it was introduced.
    #[serde(default)]
    pub fix_summary: Option<String>,
    /// What a person does to confirm the fix; missing from runs before it was introduced.
    #[serde(default)]
    pub manual_verification_steps: Vec<ManualVerificationStep>,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub tests_added_or_updated: Vec<String>,
    #[serde(default)]
    pub commands_executed: Vec<CommandExecutionRecord>,
    #[serde(default)]
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub notes_for_reviewer: String,
    #[serde(default)]
    pub blockers: Vec<BlockerSpec>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VerifyCheck {
    pub name: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub passed: bool,
    #[serde(default)]
    pub output_excerpt: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BlockingReviewIssue {
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub line: Option<i64>,
    pub issue: String,
    #[serde(default)]
    pub suggestion: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DraftPr {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body_markdown: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VerifyHandoff {
    #[serde(default)]
    pub verdict: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub checks: Vec<VerifyCheck>,
    #[serde(default)]
    pub blocking_issues: Vec<BlockingReviewIssue>,
    #[serde(default)]
    pub non_blocking_notes: Vec<String>,
    #[serde(default)]
    pub draft_pr: Option<DraftPr>,
    #[serde(default)]
    pub draft_issue_reply_markdown: Option<String>,
    #[serde(default)]
    pub blockers: Vec<BlockerSpec>,
}

/// Computes weighted overall progress (0..=100) across Preparing (5%) and enabled pipeline stages.
pub fn compute_overall_progress(
    pipeline: &PipelineConfig,
    preparing_done: bool,
    completed_stages: &[StageKind],
    current_stage: Option<StageKind>,
    current_stage_progress: i32,
) -> i32 {
    if current_stage == Some(StageKind::Integrate) {
        let p = current_stage_progress.clamp(0, 100) as f64;
        return (90.0 + p * 0.10).round().clamp(90.0, 100.0) as i32;
    }

    let prep_weight = 5.0;
    let enabled = pipeline.enabled_stages();
    let stage_weights_sum: f64 = enabled.iter().map(|s| s.default_weight()).sum();
    let total_weight = prep_weight + stage_weights_sum;
    if total_weight <= 0.0 {
        return 0;
    }

    let mut accrued = 0.0;
    if preparing_done {
        accrued += prep_weight;
    } else if current_stage.is_none() {
        accrued += prep_weight * (current_stage_progress.clamp(0, 100) as f64 / 100.0);
    }

    for stage in &enabled {
        if completed_stages.contains(stage) {
            accrued += stage.default_weight();
        } else if current_stage == Some(*stage) {
            accrued +=
                stage.default_weight() * (current_stage_progress.clamp(0, 100) as f64 / 100.0);
        }
    }

    ((accrued / total_weight) * 100.0).round().clamp(0.0, 100.0) as i32
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneralSettings {
    #[serde(default = "default_max_concurrency")]
    pub max_concurrency: usize,
    #[serde(default)]
    pub github_pat: Option<String>,
    #[serde(default)]
    pub webhook_secret: Option<String>,
    #[serde(default)]
    pub agent_binary_overrides: HashMap<String, String>,
    #[serde(default = "default_worktree_retention_days")]
    pub worktree_retention_days: u32,
    #[serde(default)]
    pub agent_proxy: ProxyConfig,
    /// Per-Agent proxy overrides keyed by Agent ID (`claude`, `codex`, `agy`, `opencode`, `custom:...`).
    #[serde(default)]
    pub agent_proxy_overrides: HashMap<String, ProxyConfig>,
    /// System notification preferences.
    #[serde(default)]
    pub notifications: NotificationSettings,
    /// Global default git commit convention instructions applied when a repository does not
    /// define its own commit conventions.
    #[serde(default)]
    pub default_commit_conventions: Option<String>,
    /// Longest fix summary Agents may write and the console shows. An English word or a path
    /// counts as one character.
    #[serde(default = "default_fix_summary_limit")]
    pub fix_summary_limit: u32,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            max_concurrency: default_max_concurrency(),
            github_pat: None,
            webhook_secret: None,
            agent_binary_overrides: HashMap::new(),
            worktree_retention_days: default_worktree_retention_days(),
            agent_proxy: ProxyConfig::default(),
            agent_proxy_overrides: HashMap::new(),
            notifications: NotificationSettings::default(),
            default_commit_conventions: None,
            fix_summary_limit: default_fix_summary_limit(),
        }
    }
}

impl GeneralSettings {
    /// Resolves the effective proxy for a specific Agent:
    /// per-Agent override (`agent_proxy_overrides`) > global default (`agent_proxy`).
    pub fn effective_proxy_for_agent(&self, agent: &AgentKind) -> &ProxyConfig {
        self.agent_proxy_overrides
            .get(&agent.as_db_str())
            .unwrap_or(&self.agent_proxy)
    }

    pub fn validate_proxies(&self) -> Result<(), String> {
        self.agent_proxy
            .validate()
            .map_err(|e| format!("全局默认代理配置无效: {e}"))?;
        for (agent_id, cfg) in &self.agent_proxy_overrides {
            cfg.validate()
                .map_err(|e| format!("Agent '{agent_id}' 代理配置无效: {e}"))?;
        }
        Ok(())
    }
}

fn default_max_concurrency() -> usize {
    3
}

pub(crate) fn default_fix_summary_limit() -> u32 {
    100
}

fn default_worktree_retention_days() -> u32 {
    14
}
