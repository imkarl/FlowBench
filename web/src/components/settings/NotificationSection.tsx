import { useState } from 'react';
import { useMutation, useQueryClient } from '@tanstack/react-query';
import { api } from '../../api';
import {
  normalizeNotificationSettings,
  type GeneralSettings,
  type NotificationSettings,
} from '../../types';
import {
  getBrowserNotificationPermission,
  requestBrowserNotificationPermission,
  sendTestBrowserNotification,
} from '../../utils/systemNotifications';
import { useToast } from '../ToastProvider';
import { SettingRow, SettingsSection, Switch } from '../ui';

const EVENTS = [
  { key: 'on_new_issue', title: '发现新 Issue', description: '匹配到新的 Issue 并加入队列时' },
  { key: 'on_blocker', title: '任务需要我处理', description: '等待决策，或因异常、合入冲突停下时' },
  { key: 'on_completed', title: '任务完成', description: '等待审批、已创建 PR 或已合入时' },
] as const;

/** Saves on every toggle, like system preferences; there is nothing to review before saving. */
export function NotificationSection({ general }: { general: GeneralSettings }) {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const [permission, setPermission] = useState(getBrowserNotificationPermission);
  const settings = normalizeNotificationSettings(general.notifications);
  const enabled = settings.system_notifications_enabled;

  const saveMut = useMutation({
    mutationFn: (next: NotificationSettings) => api.putNotificationSettings(next),
    onSuccess: (saved) => {
      queryClient.setQueryData<GeneralSettings>(
        ['general-settings'],
        (prev) => prev && { ...prev, notifications: normalizeNotificationSettings(saved) },
      );
    },
    onError: (e: Error) => pushToast('error', '通知设置保存失败', e.message),
  });

  const askPermission = async () => {
    const next = await requestBrowserNotificationPermission();
    setPermission(next);
    return next;
  };
  const toggleAll = async (next: boolean) => {
    if (next) await askPermission();
    saveMut.mutate({ ...settings, system_notifications_enabled: next });
  };
  const sendTest = async () => {
    const res = await sendTestBrowserNotification();
    setPermission(res.permission);
    pushToast(res.ok ? 'success' : 'warning', res.ok ? '测试通知已发送' : '无法发送通知', res.message);
  };

  return (
    <SettingsSection title="系统通知" description="页面右上角的通知列表始终会记录全部事件">
      <SettingRow
        title="开启系统通知"
        description="打开网页时由浏览器推送，关闭后由后台服务推送"
      >
        <Switch
          label="开启系统通知"
          checked={enabled}
          disabled={saveMut.isPending}
          onChange={(next) => void toggleAll(next)}
        />
      </SettingRow>
      {enabled && permission === 'default' && (
        <SettingRow title="浏览器还没有通知权限" description="授权后，点击通知可以直接打开任务">
          <button
            type="button"
            onClick={() => void askPermission()}
            className="fb-btn-secondary"
          >
            授权
          </button>
        </SettingRow>
      )}
      {enabled && permission === 'denied' && (
        <p className="py-3 text-[13px] text-warn">
          浏览器禁止了本站通知，请在地址栏的站点设置中允许。关闭网页后，后台服务仍会推送。
        </p>
      )}
      {EVENTS.map((event) => (
        <SettingRow key={event.key} title={event.title} description={event.description}>
          <Switch
            label={event.title}
            checked={settings[event.key]}
            disabled={!enabled || saveMut.isPending}
            onChange={(next) => saveMut.mutate({ ...settings, [event.key]: next })}
          />
        </SettingRow>
      ))}
      <SettingRow title="测试">
        <button type="button" onClick={() => void sendTest()} className="fb-btn-secondary">
          发送测试通知
        </button>
      </SettingRow>
    </SettingsSection>
  );
}
