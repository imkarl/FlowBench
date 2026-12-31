import type { WorkItem, WorkspaceResourceState } from '../types';
import type { Tone } from './workItem';

export const WORKSPACE_RESOURCES = [
  { key: 'worktree', label: 'Worktree' },
  { key: 'branch', label: '分支' },
  { key: 'files', label: '本地文件' },
] as const;

type Workspaced = Pick<WorkItem, 'status' | 'workspace'>;

/** The task will not use its workspace again, so anything left is only taking up space. */
export function isLeftover(item: Workspaced): boolean {
  return ['completed', 'cancelled', 'handed_over'].includes(item.status);
}

/** Something is left to clean up; a lost worktree counts, because its record is still there. */
export function hasUncleanedWorkspace({ workspace }: Pick<WorkItem, 'workspace'>): boolean {
  return WORKSPACE_RESOURCES.some(({ key }) => {
    const state = workspace?.[key];
    return state === 'present' || state === 'missing';
  });
}

/** What is there is "kept" while the task may need it, and "not cleaned" once it is delivered. */
function presentLabel(item: Workspaced): string {
  return isLeftover(item) || item.status === 'delivered' ? '未清理' : '保留中';
}

export function resourceLabel(item: Workspaced, state: WorkspaceResourceState): string {
  switch (state) {
    case 'not_created':
      return '未创建';
    case 'present':
      return presentLabel(item);
    case 'missing':
      return '目录已不存在';
    case 'cleaned':
      return '已清理';
  }
}

/** One label for all three resources. Null when the server did not report them. */
export function workspaceSummary(item: Workspaced): { label: string; tone: Tone } | null {
  if (!item.workspace) return null;
  const { worktree, branch, files } = item.workspace;
  const created = [worktree, branch, files].filter((state) => state !== 'not_created');
  if (created.length === 0) return { label: '未创建', tone: 'neutral' };
  if (worktree === 'missing') return { label: 'Worktree 丢失', tone: 'warn' };

  const left = created.filter((state) => state === 'present').length;
  if (left === 0) return { label: '已清理', tone: 'ok' };
  if (left < created.length) return { label: '部分清理', tone: 'warn' };
  return { label: presentLabel(item), tone: isLeftover(item) ? 'warn' : 'neutral' };
}
