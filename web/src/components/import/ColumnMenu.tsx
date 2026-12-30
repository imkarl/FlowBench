import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { ChevronDown, ChevronLeft, ChevronRight, ListFilter } from 'lucide-react';
import type { ImportFieldRole, ImportSheetConfig, SheetData } from '../../types';
import { FIELD_ROLES, filterOptions, headerLabel } from '../../utils/imports';

const WIDTH = 288;

/** Column header with what the column is used for and which of its values are imported. */
export function ColumnMenu({
  data,
  config,
  column,
  onChange,
}: {
  data: SheetData;
  config: ImportSheetConfig;
  column: number;
  onChange: (next: ImportSheetConfig) => void;
}) {
  const [open, setOpen] = useState(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const label = headerLabel(data, config, column);
  const index = config.fields.findIndex((f) => f.column === column);
  const field = config.fields[index];
  const filtered = config.filters.some((f) => f.column === column && f.values.length > 0);
  const roleLabel =
    field && (field.heading || FIELD_ROLES.find((r) => r.id === field.role)?.label);

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={`设置列 ${label}`}
        onClick={() => setOpen((v) => !v)}
        title={label}
        className="flex w-full items-center gap-1 text-left font-medium text-fg"
      >
        <span className="min-w-0 truncate">{label}</span>
        {filtered && <ListFilter aria-label="已筛选" className="h-3.5 w-3.5 shrink-0 text-accent" />}
        <ChevronDown className="ml-auto h-3.5 w-3.5 shrink-0 text-faint" />
      </button>
      <div className="mt-1 flex h-5 items-center gap-1 text-xs font-normal">
        {config.title_column === column && (
          <span className="shrink-0 rounded bg-accent/15 px-1.5 text-accent">标题</span>
        )}
        {config.status_column === column && (
          <span className="shrink-0 rounded bg-accent/15 px-1.5 text-accent">状态</span>
        )}
        {roleLabel && (
          <span className="truncate rounded bg-line px-1.5 text-muted">
            {index + 1}. {roleLabel}
          </span>
        )}
      </div>
      {open && (
        <ColumnPopover
          anchor={triggerRef.current}
          label={label}
          data={data}
          config={config}
          column={column}
          onChange={onChange}
          onClose={() => {
            setOpen(false);
            triggerRef.current?.focus();
          }}
        />
      )}
    </>
  );
}

