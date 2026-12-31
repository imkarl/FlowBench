import { useState } from 'react';
import { Link } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { TriangleAlert } from 'lucide-react';
import { api } from '../api';
import { formatWorkItemRef, isProblemWorkItem, type WorkItem } from '../types';
import { assistTopics, putOffQuestions, questionMessage } from '../utils/externalAssist';
import { workItemPath } from '../utils/workItem';
import { AssistTopics, MessageToSend } from './ExternalAssistCard';
import { Modal } from './Modal';
import { useToast } from './ToastProvider';
import { EmptyState, Skeleton } from './ui';

/** What a waiting task waits for, and how it goes on. */
export function WaitingFor({ item }: { item: WorkItem }) {
  return (
    <div className="min-w-0 text-[13px]">
      <h2 className="break-words font-semibold [overflow-wrap:anywhere]">
        正在等待：{item.waiting_external_note || item.status_summary}
      </h2>
      <p className="mt-0.5 text-faint">
        {isProblemWorkItem(item)
          ? '拿到信息后，在下面补充并恢复任务。'
          : 'Issue 有新评论或更新时会自动恢复；如果已经拿到答复，也可以在下面补充并立即恢复。'}
      </p>
    </div>
  );
}

/** Puts a waiting task back to work, with the reply if there is one. */
export function ReplyForm({
  item,
  disabled = false,
  onPendingChange,
  onResumed,
}: {
  item: WorkItem;
  disabled?: boolean;
  onPendingChange?: (pending: boolean) => void;
  onResumed?: () => void;
}) {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const [reply, setReply] = useState('');
  const text = reply.trim();

  const resumeMut = useMutation({
    mutationFn: () => api.retryWorkItem(item.id, { feedback: text || undefined }),
    onMutate: () => onPendingChange?.(true),
    onSettled: () => onPendingChange?.(false),
    onSuccess: () => {
      setReply('');
      for (const key of [['work-item', item.id], ['diff', item.id], ['work-items'], ['health']]) {
        void queryClient.invalidateQueries({ queryKey: key });
      }
      pushToast('success', '任务已恢复', text ? '答复会交给 Agent' : undefined);
      onResumed?.();
    },
    onError: (e: Error) => pushToast('error', '恢复失败', e.message),
  });

  return (
    <div className="space-y-1.5">
      <div className="flex flex-wrap items-end gap-2">
        <textarea
          aria-label="补充外部回复信息"
          rows={2}
          value={reply}
          onChange={(e) => setReply(e.target.value)}
          placeholder="补充答复或复测结论（可选）"
          className="fb-input min-w-60 flex-1"
        />
        <button
          type="button"
          disabled={disabled || resumeMut.isPending}
          onClick={() => resumeMut.mutate()}
          className="fb-btn-primary"
        >
          {resumeMut.isPending ? '恢复中...' : text ? '带上答复并恢复' : '直接恢复'}
        </button>
      </div>
      {!text && (
        <p className="text-xs text-faint">
          Agent 看不到对方在别处的回复，不填写就恢复，可能会再次提出同样的问题。
        </p>
      )}
    </div>
  );
}

/** Takes the reply a task waits for without leaving the task list. */
export function ReplyDialog({ item, onClose }: { item: WorkItem; onClose: () => void }) {
  const [pending, setPending] = useState(false);
  const query = useQuery({
    queryKey: ['work-item', item.id],
    queryFn: () => api.getWorkItem(item.id),
    // An update of the issue may resume the task while this is open.
    refetchInterval: 4000,
    refetchOnMount: 'always',
  });
  const current = query.data?.work_item ?? item;
  const waiting = current.status === 'waiting_external';
  const blockers = query.data?.blockers ?? [];
  const topics = assistTopics(blockers);
  const questions = putOffQuestions(blockers);

  return (
    <Modal
      open
      size="lg"
      title="填写答复"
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
      <div className="mt-3">
        {waiting ? (
          <WaitingFor item={current} />
        ) : (
          <p className="text-[13px] text-muted">这项任务已经不在等待回复，不需要再填写。</p>
        )}
      </div>
      {waiting && (
        <div className="-mx-5 mt-4 border-t border-line">
          {query.data ? (
            <>
              <AssistTopics topics={topics} />
              {questions.length > 0 && (
                <div className="space-y-3 px-5 py-4">
                  {questions.map((b) => (
                    <MessageToSend key={b.id} label="待确认的内容" text={questionMessage(b)} />
                  ))}
                </div>
              )}
            </>
          ) : query.isError ? (
            <EmptyState
              icon={TriangleAlert}
              title="无法加载请求内容"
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
      )}
      <div
        className={`-mx-5 -mb-5 border-line px-5 py-3 ${
          topics.length + questions.length > 0 ? 'border-t' : ''
        }`}
      >
        {/* Stays in place when the task moves on, so that what was typed is not lost. */}
        <ReplyForm
          item={current}
          disabled={!query.data || !waiting}
          onPendingChange={setPending}
          onResumed={onClose}
        />
      </div>
    </Modal>
  );
}
