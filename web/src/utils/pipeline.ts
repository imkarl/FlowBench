import type {
  AgentCatalogEntry,
  AgentKind,
  BlockerPolicy,
  IntegrationPolicy,
  ModelCatalogItem,
  PipelineConfig,
  PipelineStageConfig,
  StageAgentSpec,
  ThinkingLevel,
  WorktreeBootstrapConfig,
} from '../types';

/** A pipeline config whose optional sections are all filled in, as the editor needs it. */
export type PipelineDraft = PipelineConfig & {
  integrate: PipelineStageConfig;
  integration_policy: IntegrationPolicy;
  blocker_policy: BlockerPolicy;
  worktree_bootstrap: WorktreeBootstrapConfig;
  import_enrich_fallbacks: StageAgentSpec[];
};

const DEFAULT_INTEGRATE_STAGE: PipelineStageConfig = {
  enabled: true,
  require_approval_gate: false,
  prompt_override: null,
  spec: {
    agent: 'claude',
    binary_override: null,
    model: 'claude-opus-5-6',
    thinking_level: 'high',
    permission_mode: 'workspace_write',
    session_strategy: 'fresh',
    timeout_secs: 1200,
    max_budget_usd: null,
    extra_args: [],
    custom_command_template: null,
  },
  fallback_specs: [],
};

function normalizeStage(stage: PipelineStageConfig): PipelineStageConfig {
  return {
    ...stage,
    fallback_specs: stage.fallback_specs ?? [],
  };
}

/** Fills in sections that configs saved by older versions do not have. */
export function toPipelineDraft(source: PipelineConfig): PipelineDraft {
  const bootstrap = source.worktree_bootstrap;
  return {
    ...source,
    analysis: normalizeStage(source.analysis),
    plan: normalizeStage(source.plan),
    implement: normalizeStage(source.implement),
    verify: normalizeStage(source.verify),
    integrate: normalizeStage(source.integrate ?? DEFAULT_INTEGRATE_STAGE),
    import_enrich_fallbacks: source.import_enrich_fallbacks ?? [],
    integration_policy: {
      auto_mode: source.integration_policy?.auto_mode ?? 'manual',
      auto_push_default_branch: source.integration_policy?.auto_push_default_branch ?? false,
      auto_cleanup_after_merge: source.integration_policy?.auto_cleanup_after_merge ?? true,
      squash_commits: source.integration_policy?.squash_commits ?? true,
    },
    blocker_policy: {
      auto_resolve_low_risk: source.blocker_policy?.auto_resolve_low_risk ?? false,
    },
    worktree_bootstrap: {
      auto_hydrate: bootstrap?.auto_hydrate ?? true,
      respect_worktreeinclude: bootstrap?.respect_worktreeinclude ?? true,
      sync_rules: (bootstrap?.sync_rules ?? []).map((r) => ({
        path: r.path,
        mode: r.mode ?? 'copy_cow',
      })),
      exclude_names: bootstrap?.exclude_names ?? [],
    },
  };
}

/** Drops sync rules left empty in the editor. */
export function toPipelinePayload(draft: PipelineDraft): PipelineConfig {
  return {
    ...draft,
    worktree_bootstrap: {
      ...draft.worktree_bootstrap,
      sync_rules: draft.worktree_bootstrap.sync_rules
        .map((r) => ({ path: r.path.trim(), mode: r.mode }))
        .filter((r) => r.path.length > 0),
    },
  };
}

const ALL_EFFORTS: ThinkingLevel[] = ['none', 'low', 'medium', 'high', 'xhigh', 'max'];

export const AGENT_OPTIONS = [
  { id: 'claude', label: 'Claude Code' },
  { id: 'codex', label: 'Codex' },
  { id: 'agy', label: 'Antigravity' },
  { id: 'opencode', label: 'OpenCode' },
  { id: 'custom', label: '自定义 CLI' },
];

export function agentId(agent: AgentKind): string {
  return typeof agent === 'string' ? agent : 'custom';
}

/** Thinking levels the model accepts besides `default`. */
export function allowedEfforts(agent: string, model?: ModelCatalogItem): ThinkingLevel[] {
  if (!model) return ALL_EFFORTS;
  if (model.supported_efforts.length > 0) return model.supported_efforts as ThinkingLevel[];
  // An empty list means "no separate levels" for agy, but only "unknown" for the other agents.
  return agent === 'agy' ? [] : ALL_EFFORTS;
}

/** Keeps the level when the model supports it, otherwise falls back to the model's highest one. */
export function clampThinking(
  level: ThinkingLevel,
  agent: string,
  model?: ModelCatalogItem,
): ThinkingLevel {
  if (level === 'default') return level;
  const allowed = allowedEfforts(agent, model);
  return allowed.includes(level) ? level : (allowed.at(-1) ?? 'default');
}

export function agentLabel(agent: AgentKind): string {
  const id = agentId(agent);
  if (typeof agent === 'object') return `自定义 (${agent.custom})`;
  return AGENT_OPTIONS.find((o) => o.id === id)?.label ?? id;
}

/** Picks a sensible next fallback Agent not yet present in `existing`, preferring installed ones. */
export function buildNextFallbackSpec(
  existing: StageAgentSpec[],
  agents: AgentCatalogEntry[],
  base: StageAgentSpec,
): StageAgentSpec {
  const used = new Set(existing.map((s) => agentId(s.agent)));
  const builtinOrder: Array<Exclude<AgentKind, object>> = ['claude', 'codex', 'agy', 'opencode'];
  const preferred =
    builtinOrder.find((id) => !used.has(id) && agents.some((a) => a.id === id && a.available)) ??
    builtinOrder.find((id) => !used.has(id)) ??
    builtinOrder.find((id) => agents.some((a) => a.id === id && a.available)) ??
    'agy';
  const catalog = agents.find((a) => a.id === preferred);
  const defaultModel = catalog?.default_model ?? null;
  const entry = catalog?.model_entries?.find((m) => m.id === defaultModel);
  return {
    agent: preferred,
    binary_override: null,
    model: defaultModel,
    thinking_level:
      preferred === 'opencode' ? 'default' : clampThinking(base.thinking_level, preferred, entry),
    permission_mode: base.permission_mode,
    session_strategy: base.session_strategy,
    timeout_secs: base.timeout_secs,
    max_budget_usd: null,
    extra_args: [],
    custom_command_template: null,
  };
}

/** Formats an RFC3339 reset timestamp into local time plus remaining wait duration. */
export function formatResetTime(iso?: string | null): string {
  if (!iso) return '稍后';
  const ts = Date.parse(iso);
  if (Number.isNaN(ts)) return iso;
  const d = new Date(ts);
  const now = new Date();
  const sameDay =
    d.getFullYear() === now.getFullYear() &&
    d.getMonth() === now.getMonth() &&
    d.getDate() === now.getDate();
  const clock = d.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false });
  const datePart = sameDay
    ? clock
    : `${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')} ${clock}`;
  const diffMins = Math.ceil((ts - Date.now()) / 60_000);
  if (diffMins <= 0) return `${datePart}（即将恢复）`;
  if (diffMins < 60) return `${datePart}（约 ${diffMins} 分钟后）`;
  const h = Math.floor(diffMins / 60);
  const m = diffMins % 60;
  return `${datePart}（约 ${h} 小时${m > 0 ? ` ${m} 分` : ''}后）`;
}
