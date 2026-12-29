import { useState } from 'react';
import { useNavigate, useSearchParams } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Ellipsis,
  FolderGit2,
  ListFilter,
  Plus,
  RefreshCw,
  Trash2,
  TriangleAlert,
  Workflow,
} from 'lucide-react';
import { api } from '../api';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { Menu } from '../components/Menu';
import { Modal } from '../components/Modal';
import { useToast } from '../components/ToastProvider';
import { Disclosure, EmptyState, Field, PageHeader, Skeleton, Switch } from '../components/ui';
import type {
  InitialSyncMode,
  PipelineConfig,
  Repository,
  SearchIssuesResponse,
  UpdateRepositoryPayload,
} from '../types';
import { COMMIT_CONVENTION_PRESETS } from '../utils/commitConventions';
import { parseRepoSlug } from '../utils/issueRef';
import { formatRelativeTime } from '../utils/systemNotifications';

const QUERY_PRESETS = [
  {
    label: '指派给我的',
    query: 'is:issue state:open -label:Fixed -label:wontfix assignee:@me',
  },
  { label: '所有 Bug', query: 'is:issue state:open label:bug -label:wontfix' },
  { label: '带 ai-ready 标签的', query: 'is:issue state:open label:ai-ready -label:Fixed' },
];

const DEFAULT_POLL_SECS = 60;
const MIN_POLL_SECS = 10;

interface RepoFormValues {
  slug: string;
  localPath: string;
  defaultBranch: string;
  worktreeRoot: string;
  pollSecs: string;
  query: string;
  syncMode: InitialSyncMode;
  enabled: boolean;
  autoDraftPr: boolean;
  commitConventions: string;
}

function toFormValues(repo: Repository | null): RepoFormValues {
  return {
    slug: repo ? `${repo.owner}/${repo.name}` : '',
    localPath: repo?.local_repo_path ?? '',
    defaultBranch: repo?.default_branch ?? 'main',
    worktreeRoot: repo?.worktree_root ?? '',
    pollSecs: String(repo?.poll_interval_secs ?? DEFAULT_POLL_SECS),
    query: repo?.issue_filter_query ?? QUERY_PRESETS[0].query,
    syncMode: repo?.initial_sync_mode ?? 'new_only',
    enabled: repo?.enabled ?? true,
    autoDraftPr: repo?.delivery_policy?.auto_draft_pr ?? false,
    commitConventions: repo?.commit_conventions ?? '',
  };
}

function parsePollSecs(raw: string): number {
  const parsed = Number(raw);
  if (!Number.isFinite(parsed) || parsed <= 0) return DEFAULT_POLL_SECS;
  return Math.max(MIN_POLL_SECS, Math.round(parsed));
}

function toPayload(
  values: RepoFormValues,
  slug: { owner: string; name: string },
  repo: Repository | null,
) {
  return {
    ...slug,
    local_repo_path: values.localPath.trim(),
    default_branch: values.defaultBranch.trim() || 'main',
    worktree_root: values.worktreeRoot.trim() || null,
    enabled: values.enabled,
    poll_interval_secs: parsePollSecs(values.pollSecs),
    issue_filter_query: values.query.trim(),
    initial_sync_mode: values.syncMode,
    delivery_policy: {
      // A pull request needs its branch on the remote.
      auto_push: values.autoDraftPr,
      auto_draft_pr: values.autoDraftPr,
      auto_comment_analysis: repo?.delivery_policy?.auto_comment_analysis ?? false,
    },
    commit_conventions: values.commitConventions.trim() || null,
  } satisfies UpdateRepositoryPayload;
}

