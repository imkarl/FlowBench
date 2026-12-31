import { useMutation, useQueryClient } from '@tanstack/react-query';
import { api } from '../api';
import type { DecisionPayload } from '../components/BlockerDecisionPanel';
import { useToast } from '../components/ToastProvider';
import type { WaitExternalPayload } from '../types';

/** Settling a task's open blockers, shared by the decision dialog and the detail page. */
export function useDecisionActions(
  workItemId: string,
  { onSettled }: { onSettled?: () => void } = {},
) {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();

  const settled = () => {
    for (const key of [['work-item', workItemId], ['diff', workItemId], ['work-items'], ['health']]) {
      void queryClient.invalidateQueries({ queryKey: key });
    }
    onSettled?.();
  };

  const decisionMut = useMutation({
    mutationFn: (payload: DecisionPayload) => api.submitDecisions(workItemId, payload),
    onSuccess: (updated) => {
      settled();
      if (updated.status === 'waiting_external') {
        pushToast('success', '决策已提交，等待外部协助', '可在任务页复制协助内容');
      } else if (updated.status === 'external_handling') {
        pushToast('success', '决策已提交，需外部处理', '任务已移到「已搁置」，可在那里转交');
      } else {
        pushToast('success', '决策已提交', '任务会带着你的选择继续');
      }
    },
    onError: (e: Error) => pushToast('error', '提交决策失败', e.message),
  });
  const waitMut = useMutation({
    mutationFn: (payload: WaitExternalPayload) => api.waitExternalWorkItem(workItemId, payload),
    onSuccess: (updated) => {
      settled();
      pushToast('success', '已搁置，等待外部回复', updated.status_summary);
    },
    onError: (e: Error) => pushToast('error', '操作失败', e.message),
  });

  return {
    submit: (payload: DecisionPayload) => decisionMut.mutate(payload),
    waitExternal: (payload: WaitExternalPayload) => waitMut.mutate(payload),
    isSubmitting: decisionMut.isPending,
    isWaitingExternalSubmitting: waitMut.isPending,
  };
}
