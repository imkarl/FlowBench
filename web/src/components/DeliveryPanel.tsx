import { useState } from 'react';
import { Link } from 'react-router-dom';
import { ExternalLink, Send } from 'lucide-react';
import type { api } from '../api';
import { isProblemWorkItem, type WorkItemDetail } from '../types';
import { deliveryFacts } from '../utils/delivery';
import { latestHandoff } from '../utils/handoff';
import { canPause, TONE_TEXT } from '../utils/workItem';
import { Field } from './ui';

export type DeliverPayload = Parameters<typeof api.deliverWorkItem>[1];

type Method = 'integrate' | 'push_default' | 'pr' | 'push_branch' | 'local' | 'comment' | 'changes';

interface DeliveryPanelProps {
  detail: WorkItemDetail;
  isSubmitting: boolean;
  onDeliver: (payload: DeliverPayload) => void;
}

/** Texts the verify stage drafted for the pull request and the issue reply. */
function readDrafts(detail: WorkItemDetail) {
  const item = detail.work_item;
  const handoff = latestHandoff(detail.stage_runs, 'verify');
  const isProblem = isProblemWorkItem(item);
  return {
    prTitle:
      handoff?.draft_pr?.title ??
      (isProblem ? `fix: ${item.title}` : `fix: ${item.title} (#${item.external_number})`),
    prBody:
      handoff?.draft_pr?.body_markdown ??
      (isProblem ? `## Summary\n\n${item.body}` : `Closes #${item.external_number}`),
    reply: handoff?.draft_issue_reply_markdown ?? '',
  };
}

/** Heading plus what has been delivered so far; shown in every state of the task. */
function DeliveryStatus({ detail }: { detail: WorkItemDetail }) {
  const { integration } = detail;
  return (
    <>
      <h2 className="flex items-center gap-2 border-b border-line px-4 py-3 text-sm font-semibold">
        <Send className="h-4 w-4 text-faint" />
        交付
      </h2>
      <dl aria-label="交付进展" className="space-y-1.5 px-4 py-3 text-[13px]">
        {deliveryFacts(detail).map((fact) => (
          <div key={fact.label} className="flex items-baseline justify-between gap-3">
            <dt className="shrink-0 text-muted">{fact.label}</dt>
            <dd
              className={`min-w-0 text-right text-xs [overflow-wrap:anywhere] ${
                fact.tone === 'neutral' ? 'text-faint' : TONE_TEXT[fact.tone]
              }`}
            >
              {fact.url ? (
                <a
                  href={fact.url}
                  target="_blank"
                  rel="noreferrer"
                  className="fb-link inline-flex items-center gap-1"
                >
                  {fact.text}
                  <ExternalLink className="h-3 w-3" />
                </a>
              ) : (
                fact.text
              )}
            </dd>
          </div>
        ))}
      </dl>
      {(integration?.had_conflicts || integration?.last_error) && (
        <div className="space-y-1 break-words px-4 pb-3 text-xs">
          {integration.had_conflicts && (
            <p className="text-warn">曾有冲突：{integration.conflict_files.join('、')}</p>
          )}
          {integration.last_error && <p className="text-danger">{integration.last_error}</p>}
        </div>
      )}
    </>
  );
}

