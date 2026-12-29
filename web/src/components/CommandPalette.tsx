import { useMemo, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { useQuery } from '@tanstack/react-query';
import { Plus, Search, Table2, type LucideIcon } from 'lucide-react';
import { api } from '../api';
import { formatWorkItemRef } from '../types';
import { STATUS_META, TONE_TEXT, workItemPath } from '../utils/workItem';
import { Modal } from './Modal';
import { useNewTask } from './newTaskContext';

interface Command {
  id: string;
  label: string;
  /** Extra text that matches a search but is not displayed as the label. */
  keywords: string;
  hint?: string;
  icon: LucideIcon;
  iconCls: string;
  run: () => void;
}

interface CommandPaletteProps {
  open: boolean;
  onClose: () => void;
  pages: Array<{ to: string; label: string; icon: LucideIcon; keywords?: string }>;
}

const MAX_TASKS = 8;

export function CommandPalette(props: CommandPaletteProps) {
  // Mounting only while open resets the query and the highlighted row every time.
  return props.open ? <OpenPalette {...props} /> : null;
}

function OpenPalette({ onClose, pages }: CommandPaletteProps) {
  const navigate = useNavigate();
  const { openNewTask } = useNewTask();
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);

  const { data } = useQuery({
    queryKey: ['work-items', 'all'],
    queryFn: () => api.listWorkItems({ archived: 'all' }),
    staleTime: 5000,
  });

  const commands = useMemo(() => {
    const q = query.trim().toLowerCase();
    const matches = (c: Command) => !q || `${c.label} ${c.keywords}`.toLowerCase().includes(q);

    const tasks = (data?.work_items ?? [])
      .map((wi): Command => {
        const meta = STATUS_META[wi.status];
        return {
          id: wi.id,
          label: wi.title,
          keywords: `${formatWorkItemRef(wi)} ${meta.label} ${wi.status_summary}`,
          hint: `${formatWorkItemRef(wi)} · ${wi.archived_at ? '已归档' : meta.label}`,
          icon: meta.icon,
          iconCls: TONE_TEXT[meta.tone],
          run: () => navigate(workItemPath(wi.id)),
        };
      })
      .filter(matches)
      .slice(0, MAX_TASKS);
    const general = [
      {
        id: 'new-task',
        label: '新建任务',
        keywords: 'new create',
        hint: 'C',
        icon: Plus,
        iconCls: 'text-muted',
        run: openNewTask,
      },
      {
        id: 'import-sheet',
        label: '从飞书表格导入任务',
        keywords: 'import sheet feishu lark 在线文档 批量',
        icon: Table2,
        iconCls: 'text-muted',
        run: () => navigate('/import'),
      },
      ...pages.map(
        (p): Command => ({
          id: p.to,
          label: p.label,
          keywords: `${p.to} ${p.keywords ?? ''}`,
          hint: '前往',
          icon: p.icon,
          iconCls: 'text-muted',
          run: () => navigate(p.to),
        }),
      ),
    ].filter(matches);
    // While searching, a task is the likelier target than a page.
    return q ? [...tasks, ...general] : [...general, ...tasks];
  }, [query, data, pages, navigate, openNewTask]);

  const activeIdx = Math.min(active, commands.length - 1);
  const runCommand = (c: Command) => {
    onClose();
    c.run();
  };

  return (
    <Modal open onClose={onClose} title="搜索" bare>
      <div className="flex items-center gap-3 border-b border-line px-4">
        <Search className="h-4 w-4 shrink-0 text-faint" />
        <input
          role="combobox"
          aria-expanded
          aria-controls="palette-list"
          aria-activedescendant={commands[activeIdx] ? `palette-${activeIdx}` : undefined}
          aria-label="搜索任务或页面"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setActive(0);
          }}
          onKeyDown={(e) => {
            if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
              e.preventDefault();
              const step = e.key === 'ArrowDown' ? 1 : -1;
              const next = Math.max(0, Math.min(commands.length - 1, activeIdx + step));
              setActive(next);
              document.getElementById(`palette-${next}`)?.scrollIntoView?.({ block: 'nearest' });
            } else if (e.key === 'Enter' && !e.nativeEvent.isComposing && commands[activeIdx]) {
              e.preventDefault();
              runCommand(commands[activeIdx]);
            }
          }}
          placeholder="搜索任务或页面"
          className="h-12 w-full bg-transparent text-sm text-fg outline-none placeholder:text-faint"
        />
      </div>
      <div id="palette-list" role="listbox" aria-label="结果" className="max-h-80 overflow-y-auto p-1.5">
        {commands.map((c, i) => (
          <div
            key={c.id}
            id={`palette-${i}`}
            role="option"
            aria-selected={i === activeIdx}
            onMouseMove={() => setActive(i)}
            onClick={() => runCommand(c)}
            className={`flex cursor-pointer items-center gap-3 rounded-lg px-3 py-2 text-[13px] ${
              i === activeIdx ? 'bg-raised' : ''
            }`}
          >
            <c.icon className={`h-4 w-4 shrink-0 ${c.iconCls}`} />
            <span className="min-w-0 flex-1 truncate">{c.label}</span>
            {c.hint && <span className="shrink-0 text-xs text-faint">{c.hint}</span>}
          </div>
        ))}
        {commands.length === 0 && (
          <div className="py-8 text-center text-[13px] text-faint">没有匹配的任务或页面</div>
        )}
      </div>
    </Modal>
  );
}
