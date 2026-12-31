import { CheckCircle2, FileText, FolderGit2, GitBranch, HardDrive } from 'lucide-react';
import type { WorkItem, WorkItemDetail, WorkItemStatus, WorkspaceResourceState } from '../types';
import { TONE_TEXT } from '../utils/workItem';
import {
  isLeftover,
  resourceLabel,
  WORKSPACE_RESOURCES,
  workspaceSummary,
} from '../utils/workspace';
import { ConfirmDialog } from './ConfirmDialog';
import { CopyButton } from './CopyButton';

const RESOURCE_ICON = { worktree: FolderGit2, branch: GitBranch, files: FileText };

/** List cell: one icon per resource, lit while it still exists, above a label for all three. */
export function WorkspaceBadge({ item }: { item: Pick<WorkItem, 'status' | 'workspace'> }) {
  const summary = workspaceSummary(item);
  const { workspace } = item;
  if (!workspace || !summary) return null;
  const details = WORKSPACE_RESOURCES.map(
    ({ key, label }) => `${label}${resourceLabel(item, workspace[key])}`,
  ).join('，');
  return (
    <span title={details} className="flex flex-col items-end gap-1">
      <span role="img" aria-label={details} className="flex gap-1.5">
        {WORKSPACE_RESOURCES.map(({ key }) => {
          const Icon = RESOURCE_ICON[key];
          const present = workspace[key] === 'present';
          return (
            <Icon
              key={key}
              className={`h-3.5 w-3.5 ${present ? TONE_TEXT[summary.tone] : 'text-line-strong'}`}
            />
          );
        })}
      </span>
      <span className={`text-xs ${TONE_TEXT[summary.tone]}`}>{summary.label}</span>
    </span>
  );
}

/** Statuses in which the server accepts a cleanup request. */
const CLEANABLE: WorkItemStatus[] = [
  'awaiting_approval',
  'delivered',
  'completed',
  'paused_by_user',
  'failed',
  'cancelled',
  'external_handling',
  'handed_over',
];

/**
 * The task was given up, or put away without being merged by FlowBench. The ordinary cleanup would
 * refuse such a branch, so discarding the work is offered instead.
 */
function isAbandoned({ work_item: item, integration }: WorkItemDetail): boolean {
  if (['cancelled', 'failed', 'external_handling', 'handed_over'].includes(item.status)) {
    return true;
  }
  const landed = item.status === 'completed' && Boolean(integration?.verified_head_sha);
  return Boolean(item.archived_at) && !landed;
}

/** The end of a path identifies the task; its beginning is the same for all of them. */
function shortPath(path: string): string {
  const parts = path.split('/');
  return parts.length > 3 ? `…/${parts.slice(-2).join('/')}` : path;
}

/** Cleanup still has something to remove, be it only the record of a missing directory. */
function isLeft(state: WorkspaceResourceState): boolean {
  return state === 'present' || state === 'missing';
}

