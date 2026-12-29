import type { WorkItemActions } from '../hooks/useWorkItemActions';
import { formatWorkItemRef } from '../types';
import { ConfirmDialog } from './ConfirmDialog';

const PREVIEW_LIMIT = 6;

export function DeleteWorkItemsDialog({ deletion }: { deletion: WorkItemActions['deletion'] }) {
  const { targets, pending, confirm, cancel } = deletion;
  return (
    <ConfirmDialog
      open={targets.length > 0}
      title={targets.length > 1 ? `删除 ${targets.length} 项任务？` : '删除这项任务？'}
      confirmLabel="确认删除"
      pendingLabel="删除中..."
      pending={pending}
      onConfirm={confirm}
      onClose={cancel}
    >
      <ul className="space-y-1 text-fg">
        {targets.slice(0, PREVIEW_LIMIT).map((t) => (
          <li key={t.id} className="truncate">
            <span className="text-faint">{formatWorkItemRef(t)}</span> {t.title}
          </li>
        ))}
        {targets.length > PREVIEW_LIMIT && (
          <li className="text-faint">……共 {targets.length} 项</li>
        )}
      </ul>
      <p>记录、日志、决策和隔离 Worktree 都会被永久删除，无法恢复。运行中的任务会先被终止。</p>
    </ConfirmDialog>
  );
}
