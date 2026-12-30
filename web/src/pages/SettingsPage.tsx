import { useMemo } from 'react';
import { useLocation, useNavigate } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { RefreshCw } from 'lucide-react';
import { api } from '../api';
import { ProxyConfigEditor } from '../components/ProxyConfigEditor';
import { DoctorSection } from '../components/settings/DoctorSection';
import { NotificationSection } from '../components/settings/NotificationSection';
import { ServiceSection } from '../components/settings/ServiceSection';
import { useToast } from '../components/ToastProvider';
import {
  Field,
  PageHeader,
  SaveBar,
  SettingRow,
  SettingsSection,
  Skeleton,
  Tabs,
} from '../components/ui';
import { useDraft } from '../hooks/useDraft';
import type { DetectedSystemProxy, GeneralSettings, ProxyConfig } from '../types';
import {
  COMMIT_CONVENTION_PRESETS,
  COMMIT_CONVENTIONS_PRIORITY_HINT,
} from '../utils/commitConventions';
import { DEFAULT_FIX_SUMMARY_LIMIT } from '../utils/fixSummary';

type SectionId = 'general' | 'notifications' | 'proxy' | 'server' | 'doctor';

const SECTIONS: Array<{ id: SectionId; label: string }> = [
  { id: 'general', label: '通用' },
  { id: 'notifications', label: '通知' },
  { id: 'proxy', label: '网络代理' },
  { id: 'server', label: '服务' },
  { id: 'doctor', label: '环境自检' },
];

/** Hashes of former sections that are now part of another one. */
const MERGED_SECTIONS: Record<string, SectionId> = { commit: 'general', autostart: 'server' };

const AGENTS = [
  { id: 'claude', label: 'Claude Code' },
  { id: 'codex', label: 'Codex' },
  { id: 'agy', label: 'Antigravity' },
  { id: 'opencode', label: 'OpenCode' },
];

