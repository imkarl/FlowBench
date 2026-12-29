import type {
  AgentKind,
  BlockerPolicy,
  IntegrationPolicy,
  ModelCatalogItem,
  PipelineConfig,
  PipelineStageConfig,
  ThinkingLevel,
  WorktreeBootstrapConfig,
} from '../types';

/** A pipeline config whose optional sections are all filled in, as the editor needs it. */
export type PipelineDraft = PipelineConfig & {
  integrate: PipelineStageConfig;
  integration_policy: IntegrationPolicy;
  blocker_policy: BlockerPolicy;
  worktree_bootstrap: WorktreeBootstrapConfig;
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
};

/** Fills in sections that configs saved by older versions do not have. */
export function toPipelineDraft(source: PipelineConfig): PipelineDraft {
  const bootstrap = source.worktree_bootstrap;
  return {
    ...source,
    integrate: source.integrate ?? DEFAULT_INTEGRATE_STAGE,
    integration_policy: {
      auto_mode: source.integration_policy?.auto_mode ?? 'manual',
      auto_push_default_branch: source.integration_policy?.auto_push_default_branch ?? false,
      auto_cleanup_after_merge: source.integration_policy?.auto_cleanup_after_merge ?? true,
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
