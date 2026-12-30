import { useCallback, useMemo, useRef, useState, type ReactNode } from 'react';
import { Link, useNavigate } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { FolderGit2, Hash } from 'lucide-react';
import { api } from '../api';
import { formatWorkItemRef } from '../types';
import { parseIssueRef } from '../utils/issueRef';
import {
  PROBLEM_TEMPLATE,
  PROBLEM_TEMPLATE_CARET,
  stripEmptySections,
  stripTemplateHeadings,
} from '../utils/problemTemplate';
import { workItemPath } from '../utils/workItem';
import { Modal } from './Modal';
import { NewTaskContext } from './newTaskContext';
import { ProblemDescriptionEditor } from './ProblemDescriptionEditor';
import { useToast } from './ToastProvider';
import { Disclosure, EmptyState, Field, Tabs } from './ui';

type CreateMode = 'problem' | 'issue';

const LAST_REPO_KEY = 'flowbench_last_repo';

function readLastRepo(): string {
  try {
    return window.localStorage.getItem(LAST_REPO_KEY) ?? '';
  } catch {
    return '';
  }
}

const EMPTY_FORM = { text: PROBLEM_TEMPLATE, issueRef: '', title: '', labels: '', body: '' };

/**
 * Owns the "new task" dialog with dedicated tabs for free-form problem descriptions
 * (with GitHub-style image paste/upload & live preview) and direct GitHub Issue number entry.
 * Pasting an issue link or `#42` inside the problem box is also recognized automatically.
 */