function sectionFromHash(hash: string): SectionId {
  const id = hash.replace(/^#section-/, '');
  return SECTIONS.find((s) => s.id === id)?.id ?? MERGED_SECTIONS[id] ?? 'general';
}

/** Notifications are excluded: they save on toggle and must not go stale inside this draft. */
type GeneralDraft = Omit<GeneralSettings, 'notifications'>;

function toDraft(general: GeneralSettings): GeneralDraft {
  const draft = {
    ...general,
    agent_proxy: general.agent_proxy ?? { mode: 'system' },
    agent_proxy_overrides: general.agent_proxy_overrides ?? {},
    default_commit_conventions: general.default_commit_conventions ?? null,
    fix_summary_limit: general.fix_summary_limit ?? DEFAULT_FIX_SUMMARY_LIMIT,
  };
  delete draft.notifications;
  return draft;
}

function describeSystemProxy(proxy: DetectedSystemProxy): string {
  const address = proxy.https_proxy || proxy.http_proxy || proxy.all_proxy;
  return address ? `当前系统代理：${address}` : '当前没有检测到系统代理，会直接连接';
}

export function SettingsPage() {
  const navigate = useNavigate();
  const section = sectionFromHash(useLocation().hash);
  const queryClient = useQueryClient();
  const { pushToast } = useToast();

  const { data: general } = useQuery({
    queryKey: ['general-settings'],
    queryFn: api.getGeneralSettings,
  });
  const systemProxy = useQuery({
    queryKey: ['system-proxy'],
    queryFn: api.getSystemProxy,
    enabled: section === 'proxy',
  });

  const source = useMemo(() => general && toDraft(general), [general]);
  const { draft, dirty, setDraft, discard } = useDraft(source);
  const patch = (partial: Partial<GeneralDraft>) => setDraft((prev) => ({ ...prev, ...partial }));

  const saveMut = useMutation({
    mutationFn: (next: GeneralDraft) =>
      api.putGeneralSettings({
        ...next,
        default_commit_conventions: next.default_commit_conventions?.trim() || null,
        notifications: queryClient.getQueryData<GeneralSettings>(['general-settings'])
          ?.notifications,
      }),
    onSuccess: (saved) => {
      queryClient.setQueryData(['general-settings'], saved);
      discard();
      pushToast('success', '设置已保存');
    },
    onError: (e: Error) => pushToast('error', '保存失败', e.message),
  });

  const setOverride = (agent: string, next: ProxyConfig | null) =>
    setDraft((prev) => {
      const overrides = { ...prev.agent_proxy_overrides };
      if (next) overrides[agent] = next;
      else delete overrides[agent];
      return { ...prev, agent_proxy_overrides: overrides };
    });

  return (
    <div className="mx-auto max-w-3xl space-y-4">
      <PageHeader title="设置" />
      <Tabs<SectionId>
        label="设置分类"
        items={SECTIONS}
        value={section}
        onChange={(id) => navigate(`#section-${id}`, { replace: true })}
      />

      {section === 'server' ? (
        <ServiceSection />
      ) : section === 'doctor' ? (
        <DoctorSection />
      ) : !draft || !general ? (
        <Skeleton rows={4} />
      ) : section === 'notifications' ? (
        <NotificationSection general={general} />
      ) : section === 'proxy' ? (
        <SettingsSection title="网络代理" description="Agent 访问模型服务时使用">
          <ProxyConfigEditor
            title="默认"
            value={draft.agent_proxy}
            onChange={(next) => next && patch({ agent_proxy: next })}
            description={
              draft.agent_proxy.mode === 'system' && systemProxy.data ? (
                <span className="inline-flex items-center gap-1.5">
                  {describeSystemProxy(systemProxy.data)}
                  <button
                    type="button"
                    aria-label="重新检测系统代理"
                    title="重新检测"
                    disabled={systemProxy.isFetching}
                    onClick={() => void systemProxy.refetch()}
                    className="text-muted hover:text-fg"
                  >
                    <RefreshCw
                      className={`h-3 w-3 ${systemProxy.isFetching ? 'animate-spin' : ''}`}
                    />
                  </button>
                </span>
              ) : undefined
            }
          />
          {AGENTS.map((agent) => (
            <ProxyConfigEditor
              key={agent.id}
              title={agent.label}
              inheritable
              value={draft.agent_proxy_overrides[agent.id] ?? null}
              onChange={(next) => setOverride(agent.id, next)}
            />
          ))}
        </SettingsSection>
      ) : (
        <>
          <SettingsSection title="运行">
            <SettingRow title="同时处理的任务数" description="超出的任务会排队">
              <input
                type="number"
                min={1}
                max={16}
                aria-label="同时处理的任务数"
                value={draft.max_concurrency}
                onChange={(e) => patch({ max_concurrency: Number(e.target.value) })}
                className="fb-input w-20"
              />
            </SettingRow>
            <SettingRow
              title="修复总结的字数上限"
              description="20–500 字，一个英文单词或一个路径算 1 个字；之后编码的任务按此生成，已有的总结超出时会截断显示"
            >
              <input
                type="number"
                min={20}
                max={500}
                aria-label="修复总结的字数上限"
                value={draft.fix_summary_limit}
                onChange={(e) => patch({ fix_summary_limit: Number(e.target.value) })}
                className="fb-input w-20"
              />
              <span className="text-[13px] text-muted">字</span>
            </SettingRow>
          </SettingsSection>

          <SettingsSection title="GitHub">
            <div className="grid gap-4 py-4 sm:grid-cols-2">
              <Field label="访问令牌" hint="留空则使用 gh 命令行的登录状态">
                <input
                  type="password"
                  autoComplete="off"
                  value={draft.github_pat ?? ''}
                  onChange={(e) => patch({ github_pat: e.target.value || null })}
                  placeholder="ghp_..."
                  className="fb-input"
                />
              </Field>
              <Field label="Webhook 密钥" hint="可选，仅在使用 Webhook 时需要">
                <input
                  type="password"
                  autoComplete="off"
                  value={draft.webhook_secret ?? ''}
                  onChange={(e) => patch({ webhook_secret: e.target.value || null })}
                  className="fb-input"
                />
              </Field>
            </div>
          </SettingsSection>

          <SettingsSection title="Commit 规范" description={COMMIT_CONVENTIONS_PRIORITY_HINT}>
            <div className="space-y-2 py-4">
              <textarea
                aria-label="Commit 规范"
                rows={4}
                value={draft.default_commit_conventions ?? ''}
                onChange={(e) =>
                  patch({ default_commit_conventions: e.target.value || null })
                }
                placeholder="留空则使用 Conventional Commits，并关联 Issue 编号"
                className="fb-input"
              />
              <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs">
                {COMMIT_CONVENTION_PRESETS.map((preset) => (
                  <button
                    key={preset.label}
                    type="button"
                    onClick={() => patch({ default_commit_conventions: preset.content })}
                    className="fb-link"
                  >
                    {preset.label}
                  </button>
                ))}
              </div>
            </div>
          </SettingsSection>
        </>
      )}

      <SaveBar
        visible={dirty}
        saving={saveMut.isPending}
        onSave={() => draft && saveMut.mutate(draft)}
        onDiscard={discard}
      />
    </div>
  );
}
