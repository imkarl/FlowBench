import {
  isProblemWorkItem,
  isSheetWorkItem,
  type StageKind,
  type WorkItem,
  type WorkItemStatus,
} from '../types';
import {
  ACTIVE_STATUSES,
  ATTENTION_STATUSES,
  DONE_STATUSES,
  resolveStages,
  STAGES,
} from './workItem';
import { hasUncleanedWorkspace } from './workspace';

/** Filters and sorting of the task lists. All of it lives in the URL, so every value is a string. */

export type TaskSource = 'issue' | 'problem' | 'sheet';
/** Last stage that is done; `none` while the first one is still ahead or running. */
export type CompletedStage = 'none' | StageKind;
export type DatePreset = 'today' | '7d' | '30d';

export const TASK_SOURCES: Array<{ id: TaskSource; label: string }> = [
  { id: 'issue', label: 'GitHub Issue' },
  { id: 'problem', label: '问题描述' },
  { id: 'sheet', label: '飞书表格' },
];

/** An active task is at most in its integration, never past it. */
export const COMPLETED_STAGES: Array<{ id: CompletedStage; label: string }> = [
  { id: 'none', label: '尚无完成阶段' },
  ...STAGES.filter((s) => s.key !== 'integrate').map((s) => ({
    id: s.key,
    label: `已完成${s.label}`,
  })),
];

export const DATE_PRESETS: Array<{ id: DatePreset; label: string; days: number }> = [
  { id: 'today', label: '今天添加', days: 1 },
  { id: '7d', label: '近 7 天添加', days: 7 },
  { id: '30d', label: '近 30 天添加', days: 30 },
];

export type TaskSortKey = 'created' | 'updated' | 'status' | 'stage' | 'title';
export type SortOrder = 'asc' | 'desc';

export const TASK_SORTS: Array<{ id: TaskSortKey; label: string; defaultOrder: SortOrder }> = [
  { id: 'created', label: '按添加时间', defaultOrder: 'desc' },
  { id: 'updated', label: '按更新时间', defaultOrder: 'desc' },
  { id: 'status', label: '按状态', defaultOrder: 'asc' },
  { id: 'stage', label: '按完成阶段', defaultOrder: 'desc' },
  { id: 'title', label: '按问题标题', defaultOrder: 'asc' },
];

/** URL parameters that hold a filter. */
export const FILTER_PARAMS = ['status', 'source', 'repo', 'stage', 'workspace', 'date'] as const;
type FilterParam = (typeof FILTER_PARAMS)[number];

/** The only value of the `workspace` parameter. */
export const UNCLEANED = 'uncleaned';

/** What one task list offers. */
export interface TaskListConfig {
  label: string;
  statuses: readonly WorkItemStatus[];
  /**
   * `counted-select` adds the number of tasks to every status, for lists where it rarely changes.
   * `chips` are on their own, and left out while all tasks have the same status.
   */
  statusControl: 'select' | 'counted-select' | 'chips';
  /** Filters besides the status. */
  filters: ReadonlyArray<Exclude<FilterParam, 'status'>>;
  sorts: readonly TaskSortKey[];
}

export const TASK_LISTS = {
  // Short and meant to be emptied: the statuses only separate the kinds of work to do.
  attention: {
    label: '待处理',
    statuses: ATTENTION_STATUSES,
    statusControl: 'chips',
    filters: [],
    sorts: [],
  },
  active: {
    label: '进行中',
    statuses: ACTIVE_STATUSES,
    statusControl: 'select',
    filters: ['source', 'repo', 'stage', 'date'],
    sorts: ['created', 'updated', 'status', 'stage', 'title'],
  },
  done: {
    label: '已结束',
    statuses: DONE_STATUSES,
    statusControl: 'counted-select',
    filters: ['source', 'repo', 'workspace', 'date'],
    sorts: ['created', 'updated', 'title'],
  },
  archived: {
    label: '已归档',
    // Only these can be archived, see `canArchiveWorkItem`.
    statuses: ['completed', 'delivered'],
    statusControl: 'counted-select',
    filters: ['source', 'repo', 'date'],
    sorts: ['created', 'updated', 'title'],
  },
} as const satisfies Record<string, TaskListConfig>;

/** `null` for the lists without filters and sorting. */
export function taskListConfig(view: string): TaskListConfig | null {
  return Object.hasOwn(TASK_LISTS, view) ? TASK_LISTS[view as keyof typeof TASK_LISTS] : null;
}

/** Inclusive local dates as `YYYY-MM-DD`; an empty bound is open. */
export interface DateRange {
  from: string;
  to: string;
}

export interface TaskFilters {
  status: WorkItemStatus | null;
  source: TaskSource | null;
  /** Repository id. */
  repo: string | null;
  stage: CompletedStage | null;
  /** Only tasks whose workspace still has something to clean up. */
  uncleaned: boolean;
  date: DatePreset | DateRange | null;
}

export interface TaskSort {
  key: TaskSortKey;
  order: SortOrder;
}

const NO_FILTERS: TaskFilters = {
  status: null,
  source: null,
  repo: null,
  stage: null,
  uncleaned: false,
  date: null,
};

