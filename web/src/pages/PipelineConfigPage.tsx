import { useMemo, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { RefreshCw, TriangleAlert } from 'lucide-react';
import { api } from '../api';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { AgentCooldownBanner } from '../components/pipeline/AgentCooldownBanner';
import { ImportEnrichRow } from '../components/pipeline/ImportEnrichRow';
import { PolicyPanel } from '../components/pipeline/PolicyPanel';
import { PromptsPanel } from '../components/pipeline/PromptsPanel';
import { StageRow } from '../components/pipeline/StageRow';
import { useToast } from '../components/ToastProvider';
import { EmptyState, PageHeader, SaveBar, Skeleton, Tabs } from '../components/ui';
import { useDraft } from '../hooks/useDraft';
import type { PipelineConfig, PromptTemplates, Repository } from '../types';
import { toPipelineDraft, toPipelinePayload } from '../utils/pipeline';
import { STAGES } from '../utils/workItem';

type PipelineTab = 'stages' | 'policy' | 'prompts';

const GLOBAL = 'global';

export function PipelineConfigPage() {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const [params, setParams] = useSearchParams();
  const rawTab = params.get('tab');
  const tab: PipelineTab = rawTab === 'policy' || rawTab === 'prompts' ? rawTab : 'stages';
  const setParam = (key: string, value: string | null) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        if (value) next.set(key, value);
        else next.delete(key);
        return next;
      },
      { replace: true },
    );

  const globalQuery = useQuery({
    queryKey: ['pipeline-settings'],
    queryFn: api.getPipelineSettings,
  });
  const { data: reposResp } = useQuery({ queryKey: ['repos'], queryFn: api.listRepos });
  const promptsQuery = useQuery({
    queryKey: ['prompt-settings'],
    queryFn: api.getPromptSettings,
    enabled: tab === 'prompts',
  });
  const catalog = useQuery({
    queryKey: ['agents-catalog', 'live'],
    queryFn: () => api.agentsCatalog(true),
    staleTime: 60_000,
  });

  const repos = reposResp?.repositories ?? [];
  const repoParam = params.get('repo');
  const repo = repos.find((r) => r.id === repoParam);
  const scope = repo?.id ?? GLOBAL;

  const source = useMemo(() => {
    // Wait for the repositories first, so that a repo link never seeds from the global config.
    if (!globalQuery.data || (repoParam && !reposResp)) return undefined;
    return toPipelineDraft(repo?.pipeline_override ?? globalQuery.data);
  }, [globalQuery.data, repoParam, reposResp, repo?.pipeline_override]);

  const pipeline = useDraft(source, scope);
  const prompts = useDraft(promptsQuery.data);

  const [pendingScope, setPendingScope] = useState<string | null>(null);
  const [confirmInherit, setConfirmInherit] = useState(false);
  const switchScope = (next: string) => setParam('repo', next === GLOBAL ? null : next);

  const storeRepo = (saved: Repository) =>
    queryClient.setQueryData<{ repositories: Repository[] }>(['repos'], (prev) =>
      prev && {
        ...prev,
        repositories: prev.repositories.map((r) => (r.id === saved.id ? saved : r)),
      },
    );

  const savePipelineMut = useMutation({
    mutationFn: async (args: { repo?: Repository; config: PipelineConfig }) => {
      if (args.repo) {
        storeRepo(await api.updateRepo(args.repo.id, { pipeline_override: args.config }));
      } else {
        queryClient.setQueryData(
          ['pipeline-settings'],
          await api.putPipelineSettings(args.config),
        );
      }
    },
    onSuccess: (_, args) => {
      pipeline.discard();
      pushToast(
        'success',
        '流水线配置已保存',
        args.repo ? `${args.repo.owner}/${args.repo.name} 使用独立配置` : '对之后启动或恢复的任务生效',
      );
    },
    onError: (e: Error) => pushToast('error', '保存失败', e.message),
  });
  const inheritMut = useMutation({
    mutationFn: (target: Repository) => api.updateRepo(target.id, { pipeline_override: null }),
    onSuccess: (saved) => {
      storeRepo(saved);
      pipeline.discard();
      setConfirmInherit(false);
      pushToast('success', `${saved.owner}/${saved.name} 已改用全局配置`);
    },
    onError: (e: Error) => pushToast('error', '操作失败', e.message),
  });

  const adoptPrompts = (saved: PromptTemplates) => {
    queryClient.setQueryData(['prompt-settings'], saved);
    prompts.discard();
  };
  const savePromptsMut = useMutation({
    mutationFn: (templates: PromptTemplates) => api.putPromptSettings(templates),
    onSuccess: (saved) => {
      adoptPrompts(saved);
      pushToast('success', '提示词已保存');
    },
    onError: (e: Error) => pushToast('error', '保存提示词失败', e.message),
  });

  if (globalQuery.isError && !globalQuery.data) {
    return (
      <div className="fb-card">
        <EmptyState
          icon={TriangleAlert}
          title="无法加载流水线配置"
          action={
            <button
              type="button"
              onClick={() => void globalQuery.refetch()}
              className="fb-btn-secondary"
            >
              重试
            </button>
          }
        >
          {globalQuery.error.message}
        </EmptyState>
      </div>
    );
  }

  const draft = pipeline.draft;
  const save = () => {
    if (pipeline.dirty && draft) savePipelineMut.mutate({ repo, config: toPipelinePayload(draft) });
    if (prompts.dirty && prompts.draft) savePromptsMut.mutate(prompts.draft);
  };

  return (
    <div className="space-y-4">
      <PageHeader title="流水线">
        {tab !== 'prompts' && repos.length > 0 && (
          <label className="flex items-center gap-2 text-[13px] text-muted">
            适用于
            <select
              aria-label="配置范围"
              value={scope}
              onChange={(e) => {
                if (pipeline.dirty) setPendingScope(e.target.value);
                else switchScope(e.target.value);
              }}
              className="fb-select w-auto max-w-60"
            >
              <option value={GLOBAL}>所有仓库（全局）</option>
              {repos.map((r) => (
                <option key={r.id} value={r.id}>
                  {r.owner}/{r.name}
                  {r.pipeline_override ? '（独立配置）' : ''}
                </option>
              ))}
            </select>
          </label>
        )}
      </PageHeader>

      <div className="flex flex-wrap items-center justify-between gap-2">
        <Tabs<PipelineTab>
          label="流水线设置"
          value={tab}
          onChange={(next) => setParam('tab', next === 'stages' ? null : next)}
          items={[
            { id: 'stages', label: '阶段与模型' },
            { id: 'policy', label: '执行策略' },
            { id: 'prompts', label: '提示词' },
          ]}
        />
        {tab === 'stages' && (
          <button
            type="button"
            disabled={catalog.isFetching}
            onClick={() => void catalog.refetch()}
            className="fb-btn-ghost"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${catalog.isFetching ? 'animate-spin' : ''}`} />
            {catalog.isFetching ? '检测中...' : '重新检测 Agent'}
          </button>
        )}
      </div>

      {repo && tab !== 'prompts' && (
        <div className="flex flex-wrap items-center gap-x-3 px-1 text-[13px] text-muted">
          {repo.pipeline_override ? (
            <>
              <span>这个仓库使用独立配置，不受全局配置影响。</span>
              <button type="button" onClick={() => setConfirmInherit(true)} className="fb-link">
                改用全局配置
              </button>
            </>
          ) : (
            <span>这个仓库正在使用全局配置。在这里修改并保存后，它会改用独立配置。</span>
          )}
        </div>
      )}

      {tab === 'prompts' ? (
        prompts.draft ? (
          <PromptsPanel
            draft={prompts.draft}
            onChange={prompts.setDraft}
            onReset={adoptPrompts}
          />
        ) : (
          <Skeleton rows={4} />
        )
      ) : !draft ? (
        <Skeleton rows={5} />
      ) : tab === 'policy' ? (
        <PolicyPanel
          key={scope}
          draft={draft}
          onChange={pipeline.setDraft}
          commitSettingsPath={repo ? '/repos' : '/settings#section-commit'}
        />
      ) : (
        <div key={scope} className="space-y-4">
          <AgentCooldownBanner />
          <ul className="fb-card divide-y divide-line">
            {STAGES.map(({ key }) => (
              <StageRow
                key={key}
                stage={key}
                config={draft[key]}
                agents={catalog.data?.agents ?? []}
                onChange={(updater) =>
                  pipeline.setDraft((prev) => ({ ...prev, [key]: updater(prev[key]) }))
                }
              />
            ))}
          </ul>
          <ImportEnrichRow
            spec={draft.import_enrich ?? null}
            fallbacks={draft.import_enrich_fallbacks ?? []}
            analysis={draft.analysis.spec}
            analysisFallbacks={draft.analysis.fallback_specs ?? []}
            agents={catalog.data?.agents ?? []}
            onChange={(import_enrich, import_enrich_fallbacks) =>
              pipeline.setDraft((prev) => ({
                ...prev,
                import_enrich,
                import_enrich_fallbacks,
              }))
            }
          />
        </div>
      )}

      <SaveBar
        visible={pipeline.dirty || prompts.dirty}
        saving={savePipelineMut.isPending || savePromptsMut.isPending}
        onSave={save}
        onDiscard={() => {
          pipeline.discard();
          prompts.discard();
        }}
      />

      <ConfirmDialog
        open={pendingScope !== null}
        title="放弃未保存的修改？"
        confirmLabel="放弃并切换"
        onConfirm={() => {
          if (pendingScope !== null) switchScope(pendingScope);
          setPendingScope(null);
        }}
        onClose={() => setPendingScope(null)}
      >
        <p>切换适用范围后，当前的修改不会保留。</p>
      </ConfirmDialog>
      <ConfirmDialog
        open={confirmInherit}
        title={repo ? `${repo.owner}/${repo.name} 改用全局配置？` : ''}
        confirmLabel="改用全局配置"
        pendingLabel="处理中..."
        pending={inheritMut.isPending}
        onConfirm={() => repo && inheritMut.mutate(repo)}
        onClose={() => setConfirmInherit(false)}
      >
        <p>这个仓库的独立配置会被删除。</p>
      </ConfirmDialog>
    </div>
  );
}
