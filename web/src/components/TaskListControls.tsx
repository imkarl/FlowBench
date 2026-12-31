import { useLayoutEffect, useRef, useState } from 'react';
import { ArrowDown, ArrowUp } from 'lucide-react';
import type { WorkItem, WorkItemStatus } from '../types';
import {
  COMPLETED_STAGES,
  DATE_PRESETS,
  formatDateRange,
  hasFilters,
  TASK_SORTS,
  TASK_SOURCES,
  UNCLEANED,
  type DateRange,
  type TaskFilters,
  type TaskListConfig,
  type TaskSort,
} from '../utils/taskFilters';
import { STATUS_META } from '../utils/workItem';
import { hasUncleanedWorkspace } from '../utils/workspace';
import { StatusChips } from './StatusChips';

const CUSTOM_DATE = 'custom';

interface TaskListControlsProps {
  list: TaskListConfig;
  /** All tasks of the list, before filters and search. */
  items: WorkItem[];
  /** Tasks left by the filters and the search. */
  shown: number;
  /** Repositories to choose from; empty when there is no choice to make. */
  repos: Array<{ id: string; label: string }>;
  filters: TaskFilters;
  sort: TaskSort | null;
  /** Takes URL parameters; an empty value removes one. */
  onFilter: (changes: Record<string, string>) => void;
  onClearFilters: () => void;
  onSort: (changes: Record<string, string>) => void;
}

function FilterSelect({
  label,
  anyLabel,
  value,
  options,
  onChange,
}: {
  label: string;
  /** Shown while this filter is off. */
  anyLabel: string;
  value: string | null;
  options: Array<{ id: string; label: string }>;
  onChange: (value: string) => void;
}) {
  return (
    <select
      aria-label={label}
      value={value ?? ''}
      onChange={(e) => onChange(e.target.value)}
      className={`fb-select w-auto max-w-full ${value ? 'border-line-strong bg-raised' : 'text-muted'}`}
    >
      <option value="">{anyLabel}</option>
      {options.map((option) => (
        <option key={option.id} value={option.id}>
          {option.label}
        </option>
      ))}
    </select>
  );
}

/** Keeps the date being typed itself, for the same reason as `SearchInput`: the URL lags behind. */
function DateInput({
  label,
  value,
  min,
  max,
  onChange,
}: {
  label: string;
  value: string;
  min?: string;
  max?: string;
  onChange: (value: string) => void;
}) {
  const [draft, setDraft] = useState(value);
  const reported = useRef(value);

  useLayoutEffect(() => {
    if (value === reported.current) return;
    reported.current = value;
    setDraft(value);
  }, [value]);

  return (
    <input
      type="date"
      aria-label={label}
      value={draft}
      min={min || undefined}
      max={max || undefined}
      onChange={(e) => {
        reported.current = e.target.value;
        setDraft(e.target.value);
        onChange(e.target.value);
      }}
      className="fb-input h-8 w-auto"
    />
  );
}

