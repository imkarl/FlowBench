import { useEffect, useMemo, useRef, useState } from 'react';
import { Check, Copy, Search, X } from 'lucide-react';
import type { FlowBenchEvent, RunLogsResponse } from '../types';
import { useToast } from './ToastProvider';
import { Tabs } from './ui';

interface StreamLogViewerProps {
  logs?: RunLogsResponse;
  liveEvents: FlowBenchEvent[];
  stageRunId?: string;
}

interface LogLine {
  key: string;
  time: string;
  kind: string;
  title: string;
  detail: string;
  live: boolean;
}

type LogTab = 'events' | 'stdout' | 'stderr';

/** Within this distance of the end, the log keeps following new output. */
const FOLLOW_THRESHOLD_PX = 40;

export function StreamLogViewer({ logs, liveEvents, stageRunId }: StreamLogViewerProps) {
  const { pushToast } = useToast();
  const [tab, setTab] = useState<LogTab>('events');
  const [query, setQuery] = useState('');
  const [copied, setCopied] = useState(false);
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const following = useRef(true);

  const lines = useMemo((): LogLine[] => {
    const saved = (logs?.events ?? []).map((ev, i) => ({
      key: `saved-${i}`,
      time: ev.timestamp.slice(11, 19),
      kind: ev.kind,
      title: ev.title,
      detail: ev.detail ?? '',
      live: false,
    }));
    const live = liveEvents
      .filter((ev) => !stageRunId || ev.stage_run_id === stageRunId)
      .map((ev) => ({
        key: `live-${ev.event_id}`,
        time: ev.timestamp.slice(11, 19),
        kind: 'live',
        title: String(ev.payload.title ?? ev.payload.kind ?? ev.event_type),
        detail: ev.payload.detail ? String(ev.payload.detail) : '',
        live: true,
      }));
    return [...saved, ...live];
  }, [logs, liveEvents, stageRunId]);

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return lines;
    return lines.filter((l) => `${l.kind} ${l.title} ${l.detail}`.toLowerCase().includes(q));
  }, [lines, query]);

  const text =
    tab === 'events'
      ? visible.map((l) => `${l.time} [${l.kind}] ${l.title} ${l.detail}`.trim()).join('\n')
      : tab === 'stdout'
        ? (logs?.raw_stdout_tail ?? '')
        : (logs?.stderr ?? '');

  useEffect(() => {
    following.current = true;
  }, [tab, stageRunId]);

  // Follow new output, unless the reader has scrolled up to look at something.
  useEffect(() => {
    const el = bodyRef.current;
    if (el && following.current) el.scrollTop = el.scrollHeight;
  }, [tab, text]);

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      pushToast('error', '复制失败');
    }
  };

  return (
    <section aria-label="运行日志" className="fb-card overflow-hidden">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line px-2 py-1.5">
        <Tabs<LogTab>
          label="日志类型"
          value={tab}
          onChange={setTab}
          items={[
            { id: 'events', label: '事件', count: lines.length },
            { id: 'stdout', label: '标准输出' },
            {
              id: 'stderr',
              label: '错误输出',
              count: logs?.stderr?.trim() ? logs.stderr.trim().split('\n').length : 0,
              highlight: true,
            },
          ]}
        />
        <div className="flex items-center gap-1">
          {tab === 'events' && (
            <div className="relative">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-faint" />
              <input
                type="text"
                aria-label="筛选日志"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="筛选日志"
                className="fb-input h-8 w-36 pl-8 pr-7 sm:w-44"
              />
              {query && (
                <button
                  type="button"
                  onClick={() => setQuery('')}
                  aria-label="清除日志筛选"
                  className="absolute right-1.5 top-1/2 -translate-y-1/2 p-0.5 text-faint hover:text-fg"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              )}
            </div>
          )}
          <button
            type="button"
            disabled={!text}
            onClick={() => void copy()}
            aria-label="复制日志"
            title="复制日志"
            className="fb-icon-btn"
          >
            {copied ? <Check className="h-4 w-4 text-ok" /> : <Copy className="h-4 w-4" />}
          </button>
        </div>
      </div>

      <div
        ref={bodyRef}
        onScroll={(e) => {
          const el = e.currentTarget;
          following.current =
            el.scrollHeight - el.scrollTop - el.clientHeight < FOLLOW_THRESHOLD_PX;
        }}
        className="max-h-[60vh] overflow-y-auto bg-canvas p-3 font-mono text-xs leading-relaxed"
      >
        {tab === 'events' ? (
          visible.length > 0 ? (
            visible.map((l) => (
              <div key={l.key} className="flex items-start gap-3 rounded px-1 py-0.5 hover:bg-raised/60">
                <span className="shrink-0 tabular-nums text-faint">{l.time}</span>
                <span className={`w-16 shrink-0 truncate ${l.live ? 'text-accent' : 'text-faint'}`}>
                  {l.kind}
                </span>
                <span className="min-w-0 flex-1 break-words text-fg">
                  {l.title}
                  {l.detail && <span className="ml-2 text-muted">{l.detail}</span>}
                </span>
              </div>
            ))
          ) : (
            <div className="py-10 text-center font-sans text-[13px] text-faint">
              {query
                ? '没有匹配的日志'
                : logs?.cleaned
                  ? '代码合入后日志文件已自动清理，阶段结论与检查点仍然保留'
                  : '还没有日志'}
            </div>
          )
        ) : (
          <pre className="whitespace-pre-wrap break-all text-muted">{text || '没有输出'}</pre>
        )}
      </div>
    </section>
  );
}
