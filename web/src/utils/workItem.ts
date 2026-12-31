import {
  Ban,
  CheckCircle2,
  Circle,
  CircleAlert,
  CircleX,
  Clock,
  Eye,
  Forward,
  LoaderCircle,
  PauseCircle,
  type LucideIcon,
} from 'lucide-react';
import type { StageKind, StageRun, StageTiming, WorkItem, WorkItemStatus } from '../types';

export type Tone = 'accent' | 'warn' | 'ok' | 'danger' | 'neutral';

export const TONE_TEXT: Record<Tone, string> = {
  accent: 'text-accent',
  warn: 'text-warn',
  ok: 'text-ok',
  danger: 'text-danger',
  neutral: 'text-muted',
};

export const STATUS_META: Record<
  WorkItemStatus,
  { label: string; tone: Tone; icon: LucideIcon; spin?: boolean }
> = {
  queued: { label: '排队中', tone: 'neutral', icon: Circle },
  preparing: { label: '准备环境', tone: 'accent', icon: LoaderCircle, spin: true },
  analyzing: { label: '分析中', tone: 'accent', icon: LoaderCircle, spin: true },
  planning: { label: '规划中', tone: 'accent', icon: LoaderCircle, spin: true },
  implementing: { label: '编码中', tone: 'accent', icon: LoaderCircle, spin: true },
  verifying: { label: '验证中', tone: 'accent', icon: LoaderCircle, spin: true },
  integrating: { label: '合入中', tone: 'accent', icon: LoaderCircle, spin: true },
  paused_for_decision: { label: '待决策', tone: 'warn', icon: CircleAlert },
  awaiting_approval: { label: '待审批', tone: 'ok', icon: Eye },
  failed: { label: '失败', tone: 'danger', icon: CircleX },
  paused_by_user: { label: '已暂停', tone: 'neutral', icon: PauseCircle },
  waiting_external: { label: '等待回复', tone: 'neutral', icon: Clock },
  waiting_quota: { label: '等待限额', tone: 'warn', icon: Clock },
  delivered: { label: '已交付', tone: 'neutral', icon: CheckCircle2 },
  completed: { label: '已完成', tone: 'neutral', icon: CheckCircle2 },
  cancelled: { label: '已取消', tone: 'neutral', icon: Ban },
  external_handling: { label: '需外部处理', tone: 'warn', icon: Forward },
  handed_over: { label: '已转交', tone: 'neutral', icon: CheckCircle2 },
};

export type WorkItemGroup = 'attention' | 'active' | 'shelved' | 'done';

/** Display order: what needs the user comes first, what is finished comes last. */
export const WORK_ITEM_GROUPS: Array<{ id: WorkItemGroup; label: string }> = [
  { id: 'attention', label: '待处理' },
  { id: 'active', label: '进行中' },
  { id: 'shelved', label: '已搁置' },
  { id: 'done', label: '已结束' },
];

/** Statuses of the `attention` group. */
export const ATTENTION_STATUSES = [
  'paused_for_decision',
  'awaiting_approval',
  'failed',
] as const satisfies readonly WorkItemStatus[];

export const DONE_STATUSES = [
  'completed',
  'delivered',
  'handed_over',
  'cancelled',
] as const satisfies readonly WorkItemStatus[];

const RUNNING: WorkItemStatus[] = [
  'preparing',
  'analyzing',
  'planning',
  'implementing',
  'verifying',
  'integrating',
];

/** Statuses of the `active` group, in the order a task goes through them. */
export const ACTIVE_STATUSES = [
  'queued',
  'preparing',
  'analyzing',
  'planning',
  'implementing',
  'verifying',
  'integrating',
  'waiting_quota',
] as const satisfies readonly WorkItemStatus[];

export function groupOf(status: WorkItemStatus): WorkItemGroup {
  switch (status) {
    case 'paused_for_decision':
    case 'awaiting_approval':
    case 'failed':
      return 'attention';
    case 'paused_by_user':
    case 'waiting_external':
    case 'external_handling':
      return 'shelved';
    case 'delivered':
    case 'completed':
    case 'cancelled':
    case 'handed_over':
      return 'done';
    default:
      return 'active';
  }
}

export function isRunning(status: WorkItemStatus): boolean {
  return RUNNING.includes(status);
}

export function canPause(status: WorkItemStatus): boolean {
  return status === 'queued' || status === 'waiting_quota' || isRunning(status);
}

export function canResume(status: WorkItemStatus): boolean {
  return status === 'paused_by_user' || status === 'waiting_external' || status === 'waiting_quota';
}

export function canCancel(status: WorkItemStatus): boolean {
  return ![...DONE_STATUSES, 'failed'].includes(status);
}

