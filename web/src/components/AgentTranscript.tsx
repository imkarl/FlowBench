import { useEffect, useMemo, useRef, useState } from 'react';
import {
  Bot,
  Brain,
  ChevronRight,
  CircleAlert,
  FileText,
  Globe,
  LoaderCircle,
  Pencil,
  Search,
  Terminal,
  Wrench,
  type LucideIcon,
} from 'lucide-react';
import type { FlowBenchEvent, RunLogsResponse } from '../types';
import {
  buildTranscript,
  mergeRunEvents,
  summarizeSteps,
  transcriptText,
  type StepKind,
  type TranscriptBlock,
  type TranscriptStep,
} from '../utils/transcript';
import { CopyButton } from './CopyButton';
import { Markdown } from './Markdown';

/** Within this distance of the end, the view keeps following new output. */
const FOLLOW_THRESHOLD_PX = 40;

const STEP_ICONS: Record<StepKind, LucideIcon> = {
  command: Terminal,
  read: FileText,
  edit: Pencil,
  search: Search,
  web: Globe,
  agent: Bot,
  thinking: Brain,
  other: Wrench,
};

/** What the agent says and does, read like its own TUI: prose first, tool calls folded away. */
export function AgentTranscript({
  logs,
  liveEvents,
  stageRunId,
  running = false,
}: {
  logs?: RunLogsResponse;
  liveEvents: FlowBenchEvent[];
  stageRunId?: string;
  running?: boolean;
}) {
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const following = useRef(true);
  const blocks = useMemo(
    () => buildTranscript(mergeRunEvents(logs?.events ?? [], liveEvents, stageRunId)),
    [logs, liveEvents, stageRunId],
  );
  const last = blocks.at(-1);
  const stepActive = last?.type === 'steps' && last.steps.some((s) => s.status === 'running');

  useEffect(() => {
    following.current = true;
  }, [stageRunId]);

  // Follow new output, unless the reader has scrolled up to look at something.
  useEffect(() => {
    const el = bodyRef.current;
    if (el && following.current) el.scrollTop = el.scrollHeight;
  }, [blocks]);

  return (
    <section aria-label="Agent 输出" className="fb-card overflow-hidden">
      <div className="flex items-center justify-between border-b border-line py-1.5 pl-4 pr-2 text-[13px] font-medium">
        Agent 输出
        {blocks.length > 0 && <CopyButton label=" Agent 输出" text={transcriptText(blocks)} />}
      </div>
      <div
        ref={bodyRef}
        onScroll={(e) => {
          const el = e.currentTarget;
          following.current =
            el.scrollHeight - el.scrollTop - el.clientHeight < FOLLOW_THRESHOLD_PX;
        }}
        className="max-h-[70vh] space-y-3 overflow-y-auto px-4 py-4"
      >
        {blocks.map((block) => (
          <Block key={block.id} block={block} running={running && block === last} />
        ))}
        {running && !stepActive && (
          <div className="flex items-center gap-2 text-[13px] text-faint">
            <LoaderCircle className="h-3.5 w-3.5 animate-spin" />
            {blocks.length > 0 ? '正在思考…' : '正在启动…'}
          </div>
        )}
        {!running && blocks.length === 0 && (
          <div className="py-10 text-center text-[13px] text-faint">
            {logs?.cleaned
              ? '代码合入后运行记录已自动清理，阶段结论与检查点仍然保留'
              : 'Agent 没有输出内容'}
          </div>
        )}
      </div>
    </section>
  );
}

function Block({ block, running }: { block: TranscriptBlock; running: boolean }) {
  switch (block.type) {
    case 'text':
      return <Markdown text={block.text} className="text-fg" />;
    case 'progress':
      return (
        <div className="flex items-baseline gap-2 text-[13px]">
          <span aria-hidden className="h-1.5 w-1.5 shrink-0 -translate-y-0.5 rounded-full bg-accent" />
          <div className="min-w-0 flex-1 break-words">
            <span className="font-medium text-fg">{block.step}</span>
            {block.detail && <span className="ml-2 text-muted">{block.detail}</span>}
          </div>
          <time dateTime={block.time} className="shrink-0 text-xs tabular-nums text-faint">
            {new Date(block.time).toLocaleTimeString('zh-CN', { hour12: false })}
          </time>
        </div>
      );
    case 'steps':
      return <Steps steps={block.steps} running={running} />;
    case 'conclusion':
      return (
        <div className="fb-inset space-y-2 px-4 py-3">
          <div className="text-xs font-medium text-faint">阶段结论</div>
          {block.text && <Markdown text={block.text} className="text-fg" />}
          {block.questions.length > 0 && (
            <div className="text-[13px] text-warn">
              需要你决定：
              <ul className="mt-1 list-disc space-y-1 pl-5">
                {block.questions.map((q, i) => (
                  <li key={i}>{q}</li>
                ))}
              </ul>
            </div>
          )}
        </div>
      );
    case 'error':
      return (
        <div className="flex items-start gap-2 text-[13px] text-danger">
          <CircleAlert className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span className="min-w-0 whitespace-pre-wrap break-words">{block.text}</span>
        </div>
      );
  }
}

/** Consecutive tool calls as one line; while running it names the step in progress. */
function Steps({ steps, running }: { steps: TranscriptStep[]; running: boolean }) {
  const [open, setOpen] = useState(false);
  const active = running ? steps.filter((s) => s.status === 'running').at(-1) : undefined;
  const failed = steps.filter((s) => s.status === 'failed').length;
  return (
    <div>
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className="flex w-full min-w-0 items-center gap-1.5 text-left text-[13px] text-faint transition-colors hover:text-fg"
      >
        {active ? (
          <LoaderCircle className="h-3.5 w-3.5 shrink-0 animate-spin text-accent" />
        ) : (
          <ChevronRight
            className={`h-3.5 w-3.5 shrink-0 transition-transform ${open ? 'rotate-90' : ''}`}
          />
        )}
        <span className="shrink-0">{summarizeSteps(steps)}</span>
        {failed > 0 && <span className="shrink-0">（{failed} 次未成功）</span>}
        {active && <span className="min-w-0 truncate text-muted">{active.title}</span>}
      </button>
      {open && (
        <ul className="ml-[7px] mt-1.5 space-y-0.5 border-l border-line pl-3">
          {steps.map((step) => (
            <Step key={step.id} step={step} />
          ))}
        </ul>
      )}
    </div>
  );
}

function Step({ step }: { step: TranscriptStep }) {
  const [open, setOpen] = useState(false);
  const Icon = STEP_ICONS[step.kind];
  const failed = step.status === 'failed';
  const detail = [step.input, step.output].filter(Boolean);
  const label = (
    <>
      <Icon className={`h-3.5 w-3.5 shrink-0 ${failed ? 'text-danger' : 'text-faint'}`} />
      <span className="min-w-0 truncate">{step.title}</span>
      {failed && <span className="shrink-0 text-xs text-danger">未成功</span>}
    </>
  );
  const row = 'flex w-full min-w-0 items-center gap-2 py-0.5 text-left text-[13px] text-muted';
  return (
    <li>
      {detail.length > 0 ? (
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
          className={`${row} transition-colors hover:text-fg`}
        >
          {label}
        </button>
      ) : (
        <div className={row}>{label}</div>
      )}
      {open &&
        detail.map((text, i) => (
          <pre
            key={i}
            className="fb-inset my-1 max-h-64 overflow-auto whitespace-pre-wrap break-words p-2.5 font-mono text-xs leading-relaxed text-muted"
          >
            {text}
          </pre>
        ))}
    </li>
  );
}
