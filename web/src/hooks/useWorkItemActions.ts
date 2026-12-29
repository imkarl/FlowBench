import { useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { useMutation, useQueryClient } from '@tanstack/react-query';
import { api, ApiClientError } from '../api';
import { useToast } from '../components/ToastProvider';
import { formatWorkItemRef, type WorkItem } from '../types';

export type ControlAction = 'pause' | 'resume' | 'cancel' | 'retry';

const CONTROL: Record<ControlAction, { run: (id: string) => Promise<WorkItem>; done: string }> = {
  pause: { run: api.pauseWorkItem, done: '任务已暂停' },
  resume: { run: api.resumeWorkItem, done: '任务已恢复' },
  cancel: { run: api.cancelWorkItem, done: '任务已取消，记录与恢复命令已保留' },
  retry: { run: (id) => api.retryWorkItem(id), done: '任务已重新排队' },
};

function describe(items: WorkItem[]): string {
  return items.length === 1
    ? `${formatWorkItemRef(items[0])} ${items[0].title}`
    : `共 ${items.length} 项`;
}

/** Work item mutations shared by the task list and the detail page. */
export function useWorkItemActions({ onDeleted }: { onDeleted?: (ids: string[]) => void } = {}) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const [deleteTargets, setDeleteTargets] = useState<WorkItem[]>([]);

  const refresh = () => {
    for (const key of ['work-items', 'work-item', 'diff', 'health']) {
      void queryClient.invalidateQueries({ queryKey: [key] });
    }
  };
  const fail = (title: string) => (e: Error) => {
    // 409 means the server's status guard refused: our copy of the item is stale.
    if (e instanceof ApiClientError && e.status === 409) refresh();
    pushToast('error', title, e.message);
  };

  const controlMut = useMutation({
    mutationFn: ({ item, action }: { item: WorkItem; action: ControlAction }) =>
      CONTROL[action].run(item.id),
    onSuccess: (_, { item, action }) => {
      refresh();
      pushToast('success', CONTROL[action].done, describe([item]));
    },
    onError: fail('操作失败'),
  });

  const archiveMut = useMutation({
    mutationFn: async (items: WorkItem[]) => {
      if (items.length === 1) await api.archiveWorkItem(items[0].id);
      else await api.batchArchiveWorkItems(items.map((i) => i.id));
      return items;
    },
    onSuccess: (items) => {
      refresh();
      pushToast('success', '已归档', describe(items), {
        label: '查看归档',
        onClick: () => navigate('/?view=archived'),
      });
    },
    onError: fail('归档失败'),
  });

  const unarchiveMut = useMutation({
    mutationFn: async (items: WorkItem[]) => {
      if (items.length === 1) await api.unarchiveWorkItem(items[0].id);
      else await api.batchUnarchiveWorkItems(items.map((i) => i.id));
      return items;
    },
    onSuccess: (items) => {
      refresh();
      pushToast('success', '已取消归档', describe(items));
    },
    onError: fail('取消归档失败'),
  });

  const deleteMut = useMutation({
    mutationFn: async (items: WorkItem[]) => {
      if (items.length === 1) {
        await api.deleteWorkItem(items[0].id);
        return [items[0].id];
      }
      return (await api.batchDeleteWorkItems(items.map((i) => i.id))).deleted_ids;
    },
    onSuccess: (ids, items) => {
      setDeleteTargets([]);
      void queryClient.invalidateQueries({ queryKey: ['work-items'] });
      void queryClient.invalidateQueries({ queryKey: ['health'] });
      pushToast('success', '已删除', items.length === 1 ? describe(items) : `共 ${ids.length} 项`);
      onDeleted?.(ids);
    },
    onError: fail('删除失败'),
  });

  const copyResumeCommand = async (item: WorkItem) => {
    const command = item.latest_resume_command;
    if (!command) return;
    try {
      await navigator.clipboard.writeText(command);
      pushToast('success', '已复制恢复命令', command);
    } catch {
      pushToast('error', '复制失败', command);
    }
  };

  return {
    copyResumeCommand: (item: WorkItem) => void copyResumeCommand(item),
    control: (item: WorkItem, action: ControlAction) => controlMut.mutate({ item, action }),
    archive: (items: WorkItem[]) => archiveMut.mutate(items),
    unarchive: (items: WorkItem[]) => unarchiveMut.mutate(items),
    requestDelete: setDeleteTargets,
    busy: controlMut.isPending || archiveMut.isPending || unarchiveMut.isPending,
    deletion: {
      targets: deleteTargets,
      pending: deleteMut.isPending,
      confirm: () => deleteMut.mutate(deleteTargets),
      cancel: () => setDeleteTargets([]),
    },
  };
}

export type WorkItemActions = ReturnType<typeof useWorkItemActions>;