/** Filter and sort bar of a task list. */
export function TaskListControls({
  list,
  items,
  shown,
  repos,
  filters,
  sort,
  onFilter,
  onClearFilters,
  onSort,
}: TaskListControlsProps) {
  const preset = typeof filters.date === 'string' ? filters.date : null;
  const range = typeof filters.date === 'string' ? null : filters.date;
  const setRange = (change: Partial<DateRange>) =>
    range && onFilter({ date: formatDateRange({ ...range, ...change }) });
  const filtered = hasFilters(filters);
  const offers = (filter: TaskListConfig['filters'][number]) => list.filters.includes(filter);
  const OrderIcon = sort?.order === 'asc' ? ArrowUp : ArrowDown;

  if (list.statusControl === 'chips') {
    // A chosen status keeps its chips: live updates may leave a single status, or none, behind.
    const mixed = new Set(items.map((item) => item.status)).size > 1;
    if (!mixed && filters.status === null) return null;
    return (
      <StatusChips
        label={`${list.label}状态筛选`}
        statuses={list.statuses}
        items={items}
        value={filters.status}
        onChange={(status) => onFilter({ status: status ?? '' })}
      />
    );
  }

  const statusLabel = (id: WorkItemStatus) => {
    const count =
      list.statusControl === 'counted-select' && items.filter((item) => item.status === id).length;
    return count ? `${STATUS_META[id].label} ${count}` : STATUS_META[id].label;
  };
  // Usually everything is cleaned up, and then there is nothing to look for.
  const uncleaned = offers('workspace') ? items.filter(hasUncleanedWorkspace).length : 0;

  return (
    <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
      <div
        role="group"
        aria-label={`${list.label}任务筛选`}
        className="flex min-w-0 flex-wrap items-center gap-2"
      >
        <FilterSelect
          label="任务状态"
          anyLabel="全部状态"
          value={filters.status}
          options={list.statuses.map((id) => ({ id, label: statusLabel(id) }))}
          onChange={(status) => onFilter({ status })}
        />
        {offers('source') && (
          <FilterSelect
            label="任务来源"
            anyLabel="全部来源"
            value={filters.source}
            options={TASK_SOURCES}
            onChange={(source) => onFilter({ source })}
          />
        )}
        {offers('repo') && repos.length > 0 && (
          <FilterSelect
            label="任务仓库"
            anyLabel="全部仓库"
            value={filters.repo}
            options={repos}
            onChange={(repo) => onFilter({ repo })}
          />
        )}
        {offers('stage') && (
          <FilterSelect
            label="完成阶段"
            anyLabel="全部完成阶段"
            value={filters.stage}
            options={COMPLETED_STAGES}
            onChange={(stage) => onFilter({ stage })}
          />
        )}
        {offers('date') && (
          <FilterSelect
            label="添加日期"
            anyLabel="全部日期"
            value={range ? CUSTOM_DATE : preset}
            options={[...DATE_PRESETS, { id: CUSTOM_DATE, label: '自定义日期' }]}
            onChange={(date) =>
              onFilter({
                date: date === CUSTOM_DATE ? formatDateRange({ from: '', to: '' }) : date,
              })
            }
          />
        )}
        {range && (
          <span className="flex flex-wrap items-center gap-2">
            <DateInput
              label="开始日期"
              value={range.from}
              max={range.to}
              onChange={(from) => setRange({ from })}
            />
            <span className="text-xs text-faint">至</span>
            <DateInput
              label="结束日期"
              value={range.to}
              min={range.from}
              onChange={(to) => setRange({ to })}
            />
          </span>
        )}
        {(uncleaned > 0 || filters.uncleaned) && (
          <button
            type="button"
            aria-pressed={filters.uncleaned}
            title="只看 Worktree、分支或本地文件还没清理的任务"
            onClick={() => onFilter({ workspace: filters.uncleaned ? '' : UNCLEANED })}
            className={`inline-flex h-8 shrink-0 items-center rounded-lg border px-3 text-[13px] transition-colors ${
              filters.uncleaned
                ? 'border-line-strong bg-raised text-fg'
                : 'border-line text-muted hover:border-line-strong hover:text-fg'
            }`}
          >
            工作区未清理{uncleaned > 0 && ` ${uncleaned}`}
          </button>
        )}
        {(filtered || range) && (
          <button
            type="button"
            onClick={onClearFilters}
            className="fb-btn-ghost px-2"
          >
            清除筛选
          </button>
        )}
        {filtered && (
          <span role="status" className="text-xs tabular-nums text-faint">
            {shown} / {items.length} 项
          </span>
        )}
      </div>

      <div className="flex items-center gap-1">
        <FilterSelect
          label="排序方式"
          anyLabel="默认排序"
          value={sort?.key ?? null}
          options={TASK_SORTS.filter(({ id }) => list.sorts.includes(id))}
          onChange={(key) => onSort({ sort: key, order: '' })}
        />
        {sort && (
          <button
            type="button"
            title="切换升序 / 降序"
            onClick={() => onSort({ order: sort.order === 'asc' ? 'desc' : 'asc' })}
            className="fb-btn-ghost px-2"
          >
            <OrderIcon aria-hidden className="h-3.5 w-3.5" />
            {sort.order === 'asc' ? '升序' : '降序'}
          </button>
        )}
      </div>
    </div>
  );
}
