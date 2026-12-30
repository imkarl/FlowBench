import { useLayoutEffect, useRef, useState } from 'react';
import { ArrowDown, ArrowUp } from 'lucide-react';
import {
  COMPLETED_STAGES,
  DATE_PRESETS,
  formatDateRange,
  hasActiveFilters,
  TASK_SORTS,
  TASK_SOURCES,
  type ActiveTaskFilters,
  type ActiveTaskSort,
  type DateRange,
} from '../utils/activeTasks';
import { ACTIVE_STATUSES, STATUS_META } from '../utils/workItem';

const CUSTOM_DATE = 'custom';

interface ActiveTaskControlsProps {
  filters: ActiveTaskFilters;
  sort: ActiveTaskSort | null;
  /** Tasks left by the filters and the search, out of all in the tab. */
  shown: number;
  total: number;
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

/** Filter and sort bar of the 进行中 tab. */
export function ActiveTaskControls({
  filters,
  sort,
  shown,
  total,
  onFilter,
  onClearFilters,
  onSort,
}: ActiveTaskControlsProps) {
  const preset = typeof filters.date === 'string' ? filters.date : null;
  const range = typeof filters.date === 'string' ? null : filters.date;
  const setRange = (change: Partial<DateRange>) =>
    range && onFilter({ date: formatDateRange({ ...range, ...change }) });
  const OrderIcon = sort?.order === 'asc' ? ArrowUp : ArrowDown;

  return (
    <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
      <div
        role="group"
        aria-label="进行中任务筛选"
        className="flex min-w-0 flex-wrap items-center gap-2"
      >
        <FilterSelect
          label="任务状态"
          anyLabel="全部状态"
          value={filters.status}
          options={ACTIVE_STATUSES.map((id) => ({ id, label: STATUS_META[id].label }))}
          onChange={(status) => onFilter({ status })}
        />
        <FilterSelect
          label="任务来源"
          anyLabel="全部来源"
          value={filters.source}
          options={TASK_SOURCES}
          onChange={(source) => onFilter({ source })}
        />
        <FilterSelect
          label="完成阶段"
          anyLabel="全部完成阶段"
          value={filters.stage}
          options={COMPLETED_STAGES}
          onChange={(stage) => onFilter({ stage })}
        />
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
        {(hasActiveFilters(filters) || range) && (
          <button
            type="button"
            onClick={onClearFilters}
            className="fb-btn-ghost px-2"
          >
            清除筛选
          </button>
        )}
        {hasActiveFilters(filters) && (
          <span role="status" className="text-xs tabular-nums text-faint">
            {shown} / {total} 项
          </span>
        )}
      </div>

      <div className="flex items-center gap-1">
        <FilterSelect
          label="排序方式"
          anyLabel="默认排序"
          value={sort?.key ?? null}
          options={TASK_SORTS}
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
