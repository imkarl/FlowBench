import {
  Archive,
  ArchiveRestore,
  Ban,
  Copy,
  ExternalLink,
  GitPullRequest,
  Pause,
  Play,
  RotateCcw,
  Trash2,
} from 'lucide-react';
import type { WorkItemActions } from '../hooks/useWorkItemActions';
import { canArchiveWorkItem, isProblemWorkItem, type WorkItem } from '../types';
import { canCancel, canPause, canResume, canRetry } from '../utils/workItem';
import type { MenuEntry } from './Menu';

export type PrimaryControl = 'pause' | 'resume' | 'retry' | 'reply' | 'handover' | 'archive' | 'unarchive';

/** The state change most likely wanted next, shown as a button beside the menu. */
export function primaryControl(item: WorkItem): PrimaryControl | null {
  if (item.archived_at) return 'unarchive';
  if (item.status === 'external_handling') return 'handover';
  if (canArchiveWorkItem(item)) return 'archive';
  if (canRetry(item.status)) return 'retry';
  // Resuming without the reply mostly leads to the same question again.
  if (item.status === 'waiting_external') return 'reply';
  if (canResume(item.status)) return 'resume';
  return null;
}

/**
 * Everything that can be done to a work item, in the order used by both the list and the detail
 * page. `shown` is the control that already has its own button.
 */
export function workItemMenu(
  item: WorkItem,
  actions: WorkItemActions,
  shown: PrimaryControl | null,
): Array<MenuEntry | false | null | undefined> {
  return [
    shown !== 'pause' && canPause(item.status) && {
      label: '暂停',
      icon: Pause,
      onSelect: () => actions.control(item, 'pause'),
    },
    shown !== 'resume' && shown !== 'reply' && canResume(item.status) && {
      label: '恢复',
      icon: Play,
      onSelect: () => actions.control(item, 'resume'),
    },
    shown !== 'retry' && canRetry(item.status) && {
      label: '重新处理',
      icon: RotateCcw,
      onSelect: () => actions.control(item, 'retry'),
    },
    canCancel(item.status) && {
      label: '取消任务',
      icon: Ban,
      onSelect: () => actions.control(item, 'cancel'),
    },
    'separator',
    Boolean(item.pr_url) && {
      label: item.pr_number ? `打开 PR #${item.pr_number}` : '打开 PR',
      icon: GitPullRequest,
      href: item.pr_url!,
    },
    Boolean(item.html_url) && {
      label: isProblemWorkItem(item) ? '打开来源表格' : '在 GitHub 打开 Issue',
      icon: ExternalLink,
      href: item.html_url,
    },
    Boolean(item.latest_resume_command) && {
      label: '复制终端恢复命令',
      icon: Copy,
      onSelect: () => actions.copyResumeCommand(item),
    },
    'separator',
    shown !== 'archive' && canArchiveWorkItem(item) && {
      label: '归档',
      icon: Archive,
      onSelect: () => actions.archive([item]),
    },
    shown !== 'unarchive' && Boolean(item.archived_at) && {
      label: '取消归档',
      icon: ArchiveRestore,
      onSelect: () => actions.unarchive([item]),
    },
    {
      label: '删除…',
      icon: Trash2,
      danger: true,
      onSelect: () => actions.requestDelete([item]),
    },
  ];
}
