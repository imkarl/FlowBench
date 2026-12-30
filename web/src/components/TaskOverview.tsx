import { useState, type ReactNode } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  CheckCircle2,
  CircleX,
  ExternalLink,
  FileText,
  FlaskConical,
  GitCommitHorizontal,
  Lightbulb,
  ListChecks,
  SearchCode,
  type LucideIcon,
} from 'lucide-react';
import { api } from '../api';
import {
  isProblemWorkItem,
  type SheetStatus,
  type StageRun,
  type WorkItem,
  type WorkItemDetail,
} from '../types';
import { limitSummary } from '../utils/fixSummary';
import { columnLetter } from '../utils/imports';
import { latestHandoff } from '../utils/handoff';
import { Clamp } from './Clamp';
import { CopyButton } from './CopyButton';
import { Markdown } from './Markdown';
import { useToast } from './ToastProvider';
import { Disclosure } from './ui';

function OverviewCard({
  icon: Icon,
  title,
  meta,
  children,
}: {
  icon: LucideIcon;
  title: string;
  meta?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section aria-label={title} className="fb-card">
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 border-b border-line px-5 py-3">
        <h2 className="flex items-center gap-2 text-sm font-semibold">
          <Icon className="h-4 w-4 text-faint" />
          {title}
        </h2>
        {meta && <div className="text-xs text-faint">{meta}</div>}
      </div>
      <div className="space-y-3 px-5 py-4">{children}</div>
    </section>
  );
}

/** Supporting material that would bury the conclusion if it were always visible. */
function Details({ title, children }: { title: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <Disclosure open={open} onToggle={() => setOpen((v) => !v)} title={title}>
      <div className="pb-3">{children}</div>
    </Disclosure>
  );
}

function DetailList({ title, items }: { title: string; items?: string[] }) {
  if (!items?.length) return null;
  return (
    <Details title={`${title}（${items.length}）`}>
      <Markdown text={items.map((item) => `- ${item.replace(/\n/g, '\n  ')}`).join('\n')} />
    </Details>
  );
}

function PathList({ title, paths }: { title: string; paths?: string[] }) {
  if (!paths?.length) return null;
  return (
    <Details title={`${title}（${paths.length}）`}>
      <ul className="space-y-1 font-mono text-xs text-muted">
        {paths.map((path) => (
          <li key={path} className="break-all">
            {path}
          </li>
        ))}
      </ul>
    </Details>
  );
}

/** Says why a conclusion is not there yet. */
function Pending({ running, onOpenRuns }: { running: boolean; onOpenRuns: () => void }) {
  return (
    <p className="text-[13px] text-faint">
      {running ? '正在处理，完成后会显示在这里。' : '还没有结论。'}
      {running && (
        <button type="button" onClick={onOpenRuns} className="fb-link ml-1">
          查看 Agent 输出
        </button>
      )}
    </p>
  );
}

function isFixed(item: WorkItem): boolean {
  return (
    ['awaiting_approval', 'delivered', 'completed'].includes(item.status) ||
    item.current_stage === 'integrate'
  );
}

