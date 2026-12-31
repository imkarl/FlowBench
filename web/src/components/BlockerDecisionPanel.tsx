import { useState } from 'react';
import { CircleAlert } from 'lucide-react';
import type {
  BlockerCategory,
  BlockerOption,
  DecisionBlocker,
  EffortRiskLevel,
  ExternalAssist,
  ResumeTarget,
  WaitExternalPayload,
} from '../types';
import { decisionHeading, stageLabel } from '../utils/workItem';
import { Clamp } from './Clamp';
import { Markdown } from './Markdown';
import { Modal } from './Modal';
import { Disclosure, Field } from './ui';

export interface DecisionPayload {
  decisions: Array<{
    blocker_id: string;
    selected_option_id?: string;
    custom_instruction?: string;
  }>;
  resume_target_override?: ResumeTarget;
}

interface BlockerDecisionPanelProps {
  blockers: DecisionBlocker[];
  isSubmitting: boolean;
  isGitHubIssue?: boolean;
  isWaitingExternalSubmitting?: boolean;
  /** Drops the card frame and heading, for a container that brings its own. */
  bare?: boolean;
  onSubmit: (payload: DecisionPayload) => void;
  onWaitExternal?: (payload: WaitExternalPayload) => void;
}

/** Option id the server understands as "no listed option, follow my instruction". */
const CUSTOM = '__custom__';

const CATEGORY_LABEL: Record<BlockerCategory, string> = {
  ambiguity: '需求歧义',
  architecture: '架构取舍',
  breaking_change: '破坏性变更',
  missing_info: '缺少信息',
  environment: '环境问题',
  security: '安全',
  verification_failure: '验证未通过',
};

const LEVEL_LABEL: Record<EffortRiskLevel, string> = { low: '低', medium: '中', high: '高' };

function defaultChoice(blocker: DecisionBlocker): string {
  return blocker.recommended_option_id ?? blocker.options[0]?.id ?? CUSTOM;
}

function defaultWaitNote(blockers: DecisionBlocker[]): string {
  const missing = blockers.filter((b) => b.category === 'missing_info');
  return (missing.length > 0 ? missing : blockers).map((b) => b.title).join('；');
}

function defaultFollowUpComment(blockers: DecisionBlocker[]): string {
  const target = blockers.find((b) => b.category === 'missing_info') ?? blockers[0];
  if (!target) return '';
  const recommended = target.options.find((o) => o.id === target.recommended_option_id);
  const lines = [`当前分析定位到需要进一步确认的信息：**${target.title}**`, '', target.context];
  if (recommended?.description) {
    lines.push('', '麻烦协助补充确认：', recommended.description);
  }
  return lines.join('\n');
}

