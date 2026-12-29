import { useState, type ReactNode } from 'react';
import {
  CheckCircle2,
  CircleX,
  ExternalLink,
  FileText,
  FlaskConical,
  Lightbulb,
  SearchCode,
  type LucideIcon,
} from 'lucide-react';
import { isProblemWorkItem, type StageRun, type WorkItem } from '../types';
import { latestHandoff } from '../utils/handoff';
import { Clamp } from './Clamp';
import { Markdown } from './Markdown';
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
          查看实时日志
        </button>
      )}
    </p>
  );
}

export function SourceCard({ item }: { item: WorkItem }) {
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