/** The outcome in brief: what was fixed and in which commits. Absent until the fix is done. */
export function FixCard({ detail }: { detail: WorkItemDetail }) {
  const { work_item: item, stage_runs: runs, integration } = detail;
  const fixed = isFixed(item);
  const { data, isError } = useQuery({
    // Integrating rewrites the commits, and landing changes the branch they are on.
    queryKey: ['commits', item.id, item.status, item.head_commit_sha, integration?.verified_head_sha],
    queryFn: () => api.getCommits(item.id),
    enabled: fixed,
  });
  const { data: general } = useQuery({
    queryKey: ['general-settings'],
    queryFn: api.getGeneralSettings,
  });

  const implement = latestHandoff(runs, 'implement');
  const summary = implement?.fix_summary?.trim() || implement?.summary?.trim();
  const commits = data?.commits ?? [];
  if (!fixed || (!summary && commits.length === 0)) return null;

  return (
    <OverviewCard
      icon={GitCommitHorizontal}
      title="修复总结"
      meta={
        commits.length > 0 &&
        (data?.merged_into ? (
          <span className="text-ok">已合入 {data.merged_into}</span>
        ) : integration?.verified_head_sha === commits[0].sha ? (
          `合入时的提交，已不在 ${integration.target_branch} 上`
        ) : (
          '任务分支上的提交'
        ))
      }
    >
      {summary && <Markdown text={limitSummary(summary, general?.fix_summary_limit)} className="text-sm text-fg" />}
      {commits.length > 0 && (
        <Clamp maxHeight={320}>
          <ul aria-label="修复提交" className="fb-inset divide-y divide-line text-[13px]">
            {commits.map((commit) => (
              <li key={commit.sha} className="flex items-start gap-2 px-3 py-2">
                <code title={commit.sha} className="shrink-0 font-mono text-xs leading-6 text-muted">
                  {commit.sha.slice(0, 8)}
                </code>
                <CopyButton label="commit hash" text={commit.sha} />
                <div className="min-w-0 leading-6 [overflow-wrap:anywhere]">
                  <div className="text-fg">{commit.subject}</div>
                  {commit.body && (
                    <p className="whitespace-pre-wrap text-xs leading-relaxed text-muted">
                      {commit.body}
                    </p>
                  )}
                </div>
              </li>
            ))}
          </ul>
        </Clamp>
      )}
      {isError && <p className="text-[13px] text-faint">无法读取提交记录。</p>}
      {data && commits.length === 0 && (
        <p className="text-[13px] text-faint">没有找到这项任务的提交，改动可能尚未提交。</p>
      )}
    </OverviewCard>
  );
}

/** Agents sometimes number the steps themselves, which would double the numbers of the list. */
const LEADING_NUMBER = /^\s*\d+[.、)）](?!\d)\s*/;

/** How a person confirms the fix. Absent until the fix is done, or when nothing describes it. */
export function ManualVerificationCard({ detail }: { detail: WorkItemDetail }) {
  const { work_item: item, stage_runs: runs } = detail;
  if (!isFixed(item)) return null;

  const written = (latestHandoff(runs, 'implement')?.manual_verification_steps ?? []).filter(
    (step) => step.action?.trim(),
  );
  // Older runs did not write any; retracing the original problem is the next best thing.
  const steps =
    written.length > 0
      ? written
      : (latestHandoff(runs, 'analysis')?.reproduction_steps ?? []).map((action) => ({
          action,
          expected: undefined,
        }));
  if (steps.length === 0) return null;

  return (
    <OverviewCard
      icon={ListChecks}
      title="人工验证步骤"
      meta={written.length === 0 && '来自问题的复现步骤'}
    >
      {written.length === 0 && (
        <p className="text-[13px] text-muted">
          这项任务没有专门的验证步骤。可以按原来的复现步骤操作，确认问题不再出现。
        </p>
      )}
      <Clamp maxHeight={480}>
        <ol className="space-y-3 text-[13px]">
          {steps.map((step, i) => (
            <li key={i} className="flex gap-3">
              <span className="w-4 shrink-0 text-right leading-6 tabular-nums text-faint">
                {i + 1}
              </span>
              <div className="min-w-0 flex-1 [overflow-wrap:anywhere]">
                <Markdown text={(step.action ?? '').replace(LEADING_NUMBER, '')} className="text-fg" />
                {step.expected?.trim() && (
                  <div className="mt-0.5 flex gap-1.5 text-muted">
                    <span className="shrink-0 leading-6 text-faint">预期</span>
                    <Markdown text={step.expected} className="min-w-0 flex-1" />
                  </div>
                )}
              </div>
            </li>
          ))}
        </ol>
      </Clamp>
    </OverviewCard>
  );
}

