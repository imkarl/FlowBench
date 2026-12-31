import type { WorkItem, WorkItemStatus } from '../types';
import { STATUS_META } from '../utils/workItem';

interface StatusChipsProps {
  label: string;
  statuses: readonly WorkItemStatus[];
  /** The tasks to count. */
  items: WorkItem[];
  /** `null` stands for all statuses. */
  value: WorkItemStatus | null;
  onChange: (value: WorkItemStatus | null) => void;
}

/** Status filter for a list with few statuses, each with its number of tasks. */
export function StatusChips({ label, statuses, items, value, onChange }: StatusChipsProps) {
  const options = [
    { id: null, label: '全部', icon: null, count: items.length },
    ...statuses.map((id) => ({
      id,
      label: STATUS_META[id].label,
      icon: STATUS_META[id].icon,
      count: items.filter((item) => item.status === id).length,
    })),
  ];

  return (
    <div className="flex flex-wrap items-center gap-2">
      <span className="text-xs text-faint">状态</span>
      <div role="group" aria-label={label} className="flex flex-wrap items-center gap-1.5">
        {options.map(({ id, label: text, icon: Icon, count }) => {
          const isSelected = id === value;
          return (
            <button
              key={id ?? 'all'}
              type="button"
              aria-pressed={isSelected}
              onClick={() => {
                if (!isSelected) onChange(id);
              }}
              className={`inline-flex h-7 shrink-0 items-center gap-1.5 rounded-full border px-2.5 text-xs font-medium transition-colors ${
                isSelected
                  ? 'border-line-strong bg-raised text-fg'
                  : 'border-line text-muted hover:border-line-strong hover:text-fg'
              }`}
            >
              {Icon && (
                <Icon
                  aria-hidden
                  className={`h-3.5 w-3.5 ${isSelected ? 'text-fg' : 'text-faint'}`}
                />
              )}
              {text}
              {count > 0 && <span className="tabular-nums text-faint">{count}</span>}
            </button>
          );
        })}
      </div>
    </div>
  );
}
