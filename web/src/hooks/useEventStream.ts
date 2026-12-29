import { useEffect, useRef, useState } from 'react';
import { type QueryClient, useQueryClient } from '@tanstack/react-query';
import { api } from '../api';
import type { AppNotification, FlowBenchEvent, GeneralSettings } from '../types';
import { useToast, type ToastTone } from '../components/ToastProvider';
import {
  dispatchBrowserSystemNotification,
  shouldTriggerSystemNotification,
} from '../utils/systemNotifications';
import { sharedEventStreamHub } from './eventStreamHub';

export interface UseEventStreamOptions {
  onNavigate?: (to: string) => void;
}

function toneForNotification(notif: AppNotification): ToastTone {
  if (notif.kind === 'blocker_raised' || notif.severity === 'warning') return 'warning';
  if (notif.kind === 'task_completed' || notif.severity === 'success') return 'success';
  if (notif.severity === 'error') return 'error';
  return 'info';
}

// Track recently invalidated event keys per QueryClient so multiple mounted hooks in the same tab
// (e.g. Layout + WorkItemDetailPage) never fire duplicate invalidation storms for the same event.
const invalidatedEventsByClient = new WeakMap<QueryClient, Set<string>>();
const MAX_TRACKED_EVENT_KEYS = 240;

function markEventInvalidated(queryClient: QueryClient, ev: FlowBenchEvent): boolean {
  let seen = invalidatedEventsByClient.get(queryClient);
  if (!seen) {
    seen = new Set<string>();
    invalidatedEventsByClient.set(queryClient, seen);
  }
  const key =
    typeof ev.event_id === 'number' && ev.event_id > 0
      ? `id:${ev.event_id}`
      : `sig:${ev.event_type}:${ev.timestamp ?? ''}:${ev.work_item_id ?? ''}:${ev.stage_run_id ?? ''}:${ev.payload?.session_id ?? ''}`;

  if (seen.has(key)) {
    return false;
  }
  seen.add(key);
  if (seen.size > MAX_TRACKED_EVENT_KEYS) {
    const oldest = seen.values().next().value;
    if (oldest) seen.delete(oldest);
  }
  return true;
}

function invalidateQueriesForEvent(queryClient: QueryClient, ev: FlowBenchEvent): void {
  if (!markEventInvalidated(queryClient, ev)) {
    return;
  }

  if (ev.event_type === 'notification_created' || ev.event_type === 'notifications_updated') {
    void queryClient.invalidateQueries({ queryKey: ['notifications'] });
    void queryClient.invalidateQueries({ queryKey: ['health'] });
    return;
  }

  if (ev.event_type === 'settings_updated') {
    void queryClient.invalidateQueries({ queryKey: ['general-settings'] });
    return;
  }

  if (ev.event_type === 'import_session_updated') {
    void queryClient.invalidateQueries({ queryKey: ['import', ev.payload.session_id] });
    void queryClient.invalidateQueries({ queryKey: ['imports'] });
    return;
  }

  if (ev.event_type === 'agent_cooldowns_updated') {
    void queryClient.invalidateQueries({ queryKey: ['agent-cooldowns'] });
    void queryClient.invalidateQueries({ queryKey: ['health'] });
    return;
  }

  void queryClient.invalidateQueries({ queryKey: ['health'] });
  void queryClient.invalidateQueries({ queryKey: ['work-items'] });
  if (ev.event_type === 'work_item_deleted') {
    void queryClient.invalidateQueries({ queryKey: ['notifications'] });
  }
  if (ev.work_item_id) {
    void queryClient.invalidateQueries({ queryKey: ['work-item', ev.work_item_id] });
    void queryClient.invalidateQueries({ queryKey: ['diff', ev.work_item_id] });
  }
  if (ev.stage_run_id) {
    void queryClient.invalidateQueries({ queryKey: ['run-logs', ev.stage_run_id] });
  }
}

export function useEventStream(workItemId?: string, options?: UseEventStreamOptions) {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const [liveEvents, setLiveEvents] = useState<FlowBenchEvent[]>([]);
  const [connected, setConnected] = useState(false);

  const onNavigateRef = useRef(options?.onNavigate);
  onNavigateRef.current = options?.onNavigate;

  const handledNotificationIdsRef = useRef<Set<string>>(new Set());

  useEffect(() => {
    setLiveEvents([]);
  }, [workItemId]);

  useEffect(() => {
    return sharedEventStreamHub.subscribe({
      onConnectionChange: (isConnected) => {
        setConnected(isConnected);
      },
      onEvent: (ev) => {
        if (ev.event_type === 'stream_log') {
          // Only collect streaming logs when subscribed to a specific work item, avoiding
          // unnecessary full-Layout re-renders on every live agent output chunk.
          if (workItemId && ev.work_item_id === workItemId) {
            setLiveEvents((prev) => [...prev.slice(-240), ev]);
          }
          return;
        }

        // Scoped subscribers only react to events matching their work item (or global events
        // without a work_item_id) when mounted standalone without Layout.
        if (workItemId && ev.work_item_id && ev.work_item_id !== workItemId) {
          return;
        }

        invalidateQueriesForEvent(queryClient, ev);

        if (ev.event_type === 'notification_created' && !workItemId) {
          // Only the global Layout event stream dispatches toasts & browser system notifications
          // so viewing a WorkItemDetailPage never duplicates alerts.
          const notif = ev.payload as unknown as AppNotification;
          if (
            notif &&
            typeof notif.id === 'string' &&
            !handledNotificationIdsRef.current.has(notif.id)
          ) {
            handledNotificationIdsRef.current.add(notif.id);
            if (handledNotificationIdsRef.current.size > 200) {
              const oldest = handledNotificationIdsRef.current.values().next().value;
              if (oldest) handledNotificationIdsRef.current.delete(oldest);
            }

            const openWorkItem = notif.work_item_id
              ? () => {
                  void api
                    .markNotificationRead(notif.id)
                    .then(() => {
                      void queryClient.invalidateQueries({ queryKey: ['notifications'] });
                      void queryClient.invalidateQueries({ queryKey: ['health'] });
                    })
                    .catch(() => {});
                  onNavigateRef.current?.(
                    `/work-items/${encodeURIComponent(notif.work_item_id!)}`,
                  );
                }
              : undefined;

            pushToast(
              toneForNotification(notif),
              notif.title,
              notif.body,
              openWorkItem ? { label: '查看任务', onClick: openWorkItem } : undefined,
            );

            const cachedGeneral = queryClient.getQueryData<GeneralSettings>(['general-settings']);
            if (shouldTriggerSystemNotification(cachedGeneral?.notifications, notif.kind)) {
              dispatchBrowserSystemNotification(notif, openWorkItem);
            }
          }
        }
      },
    });
  }, [queryClient, workItemId, pushToast]);

  return { liveEvents, connected };
}