/** Whether the row in the source sheet shows the progress of this task. */
function SheetStatusLine({ item, status }: { item: WorkItem; status: SheetStatus }) {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const retry = useMutation({
    mutationFn: () => api.retrySheetStatus(item.id),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ['work-item', item.id] }),
    onError: (e: Error) => pushToast('error', '重试失败', e.message),
  });
  // A result of the previous phase says nothing about the one being written now.
  const result = status.result?.phase === status.phase ? status.result : null;
  const problem = result?.outcome === 'skipped' || result?.outcome === 'failed';
  const text = !status.phase
    ? '任务开始处理后更新'
    : !result
      ? '正在更新…'
      : status.pending
        ? `${result.message}，稍后自动重试`
        : result.message;
  return (
    <div
      role="group"
      aria-label="表格状态"
      className="flex flex-wrap items-baseline gap-x-3 gap-y-1 border-t border-line pt-3 text-[13px]"
    >
      <span className="text-faint">
        表格「{status.header || `${columnLetter(status.column)} 列`}」
      </span>
      <span className={`min-w-0 [overflow-wrap:anywhere] ${problem ? 'text-warn' : 'text-muted'}`}>
        {text}
      </span>
      {problem && (
        <button
          type="button"
          disabled={retry.isPending}
          onClick={() => retry.mutate()}
          className="fb-link"
        >
          重试
        </button>
      )}
    </div>
  );
}

export function SourceCard({
  item,
  sheetStatus,
}: {
  item: WorkItem;
  sheetStatus?: SheetStatus | null;
}) {
  const isProblem = isProblemWorkItem(item);
  const facts = [item.author && !isProblem && `@${item.author}`, ...item.labels].filter(Boolean);
  return (
    <OverviewCard
      icon={FileText}
      title={isProblem ? '问题描述' : 'Issue 原文'}
      meta={
        <span className="flex flex-wrap items-center gap-x-3">
          {facts.length > 0 && <span>{facts.join(' · ')}</span>}
          {item.html_url && (
            <a
              href={item.html_url}
              target="_blank"
              rel="noreferrer"
              className="fb-link inline-flex items-center gap-1"
            >
              {isProblem ? '打开来源表格' : '在 GitHub 打开'}
              <ExternalLink className="h-3 w-3" />
            </a>
          )}
        </span>
      }
    >
      {item.body.trim() ? (
        <Clamp maxHeight={320}>
          <Markdown text={item.body} />
        </Clamp>
      ) : (
        <p className="text-[13px] text-faint">没有正文</p>
      )}
      {sheetStatus && <SheetStatusLine item={item} status={sheetStatus} />}
    </OverviewCard>
  );
}

interface ConclusionProps {
  runs: StageRun[];
  onOpenRuns: () => void;
}

function isStageRunning(runs: StageRun[], stage: StageRun['stage']): boolean {
  return runs.some((r) => r.stage === stage && r.status === 'running');
}

export function RootCauseCard({ runs, onOpenRuns }: ConclusionProps) {
  const analysis = latestHandoff(runs, 'analysis');
  const running = isStageRunning(runs, 'analysis');
  return (
    <OverviewCard
      icon={SearchCode}
      title="问题根因"
      meta={
        analysis?.confidence ? `置信度 ${Math.round(analysis.confidence * 100)}%` : undefined
      }
    >
      {analysis?.root_cause || analysis?.summary ? (
        <>
          <Clamp maxHeight={360}>
            <div className="space-y-3">
              {analysis.summary && analysis.root_cause && (
                <Markdown text={analysis.summary} className="text-sm text-fg" />
              )}
              <Markdown text={analysis.root_cause || analysis.summary || ''} />
            </div>
          </Clamp>
          <div>
            <PathList title="涉及文件" paths={analysis.affected_files} />
            <DetailList title="复现步骤" items={analysis.reproduction_steps} />
            <DetailList title="风险与边界情况" items={analysis.risks_and_edge_cases} />
          </div>
        </>
      ) : (
        <Pending running={running} onOpenRuns={onOpenRuns} />
      )}
    </OverviewCard>
  );
}

const ACTION_LABEL: Record<string, string> = {
  create: '新增',
  add: '新增',
  modify: '修改',
  update: '修改',
  delete: '删除',
  remove: '删除',
  rename: '重命名',
};

