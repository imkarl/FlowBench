import { useEffect, useId, type ReactNode } from 'react';
import { ChevronRight, type LucideIcon } from 'lucide-react';

export function PageHeader({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <div className="flex min-h-8 flex-wrap items-center justify-between gap-3">
      <h1 className="text-lg font-semibold text-fg">{title}</h1>
      {children && <div className="flex min-w-0 flex-wrap items-center gap-2">{children}</div>}
    </div>
  );
}

export interface TabItem<T extends string> {
  id: T;
  label: string;
  count?: number;
  /** Draws the count in the attention color. */
  highlight?: boolean;
}

export function Tabs<T extends string>({
  label,
  items,
  value,
  onChange,
}: {
  label: string;
  items: Array<TabItem<T>>;
  value: T;
  onChange: (id: T) => void;
}) {
  return (
    <div role="tablist" aria-label={label} className="flex min-w-0 gap-1 overflow-x-auto">
      {items.map((item) => {
        const active = item.id === value;
        return (
          <button
            key={item.id}
            type="button"
            role="tab"
            aria-selected={active}
            onClick={() => onChange(item.id)}
            className={`inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg px-3 text-[13px] font-medium transition-colors ${
              active ? 'bg-raised text-fg' : 'text-muted hover:text-fg'
            }`}
          >
            {item.label}
            {item.count !== undefined && item.count > 0 && (
              <span
                className={`text-xs tabular-nums ${item.highlight ? 'text-warn' : 'text-faint'}`}
              >
                {item.count}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}

export function Switch({
  checked,
  onChange,
  label,
  disabled,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors disabled:cursor-not-allowed disabled:opacity-45 ${
        checked ? 'bg-accent' : 'bg-line-strong'
      }`}
    >
      <span
        className={`h-4 w-4 rounded-full bg-white transition-transform ${
          checked ? 'translate-x-[18px]' : 'translate-x-0.5'
        }`}
      />
    </button>
  );
}

/** Labelled form field. The label wraps the control, so clicking it focuses the control. */
export function Field({
  label,
  hint,
  className = '',
  children,
}: {
  label: string;
  hint?: ReactNode;
  className?: string;
  children: ReactNode;
}) {
  return (
    <div className={className}>
      <label className="block space-y-1.5">
        <span className="block text-[13px] text-muted">{label}</span>
        {children}
      </label>
      {hint && <p className="mt-1.5 text-xs text-faint">{hint}</p>}
    </div>
  );
}

export function SettingsSection({
  title,
  description,
  action,
  children,
}: {
  title: string;
  description?: ReactNode;
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="fb-card">
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-line px-4 py-3">
        <div className="min-w-0">
          <h2 className="text-sm font-semibold text-fg">{title}</h2>
          {description && <p className="mt-0.5 text-xs text-faint">{description}</p>}
        </div>
        {action}
      </div>
      <div className="divide-y divide-line px-4">{children}</div>
    </section>
  );
}

/** One setting: what it does on the left, its control on the right. */
export function SettingRow({
  title,
  description,
  children,
}: {
  title: string;
  description?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2 py-3">
      <div className="min-w-0 flex-1 basis-64">
        <div className="text-[13px] font-medium text-fg">{title}</div>
        {description && <div className="mt-0.5 text-xs text-faint">{description}</div>}
      </div>
      <div className="flex shrink-0 items-center gap-2">{children}</div>
    </div>
  );
}

export function EmptyState({
  icon: Icon,
  title,
  children,
  action,
}: {
  icon: LucideIcon;
  title: string;
  children?: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div className="flex flex-col items-center px-6 py-16 text-center">
      <Icon className="h-6 w-6 text-faint" />
      <div className="mt-3 text-sm font-medium text-fg">{title}</div>
      {children && <p className="mt-1 max-w-sm text-[13px] text-faint">{children}</p>}
      {action && <div className="mt-4 flex flex-wrap justify-center gap-2">{action}</div>}
    </div>
  );
}

export function Disclosure({
  open,
  onToggle,
  title,
  action,
  children,
}: {
  open: boolean;
  onToggle: () => void;
  title: ReactNode;
  action?: ReactNode;
  children: ReactNode;
}) {
  const id = useId();
  return (
    <div>
      <div className="flex items-center justify-between gap-2">
        <button
          type="button"
          aria-expanded={open}
          aria-controls={id}
          onClick={onToggle}
          className="inline-flex items-center gap-1 py-1 text-[13px] text-muted transition-colors hover:text-fg"
        >
          <ChevronRight className={`h-3.5 w-3.5 transition-transform ${open ? 'rotate-90' : ''}`} />
          {title}
        </button>
        {action}
      </div>
      {open && (
        <div id={id} className="pt-2">
          {children}
        </div>
      )}
    </div>
  );
}

export function Skeleton({ rows = 3 }: { rows?: number }) {
  return (
    <div data-loading className="fb-card divide-y divide-line" aria-busy="true">
      {Array.from({ length: rows }, (_, i) => (
        <div key={i} className="px-4 py-4">
          <div className="h-3.5 w-2/5 animate-pulse rounded bg-raised" />
          <div className="mt-2.5 h-3 w-3/5 animate-pulse rounded bg-raised/60" />
        </div>
      ))}
    </div>
  );
}

/** Appears only while there are unsaved edits, and stays in view on long forms. */
export function SaveBar({
  visible,
  saving,
  onSave,
  onDiscard,
  note,
}: {
  visible: boolean;
  saving: boolean;
  onSave: () => void;
  onDiscard: () => void;
  note?: string;
}) {
  useEffect(() => {
    if (!visible) return;
    const warn = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [visible]);

  if (!visible) return null;
  return (
    <div className="sticky bottom-20 z-20 sm:bottom-4">
      <div
        role="region"
        aria-label="未保存的修改"
        className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-line-strong bg-raised px-4 py-2.5 shadow-2xl shadow-black/50 animate-fb-rise"
      >
        <span className="text-[13px] text-fg">{note ?? '有未保存的修改'}</span>
        <div className="flex gap-2">
          <button type="button" disabled={saving} onClick={onDiscard} className="fb-btn-ghost">
            放弃
          </button>
          <button type="button" disabled={saving} onClick={onSave} className="fb-btn-primary">
            {saving ? '保存中...' : '保存'}
          </button>
        </div>
      </div>
    </div>
  );
}
