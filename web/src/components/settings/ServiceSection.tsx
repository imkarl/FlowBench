import { useEffect, useMemo, useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { api, setStoredAuthToken } from '../../api';
import { useDraft } from '../../hooks/useDraft';
import type { ServerSettings } from '../../types';
import { useToast } from '../ToastProvider';
import { Field, SettingRow, SettingsSection, Skeleton, Switch } from '../ui';

const MIN_PORT = 1024;
const MAX_PORT = 65535;
const REBIND_TIMEOUT_MS = 12_000;
const REBIND_POLL_MS = 400;

export function ServiceSection() {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const [switchingTo, setSwitchingTo] = useState<string | null>(null);
  const pollTimer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearInterval(pollTimer.current), []);

  const { data: server } = useQuery({
    queryKey: ['server-settings'],
    queryFn: api.getServerSettings,
  });
  const { data: autostart } = useQuery({ queryKey: ['autostart'], queryFn: api.getAutostart });

  const source = useMemo(
    () => server && { host: server.host, port: server.port, token: server.auth_token ?? '' },
    [server],
  );
  const { draft, dirty, setDraft, discard } = useDraft(source);

  /** Follows the service to its new address once it answers there. */
  const followTo = (baseUrl: string) => {
    setSwitchingTo(baseUrl);
    const startedAt = Date.now();
    pollTimer.current = window.setInterval(async () => {
      if (Date.now() - startedAt > REBIND_TIMEOUT_MS) {
        window.clearInterval(pollTimer.current);
        setSwitchingTo(null);
        pushToast('warning', '新地址没有响应', `请确认服务状态后手动打开 ${baseUrl}`);
        return;
      }
      try {
        const resp = await fetch(`${baseUrl}/api/v1/health`);
        if (resp.ok) {
          window.clearInterval(pollTimer.current);
          window.location.href = `${baseUrl}/settings#section-server`;
        }
      } catch {
        // Not listening yet; try again on the next tick.
      }
    }, REBIND_POLL_MS);
  };

  const saveMut = useMutation({
    mutationFn: (next: { host: string; port: number; token: string }) =>
      api.putServerSettings({
        host: next.host.trim(),
        port: next.port,
        auth_token: next.token.trim() || null,
        apply_immediately: true,
      }),
    onSuccess: (saved) => {
      if (saved.auth_token) setStoredAuthToken(saved.auth_token);
      queryClient.setQueryData<ServerSettings>(['server-settings'], (prev) => ({ ...prev, ...saved }));
      discard();
      if (saved.rebind_scheduled) followTo(saved.base_url);
      else pushToast('success', '服务设置已保存', saved.base_url);
    },
    onError: (e: Error) => pushToast('error', '保存失败', e.message),
  });
  const autostartMut = useMutation({
    mutationFn: (enabled: boolean) => api.setAutostart(enabled),
    onSuccess: (status) => {
      queryClient.setQueryData(['autostart'], status);
      void queryClient.invalidateQueries({ queryKey: ['doctor'] });
      pushToast('success', status.autostart_enabled ? '已开启开机自启' : '已关闭开机自启');
    },
    onError: (e: Error) => pushToast('error', '操作失败', e.message),
  });

  if (!draft) return <Skeleton rows={2} />;
  const portValid = draft.port >= MIN_PORT && draft.port <= MAX_PORT;

  return (
    <div className="space-y-4">
      <SettingsSection
        title="访问地址"
        description={server?.config_file ? `保存在 ${server.config_file}` : undefined}
      >
        <div className="grid gap-4 py-4 sm:grid-cols-3">
          <Field label="监听地址">
            <input
              value={draft.host}
              onChange={(e) => setDraft((d) => ({ ...d, host: e.target.value }))}
              className="fb-input"
            />
          </Field>
          <Field
            label="端口"
            hint={
              portValid ? undefined : (
                <span className="text-warn">
                  请填写 {MIN_PORT} 到 {MAX_PORT} 之间的端口
                </span>
              )
            }
          >
            <input
              type="number"
              min={MIN_PORT}
              max={MAX_PORT}
              value={draft.port}
              onChange={(e) => setDraft((d) => ({ ...d, port: Number(e.target.value) }))}
              className="fb-input"
            />
          </Field>
          <Field label="访问令牌" hint="监听地址不是本机时必须使用；留空会沿用现有令牌，没有则自动生成">
            <input
              value={draft.token}
              onChange={(e) => setDraft((d) => ({ ...d, token: e.target.value }))}
              placeholder="仅本机访问时不需要"
              className="fb-input"
            />
          </Field>
        </div>
        <div className="flex flex-wrap items-center justify-between gap-3 py-3">
          <span className="text-xs text-faint">保存后立即切换，页面会自动跳转到新地址</span>
          <button
            type="button"
            disabled={!dirty || !portValid || saveMut.isPending || Boolean(switchingTo)}
            onClick={() => saveMut.mutate(draft)}
            className="fb-btn-primary"
          >
            {switchingTo ? `正在切换到 ${switchingTo}` : '保存并切换'}
          </button>
        </div>
      </SettingsSection>

      <SettingsSection title="后台服务">
        <SettingRow title="开机自启" description="登录后自动在后台运行">
          <Switch
            label="开机自启"
            checked={autostart?.autostart_enabled ?? false}
            disabled={!autostart || autostartMut.isPending}
            onChange={(next) => autostartMut.mutate(next)}
          />
        </SettingRow>
      </SettingsSection>
    </div>
  );
}