export function DeliveryPanel({ detail, isSubmitting, onDeliver }: DeliveryPanelProps) {
  const { work_item: item, repository, integration } = detail;
  const branch = repository?.default_branch || 'main';
  const drafts = readDrafts(detail);

  const [picked, setPicked] = useState<Method | null>(null);
  const [strategy, setStrategy] = useState<'rebase' | 'merge'>('rebase');
  const [pushAfter, setPushAfter] = useState(false);
  const [squashCommits, setSquashCommits] = useState(
    repository?.pipeline_override?.integration_policy?.squash_commits ?? true,
  );
  const [draftPr, setDraftPr] = useState(true);
  // null = untouched, so a draft that arrives later still shows up.
  const [prTitle, setPrTitle] = useState<string | null>(null);
  const [prBody, setPrBody] = useState<string | null>(null);
  const [reply, setReply] = useState<string | null>(null);
  const [feedback, setFeedback] = useState('');

  const isDecision = item.status === 'paused_for_decision';
  if (canPause(item.status) || isDecision) {
    return (
      <section aria-label="交付" className="fb-card">
        <DeliveryStatus detail={detail} />
        <p className="border-t border-line px-4 py-3 text-xs text-faint">
          {isDecision ? '先完成决策。' : ''}
          {isProblemWorkItem(item)
            ? '任务处理完后，可以在这里合入、推送或创建 PR。'
            : '任务处理完后，可以在这里合入、推送、创建 PR 或回复 Issue。'}
        </p>
      </section>
    );
  }

  const hasWorktree = Boolean(item.worktree_path);
  const landedSha =
    integration?.verified_head_sha ?? (item.status === 'completed' ? item.head_commit_sha : null);
  const canPush = hasWorktree || Boolean(landedSha);

  const methods: Array<{ id: Method; label: string; hint: string }> = [];
  if (hasWorktree) {
    methods.push({
      id: 'integrate',
      label: `合入 ${branch}`,
      hint: '由 Agent 构建并测试，通过后才合入本地分支',
    });
  }
  if (integration?.verified_head_sha || item.status === 'completed') {
    methods.push({
      id: 'push_default',
      label: `推送 ${branch}`,
      hint: `把本地 ${branch} 推送到 origin`,
    });
  }
  if (canPush) {
    methods.push(
      { id: 'pr', label: '创建 Pull Request', hint: '推送任务分支并在 GitHub 创建 PR' },
      { id: 'push_branch', label: '仅推送分支', hint: '推送任务分支，不创建 PR' },
    );
  }
  if (hasWorktree && item.status !== 'completed') {
    methods.push({
      id: 'local',
      label: '保留在本地',
      hint: '不合入也不推送，任务标记为已完成',
    });
  }
  if (!isProblemWorkItem(item)) {
    methods.push({
      id: 'comment',
      label: '回复 Issue',
      hint:
        item.status === 'completed' ? '在 GitHub 发表评论' : '在 GitHub 发表评论，任务标记为已交付',
    });
  }
  methods.push({ id: 'changes', label: '打回修改', hint: '附上意见，从编码阶段重新处理' });

  const method = methods.find((m) => m.id === picked)?.id ?? methods[0].id;
  const title = prTitle ?? drafts.prTitle;
  const body = prBody ?? drafts.prBody;
  const comment = reply ?? drafts.reply;

  const submission: Record<Method, { label: string; payload: DeliverPayload; ready?: boolean }> = {
    integrate: {
      label: pushAfter ? `合入并推送 ${branch}` : `合入 ${branch}`,
      payload: {
        action: strategy === 'rebase' ? 'rebase_to_default' : 'merge_to_default',
        push_default_branch: pushAfter,
        squash_commits: squashCommits,
      },
    },
    push_default: {
      label: `推送 ${branch}`,
      payload: { action: 'push_default_branch', push_default_branch: true },
    },
    pr: {
      label: draftPr ? '创建 Draft PR' : '创建 PR',
      payload: { action: draftPr ? 'push_draft_pr' : 'push_pr', pr_title: title, pr_body: body },
      ready: Boolean(title.trim()),
    },
    push_branch: { label: '推送分支', payload: { action: 'push_branch' } },
    local: { label: '保留并完成', payload: { action: 'archive_local' } },
    comment: {
      label: '发表评论',
      payload: { action: 'comment_only', comment_body: comment },
      ready: Boolean(comment.trim()),
    },
    changes: {
      label: '打回修改',
      payload: { action: 'request_changes', review_feedback: feedback.trim() },
      ready: Boolean(feedback.trim()),
    },
  };
  const current = submission[method];

  return (
    <section aria-label="交付" className="fb-card">
      <DeliveryStatus detail={detail} />

      <div role="radiogroup" aria-label="交付方式" className="border-t border-line p-1.5">
        {methods.map((m) => (
          <label
            key={m.id}
            className={`flex cursor-pointer gap-2.5 rounded-lg px-2.5 py-2 transition-colors ${
              m.id === method ? 'bg-raised' : 'hover:bg-raised/50'
            }`}
          >
            <input
              type="radio"
              name="delivery-method"
              aria-label={m.label}
              checked={m.id === method}
              onChange={() => setPicked(m.id)}
              className="mt-0.5 h-4 w-4 shrink-0"
            />
            <span className="min-w-0 text-[13px]">
              <span className="block font-medium text-fg">{m.label}</span>
              {m.id === method && <span className="mt-0.5 block text-xs text-muted">{m.hint}</span>}
            </span>
          </label>
        ))}
      </div>

      <div className="space-y-3 border-t border-line p-4">
        {method === 'integrate' && (
          <>
            <Field label="合入方式">
              <select
                value={strategy}
                onChange={(e) => setStrategy(e.target.value as 'rebase' | 'merge')}
                className="fb-select"
              >
                <option value="rebase">Rebase（线性历史）</option>
                <option value="merge">Merge（保留合并提交）</option>
              </select>
            </Field>
            <label className="flex items-center gap-2 text-[13px]">
              <input
                type="checkbox"
                checked={squashCommits}
                onChange={(e) => setSquashCommits(e.target.checked)}
                className="h-4 w-4"
              />
              合入前压缩为单个提交
            </label>
            <label className="flex items-center gap-2 text-[13px]">
              <input
                type="checkbox"
                checked={pushAfter}
                onChange={(e) => setPushAfter(e.target.checked)}
                className="h-4 w-4"
              />
              合入后推送到 origin/{branch}
            </label>
            {repository && (
              <Link
                to={`/pipeline?repo=${encodeURIComponent(repository.id)}`}
                className="fb-link inline-block text-xs"
              >
                合入校验配置
              </Link>
            )}
          </>
        )}
        {method === 'pr' && (
          <>
            <Field label="标题">
              <input
                aria-label="PR 标题"
                value={title}
                onChange={(e) => setPrTitle(e.target.value)}
                className="fb-input"
              />
            </Field>
            <Field label="正文">
              <textarea
                aria-label="PR 正文"
                rows={7}
                value={body}
                onChange={(e) => setPrBody(e.target.value)}
                className="fb-input"
              />
            </Field>
            <label className="flex items-center gap-2 text-[13px]">
              <input
                type="checkbox"
                checked={draftPr}
                onChange={(e) => setDraftPr(e.target.checked)}
                className="h-4 w-4"
              />
              创建为 Draft
            </label>
          </>
        )}
        {method === 'comment' && (
          <Field label="评论内容">
            <textarea
              aria-label="Issue 回复"
              rows={7}
              value={comment}
              onChange={(e) => setReply(e.target.value)}
              className="fb-input"
            />
          </Field>
        )}
        {method === 'changes' && (
          <Field label="修改意见">
            <textarea
              rows={4}
              value={feedback}
              onChange={(e) => setFeedback(e.target.value)}
              placeholder="例如：为 retry 的超时边界补充集成测试"
              className="fb-input"
            />
          </Field>
        )}

        <button
          type="button"
          disabled={isSubmitting || current.ready === false}
          onClick={() => onDeliver(current.payload)}
          className="fb-btn-primary w-full"
        >
          {isSubmitting ? '提交中...' : current.label}
        </button>
      </div>
    </section>
  );
}