/** Values the list does not offer are ignored, so no filter applies without being visible. */
export function parseTaskFilters(
  params: URLSearchParams,
  list: TaskListConfig | null,
  repoIds: readonly string[] = [],
): TaskFilters {
  if (!list) return NO_FILTERS;
  const [source, repo, stage, workspace, date] = (
    ['source', 'repo', 'stage', 'workspace', 'date'] as const
  ).map((key) => (list.filters.includes(key) ? params.get(key) : null));
  return {
    status: list.statuses.find((id) => id === params.get('status')) ?? null,
    source: TASK_SOURCES.find(({ id }) => id === source)?.id ?? null,
    repo: repoIds.find((id) => id === repo) ?? null,
    stage: COMPLETED_STAGES.find(({ id }) => id === stage)?.id ?? null,
    uncleaned: workspace === UNCLEANED,
    date: DATE_PRESETS.find(({ id }) => id === date)?.id ?? parseDateRange(date),
  };
}

function parseDateRange(raw: string | null): DateRange | null {
  const parts = raw?.split('..');
  if (parts?.length !== 2) return null;
  const [from, to] = parts.map((day) => (startOfDay(day) === null ? '' : day));
  return { from, to };
}

export function formatDateRange({ from, to }: DateRange): string {
  return `${from}..${to}`;
}

/** `null` keeps the order of the server, also when the list does not offer the sorting. */
export function parseTaskSort(
  params: URLSearchParams,
  list: TaskListConfig | null,
): TaskSort | null {
  const sort = TASK_SORTS.find(({ id }) => id === params.get('sort'));
  if (!sort || !list?.sorts.includes(sort.id)) return null;
  const order = params.get('order');
  return { key: sort.id, order: order === 'asc' || order === 'desc' ? order : sort.defaultOrder };
}

export function hasFilters(filters: TaskFilters): boolean {
  const { status, source, repo, stage, uncleaned, date } = filters;
  // A custom range without any date yet restricts nothing.
  const byDate = typeof date === 'string' || Boolean(date?.from || date?.to);
  return Boolean(status || source || repo || stage) || uncleaned || byDate;
}

/** Follows the labels of the source badge. */
export function taskSource(item: Pick<WorkItem, 'source_kind' | 'html_url'>): TaskSource {
  if (isSheetWorkItem(item)) return 'sheet';
  return isProblemWorkItem(item) ? 'problem' : 'issue';
}

/** Agrees with the progress segments of the row. */
export function completedStage(
  item: Pick<WorkItem, 'status' | 'current_stage'>,
): CompletedStage {
  const done = resolveStages(item.status, item.current_stage).filter((s) => s.state === 'done');
  return done.at(-1)?.key ?? 'none';
}

/** Local midnight that starts `day`, moved by whole days; `null` when `day` is not a date. */
function startOfDay(day: string, offset = 0): number | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day);
  if (!match || Number.isNaN(Date.parse(day))) return null;
  return new Date(Number(match[1]), Number(match[2]) - 1, Number(match[3]) + offset).getTime();
}

/** Start (inclusive) and end (exclusive) in epoch milliseconds. */
function dateBounds(date: DatePreset | DateRange, now: Date): [number, number] {
  if (typeof date === 'object') {
    return [startOfDay(date.from) ?? -Infinity, startOfDay(date.to, 1) ?? Infinity];
  }
  const days = DATE_PRESETS.find(({ id }) => id === date)?.days ?? 1;
  const start = new Date(now.getFullYear(), now.getMonth(), now.getDate() - days + 1);
  return [start.getTime(), Infinity];
}

export function filterTasks(
  items: WorkItem[],
  { status, source, repo, stage, uncleaned, date }: TaskFilters,
  now = new Date(),
): WorkItem[] {
  const [start, end] = date ? dateBounds(date, now) : [-Infinity, Infinity];
  return items.filter((item) => {
    if (status && item.status !== status) return false;
    if (source && taskSource(item) !== source) return false;
    if (repo && item.repo_id !== repo) return false;
    if (stage && completedStage(item) !== stage) return false;
    if (uncleaned && !hasUncleanedWorkspace(item)) return false;
    if (!date) return true;
    const created = Date.parse(item.created_at);
    return created >= start && created < end;
  });
}

const TITLE_COLLATOR = new Intl.Collator('zh-CN', { numeric: true });

const COMPARE: Record<TaskSortKey, (a: WorkItem, b: WorkItem) => number> = {
  created: (a, b) => Date.parse(a.created_at) - Date.parse(b.created_at),
  updated: (a, b) => Date.parse(a.updated_at) - Date.parse(b.updated_at),
  status: (a, b) => statusRank(a) - statusRank(b),
  stage: (a, b) => stageRank(a) - stageRank(b),
  title: (a, b) => TITLE_COLLATOR.compare(a.title, b.title),
};

function statusRank(item: WorkItem): number {
  return (ACTIVE_STATUSES as readonly string[]).indexOf(item.status);
}

function stageRank(item: WorkItem): number {
  const stage = completedStage(item);
  return COMPLETED_STAGES.findIndex(({ id }) => id === stage);
}

export function sortTasks(items: WorkItem[], sort: TaskSort | null): WorkItem[] {
  if (!sort) return items;
  const direction = sort.order === 'asc' ? 1 : -1;
  // Ties go by newest first, not by the server order, which changes with every progress update.
  return [...items].sort(
    (a, b) =>
      direction * COMPARE[sort.key](a, b) || COMPARE.created(b, a) || a.id.localeCompare(b.id),
  );
}
