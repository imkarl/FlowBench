import type { AppNotification, NotificationKind, NotificationSettings } from '../types';
import { normalizeNotificationSettings } from '../types';

export type BrowserNotificationPermission = 'granted' | 'denied' | 'default' | 'unsupported';

const DEDUP_STORAGE_KEY = 'flowbench_dispatched_notification_ids';
const DEDUP_WINDOW_MS = 60_000;

function getNotificationCtor(): typeof Notification | null {
  if (typeof window === 'undefined') return null;
  const ctor = (window as unknown as { Notification?: typeof Notification }).Notification;
  return typeof ctor === 'function' ? ctor : null;
}

export function getBrowserNotificationPermission(): BrowserNotificationPermission {
  const ctor = getNotificationCtor();
  if (!ctor) return 'unsupported';
  const perm = ctor.permission;
  if (perm === 'granted' || perm === 'denied' || perm === 'default') {
    return perm;
  }
  return 'unsupported';
}

export async function requestBrowserNotificationPermission(): Promise<BrowserNotificationPermission> {
  const ctor = getNotificationCtor();
  if (!ctor) return 'unsupported';
  if (ctor.permission === 'granted' || ctor.permission === 'denied') {
    return ctor.permission;
  }
  try {
    const result = await ctor.requestPermission();
    if (result === 'granted' || result === 'denied' || result === 'default') {
      return result;
    }
    return getBrowserNotificationPermission();
  } catch {
    return getBrowserNotificationPermission();
  }
}

export function shouldTriggerSystemNotification(
  settings: Partial<NotificationSettings> | null | undefined,
  kind: NotificationKind,
): boolean {
  const normalized = normalizeNotificationSettings(settings);
  if (!normalized.system_notifications_enabled) return false;
  if (kind === 'new_issue') return normalized.on_new_issue;
  if (kind === 'blocker_raised') return normalized.on_blocker;
  if (kind === 'task_completed') return normalized.on_completed;
  return false;
}

function claimNotificationDispatchSlot(id: string): boolean {
  try {
    const now = Date.now();
    const raw = window.localStorage.getItem(DEDUP_STORAGE_KEY);
    const parsed: Array<{ id: string; ts: number }> = raw ? JSON.parse(raw) : [];
    const recent = Array.isArray(parsed)
      ? parsed.filter((entry) => entry && typeof entry.id === 'string' && now - entry.ts < DEDUP_WINDOW_MS)
      : [];
    if (recent.some((entry) => entry.id === id)) {
      return false;
    }
    recent.push({ id, ts: now });
    window.localStorage.setItem(DEDUP_STORAGE_KEY, JSON.stringify(recent.slice(-80)));
    return true;
  } catch {
    return true;
  }
}

export function dispatchBrowserSystemNotification(
  notification: AppNotification,
  onClick?: () => void,
): boolean {
  const ctor = getNotificationCtor();
  if (!ctor || ctor.permission !== 'granted') {
    return false;
  }
  if (!claimNotificationDispatchSlot(notification.id)) {
    return false;
  }
  try {
    const subtitle =
      notification.repo_full_name && notification.work_item_ref
        ? `[${notification.repo_full_name} ${notification.work_item_ref}] `
        : notification.repo_full_name
          ? `[${notification.repo_full_name}] `
          : '';
    const instance = new ctor(notification.title, {
      body: `${subtitle}${notification.body}`,
      icon: '/favicon-32x32.png',
      tag: notification.id,
    });
    instance.onclick = () => {
      try {
        window.focus();
      } catch {
        // ignore focus errors
      }
      onClick?.();
      instance.close();
    };
    return true;
  } catch {
    return false;
  }
}

export async function sendTestBrowserNotification(onClick?: () => void): Promise<{
  ok: boolean;
  permission: BrowserNotificationPermission;
  message: string;
}> {
  const current = getBrowserNotificationPermission();
  if (current === 'unsupported') {
    return {
      ok: false,
      permission: 'unsupported',
      message: '当前浏览器或非安全上下文不支持 Web 系统通知',
    };
  }
  const permission =
    current === 'default' ? await requestBrowserNotificationPermission() : current;
  if (permission !== 'granted') {
    return {
      ok: false,
      permission,
      message:
        permission === 'denied'
          ? '浏览器已禁用通知权限，请在浏览器站点设置中允许 FlowBench 发送通知'
          : '尚未授予浏览器通知权限',
    };
  }

  const ctor = getNotificationCtor();
  if (!ctor) {
    return { ok: false, permission: 'unsupported', message: '浏览器通知接口不可用' };
  }
  try {
    const instance = new ctor('FlowBench 系统通知已就绪', {
      body: '发现新 Issue、遇到卡点或任务完成时，将在此收到提醒并支持一键跳转。',
      icon: '/favicon-32x32.png',
      tag: `flowbench-test-${Date.now()}`,
    });
    instance.onclick = () => {
      try {
        window.focus();
      } catch {
        // ignore
      }
      onClick?.();
      instance.close();
    };
    return {
      ok: true,
      permission: 'granted',
      message: '已发送测试系统通知',
    };
  } catch (err) {
    return {
      ok: false,
      permission,
      message: err instanceof Error ? err.message : '发送系统通知失败',
    };
  }
}

export function formatRelativeTime(iso: string): string {
  const ts = Date.parse(iso);
  if (Number.isNaN(ts)) return iso;
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 45) return '刚刚';
  if (diffSec < 3600) return `${Math.floor(diffSec / 60)} 分钟前`;
  if (diffSec < 86400) return `${Math.floor(diffSec / 3600)} 小时前`;
  if (diffSec < 86400 * 7) return `${Math.floor(diffSec / 86400)} 天前`;
  const d = new Date(ts);
  const mm = String(d.getMonth() + 1).padStart(2, '0');
  const dd = String(d.getDate()).padStart(2, '0');
  const hh = String(d.getHours()).padStart(2, '0');
  const min = String(d.getMinutes()).padStart(2, '0');
  return `${mm}-${dd} ${hh}:${min}`;
}