/** Agents quote identifiers in backticks even in one-line fields. */
function InlineCode({ text }: { text: string }) {
  return text.split(/`([^`\n]+)`/).map((part, i) =>
    i % 2 === 1 ? (
      <code key={i} className="rounded bg-raised px-1 py-0.5 font-mono text-xs">
        {part}
      </code>
    ) : (
      part
    ),
  );
}

function ProsCons({ option }: { option: BlockerOption }) {
  if (option.pros.length === 0 && option.cons.length === 0) return null;
  return (
    <ul className="mt-2 space-y-0.5 text-[13px]">
      {option.pros.map((pro) => (
        <li key={`pro-${pro}`} className="flex gap-2 text-muted">
          <span className="text-ok" aria-label="优点">
            +
          </span>
          <span className="min-w-0 [overflow-wrap:anywhere]">
            <InlineCode text={pro} />
          </span>
        </li>
      ))}
      {option.cons.map((con) => (
        <li key={`con-${con}`} className="flex gap-2 text-muted">
          <span className="text-danger" aria-label="缺点">
            −
          </span>
          <span className="min-w-0 [overflow-wrap:anywhere]">
            <InlineCode text={con} />
          </span>
        </li>
      ))}
    </ul>
  );
}

function AssistDetails({ assist }: { assist: ExternalAssist }) {
  const rows = [
    ['需要对方做', assist.request],
    ['依据', assist.evidence],
    ['完成标准', assist.done_when],
  ];
  return (
    <span className="mt-2 block space-y-1 text-[13px] leading-relaxed text-muted">
      {rows.map(
        ([label, text]) =>
          text && (
            <span key={label} className="block whitespace-pre-line [overflow-wrap:anywhere]">
              <span className="text-faint">{label}：</span>
              <InlineCode text={text} />
            </span>
          ),
      )}
    </span>
  );
}

/** Evidence behind the question. Folded away once there is a summary to read instead. */
function Evidence({ blocker }: { blocker: DecisionBlocker }) {
  const [open, setOpen] = useState(false);
  if (!blocker.context && !blocker.impact) return null;
  const body = (
    <div className="space-y-2">
      {blocker.context && <Markdown text={blocker.context} />}
      {blocker.impact && <Markdown text={`影响：${blocker.impact}`} />}
    </div>
  );
  if (!blocker.brief) {
    return (
      <div className="mt-1.5">
        <Clamp maxHeight={120}>{body}</Clamp>
      </div>
    );
  }
  return (
    <div className="mt-1">
      <Disclosure open={open} onToggle={() => setOpen((v) => !v)} title="技术依据">
        {body}
      </Disclosure>
    </div>
  );
}

function BlockerQuestion({
  blocker,
  choice,
  note,
  onChoose,
  onNote,
}: {
  blocker: DecisionBlocker;
  choice: string;
  note: string;
  onChoose: (optionId: string) => void;
  onNote: (note: string) => void;
}) {
  const [detailed, setDetailed] = useState(false);
  const [noteOpen, setNoteOpen] = useState(false);
  const isCustom = choice === CUSTOM;
  const hasDetails = blocker.options.some(
    (o) => o.description || o.pros.length > 0 || o.cons.length > 0,
  );

  const optionClass = (picked: boolean) =>
    `flex cursor-pointer gap-3 px-4 py-3 transition-colors ${
      picked ? 'bg-accent/[0.06]' : 'hover:bg-raised/50'
    }`;

  return (
    <div className="space-y-3 px-5 py-4">
      <div>
        <h3 className="text-sm font-semibold text-fg">
          {blocker.title}
          <span className="ml-2 text-xs font-normal text-faint">
            {stageLabel(blocker.stage)} · {CATEGORY_LABEL[blocker.category] ?? blocker.category}
          </span>
        </h3>
        {blocker.brief && (
          <p className="mt-1.5 whitespace-pre-line text-[13px] leading-relaxed text-muted">
            <InlineCode text={blocker.brief} />
          </p>
        )}
        <Evidence blocker={blocker} />
      </div>

      <div
        role="radiogroup"
        aria-label={blocker.title}
        className="divide-y divide-line overflow-hidden rounded-lg border border-line"
      >
        {blocker.options.map((option) => {
          const picked = choice === option.id;
          const recommended = blocker.recommended_option_id === option.id;
          return (
            <label key={option.id} className={optionClass(picked)}>
              <input
                type="radio"
                name={`decision-${blocker.id}`}
                aria-label={option.label}
                checked={picked}
                onChange={() => onChoose(option.id)}
                className="mt-0.5 h-4 w-4 shrink-0"
              />
              <span className="min-w-0 flex-1">
                <span className="flex flex-wrap items-baseline justify-between gap-x-3">
                  <span className="text-[13px] font-medium text-fg">
                    <InlineCode text={option.label} />
                    {recommended && <span className="ml-2 text-xs text-accent">推荐</span>}
                  </span>
                  <span className="text-xs text-faint">
                    工作量{LEVEL_LABEL[option.effort]} ·{' '}
                    <span className={option.risk === 'high' ? 'text-danger' : ''}>
                      风险{LEVEL_LABEL[option.risk]}
                    </span>
                  </span>
                </span>
                {option.effect && (
                  <span className="mt-0.5 block text-[13px] leading-relaxed text-muted">
                    <InlineCode text={option.effect} />
                  </span>
                )}
                {option.external_assist && (
                  <span className="mt-0.5 block text-[13px] text-warn">
                    {option.external_assist.closes_task ? '完全由外部处理' : '需要外部协助'}
                    {option.external_assist.party && `：${option.external_assist.party}`}
                  </span>
                )}
                {/* Without an effect the description has to stand in for it, if only its start. */}
                {option.description && (detailed || !option.effect) && (
                  <span
                    className={`mt-1 text-[13px] leading-relaxed text-muted ${
                      detailed ? 'block' : 'line-clamp-2'
                    }`}
                  >
                    {option.effect && <span className="text-faint">做法：</span>}
                    <InlineCode text={option.description} />
                  </span>
                )}
                {detailed && recommended && blocker.recommendation_reason && (
                  <span className="mt-1 block text-[13px] leading-relaxed text-muted">
                    <span className="text-faint">推荐理由：</span>
                    <InlineCode text={blocker.recommendation_reason} />
                  </span>
                )}
                {detailed && <ProsCons option={option} />}
                {detailed && option.external_assist && (
                  <AssistDetails assist={option.external_assist} />
                )}
              </span>
            </label>
          );
        })}
        <label className={optionClass(isCustom)}>
          <input
            type="radio"
            name={`decision-${blocker.id}`}
            aria-label="其他方案"
            checked={isCustom}
            onChange={() => onChoose(CUSTOM)}
            className="mt-0.5 h-4 w-4 shrink-0"
          />
          <span className="text-[13px] font-medium text-fg">其他方案，由我说明</span>
        </label>
      </div>

      <div className="flex gap-4 text-[13px]">
        {hasDetails && (
          <button
            type="button"
            aria-expanded={detailed}
            onClick={() => setDetailed((v) => !v)}
            className="fb-link"
          >
            {detailed ? '收起方案详情' : '方案详情'}
          </button>
        )}
        {!isCustom && !noteOpen && (
          <button type="button" onClick={() => setNoteOpen(true)} className="fb-link">
            补充要求
          </button>
        )}
      </div>
      {(isCustom || noteOpen) && (
        <Field label={isCustom ? '你的方案' : '补充要求（可选）'}>
          <textarea
            rows={2}
            autoFocus={noteOpen && !isCustom}
            value={note}
            onChange={(e) => onNote(e.target.value)}
            placeholder="例如：保持 30 秒总超时，并补充 429 退避的单元测试"
            className="fb-input"
          />
        </Field>
      )}
    </div>
  );
}

function WaitExternalDialog({
  blockers,
  isGitHubIssue,
  isSubmitting,
  onSubmit,
  onClose,
}: {
  blockers: DecisionBlocker[];
  isGitHubIssue: boolean;
  isSubmitting: boolean;
  onSubmit: (payload: WaitExternalPayload) => void;
  onClose: () => void;
}) {
  const [note, setNote] = useState(() => defaultWaitNote(blockers));
  const [postComment, setPostComment] = useState(false);
  const [comment, setComment] = useState(() => defaultFollowUpComment(blockers));

  return (
    <Modal open onClose={onClose} title="等待外部回复">
      <div className="space-y-4">
        <p className="text-[13px] leading-relaxed text-muted">
          {isGitHubIssue
            ? '任务会先搁置。Issue 有新评论或更新时自动恢复，你也可以随时手动恢复。'
            : '任务会先搁置。拿到信息后，在任务页补充说明并恢复即可。'}
        </p>
        <Field label="在等什么">
          <input
            aria-label="等待外部回复说明"
            value={note}
            onChange={(e) => setNote(e.target.value)}
            className="fb-input"
          />
        </Field>
        {isGitHubIssue && (
          <div className="space-y-2">
            <label className="flex items-center gap-2 text-[13px]">
              <input
                type="checkbox"
                checked={postComment}
                onChange={(e) => setPostComment(e.target.checked)}
                className="h-4 w-4"
              />
              同时在 GitHub Issue 发表追问评论
            </label>
            {postComment && (
              <textarea
                aria-label="GitHub 追问评论正文"
                rows={6}
                value={comment}
                onChange={(e) => setComment(e.target.value)}
                className="fb-input"
              />
            )}
          </div>
        )}
        <div className="flex justify-end gap-2">
          <button type="button" onClick={onClose} className="fb-btn-ghost">
            返回
          </button>
          <button
            type="button"
            disabled={isSubmitting || (postComment && !comment.trim())}
            onClick={() =>
              onSubmit({
                note: note.trim() || undefined,
                post_comment: isGitHubIssue && postComment,
                comment_body: isGitHubIssue && postComment ? comment.trim() : undefined,
              })
            }
            className="fb-btn-primary"
          >
            {isSubmitting ? '正在搁置...' : postComment ? '发表评论并等待' : '开始等待'}
          </button>
        </div>
      </div>
    </Modal>
  );
}

/**
 * Asks the user to settle every open blocker. Choices start at the recommendation, so agreeing is
 * one click. Mount with a key derived from the open blocker ids to re-seed when they change.
 */
export function BlockerDecisionPanel({
  blockers,
  isSubmitting,
  isGitHubIssue = true,
  isWaitingExternalSubmitting = false,
  bare = false,
  onSubmit,
  onWaitExternal,
}: BlockerDecisionPanelProps) {
  const open = blockers.filter((b) => b.status === 'open');
  const [choices, setChoices] = useState<Record<string, string>>({});
  const [notes, setNotes] = useState<Record<string, string>>({});
  const [resumeOverride, setResumeOverride] = useState<'auto' | ResumeTarget>('auto');
  const [waitOpen, setWaitOpen] = useState(false);

  if (open.length === 0) return null;

  const choiceOf = (b: DecisionBlocker) => choices[b.id] ?? defaultChoice(b);
  const noteOf = (b: DecisionBlocker) => notes[b.id]?.trim() ?? '';
  const canSubmit = open.every((b) => choiceOf(b) !== CUSTOM || Boolean(noteOf(b)));
  const followsAdvice = open.every(
    (b) => b.recommended_option_id && choiceOf(b) === b.recommended_option_id && !noteOf(b),
  );

  const needsAssist = open.some(
    (b) => b.options.find((o) => o.id === choiceOf(b))?.external_assist,
  );
  // Naming where to continue means going on without the outside help.
  const waitsForAssist = needsAssist && resumeOverride === 'auto';
  // Mirrors the daemon: later stages may have changed code, so they wait instead.
  const leavesTask = open.every(
    (b) =>
      ['analysis', 'plan'].includes(b.stage) &&
      b.options.find((o) => o.id === choiceOf(b))?.external_assist?.closes_task,
  );
  const next = !waitsForAssist ? '继续' : leavesTask ? '转交' : '等待协助';
  const submitLabel = followsAdvice
    ? `采纳${waitsForAssist ? '' : '推荐'}并${next}`
    : `确认并${next}`;

  const submit = () =>
    onSubmit({
      decisions: open.map((b) => ({
        blocker_id: b.id,
        selected_option_id: choiceOf(b),
        custom_instruction: noteOf(b) || undefined,
      })),
      resume_target_override: resumeOverride === 'auto' ? undefined : resumeOverride,
    });

  return (
    <section aria-label="待决策" className={bare ? '' : 'fb-card border-warn/40'}>
      {!bare && (
        <div className="flex items-center gap-2 border-b border-line px-5 py-3">
          <CircleAlert className="h-4 w-4 shrink-0 text-warn" />
          <h2 className="text-sm font-semibold text-fg">{decisionHeading(open.length)}</h2>
        </div>
      )}

      <div className="divide-y divide-line">
        {open.map((blocker) => (
          <BlockerQuestion
            key={blocker.id}
            blocker={blocker}
            choice={choiceOf(blocker)}
            note={notes[blocker.id] ?? ''}
            onChoose={(id) => setChoices((prev) => ({ ...prev, [blocker.id]: id }))}
            onNote={(note) => setNotes((prev) => ({ ...prev, [blocker.id]: note }))}
          />
        ))}
      </div>

      <div className="flex flex-wrap items-center justify-between gap-3 border-t border-line px-5 py-3">
        <label className="flex items-center gap-2 text-[13px] text-faint">
          提交后
          <select
            aria-label="恢复策略"
            value={resumeOverride}
            onChange={(e) => setResumeOverride(e.target.value as 'auto' | ResumeTarget)}
            className="fb-select w-auto"
          >
            <option value="auto">
              {leavesTask ? '转交外部处理' : needsAssist ? '等待外部协助' : '按建议继续'}
            </option>
            <option value="next_stage_with_decision">
              {needsAssist ? '不等待，进入下一阶段' : '进入下一阶段'}
            </option>
            <option value="current_stage_rerun">
              {needsAssist ? '不等待，重跑当前阶段' : '重跑当前阶段'}
            </option>
          </select>
        </label>
        <div className="ml-auto flex flex-wrap gap-2">
          {onWaitExternal && !waitsForAssist && (
            <button
              type="button"
              disabled={isSubmitting}
              onClick={() => setWaitOpen(true)}
              className="fb-btn-ghost"
            >
              等待外部回复…
            </button>
          )}
          <button
            type="button"
            disabled={!canSubmit || isSubmitting || isWaitingExternalSubmitting}
            onClick={submit}
            className="fb-btn-primary"
          >
            {isSubmitting ? '提交中...' : submitLabel}
          </button>
        </div>
      </div>

      {onWaitExternal && waitOpen && (
        <WaitExternalDialog
          blockers={open}
          isGitHubIssue={isGitHubIssue}
          isSubmitting={isWaitingExternalSubmitting}
          onSubmit={onWaitExternal}
          onClose={() => setWaitOpen(false)}
        />
      )}
    </section>
  );
}

const AUTO_RESOLVED_PREFIX = '[FlowBench 自动抉择]';

/** Decisions already taken on this task, including the ones FlowBench settled by itself. */
export function DecisionHistory({ blockers }: { blockers: DecisionBlocker[] }) {
  const [open, setOpen] = useState(false);
  const settled = blockers.filter((b) => b.status !== 'open');
  if (settled.length === 0) return null;
  return (
    <Disclosure
      open={open}
      onToggle={() => setOpen((v) => !v)}
      title={`决策记录（${settled.length}）`}
    >
      <ul className="fb-card divide-y divide-line">
        {settled.map((b) => {
          const option = b.options.find((o) => o.id === b.selected_option_id);
          const auto = b.custom_instruction?.startsWith(AUTO_RESOLVED_PREFIX);
          const outcome =
            b.status === 'dismissed'
              ? '转为等待外部回复'
              : `${auto ? '自动采纳' : '已选择'}：${option?.label ?? '其他方案'}`;
          return (
            <li key={b.id} className="px-4 py-3 text-[13px]">
              <div className="font-medium text-fg">{b.title}</div>
              <div className="mt-0.5 text-muted">
                {stageLabel(b.stage)} · {outcome}
              </div>
              {b.custom_instruction && (
                <p className="mt-1 whitespace-pre-wrap text-xs text-faint">
                  {b.custom_instruction}
                </p>
              )}
            </li>
          );
        })}
      </ul>
    </Disclosure>
  );
}
