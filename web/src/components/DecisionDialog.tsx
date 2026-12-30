import { Link } from 'react-router-dom';
import { useQuery } from '@tanstack/react-query';
import { CircleCheck, TriangleAlert } from 'lucide-react';
import { api } from '../api';
import { useDecisionActions } from '../hooks/useDecisionActions';
import { formatWorkItemRef, isProblemWorkItem, type WorkItem } from '../types';
import { decisionHeading, workItemPath } from '../utils/workItem';
import { BlockerDecisionPanel } from './BlockerDecisionPanel';
import { Modal } from './Modal';
import { EmptyState, Skeleton } from './ui';

/** Settles a task's open blockers without leaving the task list. */
export function DecisionDialog({ item, onClose }: { item: WorkItem; onClose: () => void }) {
  const query = useQuery({
    queryKey: ['work-item', item.id],
    queryFn: () => api.getWorkItem(item.id),
    refetchInterval: 4000,
    refetchOnMount: 'always',
  });
  const decision = useDecisionActions(item.id, { onSettled: onClose });
  const pending = decision.isSubmitting || decision.isWaitingExternalSubmitting;

  const blockers = query.data?.blockers ?? [];
  const open = blockers.filter((b) => b.status === 'open');
  const current = query.data?.work_item ?? item;

  const renderBody = () => {
    if (open.length > 0) {
      return (
        <BlockerDecisionPanel
          key={open.map((b) => b.id).join()}
          bare
          blockers={blockers}
          isSubmitting={decision.isSubmitting}
          isGitHubIssue={!isProblemWorkItem(current)}
          isWaitingExternalSubmitting={decision.isWaitingExternalSubmitting}
          onSubmit={decision.submit}
          onWaitExternal={
            current.status === 'paused_for_decision' ? decision.waitExternal : undefined
          }
        />
      );
    }
    if (query.isError) {
      return (
        <EmptyState
          icon={TriangleAlert}
          title="无法加载决策内容"
          action={
            <button
              type="button"
              onClick={() => void query.refetch()}
              className="fb-btn-secondary"
            >
              重试
            </button>
          }
        >
          {query.error.message}
        </EmptyState>
      );
    }
    // A cached copy may predate the blockers, so only a fresh one can say there are none.
    if (!query.isFetchedAfterMount) {
      return (
        <div className="p-5">
          <Skeleton rows={3} />
        </div>
      );
    }
    return <EmptyState icon={CircleCheck} title="这项任务已经没有待决策的问题" />;
  };

  return (
    <Modal
      open
      size="lg"
      title={open.length > 0 ? decisionHeading(open.length) : '待决策'}
      onClose={() => {
        if (!pending) onClose();
      }}
    >
      <div className="flex items-baseline justify-between gap-4 text-[13px]">
        <p title={item.title} className="min-w-0 truncate text-muted">
          <span className="text-faint">{formatWorkItemRef(item)}</span> {item.title}
        </p>
        <Link to={workItemPath(item.id)} className="fb-link shrink-0">
          查看任务详情
        </Link>
      </div>
      <div className="-mx-5 -mb-5 mt-3 border-t border-line">{renderBody()}</div>
    </Modal>
  );
}
