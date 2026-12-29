import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import type { ImportDetail, ImportRow, UpdateImportRowsPayload } from '../../types';
import { Clamp } from '../Clamp';
import { Markdown } from '../Markdown';

export interface StepProps {
  detail: ImportDetail;
  pending: boolean;
  updateRows: (body: UpdateImportRowsPayload) => void;
}

const INITIAL_ROWS = 10;

/** Starts with the first ten rows, so that a long import stays easy to check. */
export function RowList({
  label,
  rows,
  children,
}: {
  label: string;
  rows: ImportRow[];
  children: (row: ImportRow) => ReactNode;
}) {
  const [all, setAll] = useState(false);
  const visible = all ? rows : rows.slice(0, INITIAL_ROWS);
  return (
    <div className="space-y-3">
      <ul aria-label={label} className="fb-card divide-y divide-line">
        {visible.map((row) => (
          <li key={row.id} className="px-4 py-3">
            {children(row)}
          </li>
        ))}
      </ul>
      {rows.length > INITIAL_ROWS && (
        <button type="button" onClick={() => setAll((v) => !v)} className="fb-btn-secondary">
          {all ? `只看前 ${INITIAL_ROWS} 条` : `显示全部 ${rows.length} 条`}
        </button>
      )}
    </div>
  );
}

/** Where a row comes from. A long sheet name is shortened, the row number always stays visible. */
export function RowPrefix({ row, className = '' }: { row: ImportRow; className?: string }) {
  const split = Math.max(0, row.prefix.lastIndexOf('-L'));
  return (
    <span title={row.prefix} className={`flex min-w-0 text-faint ${className}`}>
      <span className="truncate">{row.prefix.slice(0, split)}</span>
      <span className="shrink-0">{row.prefix.slice(split)}</span>
    </span>
  );
}

/** Title of the task to create, at most two lines until it is expanded. */
export function RowTitle({
  row,
  showPrefix = true,
  expandable = true,
}: {
  row: ImportRow;
  showPrefix?: boolean;
  /** Off inside links, which cannot hold a button. */
  expandable?: boolean;
}) {
  const textRef = useRef<HTMLSpanElement | null>(null);
  const [cut, setCut] = useState(false);
  const [open, setOpen] = useState(false);
  const title = row.task_title.slice(row.prefix.length);

  useLayoutEffect(() => {
    const el = textRef.current;
    // An expanded title is never cut; keep the last result so that it can be collapsed again.
    if (!el || !expandable || open) return;
    const measure = () => setCut(el.scrollHeight > el.clientHeight + 1);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [title, expandable, open]);

  return (
    <div className="@container w-full min-w-0 text-[13px]">
      <div className="flex flex-col gap-x-1 @xl:flex-row">
        {showPrefix && <RowPrefix row={row} className="@xl:max-w-72 @xl:shrink-0" />}
        <div className="min-w-0 @xl:flex-1">
          <span
            ref={textRef}
            title={open ? undefined : title}
            className={`font-medium text-fg [overflow-wrap:anywhere] ${open ? 'block' : 'line-clamp-2'}`}
          >
            {title}
          </span>
          {expandable && cut && (
            <button
              type="button"
              aria-expanded={open}
              onClick={() => setOpen((v) => !v)}
              className="fb-link mt-0.5 text-xs"
            >
              {open ? '收起标题' : '展开标题'}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

export function RowBody({ row, maxHeight = 160 }: { row: ImportRow; maxHeight?: number }) {
  return (
    <Clamp maxHeight={maxHeight}>
      {/* Small enough to see whole screenshots side by side; a click opens the preview. */}
      <Markdown text={row.task_body} className="[&_img]:max-h-36" />
    </Clamp>
  );
}

/** One choice out of a few, shown side by side. Nothing is highlighted before a choice is made. */
export function Choice<T extends string>({
  label,
  value,
  options,
  disabled,
  onChange,
}: {
  label: string;
  value: T | 'pending';
  options: Array<{ id: T; label: string }>;
  disabled?: boolean;
  onChange: (value: T) => void;
}) {
  return (
    <div
      role="group"
      aria-label={label}
      className="inline-flex shrink-0 rounded-lg border border-line p-0.5"
    >
      {options.map((option) => (
        <button
          key={option.id}
          type="button"
          aria-pressed={option.id === value}
          disabled={disabled}
          onClick={() => onChange(option.id)}
          className={`h-7 whitespace-nowrap rounded-md px-2.5 text-xs font-medium transition-colors disabled:opacity-45 ${
            option.id === value ? 'bg-accent/15 text-accent' : 'text-muted hover:text-fg'
          }`}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}

/** Applies one decision to the ticked rows, or to all of them while none is ticked. */
export function BulkBar<T extends string>({
  rows,
  checked,
  onCheckedChange,
  actions,
  disabled,
  onApply,
}: {
  rows: ImportRow[];
  checked: ReadonlySet<string>;
  onCheckedChange: (next: ReadonlySet<string>) => void;
  actions: Array<{ id: T; label: string }>;
  disabled?: boolean;
  onApply: (action: T, rowIds: string[]) => void;
}) {
  const targets = rows.filter((r) => checked.has(r.id));
  const some = targets.length > 0;
  const ids = (some ? targets : rows).map((r) => r.id);
  return (
    <div className="flex flex-wrap items-center gap-2 px-4">
      <label className="mr-2 inline-flex items-center gap-2 text-[13px] text-muted">
        <input
          type="checkbox"
          aria-label="选择全部"
          checked={some && targets.length === rows.length}
          onChange={(e) => onCheckedChange(new Set(e.target.checked ? rows.map((r) => r.id) : []))}
        />
        {some ? `已选 ${targets.length} 条` : `共 ${rows.length} 条`}
      </label>
      {actions.map((action) => (
        <button
          key={action.id}
          type="button"
          disabled={disabled}
          onClick={() => {
            onApply(action.id, ids);
            onCheckedChange(new Set());
          }}
          className="fb-btn-secondary"
        >
          {some ? action.label : `全部${action.label}`}
        </button>
      ))}
    </div>
  );
}

export function RowCheckbox({
  row,
  checked,
  onChange,
}: {
  row: ImportRow;
  checked: ReadonlySet<string>;
  onChange: (next: ReadonlySet<string>) => void;
}) {
  return (
    <input
      type="checkbox"
      aria-label={`选择 ${row.task_title}`}
      className="mt-1"
      checked={checked.has(row.id)}
      onChange={() => {
        const next = new Set(checked);
        if (!next.delete(row.id)) next.add(row.id);
        onChange(next);
      }}
    />
  );
}
