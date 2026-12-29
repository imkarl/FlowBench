import { useEffect, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  BellOff,
  CheckCircle2,
  CircleAlert,
  Inbox,
  Mail,
  MailOpen,
  Settings,
  Trash2,
  X,
  type LucideIcon,
} from 'lucide-react';
import { api } from '../api';
import type { AppNotification, NotificationKind } from '../types';
import { formatRelativeTime } from '../utils/systemNotifications';
import { workItemPath } from '../utils/workItem';
import { useToast } from './ToastProvider';
import { EmptyState, Tabs } from './ui';

interface NotificationCenterDrawerProps {
  open: boolean;
  onClose: () => void;
}

const KIND_ICON: Record<NotificationKind, { icon: LucideIcon; cls: string }> = {
  new_issue: { icon: Inbox, cls: 'text-accent' },
  blocker_raised: { icon: CircleAlert, cls: 'text-warn' },
  task_completed: { icon: CheckCircle2, cls: 'text-ok' },
};

export function NotificationCenterDrawer({ open, onClose }: NotificationCenterDrawerProps) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const [view, setView] = useState<'all' | 'unread'>('all');

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [open, onClose]);

  const { data, isLoading } = useQuery({
    queryKey: ['notifications'],
    queryFn: () => api.listNotifications({ limit: 150 }),
    enabled: open,
  });
  const notifications = data?.notifications ?? [];
  const unread = notifications.filter((n) => !n.read_at);
  const readCount = notifications.length - unread.length;
  const visible = view === 'unread' ? unread : notifications;

  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: ['notifications'] });
    void queryClient.invalidateQueries({ queryKey: ['health'] });
  };
  const onError = (e: Error) => pushToast('error', '通知操作失败', e.message);

  const setReadMut = useMutation({
    mutationFn: ({ id, read }: { id: string; read: boolean }) =>
      read ? api.markNotificationRead(id) : api.markNotificationUnread(id),
    onSuccess: refresh,
    onError,
  });
  const markAllReadMut = useMutation({
    mutationFn: () => api.markAllNotificationsRead(),
    onSuccess: refresh,
    onError,
  });
  const deleteMut = useMutation({
    mutationFn: (id: string) => api.deleteNotification(id),
    onSuccess: refresh,
    onError,
  });
  const clearReadMut = useMutation({
    mutationFn: () => api.clearNotifications(true),
    onSuccess: refresh,
    onError,
  });

  if (!open) return null;

  const openNotification = (n: AppNotification) => {
    if (!n.read_at) setReadMut.mutate({ id: n.id, read: true });
    if (n.work_item_id) {
      onClose();
      navigate(workItemPath(n.work_item_id));
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-black/60 animate-fb-fade"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label="通知"
        className="flex h-full w-full max-w-[400px] flex-col border-l border-line bg-surface animate-fb-drawer"
      >
        <div className="flex items-center justify-between py-3 pl-5 pr-3">
          <h2 className="text-[15px] font-semibold">通知</h2>
          <div className="flex items-center">
            <button
              type="button"
              onClick={() => {
                onClose();
                navigate('/settings#section-notifications');
              }}
              aria-label="通知设置"
              title="通知设置"
              className="fb-icon-btn"
            >
              <Settings className="h-4 w-4" />
            </button>
            <button type="button" onClick={onClose} aria-label="关闭通知" className="fb-icon-btn">
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        <div className="flex items-center justify-between gap-2 border-b border-line px-3 pb-2">
          <Tabs
            label="通知筛选"
            value={view}
            onChange={setView}
            items={[
              { id: 'all', label: '全部' },
              { id: 'unread', label: '未读', count: unread.length },
            ]}
          />
          {unread.length > 0 ? (
            <button
              type="button"
              disabled={markAllReadMut.isPending}
              onClick={() => markAllReadMut.mutate()}
              className="fb-btn-ghost"
            >
              全部已读
            </button>
          ) : (
            readCount > 0 && (
              <button
                type="button"
                disabled={clearReadMut.isPending}
                onClick={() => clearReadMut.mutate()}
                className="fb-btn-ghost"
              >
                清空已读
              </button>
            )
          )}
        </div>

        <div className="flex-1 overflow-y-auto">
          {isLoading ? null : visible.length === 0 ? (
            <EmptyState icon={BellOff} title={view === 'unread' ? '没有未读通知' : '还没有通知'}>
              发现新 Issue、任务需要决策或处理完成时，会出现在这里。
            </EmptyState>
          ) : (
            <ul className="divide-y divide-line">
              {visible.map((n) => {
                const { icon: Icon, cls } = KIND_ICON[n.kind] ?? KIND_ICON.new_issue;
                const isUnread = !n.read_at;
                return (
                  <li
                    key={n.id}
                    className={`group relative flex gap-3 px-5 py-3 transition-colors hover:bg-raised/60 ${
                      isUnread ? '' : 'opacity-60'
                    }`}
                  >
                    <Icon className={`mt-0.5 h-4 w-4 shrink-0 ${cls}`} />
                    <div className="min-w-0 flex-1">
                      <button
                        type="button"
                        onClick={() => openNotification(n)}
                        className={`text-left text-[13px] after:absolute after:inset-0 ${
                          isUnread ? 'font-medium' : ''
                        }`}
                      >
                        {n.title}
                      </button>
                      <p className="mt-0.5 line-clamp-2 text-xs text-muted">{n.body}</p>
                      <div className="mt-1 flex h-6 items-center justify-between text-xs text-faint">
                        <span className="truncate">
                          {[n.repo_full_name, formatRelativeTime(n.created_at)]
                            .filter(Boolean)
                            .join(' · ')}
                        </span>
                        <span className="relative z-10 flex opacity-0 transition-opacity focus-within:opacity-100 group-hover:opacity-100 pointer-coarse:opacity-100">
                          <button
                            type="button"
                            aria-label={isUnread ? `标为已读 ${n.title}` : `标为未读 ${n.title}`}
                            title={isUnread ? '标为已读' : '标为未读'}
                            onClick={() => setReadMut.mutate({ id: n.id, read: isUnread })}
                            className="fb-icon-btn h-6 w-6"
                          >
                            {isUnread ? (
                              <MailOpen className="h-3.5 w-3.5" />
                            ) : (
                              <Mail className="h-3.5 w-3.5" />
                            )}
                          </button>
                          <button
                            type="button"
                            aria-label={`删除通知 ${n.title}`}
                            title="删除"
                            onClick={() => deleteMut.mutate(n.id)}
                            className="fb-icon-btn h-6 w-6 hover:text-danger"
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                          </button>
                        </span>
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </div>
    </div>
  );
}
