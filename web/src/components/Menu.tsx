import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import type { LucideIcon } from 'lucide-react';

export type MenuEntry =
  | {
      label: string;
      icon?: LucideIcon;
      danger?: boolean;
      disabled?: boolean;
      onSelect: () => void;
    }
  | { label: string; icon?: LucideIcon; href: string }
  | 'separator';

interface MenuProps {
  /** Accessible name of the trigger button. */
  label: string;
  trigger: ReactNode;
  triggerClassName?: string;
  entries: Array<MenuEntry | false | null | undefined>;
}

/** Drops falsy entries and separators that would lead, trail or repeat. */
function cleanEntries(entries: MenuProps['entries']): MenuEntry[] {
  const kept = entries.filter((e): e is MenuEntry => Boolean(e));
  return kept.filter(
    (e, i) => e !== 'separator' || (i > 0 && i < kept.length - 1 && kept[i - 1] !== 'separator'),
  );
}

export function Menu({ label, trigger, triggerClassName = 'fb-icon-btn', entries }: MenuProps) {
  const [open, setOpen] = useState(false);
  const [dropUp, setDropUp] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const id = useId();
  const items = cleanEntries(entries);

  const close = (restoreFocus: boolean) => {
    setOpen(false);
    if (restoreFocus) triggerRef.current?.focus();
  };

  useLayoutEffect(() => {
    if (!open || !listRef.current || !triggerRef.current) return;
    const below = window.innerHeight - triggerRef.current.getBoundingClientRect().bottom;
    const height = listRef.current.offsetHeight + 12;
    setDropUp(below < height && triggerRef.current.getBoundingClientRect().top > height);
    listRef.current.querySelector<HTMLElement>('[role="menuitem"]:not([disabled])')?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false);
    };
    window.addEventListener('mousedown', onPointerDown);
    return () => window.removeEventListener('mousedown', onPointerDown);
  }, [open]);

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (!open) return;
    if (e.key === 'Escape') {
      e.stopPropagation();
      close(true);
      return;
    }
    if (e.key === 'Tab') {
      setOpen(false);
      return;
    }
    const focusable = Array.from(
      listRef.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not([disabled])') ?? [],
    );
    if (focusable.length === 0) return;
    const idx = focusable.indexOf(document.activeElement as HTMLElement);
    const next =
      e.key === 'ArrowDown'
        ? (idx + 1) % focusable.length
        : e.key === 'ArrowUp'
          ? (idx - 1 + focusable.length) % focusable.length
          : e.key === 'Home'
            ? 0
            : e.key === 'End'
              ? focusable.length - 1
              : -1;
    if (next >= 0) {
      e.preventDefault();
      focusable[next].focus();
    }
  };

  const itemClass = (danger?: boolean) =>
    `flex w-full items-center gap-2.5 rounded-md px-2.5 py-1.5 text-left text-[13px] outline-none transition-colors disabled:cursor-not-allowed disabled:opacity-45 ${
      danger
        ? 'text-danger hover:bg-danger/10 focus:bg-danger/10'
        : 'text-fg hover:bg-line focus:bg-line'
    }`;

  return (
    <div
      ref={rootRef}
      onKeyDown={onKeyDown}
      className={`relative shrink-0 ${open ? 'z-30' : 'z-10'}`}
    >
      <button
        ref={triggerRef}
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        aria-label={label}
        title={label}
        onClick={() => setOpen((v) => !v)}
        className={triggerClassName}
      >
        {trigger}
      </button>
      {open && (
        <div
          ref={listRef}
          id={id}
          role="menu"
          aria-label={label}
          className={`absolute right-0 min-w-44 rounded-lg border border-line-strong bg-raised p-1 shadow-2xl shadow-black/60 animate-fb-fade ${
            dropUp ? 'bottom-full mb-1' : 'top-full mt-1'
          }`}
        >
          {items.map((entry, i) => {
            if (entry === 'separator') {
              return <div key={`sep-${i}`} role="separator" className="my-1 h-px bg-line" />;
            }
            const Icon = entry.icon;
            const content = (
              <>
                {Icon && <Icon className="h-3.5 w-3.5 shrink-0 opacity-70" />}
                <span className="whitespace-nowrap">{entry.label}</span>
              </>
            );
            if ('href' in entry) {
              return (
                <a
                  key={entry.label}
                  role="menuitem"
                  tabIndex={-1}
                  href={entry.href}
                  target="_blank"
                  rel="noreferrer"
                  onClick={() => close(false)}
                  className={itemClass()}
                >
                  {content}
                </a>
              );
            }
            return (
              <button
                key={entry.label}
                type="button"
                role="menuitem"
                tabIndex={-1}
                disabled={entry.disabled}
                onClick={() => {
                  close(true);
                  entry.onSelect();
                }}
                className={itemClass(entry.danger)}
              >
                {content}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}
