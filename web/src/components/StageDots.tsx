import { useState } from 'react';
import type { StageKind, WorkItem } from '../types';
import { formatStageTiming, resolveStages, type StageState } from '../utils/workItem';

const SEGMENT_CLS: Record<StageState, string> = {
  done: 'bg-ok',
  running: 'bg-accent animate-pulse',
  blocked: 'bg-warn',
  failed: 'bg-danger',
  paused: 'bg-line-strong',
  cancelled: 'bg-line-strong',
  pending: 'bg-line',
};

const STATE_LABEL: Record<StageState, string> = {
  done: '完成',
  running: '进行中',
  blocked: '待决策',
  failed: '失败',
  paused: '暂停',
  cancelled: '已取消',
  pending: '未开始',
};

/**
 * Compact pipeline position for list rows. Hovering a segment names its stage and the time spent
 * there.
 */
export function StageDots({
  item,
}: {
  item: Pick<WorkItem, 'status' | 'current_stage' | 'stage_timings'>;
}) {
  const [hovered, setHovered] = useState<StageKind | null>(null);
  const timings = new Map(item.stage_timings?.map((t) => [t.stage, t]));
  // A finished item no longer points at the integration it went through.
  const integrated =
    (item.status === 'completed' || item.status === 'delivered') && timings.has('integrate');
  const stages = resolveStages(item.status, integrated ? 'integrate' : item.current_stage).map(
    (s) => {
      const timing = timings.get(s.key);
      return { ...s, time: timing && formatStageTiming(timing) };
    },
  );
  const summary = stages
    .map((s) => `${s.label}${STATE_LABEL[s.state]}${s.time ? ` ${s.time}` : ''}`)
    .join('，');
  return (
    // Positioned so that it receives the pointer above the row's stretched link.
    <span role="img" aria-label={`阶段：${summary}`} className="relative -mt-1.5 flex">
      {stages.map((s) => (
        <span
          key={s.key}
          data-stage={s.key}
          onMouseEnter={() => setHovered(s.key)}
          onMouseLeave={() => setHovered(null)}
          // The padding makes the thin segment easier to hit and leaves no gap between segments.
          className="relative py-1.5 pr-1"
        >
          <span className={`block h-1 w-5 rounded-full ${SEGMENT_CLS[s.state]}`} />
          {hovered === s.key && (
            <span
              role="tooltip"
              className="pointer-events-none absolute bottom-full left-0 z-30 whitespace-nowrap rounded-lg border border-line-strong bg-raised px-2.5 py-1.5 text-xs shadow-2xl shadow-black/60 animate-fb-fade"
            >
              <span className="block font-medium text-fg">
                {s.label}
                <span className="ml-1.5 font-normal text-muted">{STATE_LABEL[s.state]}</span>
              </span>
              {s.time && (
                <span className="mt-0.5 block tabular-nums text-muted">耗时 {s.time}</span>
              )}
            </span>
          )}
        </span>
      ))}
    </span>
  );
}
