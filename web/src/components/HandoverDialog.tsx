import { Link } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { TriangleAlert } from 'lucide-react';
import { api, ApiClientError } from '../api';
import { formatWorkItemRef, type WorkItem, type WorkItemDetail } from '../types';
import { handovers } from '../utils/externalAssist';
import { workItemPath } from '../utils/workItem';
import { Clamp } from './Clamp';
import { MessageToSend } from './ExternalAssistCard';
import { ImagePreviewProvider } from './ImagePreviewProvider';
import { Markdown } from './Markdown';
import { Modal } from './Modal';
import { useToast } from './ToastProvider';
import { EmptyState, Skeleton } from './ui';

/** Why the task goes to someone else, to whom, and what to send them. */
export function HandoverDetails({ detail }: { detail: WorkItemDetail }) {
  const entries = handovers(detail);
  if (entries.length === 0) {
    return (
      <p className="px-5 py-4 text-[13px] text-faint">
        没有找到可转交的内容，请到任务详情中查看分析结论。
      </p>
    );
  }
  return (
    <div className="divide-y divide-line">
      {entries.map(({ key, reason, party, message }) => (
        <div key={key} className="space-y-4 px-5 py-4">
          {reason && (
            <div>
              <h3 className="text-xs text-faint">转交原因</h3>
              <Markdown text={reason} className="mt-0.5 text-sm text-fg" />
            </div>
          )}
          <div>
            <h3 className="text-xs text-faint">转交给</h3>
            <p className="mt-0.5 text-sm font-medium text-fg">{party || '未指明'}</p>
          </div>
          <MessageToSend label="转交内容" text={message} />
        </div>
      ))}
    </div>
  );
}

/** Everything needed to hand a task over by hand, and the step that confirms it was done. */
export function HandoverDialog({ item, onClose }: { item: WorkItem; onClose: () => void }) {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const query = useQuery({
    queryKey: ['work-item', item.id],
    queryFn: () => api.getWorkItem(item.id),
    refetchOnMount: 'always',
  });
  const refresh = () => {
    for (const key of [['work-item', item.id], ['work-items'], ['health']]) {
      void queryClient.invalidateQueries({ queryKey: key });
    }
  };
  const completeMut = useMutation({
    mutationFn: () => api.completeHandover(item.id),
    onSuccess: () => {
      refresh();
      pushToast('success', '已完成转交', '任务已移到「已结束」');
      onClose();
    },
    onError: (e: Error) => {
      // 409: the task has moved on since the list was loaded.
      if (e instanceof ApiClientError && e.status === 409) refresh();
      pushToast('error', '操作失败', e.message);
    },
  });

  const detail = query.data;
  const current = detail?.work_item ?? item;
  const waiting = current.status === 'external_handling';

  return (
    <Modal
      open
      size="lg"
      title="转交任务"
      onClose={() => {
        if (!completeMut.isPending) onClose();
      }}
    >
      <ImagePreviewProvider>
        <section aria-label="问题原文">
          <div className="flex items-baseline justify-between gap-4 text-[13px]">
            <h3 className="text-xs text-faint">问题原文</h3>
            <Link to={workItemPath(item.id)} className="fb-link shrink-0">
              查看任务详情
            </Link>
          </div>
          <p className="mt-0.5 break-words text-sm font-medium text-fg [overflow-wrap:anywhere]">
            <span className="text-faint">{formatWorkItemRef(current)}</span> {current.title}
          </p>
          {current.body.trim() && (
            <div className="mt-2">
              <Clamp maxHeight={160}>
                <Markdown text={current.body} />
              </Clamp>
            </div>
          )}
        </section>
      </ImagePreviewProvider>
      <div className="-mx-5 mt-4 border-t border-line">
        {detail ? (
          <HandoverDetails detail={detail} />
        ) : query.isError ? (
          <EmptyState
            icon={TriangleAlert}
            title="无法加载转交内容"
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
        ) : (
          <div className="p-5">
            <Skeleton rows={3} />
          </div>
        )}
      </div>
      <div className="-mx-5 -mb-5 flex flex-wrap items-center justify-between gap-3 border-t border-line px-5 py-3">
        <p className="text-[13px] text-faint">
          {waiting ? '把内容发给对方后再确认，任务会移到「已结束」。' : '这项任务已经不需要转交。'}
        </p>
        <div className="ml-auto flex gap-2">
          <button
            type="button"
            disabled={completeMut.isPending}
            onClick={onClose}
            className="fb-btn-ghost"
          >
            稍后处理
          </button>
          <button
            type="button"
            disabled={!detail || !waiting || completeMut.isPending}
            onClick={() => completeMut.mutate()}
            className="fb-btn-primary"
          >
            {completeMut.isPending ? '提交中...' : '完成转交'}
          </button>
        </div>
      </div>
    </Modal>
  );
}
