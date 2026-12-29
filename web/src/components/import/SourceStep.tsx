import { useState } from 'react';
import { Link, useNavigate } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { RefreshCw, Trash2 } from 'lucide-react';
import { api } from '../../api';
import type { SheetIdentity } from '../../types';
import { STEPS } from '../../utils/imports';
import { CopyButton } from '../CopyButton';
import { useToast } from '../ToastProvider';
import { Field } from '../ui';

export function SourceStep() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const [url, setUrl] = useState('');
  const [repo, setRepo] = useState('');
  const [picked, setPicked] = useState<SheetIdentity | null>(null);

  const repos = useQuery({ queryKey: ['repos'], queryFn: api.listRepos });
  const status = useQuery({ queryKey: ['feishu-status'], queryFn: api.feishuStatus });
  const unfinished = useQuery({ queryKey: ['imports'], queryFn: api.listImports });

  const repoList = repos.data?.repositories ?? [];
  const repoId = repo || repoList[0]?.id || '';
  const feishu = status.data;
  const identity: SheetIdentity =
    picked ?? (feishu && !feishu.user.available && feishu.bot.available ? 'bot' : 'user');
  const identityReady = Boolean(feishu?.installed && feishu[identity].available);

  const createMut = useMutation({
    mutationFn: () => api.createImport({ url: url.trim(), repo: repoId, identity }),
    onSuccess: (detail) => {
      queryClient.setQueryData(['import', detail.session.id], detail);
      navigate(`/import/${detail.session.id}`);
    },
    onError: (e: Error) => pushToast('error', '无法读取表格', e.message),
  });
  const discardMut = useMutation({
    mutationFn: api.discardImport,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ['imports'] }),
    onError: (e: Error) => pushToast('error', '放弃导入失败', e.message),
  });

  if (repos.data && repoList.length === 0) {
    return (
      <div className="fb-card p-5 text-[13px] text-muted">
        还没有接入仓库。请先
        <Link to="/repos?new=1" className="fb-link mx-1">
          接入仓库
        </Link>
        再导入任务。
      </div>
    );
  }

  return (
    <div className="space-y-4">
      <form
        className="fb-card space-y-4 p-5"
        onSubmit={(e) => {
          e.preventDefault();
          createMut.mutate();
        }}
      >
        <Field label="飞书表格链接" hint="只读取表格内容，不会修改文档">
          <input
            autoFocus
            type="url"
            aria-label="飞书表格链接"
            value={url}
            onChange={(e) => setUrl(e.target.value)}
            placeholder="https://xxx.feishu.cn/wiki/…?sheet=…"
            className="fb-input"
          />
        </Field>
        <div className="grid gap-4 sm:grid-cols-2">
          <Field label="导入到仓库">
            <select
              aria-label="导入到仓库"
              value={repoId}
              onChange={(e) => setRepo(e.target.value)}
              className="fb-select"
            >
              {repoList.map((r) => (
                <option key={r.id} value={r.id}>
                  {r.owner}/{r.name}
                </option>
              ))}
            </select>
          </Field>
          <Field label="读取身份">
            <select
              aria-label="读取身份"
              value={identity}
              onChange={(e) => setPicked(e.target.value as SheetIdentity)}
              className="fb-select"
            >
              <option value="user">
                我的飞书账号
                {feishu &&
                  (feishu.user.available
                    ? feishu.user.name && `（${feishu.user.name}）`
                    : '（未登录）')}
              </option>
              <option value="bot">应用机器人{feishu && !feishu.bot.available && '（不可用）'}</option>
            </select>
          </Field>
        </div>

        {status.isLoading && (
          <p role="status" className="text-xs text-faint">
            正在检查飞书登录状态...
          </p>
        )}
        {feishu && !identityReady && (
          <div role="status" className="fb-inset space-y-2 p-3 text-[13px] text-muted">
            {!feishu.installed ? (
              <CommandHint text="需要先安装飞书命令行工具：" command="npm install -g @larksuite/cli" />
            ) : identity === 'user' ? (
              <CommandHint
                text="需要先登录飞书。在终端运行以下命令，只申请读取权限："
                command={feishu.login_command}
              />
            ) : (
              <p>应用机器人不可用，请改用你的飞书账号。</p>
            )}
            <button
              type="button"
              disabled={status.isFetching}
              onClick={() => void status.refetch()}
              className="fb-btn-secondary"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${status.isFetching ? 'animate-spin' : ''}`} />
              重新检查
            </button>
          </div>
        )}
        {feishu && identityReady && identity === 'bot' && (
          <p className="text-xs text-warn">机器人通常没有文档的导出权限，截图可能无法下载。</p>
        )}

        <div className="flex justify-end">
          <button
            type="submit"
            disabled={!url.trim() || !repoId || !identityReady || createMut.isPending}
            className="fb-btn-primary"
          >
            {createMut.isPending ? '读取中...' : '读取表格'}
          </button>
        </div>
      </form>

      {(unfinished.data?.imports.length ?? 0) > 0 && (
        <section className="fb-card">
          <h2 className="border-b border-line px-4 py-3 text-sm font-semibold">未完成的导入</h2>
          <ul className="divide-y divide-line">
            {unfinished.data!.imports.map((session) => (
              <li key={session.id} className="flex items-center gap-3 px-4 py-2.5 text-[13px]">
                <div className="flex min-w-0 flex-1 flex-col gap-x-3 sm:flex-row sm:items-center">
                  <Link
                    to={`/import/${session.id}`}
                    title={session.doc_title || session.doc_url}
                    className="fb-link min-w-0 truncate"
                  >
                    {session.doc_title || session.doc_url}
                  </Link>
                  <span className="shrink-0 text-xs text-faint">
                    停在“{STEPS.find((s) => s.id === session.step)?.label}” ·{' '}
                    {new Date(session.updated_at).toLocaleString('zh-CN')}
                  </span>
                </div>
                <button
                  type="button"
                  aria-label={`放弃导入 ${session.doc_title}`}
                  title="放弃导入"
                  disabled={discardMut.isPending}
                  onClick={() => discardMut.mutate(session.id)}
                  className="fb-icon-btn"
                >
                  <Trash2 className="h-4 w-4" />
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
    </div>
  );
}

function CommandHint({ text, command }: { text: string; command: string }) {
  return (
    <div>
      <p>{text}</p>
      <div className="mt-1.5 flex items-start gap-2">
        <code className="min-w-0 flex-1 break-all font-mono text-xs text-fg">{command}</code>
        <CopyButton label="命令" text={command} />
      </div>
    </div>
  );
}