function ColumnPopover({
  anchor,
  label,
  data,
  config,
  column,
  onChange,
  onClose,
}: {
  anchor: HTMLElement | null;
  label: string;
  data: SheetData;
  config: ImportSheetConfig;
  column: number;
  onChange: (next: ImportSheetConfig) => void;
  onClose: () => void;
}) {
  const panelRef = useRef<HTMLDivElement | null>(null);
  const [position, setPosition] = useState({ left: 0, top: 0 });
  const [search, setSearch] = useState('');
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const index = config.fields.findIndex((f) => f.column === column);
  const field = config.fields[index];
  const values = config.filters.find((f) => f.column === column)?.values ?? [];
  const options = useMemo(() => filterOptions(data, config, column), [data, config, column]);
  const shown = options.filter((o) =>
    (o.value || '空').toLowerCase().includes(search.trim().toLowerCase()),
  );

  // The table scrolls in both directions, so the panel floats above it at a fixed position.
  useLayoutEffect(() => {
    const rect = anchor?.getBoundingClientRect();
    const height = panelRef.current?.offsetHeight ?? 0;
    if (!rect) return;
    setPosition({
      left: Math.max(8, Math.min(rect.left, window.innerWidth - WIDTH - 8)),
      top: Math.max(8, Math.min(rect.bottom + 6, window.innerHeight - height - 8)),
    });
  }, [anchor]);

  useEffect(() => {
    panelRef.current?.querySelector<HTMLElement>('select')?.focus();
    const onPointerDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (!panelRef.current?.contains(target) && !anchor?.contains(target)) onCloseRef.current();
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onCloseRef.current();
    };
    window.addEventListener('mousedown', onPointerDown);
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('mousedown', onPointerDown);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [anchor]);

  const setRole = (role: ImportFieldRole | '') => {
    const rest = config.fields.filter((f) => f.column !== column);
    if (!role) return onChange({ ...config, fields: rest });
    const next = { column, role, heading: role === 'other' ? label : null };
    onChange({
      ...config,
      fields: field ? config.fields.map((f) => (f.column === column ? next : f)) : [...rest, next],
    });
  };
  const move = (step: number) => {
    const fields = [...config.fields];
    [fields[index], fields[index + step]] = [fields[index + step], fields[index]];
    onChange({ ...config, fields });
  };
  const setValues = (next: string[]) =>
    onChange({
      ...config,
      filters: [
        ...config.filters.filter((f) => f.column !== column),
        ...(next.length > 0 ? [{ column, values: next }] : []),
      ],
    });

  return createPortal(
    <div
      ref={panelRef}
      role="dialog"
      aria-label={`${label} 列设置`}
      style={{ ...position, width: WIDTH }}
      className="fixed z-40 max-h-[calc(100vh-16px)] space-y-3 overflow-y-auto rounded-xl border border-line-strong bg-raised p-3 text-[13px] shadow-2xl shadow-black/60 animate-fb-fade"
    >
      <div className="space-y-2">
        <label className="flex items-center gap-2">
          <input
            type="checkbox"
            checked={config.title_column === column}
            onChange={(e) => onChange({ ...config, title_column: e.target.checked ? column : null })}
          />
          用作任务标题
        </label>
        <div className="flex items-center gap-1">
          <select
            aria-label="写入任务正文"
            value={field?.role ?? ''}
            onChange={(e) => setRole(e.target.value as ImportFieldRole | '')}
            className="fb-select"
          >
            <option value="">不写入正文</option>
            {FIELD_ROLES.map((r) => (
              <option key={r.id} value={r.id}>
                正文：{r.label}
              </option>
            ))}
          </select>
          {field && config.fields.length > 1 && (
            <>
              <button
                type="button"
                aria-label="在正文中前移"
                title="在正文中前移"
                disabled={index === 0}
                onClick={() => move(-1)}
                className="fb-icon-btn"
              >
                <ChevronLeft className="h-4 w-4" />
              </button>
              <button
                type="button"
                aria-label="在正文中后移"
                title="在正文中后移"
                disabled={index === config.fields.length - 1}
                onClick={() => move(1)}
                className="fb-icon-btn"
              >
                <ChevronRight className="h-4 w-4" />
              </button>
            </>
          )}
        </div>
        {field?.role === 'other' && (
          <input
            aria-label="小标题"
            value={field.heading ?? ''}
            placeholder="小标题"
            onChange={(e) =>
              onChange({
                ...config,
                fields: config.fields.map((f) =>
                  f.column === column ? { ...f, heading: e.target.value } : f,
                ),
              })
            }
            className="fb-input"
          />
        )}
      </div>

      <div className="space-y-2 border-t border-line-strong pt-3">
        <div className="flex items-center justify-between">
          <span className="text-muted">只导入这些值</span>
          {values.length > 0 && (
            <button type="button" onClick={() => setValues([])} className="fb-link text-xs">
              清除筛选
            </button>
          )}
        </div>
        {options.length > 8 && (
          <input
            aria-label="搜索取值"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="搜索"
            className="fb-input"
          />
        )}
        <ul className="max-h-56 space-y-0.5 overflow-y-auto">
          {shown.slice(0, 200).map(({ value, count }) => (
            <li key={value}>
              <label className="flex items-center gap-2 rounded px-1 py-1 hover:bg-line">
                <input
                  type="checkbox"
                  checked={values.includes(value)}
                  onChange={(e) =>
                    setValues(
                      e.target.checked ? [...values, value] : values.filter((v) => v !== value),
                    )
                  }
                />
                <span
                  title={value || undefined}
                  className={`min-w-0 flex-1 truncate ${value ? '' : 'text-faint'}`}
                >
                  {value || '（空）'}
                </span>
                <span className="text-xs tabular-nums text-faint">{count}</span>
              </label>
            </li>
          ))}
        </ul>
        {shown.length > 200 && (
          <p className="text-xs text-faint">还有 {shown.length - 200} 个取值，请搜索</p>
        )}
      </div>
    </div>,
    document.body,
  );
}
