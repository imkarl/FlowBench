import { isProblemWorkItem, isSheetWorkItem, type StageKind, type WorkItem } from '../types';
import { ACTIVE_STATUSES, resolveStages, STAGES, type ActiveStatus } from './workItem';

/** Filters and sorting of the 进行中 tab. All of it lives in the URL, so every value is a string. */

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

/** Inclusive local dates as `YYYY-MM-DD`; an empty bound is open. */
export interface DateRange {
  from: string;
  to: string;
}

export interface ActiveTaskFilters {
  status: ActiveStatus | null;
  source: TaskSource | null;
  stage: CompletedStage | null;
  date: DatePreset | DateRange | null;
}

export interface ActiveTaskSort {
  key: TaskSortKey;
  order: SortOrder;
}

/** URL parameters that hold a filter; `status` is shared with the 已结束 tab. */
export const FILTER_PARAMS = ['status', 'source', 'stage', 'date'] as const;

export function parseActiveFilters(params: URLSearchParams): ActiveTaskFilters {
  const [status, source, stage, date] = FILTER_PARAMS.map((key) => params.get(key));
  return {
    status: ACTIVE_STATUSES.find((id) => id === status) ?? null,
    source: TASK_SOURCES.find(({ id }) => id === source)?.id ?? null,
    stage: COMPLETED_STAGES.find(({ id }) => id === stage)?.id ?? null,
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

/** `null` keeps the order of the server: running tasks first, then the latest updates. */
export function parseActiveSort(params: URLSearchParams): ActiveTaskSort | null {
  const sort = TASK_SORTS.find(({ id }) => id === params.get('sort'));
  if (!sort) return null;
  const order = params.get('order');
  return { key: sort.id, order: order === 'asc' || order === 'desc' ? order : sort.defaultOrder };
}

export function hasActiveFilters({ status, source, stage, date }: ActiveTaskFilters): boolean {
  // A custom range without any date yet restricts nothing.
  const byDate = typeof date === 'string' || Boolean(date?.from || date?.to);
  return Boolean(status || source || stage) || byDate;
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

export function filterActiveTasks(
  items: WorkItem[],
  { status, source, stage, date }: ActiveTaskFilters,
  now = new Date(),
): WorkItem[] {
  const [start, end] = date ? dateBounds(date, now) : [-Infinity, Infinity];
  return items.filter((item) => {
    if (status && item.status !== status) return false;
    if (source && taskSource(item) !== source) return false;
    if (stage && completedStage(item) !== stage) return false;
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

export function sortActiveTasks(items: WorkItem[], sort: ActiveTaskSort | null): WorkItem[] {
  if (!sort) return items;
  const direction = sort.order === 'asc' ? 1 : -1;
  // Ties go by newest first, not by the server order, which changes with every progress update.
  return [...items].sort(
    (a, b) =>
      direction * COMPARE[sort.key](a, b) || COMPARE.created(b, a) || a.id.localeCompare(b.id),
  );
}