export function WorkspaceCard({
  detail,
  isCleaning,
  onCleanup,
  onDiscard,
}: {
  detail: WorkItemDetail;
  isCleaning: boolean;
  onCleanup: () => void;
  /** Asked to remove everything, including work that is not merged. */
  onDiscard: () => void;
}) {
  const { work_item: item, integration, repository } = detail;
  const summary = workspaceSummary(item);
  const { workspace } = item;
  if (!workspace || !summary) return null;
  const anyLeft = WORKSPACE_RESOURCES.some(({ key }) => isLeft(workspace[key]));
  const stateTone: Record<WorkspaceResourceState, string> = {
    not_created: 'text-faint',
    present: isLeftover(item) ? TONE_TEXT.warn : 'text-fg',
    missing: TONE_TEXT.warn,
    cleaned: TONE_TEXT.ok,
  };

  const describe = {
    worktree: item.worktree_path && {
      text: shortPath(item.worktree_path),
      full: item.worktree_path,
      copy: 'Worktree 路径',
    },
    branch: item.branch_name && { text: item.branch_name, full: item.branch_name, copy: '分支名' },
    files: { text: '执行日志与临时产物', full: '', copy: '' },
  };

  return (
    <section aria-label="工作区" className="fb-card">
      <div className="flex items-center justify-between gap-2 border-b border-line px-4 py-3">
        <h2 className="flex items-center gap-2 text-sm font-semibold">
          <HardDrive className="h-4 w-4 text-faint" />
          工作区
        </h2>
        <span className={`text-xs font-medium ${TONE_TEXT[summary.tone]}`}>{summary.label}</span>
      </div>

      <ul className="space-y-2.5 px-4 py-3">
        {WORKSPACE_RESOURCES.map(({ key, label }) => {
          const state = workspace[key];
          const info = describe[key];
          const Icon = state === 'cleaned' ? CheckCircle2 : RESOURCE_ICON[key];
          const cls = stateTone[state];
          return (
            <li key={key} className="flex items-start gap-2.5 text-[13px]">
              <Icon className={`mt-0.5 h-4 w-4 shrink-0 ${cls}`} />
              <div className="min-w-0 flex-1">
                <div className="flex items-center justify-between gap-2">
                  <span className="font-medium">{label}</span>
                  <span className={`shrink-0 text-xs ${cls}`}>{resourceLabel(item, state)}</span>
                </div>
                {info && isLeft(state) && (
                  <div className="flex items-center justify-between gap-1 text-xs text-faint">
                    <span title={info.full || undefined} className="min-w-0 break-all">
                      {info.text}
                    </span>
                    {info.copy && <CopyButton label={info.copy} text={info.full} />}
                  </div>
                )}
              </div>
            </li>
          );
        })}
      </ul>

      {anyLeft ? (
        <div className="space-y-2 border-t border-line px-4 py-3">
          {!CLEANABLE.includes(item.status) ? (
            <p className="text-xs text-faint">任务还会用到这些内容，处理完后可以清理</p>
          ) : isAbandoned(detail) ? (
            <button
              type="button"
              disabled={isCleaning}
              onClick={onDiscard}
              className="fb-btn-secondary w-full text-danger"
            >
              {isCleaning ? '清理中...' : '放弃改动并清理'}
            </button>
          ) : (
            <>
              <button
                type="button"
                disabled={isCleaning}
                onClick={onCleanup}
                className="fb-btn-secondary w-full"
              >
                {isCleaning ? '清理中...' : '清理 Worktree、分支与本地文件'}
              </button>
              <p className="text-xs text-faint">
                分支合入 {repository?.default_branch || 'main'} 后才能清理，未合入的改动不会被删除
              </p>
            </>
          )}
        </div>
      ) : (
        integration?.cleaned_at && (
          <p className="break-words border-t border-line px-4 py-3 text-xs text-faint">
            {new Date(integration.cleaned_at).toLocaleString('zh-CN', {
              dateStyle: 'short',
              timeStyle: 'short',
            })}{' '}
            {integration.cleanup_summary || '已清理'}
          </p>
        )
      )}
    </section>
  );
}

/** Asks before removing work that was never merged. Rendered by the page, above its sidebar. */
export function DiscardWorkspaceDialog({
  open,
  defaultBranch,
  pending,
  onConfirm,
  onClose,
}: {
  open: boolean;
  defaultBranch: string;
  pending: boolean;
  onConfirm: () => void;
  onClose: () => void;
}) {
  return (
    <ConfirmDialog
      open={open}
      title="放弃改动并清理？"
      confirmLabel="放弃并清理"
      pendingLabel="清理中..."
      pending={pending}
      onConfirm={onConfirm}
      onClose={onClose}
    >
      <p className="text-fg">
        未提交的改动和未合入 {defaultBranch} 的本地提交会永久丢失，无法恢复。
      </p>
      <p>
        Worktree、本地分支、执行日志与临时产物都会被删除。任务记录、阶段结论和检查点会保留，已推送到远端的分支不受影响。
      </p>
    </ConfirmDialog>
  );
}
