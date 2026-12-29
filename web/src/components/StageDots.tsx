import type { WorkItem } from '../types';
import { resolveStages, type StageState } from '../utils/workItem';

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

/** Compact pipeline position for list rows. */
export function StageDots({ item }: { item: Pick<WorkItem, 'status' | 'current_stage'> }) {
  const stages = resolveStages(item.status, item.current_stage);
  const summary = stages.map((s) => `${s.short}${STATE_LABEL[s.state]}`).join('，');
  return (
    <span role="img" aria-label={`阶段：${summary}`} title={summary} className="flex gap-1">
      {stages.map((s) => (
        <span key={s.key} className={`h-1 w-5 rounded-full ${SEGMENT_CLS[s.state]}`} />
      ))}
    </span>
  );
}