export function NewTaskProvider({ children }: { children: ReactNode }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { pushToast } = useToast();

  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState<CreateMode>('problem');
  const [form, setForm] = useState(EMPTY_FORM);
  const [pickedRepo, setPickedRepo] = useState(readLastRepo);
  const [showMore, setShowMore] = useState(false);
  const [isUploading, setIsUploading] = useState(false);
  const issueInputRef = useRef<HTMLInputElement | null>(null);

  const { data: reposResp, isLoading } = useQuery({
    queryKey: ['repos'],
    queryFn: api.listRepos,
    enabled: open,
  });
  const repos = reposResp?.repositories ?? [];

  const activeIssueSource = mode === 'issue' ? form.issueRef : stripTemplateHeadings(form.text);
  const issue = parseIssueRef(activeIssueSource);
  const issueRepo = issue?.repo
    ? repos.find((r) => `${r.owner}/${r.name}`.toLowerCase() === issue.repo!.toLowerCase())
    : undefined;
  const unknownRepo = issue?.repo && !issueRepo && !isLoading ? issue.repo : null;
  // A repository named in the reference wins over the select.
  const selectedRepo = issueRepo ?? repos.find((r) => r.id === pickedRepo) ?? repos[0];
  const repoId = selectedRepo?.id ?? '';

  const effectiveIsIssue = mode === 'issue' || Boolean(issue);
  const invalidIssueInput = mode === 'issue' && Boolean(form.issueRef.trim()) && !issue;

  const createMut = useMutation({
    mutationFn: () => {
      if (effectiveIsIssue) {
        if (!issue) {
          return Promise.reject(new Error('请输入有效的 Issue 编号或链接'));
        }
        return api.triggerIssue({
          repo: repoId,
          issue_number: issue.number,
          title: form.title.trim() || undefined,
          body: form.body.trim() || undefined,
        });
      }
      return api.createProblem({
        repo: repoId,
        title: form.title.trim() || undefined,
        description: stripEmptySections(form.text),
        labels: form.labels
          .split(/[,，]/)
          .map((s) => s.trim())
          .filter(Boolean),
      });
    },
    onSuccess: (item) => {
      try {
        window.localStorage.setItem(LAST_REPO_KEY, repoId);
      } catch {
        // Remembering the last repository is only a convenience.
      }
      setPickedRepo(repoId);
      setOpen(false);
      setMode('problem');
      setForm(EMPTY_FORM);
      setShowMore(false);
      setIsUploading(false);
      void queryClient.invalidateQueries({ queryKey: ['work-items'] });
      void queryClient.invalidateQueries({ queryKey: ['health'] });
      pushToast('success', '任务已创建', `${formatWorkItemRef(item)} ${item.title}`, {
        label: '查看任务',
        onClick: () => navigate(workItemPath(item.id)),
      });
    },
    onError: (e: Error) => pushToast('error', '创建任务失败', e.message),
  });

  const canSubmit =
    Boolean(repoId) &&
    !unknownRepo &&
    !createMut.isPending &&
    !isUploading &&
    (mode === 'issue' ? Boolean(issue) : Boolean(stripEmptySections(form.text)));

  const submit = () => {
    if (canSubmit) createMut.mutate();
  };

  const patch = useCallback((partial: Partial<typeof EMPTY_FORM>) => {
    setForm((f) => ({ ...f, ...partial }));
  }, []);

  const handleTextChange = useCallback((next: string | ((prev: string) => string)) => {
    setForm((f) => ({
      ...f,
      text: typeof next === 'function' ? next(f.text) : next,
    }));
  }, []);

  const handleUploadError = useCallback(
    (message: string) => {
      pushToast('error', '图片上传失败', message);
    },
    [pushToast],
  );

  const switchMode = (next: CreateMode) => {
    if (next === mode) return;
    const content = stripTemplateHeadings(form.text);
    if (next === 'issue' && !form.issueRef.trim() && parseIssueRef(content)) {
      patch({ issueRef: content });
    }
    setMode(next);
    if (next === 'issue') {
      requestAnimationFrame(() => issueInputRef.current?.focus());
    }
  };

  const openNewTask = useCallback(() => {
    // Keep an unfinished draft, but bring the template back if the box was cleared.
    setForm((f) => (f.text.trim() ? f : { ...f, text: PROBLEM_TEMPLATE }));
    setOpen(true);
  }, []);
  const context = useMemo(() => ({ openNewTask }), [openNewTask]);

  return (
    <NewTaskContext.Provider value={context}>
      {children}
      <Modal open={open} onClose={() => setOpen(false)} title="新建任务" size="md">
        {!isLoading && repos.length === 0 ? (
          <EmptyState
            icon={FolderGit2}
            title="先接入一个仓库"
            action={
              <button
                type="button"
                className="fb-btn-primary"
                onClick={() => {
                  setOpen(false);
                  navigate('/repos?new=1');
                }}
              >
                接入仓库
              </button>
            }
          >
            任务会在仓库的隔离 Worktree 中执行，不影响你当前的工作区。
          </EmptyState>
        ) : (
          <form
            className="space-y-4"
            onSubmit={(e) => {
              e.preventDefault();
              submit();
            }}
            onKeyDown={(e) => {
              if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
                e.preventDefault();
                submit();
              }
            }}
          >
            <Tabs<CreateMode>
              label="任务来源"
              value={mode}
              onChange={switchMode}
              items={[
                { id: 'problem', label: '问题描述' },
                { id: 'issue', label: 'GitHub Issue' },
              ]}
            />

            {mode === 'problem' ? (
              <div>
                <ProblemDescriptionEditor
                  value={form.text}
                  onChange={handleTextChange}
                  initialCaret={
                    form.text === PROBLEM_TEMPLATE ? PROBLEM_TEMPLATE_CARET : undefined
                  }
                  disabled={createMut.isPending}
                  onUploadingChange={setIsUploading}
                  onUploadError={handleUploadError}
                />
                <p
                  role="status"
                  className={`mt-1.5 text-xs ${unknownRepo ? 'text-warn' : 'text-faint'}`}
                >
                  {unknownRepo
                    ? `尚未接入仓库 ${unknownRepo}`
                    : issue
                      ? `识别为 Issue #${issue.number}，标题和正文会从 GitHub 拉取`
                      : '将作为问题描述直接进入流水线，不会创建 GitHub Issue'}
                </p>
              </div>
            ) : (
              <div>
                <Field label="Issue 编号">
                  <div className="relative">
                    <Hash className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-faint" />
                    <input
                      ref={issueInputRef}
                      data-autofocus
                      type="text"
                      aria-label="Issue 编号"
                      value={form.issueRef}
                      onChange={(e) => patch({ issueRef: e.target.value })}
                      placeholder="42、#42、owner/repo#42 或 Issue 链接"
                      className="fb-input pl-8 font-mono"
                    />
                  </div>
                </Field>
                <p
                  role="status"
                  className={`mt-1.5 text-xs ${
                    unknownRepo || invalidIssueInput ? 'text-warn' : 'text-faint'
                  }`}
                >
                  {unknownRepo
                    ? `尚未接入仓库 ${unknownRepo}`
                    : invalidIssueInput
                      ? '请输入正整数 Issue 编号（如 42 或 #42）或 GitHub Issue 链接'
                      : issue
                        ? `将从 GitHub 拉取${selectedRepo ? ` ${selectedRepo.owner}/${selectedRepo.name}` : ''} Issue #${issue.number} 并进入流水线`
                        : '输入 Issue 编号即可直接拉取标题、正文与评论并开始处理'}
                </p>
              </div>
            )}

            <Field label="仓库">
              <select
                aria-label="目标仓库"
                value={repoId}
                disabled={Boolean(issueRepo)}
                onChange={(e) => setPickedRepo(e.target.value)}
                className="fb-select"
              >
                {repos.map((r) => (
                  <option key={r.id} value={r.id}>
                    {r.owner}/{r.name}
                  </option>
                ))}
              </select>
            </Field>

            <Disclosure open={showMore} onToggle={() => setShowMore((v) => !v)} title="更多选项">
              <div className="grid gap-3 sm:grid-cols-2">
                <Field
                  label="标题"
                  className={effectiveIsIssue ? 'sm:col-span-2' : ''}
                  hint={
                    effectiveIsIssue
                      ? '填写后不再访问 GitHub，直接使用这里的标题和描述'
                      : undefined
                  }
                >
                  <input
                    aria-label="任务标题"
                    value={form.title}
                    onChange={(e) => patch({ title: e.target.value })}
                    placeholder={effectiveIsIssue ? '留空则从 GitHub 拉取' : '留空则取内容首行'}
                    className="fb-input"
                  />
                </Field>
                {!effectiveIsIssue && (
                  <Field label="标签">
                    <input
                      aria-label="标签"
                      value={form.labels}
                      onChange={(e) => patch({ labels: e.target.value })}
                      placeholder="bug, backend"
                      className="fb-input"
                    />
                  </Field>
                )}
                {effectiveIsIssue && form.title.trim() && (
                  <Field label="描述" className="sm:col-span-2">
                    <textarea
                      aria-label="任务描述"
                      rows={3}
                      value={form.body}
                      onChange={(e) => patch({ body: e.target.value })}
                      className="fb-input"
                    />
                  </Field>
                )}
              </div>
            </Disclosure>

            <div className="flex items-center justify-end gap-3">
              <Link
                to="/import"
                onClick={() => setOpen(false)}
                className="fb-link mr-auto text-[13px]"
              >
                从飞书表格批量导入
              </Link>
              <kbd className="font-sans text-xs text-faint">
                {mode === 'issue' ? 'Enter 提交' : '⌘/Ctrl + Enter'}
              </kbd>
              <button type="submit" disabled={!canSubmit} className="fb-btn-primary">
                {createMut.isPending
                  ? '创建中...'
                  : isUploading
                    ? '图片上传中...'
                    : effectiveIsIssue
                      ? issue
                        ? `处理 Issue #${issue.number}`
                        : '拉取 Issue'
                      : '创建任务'}
              </button>
            </div>
          </form>
        )}
      </Modal>
    </NewTaskContext.Provider>
  );
}