export function canRetry(status: WorkItemStatus): boolean {
  return ['failed', 'cancelled', 'external_handling', 'handed_over'].includes(status);
}

export function workItemPath(id: string): string {
  return `/work-items/${encodeURIComponent(id)}`;
}

export const STAGES: Array<{ key: StageKind; label: string; short: string }> = [
  { key: 'analysis', label: '分诊分析', short: '分析' },
  { key: 'plan', label: '修复规划', short: '规划' },
  { key: 'implement', label: '编码实现', short: '实现' },
  { key: 'verify', label: '验证审查', short: '验证' },
  { key: 'integrate', label: '合入校验', short: '合入' },
];

export function stageLabel(stage: string): string {
  return STAGES.find((s) => s.key === stage)?.label ?? stage;
}

export type StageState =
  | 'done'
  | 'blocked'
  | 'failed'
  | 'running'
  | 'paused'
  | 'cancelled'
  | 'pending';

/** Resolves every stage's state, from its latest run when known and from the item status otherwise. */
export function resolveStages(
  status: WorkItemStatus,
  currentStage?: string | null,
  stageRuns: StageRun[] = [],
): Array<{ key: StageKind; label: string; short: string; state: StageState }> {
  // Integration only appears once it is relevant; most items never reach it.
  const showIntegrate =
    status === 'integrating' ||
    currentStage === 'integrate' ||
    stageRuns.some((r) => r.stage === 'integrate');
  const stages = showIntegrate ? STAGES : STAGES.filter((s) => s.key !== 'integrate');
  const currentIdx = stages.findIndex((s) => s.key === currentStage);

  const stateFor = (stage: StageKind, idx: number): StageState => {
    const latest = stageRuns.filter((r) => r.stage === stage).at(-1);
    if (latest) {
      switch (latest.status) {
        case 'succeeded':
          return 'done';
        case 'running':
          return 'running';
        case 'paused_with_blockers':
          if (status === 'external_handling' || status === 'handed_over') return 'done';
          return status === 'waiting_external' ? 'paused' : 'blocked';
        case 'interrupted':
          return currentStage === stage && status === 'queued' ? 'pending' : 'paused';
        case 'paused':
          return 'paused';
        case 'failed':
        case 'timed_out':
          return latest.rate_limited && currentStage === stage && status === 'waiting_quota'
            ? 'paused'
            : 'failed';
        case 'cancelled':
          return 'cancelled';
      }
    }
    if (status === 'completed' || status === 'delivered' || status === 'awaiting_approval') {
      return 'done';
    }
    if (status === 'integrating' && stage !== 'integrate') return 'done';
    if (currentStage === stage) {
      switch (status) {
        case 'external_handling':
        case 'handed_over':
          return 'done';
        case 'paused_for_decision':
          return 'blocked';
        case 'paused_by_user':
        case 'waiting_external':
        case 'waiting_quota':
          return 'paused';
        case 'cancelled':
          return 'cancelled';
        case 'failed':
          return 'failed';
        case 'queued':
          return 'pending';
        default:
          return 'running';
      }
    }
    return currentIdx > idx ? 'done' : 'pending';
  };

  return stages.map((s, idx) => ({ ...s, state: stateFor(s.key, idx) }));
}

export function agentName(agent: StageRun['agent_kind']): string {
  return typeof agent === 'string' ? agent : agent.custom;
}

export function formatTokens(item: Pick<WorkItem, 'total_input_tokens' | 'total_output_tokens'>) {
  const total = item.total_input_tokens + item.total_output_tokens;
  if (total < 1000) return `${total}`;
  if (total < 1_000_000) return `${(total / 1000).toFixed(1)}k`;
  return `${(total / 1_000_000).toFixed(2)}M`;
}

export function formatDuration(startIso: string, endIso?: string | null): string {
  const start = Date.parse(startIso);
  const end = endIso ? Date.parse(endIso) : Date.now();
  if (Number.isNaN(start) || Number.isNaN(end)) return '';
  return formatMs(end - start);
}

/** Total time in a stage, counting the run in progress up to now. */
export function formatStageTiming(timing: StageTiming): string {
  const running = timing.running_since ? Date.now() - Date.parse(timing.running_since) : 0;
  const total = formatMs(timing.finished_ms + Math.max(0, running));
  return timing.runs > 1 ? `${total}（共 ${timing.runs} 次）` : total;
}

function formatMs(ms: number): string {
  const secs = Math.max(0, Math.round(ms / 1000));
  if (secs < 60) return `${secs} 秒`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins} 分 ${secs % 60} 秒`;
  return `${Math.floor(mins / 60)} 小时 ${mins % 60} 分`;
}

export function decisionHeading(openCount: number): string {
  return openCount > 1 ? `有 ${openCount} 个问题需要你决定` : '有一个问题需要你决定';
}