function PreviewResult({ result }: { result: SearchIssuesResponse }) {
  return (
    <div role="status" className="fb-inset text-[13px]">
      <p className="border-b border-line px-3 py-2 text-muted">
        {result.items.length === 0
          ? '当前没有匹配的 Issue'
          : `当前匹配 ${result.items.length} 个 Issue`}
      </p>
      {result.items.length > 0 && (
        <ul className="max-h-52 divide-y divide-line overflow-y-auto">
          {result.items.map((issue) => (
            <li key={issue.number} className="flex gap-2 px-3 py-1.5">
              <span className="shrink-0 tabular-nums text-faint">#{issue.number}</span>
              <span className="truncate" title={issue.title}>
                {issue.title}
              </span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/** Adds a repository, or edits `repo` when given. Only the essentials are visible at first. */
function RepoDialog({ repo, onClose }: { repo: Repository | null; onClose: () => void }) {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const [values, setValues] = useState(() => toFormValues(repo));
  const [showMore, setShowMore] = useState(false);
  const patch = (partial: Partial<RepoFormValues>) => setValues((v) => ({ ...v, ...partial }));

  const slug = parseRepoSlug(values.slug);
  const canSubmit = Boolean(slug && values.localPath.trim() && values.defaultBranch.trim());

  const saveMut = useMutation({
    mutationFn: () => {
      const payload = toPayload(values, slug!, repo);
      return repo ? api.updateRepo(repo.id, payload) : api.createRepo(payload);
    },
    onSuccess: (saved) => {
      void queryClient.invalidateQueries({ queryKey: ['repos'] });
      void queryClient.invalidateQueries({ queryKey: ['work-item'] });
      pushToast('success', repo ? '仓库设置已保存' : '仓库已接入', `${saved.owner}/${saved.name}`);
      onClose();
    },
    onError: (e: Error) => pushToast('error', repo ? '保存失败' : '接入仓库失败', e.message),
  });
  const previewMut = useMutation({
    mutationFn: () => api.previewRepoQuery({ ...slug!, query: values.query }),
    onError: (e: Error) => pushToast('error', '规则测试失败', e.message),
  });

  const preset = QUERY_PRESETS.find((p) => p.query === values.query.trim());

  return (
    <Modal
      open
      onClose={() => {
        if (!saveMut.isPending) onClose();
      }}
      title={repo ? '仓库设置' : '接入仓库'}
    >
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault();
          if (canSubmit && !saveMut.isPending) saveMut.mutate();
        }}
      >
        <div className="grid gap-3 sm:grid-cols-3">
          <Field label="GitHub 仓库" className="sm:col-span-2">
            <input
              value={values.slug}
              onChange={(e) => patch({ slug: e.target.value })}
              placeholder="owner/name，或粘贴仓库链接"
              className="fb-input"
            />
          </Field>
          <Field label="默认分支">
            <input
              value={values.defaultBranch}
              onChange={(e) => patch({ defaultBranch: e.target.value })}
              className="fb-input"
            />
          </Field>
          <Field label="本地目录" className="sm:col-span-3">
            <input
              value={values.localPath}
              onChange={(e) => patch({ localPath: e.target.value })}
              placeholder="仓库在本机的绝对路径"
              className="fb-input"
            />
          </Field>
        </div>

        <div className="space-y-3 rounded-lg border border-line p-3">
          <div className="flex items-center justify-between gap-3">
            <div className="text-[13px]">
              <div className="font-medium">自动处理 Issue</div>
              <div className="text-xs text-faint">
                {values.enabled ? '定期检查 GitHub，符合规则的 Issue 会自动开始处理' : '只处理手动创建的任务'}
              </div>
            </div>
            <Switch
              label="自动处理 Issue"
              checked={values.enabled}
              onChange={(enabled) => patch({ enabled })}
            />
          </div>
          {values.enabled && (
            <>
              <div className="flex flex-wrap items-center gap-2">
                <select
                  aria-label="处理哪些 Issue"
                  value={preset?.label ?? ''}
                  onChange={(e) => {
                    const next = QUERY_PRESETS.find((p) => p.label === e.target.value);
                    if (next) patch({ query: next.query });
                  }}
                  className="fb-select w-auto"
                >
                  {QUERY_PRESETS.map((p) => (
                    <option key={p.label} value={p.label}>
                      {p.label}
                    </option>
                  ))}
                  {!preset && <option value="">自定义规则</option>}
                </select>
                <button
                  type="button"
                  disabled={!slug || previewMut.isPending}
                  onClick={() => previewMut.mutate()}
                  className="fb-btn-ghost"
                >
                  {previewMut.isPending ? '查询中...' : '测试规则'}
                </button>
              </div>
              <input
                aria-label="Issue 过滤规则"
                value={values.query}
                onChange={(e) => patch({ query: e.target.value })}
                className="fb-input font-mono text-xs"
              />
              {previewMut.data && <PreviewResult result={previewMut.data} />}
            </>
          )}
        </div>

        <Disclosure open={showMore} onToggle={() => setShowMore((v) => !v)} title="更多设置">
          <div className="space-y-4">
            <div className="grid gap-3 sm:grid-cols-2">
              <Field label="检查间隔（秒）">
                <input
                  type="number"
                  min={MIN_POLL_SECS}
                  value={values.pollSecs}
                  onChange={(e) => patch({ pollSecs: e.target.value })}
                  className="fb-input"
                />
              </Field>
              <Field label="首次同步">
                <select
                  value={values.syncMode}
                  onChange={(e) => patch({ syncMode: e.target.value as InitialSyncMode })}
                  className="fb-select"
                >
                  <option value="new_only">只处理接入后新增的</option>
                  <option value="import_all">导入当前所有匹配的</option>
                  <option value="manual_pick">不自动导入</option>
                </select>
              </Field>
              <Field label="Worktree 目录" className="sm:col-span-2">
                <input
                  value={values.worktreeRoot}
                  onChange={(e) => patch({ worktreeRoot: e.target.value })}
                  placeholder="留空使用默认目录"
                  className="fb-input"
                />
              </Field>
            </div>
            <label className="flex items-center gap-2 text-[13px]">
              <input
                type="checkbox"
                checked={values.autoDraftPr}
                onChange={(e) => patch({ autoDraftPr: e.target.checked })}
                className="h-4 w-4"
              />
              验证通过后自动创建 Draft PR
            </label>
            <Field label="Commit 规范">
              <textarea
                rows={3}
                value={values.commitConventions}
                onChange={(e) => patch({ commitConventions: e.target.value })}
                placeholder="留空则读取仓库内的规范文件，没有时使用全局设置"
                className="fb-input"
              />
            </Field>
            <div className="-mt-2 flex flex-wrap gap-x-4 gap-y-1 text-xs">
              {COMMIT_CONVENTION_PRESETS.map((p) => (
                <button
                  key={p.label}
                  type="button"
                  onClick={() => patch({ commitConventions: p.content })}
                  className="fb-link"
                >
                  {p.label}
                </button>
              ))}
            </div>
          </div>
        </Disclosure>

        <div className="flex justify-end gap-2">
          <button
            type="button"
            disabled={saveMut.isPending}
            onClick={onClose}
            className="fb-btn-ghost"
          >
            取消
          </button>
          <button
            type="submit"
            disabled={!canSubmit || saveMut.isPending}
            className="fb-btn-primary"
          >
            {saveMut.isPending ? '保存中...' : repo ? '保存' : '接入仓库'}
          </button>
        </div>
      </form>
    </Modal>
  );
}

/** Only what differs from the defaults; a repository without tags behaves as expected. */
function repoTags(repo: Repository, globalPipeline?: PipelineConfig): string[] {
  const autoMode = (repo.pipeline_override?.integration_policy ?? globalPipeline?.integration_policy)
    ?.auto_mode;
  return [
    repo.delivery_policy?.auto_draft_pr && '自动 Draft PR',
    autoMode === 'rebase' && `自动 Rebase 合入 ${repo.default_branch}`,
    autoMode === 'merge' && `自动 Merge 合入 ${repo.default_branch}`,
    repo.pipeline_override && '独立流水线',
    repo.commit_conventions && '独立 Commit 规范',
  ].filter((tag): tag is string => Boolean(tag));
}

export function ReposPage() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const [params, setParams] = useSearchParams();

  const [editing, setEditing] = useState<Repository | null>(null);
  const [deleting, setDeleting] = useState<Repository | null>(null);
  const [previewing, setPreviewing] = useState<Repository | null>(null);
  // In the URL so that empty states elsewhere can link straight to the form.
  const adding = params.get('new') === '1';
  const setAdding = (on: boolean) => setParams(on ? { new: '1' } : {}, { replace: true });

  const { data, isLoading, isError, error, refetch } = useQuery({
    queryKey: ['repos'],
    queryFn: api.listRepos,
  });
  const { data: globalPipeline } = useQuery({
    queryKey: ['pipeline-settings'],
    queryFn: api.getPipelineSettings,
  });
  const preview = useQuery({
    queryKey: ['repo-query-preview', previewing?.id, previewing?.issue_filter_query],
    queryFn: () =>
      api.previewRepoQuery({
        owner: previewing!.owner,
        name: previewing!.name,
        query: previewing!.issue_filter_query,
      }),
    enabled: Boolean(previewing),
  });
  const repos = data?.repositories ?? [];

  const pollMut = useMutation({
    mutationFn: (repo: Repository) => api.pollRepo(repo.id),
    onSuccess: (res, repo) => {
      void queryClient.invalidateQueries({ queryKey: ['repos'] });
      void queryClient.invalidateQueries({ queryKey: ['work-items'] });
      const added = Array.isArray(res.enqueued_ids) ? res.enqueued_ids.length : 0;
      const woken = Array.isArray(res.woken_ids) ? res.woken_ids.length : 0;
      const changes = [added > 0 && `新增 ${added} 项任务`, woken > 0 && `恢复 ${woken} 项任务`];
      pushToast(
        'success',
        `${repo.owner}/${repo.name} 已同步`,
        changes.filter(Boolean).join('，') || '没有新的任务',
      );
    },
    onError: (e: Error) => pushToast('error', '同步失败', e.message),
  });
  const deleteMut = useMutation({
    mutationFn: (repo: Repository) => api.deleteRepo(repo.id),
    onSuccess: (_, repo) => {
      setDeleting(null);
      void queryClient.invalidateQueries({ queryKey: ['repos'] });
      void queryClient.invalidateQueries({ queryKey: ['work-items'] });
      void queryClient.invalidateQueries({ queryKey: ['health'] });
      pushToast('success', '仓库已移除', `${repo.owner}/${repo.name}`);
    },
    onError: (e: Error) => pushToast('error', '移除失败', e.message),
  });

  const addButton = (
    <button type="button" onClick={() => setAdding(true)} className="fb-btn-secondary">
      <Plus className="h-4 w-4" />
      接入仓库
    </button>
  );

  return (
    <div className="space-y-4">
      <PageHeader title="仓库">{repos.length > 0 && addButton}</PageHeader>

      {isLoading ? (
        <Skeleton rows={2} />
      ) : isError ? (
        <div className="fb-card">
          <EmptyState
            icon={TriangleAlert}
            title="无法加载仓库"
            action={
              <button type="button" onClick={() => void refetch()} className="fb-btn-secondary">
                重试
              </button>
            }
          >
            {error.message}
          </EmptyState>
        </div>
      ) : repos.length === 0 ? (
        <div className="fb-card">
          <EmptyState icon={FolderGit2} title="还没有接入仓库" action={addButton}>
            填写 GitHub 仓库和本地目录即可。任务在隔离的 Worktree 中执行，不影响你的工作区。
          </EmptyState>
        </div>
      ) : (
        <ul className="fb-card divide-y divide-line">
          {repos.map((repo) => {
            const fullName = `${repo.owner}/${repo.name}`;
            const tags = repoTags(repo, globalPipeline);
            const syncing = pollMut.isPending && pollMut.variables?.id === repo.id;
            return (
              <li key={repo.id} className="flex flex-wrap items-center gap-x-4 gap-y-2 px-4 py-3">
                <div className="min-w-0 flex-1 basis-64">
                  <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                    <span className="text-sm font-medium text-fg">{fullName}</span>
                    {tags.map((tag) => (
                      <span key={tag} className="fb-chip">
                        {tag}
                      </span>
                    ))}
                  </div>
                  <div className="mt-0.5 truncate text-xs text-faint" title={repo.local_repo_path}>
                    {[
                      repo.default_branch,
                      repo.enabled ? `每 ${repo.poll_interval_secs} 秒检查` : '仅手动任务',
                      repo.last_polled_at && `${formatRelativeTime(repo.last_polled_at)}同步`,
                      repo.local_repo_path,
                    ]
                      .filter(Boolean)
                      .join(' · ')}
                  </div>
                </div>
                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    disabled={pollMut.isPending}
                    aria-label={`同步 ${fullName}`}
                    onClick={() => pollMut.mutate(repo)}
                    className="fb-btn-ghost"
                  >
                    <RefreshCw className={`h-3.5 w-3.5 ${syncing ? 'animate-spin' : ''}`} />
                    同步
                  </button>
                  <button
                    type="button"
                    aria-label={`设置 ${fullName}`}
                    onClick={() => setEditing(repo)}
                    className="fb-btn-ghost"
                  >
                    设置
                  </button>
                  <Menu
                    label={`更多操作 ${fullName}`}
                    trigger={<Ellipsis className="h-4 w-4" />}
                    entries={[
                      {
                        label: '流水线配置',
                        icon: Workflow,
                        onSelect: () => navigate(`/pipeline?repo=${encodeURIComponent(repo.id)}`),
                      },
                      {
                        label: '查看匹配的 Issue',
                        icon: ListFilter,
                        onSelect: () => setPreviewing(repo),
                      },
                      'separator',
                      {
                        label: '移除仓库…',
                        icon: Trash2,
                        danger: true,
                        onSelect: () => setDeleting(repo),
                      },
                    ]}
                  />
                </div>
              </li>
            );
          })}
        </ul>
      )}

      {(adding || editing) && (
        <RepoDialog
          key={editing?.id ?? 'new'}
          repo={editing}
          onClose={() => {
            setEditing(null);
            if (adding) setAdding(false);
          }}
        />
      )}

      <Modal
        open={Boolean(previewing)}
        onClose={() => setPreviewing(null)}
        title={previewing ? `${previewing.owner}/${previewing.name} 匹配的 Issue` : ''}
      >
        {preview.isLoading ? (
          <p className="text-[13px] text-faint">查询中...</p>
        ) : preview.isError ? (
          <p className="text-[13px] text-danger">{preview.error.message}</p>
        ) : (
          preview.data && <PreviewResult result={preview.data} />
        )}
      </Modal>

      <ConfirmDialog
        open={Boolean(deleting)}
        title={deleting ? `移除 ${deleting.owner}/${deleting.name}？` : ''}
        confirmLabel="移除仓库"
        pendingLabel="移除中..."
        pending={deleteMut.isPending}
        onConfirm={() => deleting && deleteMut.mutate(deleting)}
        onClose={() => setDeleting(null)}
      >
        <p>FlowBench 会删除这个仓库的配置，并永久删除它的全部任务记录。本地代码目录不受影响。</p>
      </ConfirmDialog>
    </div>
  );
}
