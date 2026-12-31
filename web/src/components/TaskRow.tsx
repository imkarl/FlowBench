import { Link } from 'react-router-dom';
import { Ellipsis, SquareCheck } from 'lucide-react';
import type { WorkItemActions } from '../hooks/useWorkItemActions';
import { formatWorkItemRef, type WorkItem } from '../types';
import { formatRelativeTime } from '../utils/systemNotifications';
import { isRunning, STATUS_META, TONE_TEXT, workItemPath } from '../utils/workItem';
import { workspaceSummary } from '../utils/workspace';
import { Menu } from './Menu';
import { SourceBadge } from './SourceBadge';
import { StageDots } from './StageDots';
import { primaryControl, workItemMenu, type PrimaryControl } from './workItemMenu';
import { WorkspaceBadge } from './WorkspaceStatus';

interface TaskRowProps {
  item: WorkItem;
  repoName: string;
  selected: boolean;
  /** At least one row is selected, so every row shows its checkbox. */
  selecting: boolean;
  onToggleSelect: () => void;
  onDecide: () => void;
  onHandOver: () => void;
  onReply: () => void;
  actions: WorkItemActions;
}

const CONTROL_LABEL: Record<PrimaryControl, string> = {
  pause: '暂停',
  resume: '恢复',
  retry: '重试',
  reply: '填写答复',
  handover: '转交',
  archive: '归档',
  unarchive: '取消归档',
};

/** The one action that moves this task forward; everything else lives in the menu. */
function PrimaryAction({
  item,
  actions,
  onDecide,
  onHandOver,
  onReply,
}: Pick<TaskRowProps, 'item' | 'actions' | 'onDecide' | 'onHandOver' | 'onReply'>) {
  const name = `${formatWorkItemRef(item)} ${item.title}`;
  if (item.status === 'paused_for_decision') {
    return (
      <button
        type="button"
        aria-haspopup="dialog"
        aria-label={`去决策 ${name}`}
        onClick={onDecide}
        className="fb-btn-secondary"
      >
        去决策
        {item.open_blocker_count > 1 && (
          <span className="text-xs tabular-nums text-warn">{item.open_blocker_count}</span>
        )}
      </button>
    );
  }
  if (item.status === 'awaiting_approval') {
    return (
      <Link to={workItemPath(item.id)} aria-label={`去审批 ${name}`} className="fb-btn-secondary">
        去审批
      </Link>
    );
  }
  const control = primaryControl(item);
  if (!control) return null;
  const run = () => {
    if (control === 'archive') actions.archive([item]);
    else if (control === 'unarchive') actions.unarchive([item]);
    else if (control === 'handover') onHandOver();
    else if (control === 'reply') onReply();
    else actions.control(item, control);
  };
  const opensDialog = control === 'handover' || control === 'reply';
  return (
    <button
      type="button"
      disabled={actions.busy}
      aria-haspopup={opensDialog ? 'dialog' : undefined}
      aria-label={`${CONTROL_LABEL[control]} ${name}`}
      onClick={run}
      className={item.status === 'failed' || opensDialog ? 'fb-btn-secondary' : 'fb-btn-ghost'}
    >
      {CONTROL_LABEL[control]}
    </button>
  );
}

export function TaskRow({
  item,
  repoName,
  selected,
  selecting,
  onToggleSelect,
  onDecide,
  onHandOver,
  onReply,
  actions,
}: TaskRowProps) {
  const meta = STATUS_META[item.status];
  const Icon = meta.icon;
  const ref = formatWorkItemRef(item);
  const workspace = workspaceSummary(item);

  return (
    <li
      data-testid={`task-row-${item.id}`}
      className={`group relative flex min-w-0 items-center gap-3 px-3 py-2.5 transition-colors first:rounded-t-xl last:rounded-b-xl sm:px-4 ${
        selected ? 'bg-accent/[0.06]' : 'hover:bg-raised/50'
      }`}
    >
      {/* The checkbox takes the status icon's place on hover, on keyboard focus and while selecting. */}
      <span className="relative flex h-5 w-5 shrink-0 items-center justify-center">
        <Icon
          aria-hidden
          className={`h-4 w-4 ${TONE_TEXT[meta.tone]} ${meta.spin ? 'animate-spin' : ''} ${
            selecting ? 'invisible' : 'group-focus-within:invisible group-hover:invisible'
          }`}
        />
        <input
          type="checkbox"
          aria-label={`选择任务 ${ref} ${item.title}`}
          checked={selected}
          onChange={onToggleSelect}
          className={`absolute z-10 h-4 w-4 ${
            selecting
              ? ''
              : 'opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 pointer-coarse:pointer-events-none'
          }`}
        />
      </span>

      <div className="min-w-0 flex-1">
        <Link
          to={workItemPath(item.id)}
          title={item.title}
          className="block truncate text-sm font-medium text-fg outline-none after:absolute after:inset-0 after:rounded-[inherit] focus-visible:after:outline-2 focus-visible:after:-outline-offset-2 focus-visible:after:outline-accent"
        >
          {item.title}
        </Link>
        <div className="mt-0.5 flex min-w-0 items-center gap-1.5 text-xs text-faint">
          <span className={`shrink-0 font-medium ${TONE_TEXT[meta.tone]}`}>{meta.label}</span>
          <span aria-hidden>·</span>
          <SourceBadge item={item} />
          <span aria-hidden>·</span>
          <span title={repoName} className="min-w-0 truncate sm:max-w-[40%] sm:shrink-0">
            {repoName}
          </span>
          {workspace && (
            <span className={`shrink-0 sm:hidden ${TONE_TEXT[workspace.tone]}`}>
              · {workspace.label}
            </span>
          )}
          {item.status_summary && (
            <>
              <span aria-hidden className="hidden sm:inline">
                ·
              </span>
              <span title={item.status_summary} className="hidden min-w-0 truncate sm:inline">
                {item.status_summary}
              </span>
            </>
          )}
        </div>
      </div>

      <div className="relative hidden w-20 shrink-0 justify-end sm:flex">
        <WorkspaceBadge item={item} />
      </div>

      <div className="hidden w-32 shrink-0 flex-col items-start md:flex">
        <StageDots item={item} />
        <span className="text-xs tabular-nums text-faint">
          {isRunning(item.status) ? `${item.overall_progress}%` : formatRelativeTime(item.updated_at)}
          {item.total_cost_usd > 0 && ` · $${item.total_cost_usd.toFixed(2)}`}
        </span>
      </div>

      {/* An open menu must paint above the action cells of the rows below it. */}
      <div className="relative z-10 flex shrink-0 items-center justify-end gap-1 has-[[aria-expanded=true]]:z-30 sm:w-32">
        <PrimaryAction
          item={item}
          actions={actions}
          onDecide={onDecide}
          onHandOver={onHandOver}
          onReply={onReply}
        />
        <Menu
          label={`更多操作 ${ref} ${item.title}`}
          trigger={<Ellipsis className="h-4 w-4" />}
          entries={[
            ...workItemMenu(item, actions, primaryControl(item)),
            'separator',
            {
              label: selected ? '取消选择' : '选择',
              icon: SquareCheck,
              onSelect: onToggleSelect,
            },
          ]}
        />
      </div>
    </li>
  );
}