export function SolutionCard({ runs, onOpenRuns }: ConclusionProps) {
  const plan = latestHandoff(runs, 'plan');
  const approach = latestHandoff(runs, 'analysis')?.recommended_approach;
  const planned = Boolean(plan?.plan_summary);
  const text = plan?.plan_summary || approach;
  return (
    <OverviewCard
      icon={Lightbulb}
      title="解决方案"
      meta={!planned && approach ? '分析阶段的建议，规划后确定' : undefined}
    >
      {text ? (
        <>
          <Clamp maxHeight={360}>
            <Markdown text={text} />
          </Clamp>
          {plan && planned && (
            <div>
              {approach && (
                <Details title="实现思路">
                  <Markdown text={approach} />
                </Details>
              )}
              {Boolean(plan.file_changes?.length) && (
                <Details title={`改动计划（${plan.file_changes!.length} 个文件）`}>
                  <ul className="space-y-3 text-[13px]">
                    {plan.file_changes!.map((change, i) => (
                      <li key={i}>
                        <div className="break-all font-mono text-xs text-fg">
                          <span className="mr-2 font-sans text-faint">
                            {ACTION_LABEL[change.action?.toLowerCase()] ?? change.action}
                          </span>
                          {change.path}
                        </div>
                        <Markdown text={change.purpose} />
                      </li>
                    ))}
                  </ul>
                </Details>
              )}
              <DetailList
                title="测试计划"
                items={plan.test_plan?.map((test) =>
                  test.expected ? `${test.case_name}\n${test.expected}` : test.case_name,
                )}
              />
              <DetailList title="风险与回滚" items={plan.rollback_and_risk_notes} />
            </div>
          )}
        </>
      ) : (
        <Pending
          running={isStageRunning(runs, 'analysis') || isStageRunning(runs, 'plan')}
          onOpenRuns={onOpenRuns}
        />
      )}
    </OverviewCard>
  );
}

/** What was actually done and whether it holds up. Absent until coding has produced something. */
export function ResultCard({ runs }: { runs: StageRun[] }) {
  const implement = latestHandoff(runs, 'implement');
  if (!implement) return null;

  // After a rework, the previous review says nothing about the new code.
  const concluded = runs.filter((r) => r.handoff_json).map((r) => r.stage);
  const verify =
    concluded.lastIndexOf('verify') > concluded.lastIndexOf('implement')
      ? latestHandoff(runs, 'verify')
      : null;
  const approved = verify?.verdict === 'approve';

  return (
    <OverviewCard
      icon={FlaskConical}
      title="实施与验证"
      meta={
        verify ? (
          <span className={approved ? 'text-ok' : 'text-warn'}>
            {approved ? '验证通过' : '验证未通过'}
          </span>
        ) : (
          '等待验证'
        )
      }
    >
      {implement.summary && (
        <Clamp maxHeight={240}>
          <Markdown text={implement.summary} />
        </Clamp>
      )}
      {Boolean(verify?.checks?.length) && (
        <ul aria-label="检查项" className="fb-inset divide-y divide-line text-[13px]">
          {verify!.checks!.map((check, i) => (
            <li key={i} className="flex items-start gap-2.5 px-3 py-2">
              {check.passed ? (
                <CheckCircle2 aria-label="通过" className="mt-0.5 h-4 w-4 shrink-0 text-ok" />
              ) : (
                <CircleX aria-label="未通过" className="mt-0.5 h-4 w-4 shrink-0 text-danger" />
              )}
              <div className="min-w-0">
                <div className="break-words">{check.name}</div>
                {check.command && (
                  <div title={check.command} className="truncate font-mono text-xs text-faint">
                    {check.command}
                  </div>
                )}
              </div>
            </li>
          ))}
        </ul>
      )}
      {!approved && Boolean(verify?.blocking_issues?.length) && (
        <div className="text-[13px]">
          <h3 className="mb-1 font-medium text-warn">需要解决的问题</h3>
          <Markdown
            text={verify!
              .blocking_issues!.map(
                (b) => `- ${b.file ? `\`${b.file}${b.line ? `:${b.line}` : ''}\` ` : ''}${b.issue}`,
              )
              .join('\n')}
          />
        </div>
      )}
      <div>
        {verify?.summary && (
          <Details title="验证结论">
            <Markdown text={verify.summary} />
          </Details>
        )}
        <DetailList title="遗留说明" items={verify?.non_blocking_notes} />
        <PathList title="实际改动文件" paths={implement.changed_files} />
      </div>
    </OverviewCard>
  );
}
