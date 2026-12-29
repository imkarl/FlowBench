import {
  Ban,
  CheckCircle2,
  Circle,
  CircleAlert,
  CircleX,
  LoaderCircle,
  PauseCircle,
  type LucideIcon,
} from 'lucide-react';
import type { StageKind, StageRun, WorkItemStatus } from '../types';
import { agentName, formatDuration, resolveStages, type StageState } from '../utils/workItem';

const STATE_ICON: Record<StageState, { icon: LucideIcon; cls: string; label: string }> = {
  done: { icon: CheckCircle2, cls: 'text-ok', label: '已完成' },
  running: { icon: LoaderCircle, cls: 'text-accent animate-spin', label: '进行中' },
  blocked: { icon: CircleAlert, cls: 'text-warn', label: '待决策' },
  failed: { icon: CircleX, cls: 'text-danger', label: '失败' },
  paused: { icon: PauseCircle, cls: 'text-muted', label: '已暂停' },
  cancelled: { icon: Ban, cls: 'text-faint', label: '已取消' },
  pending: { icon: Circle, cls: 'text-line-strong', label: '未开始' },
};

interface StageStepperProps {
  status: WorkItemStatus;
  currentStage?: string | null;
  stageRuns: StageRun[];
  selected?: StageKind;
  onSelect: (stage: StageKind) => void;
}

/** Pipeline progress that doubles as navigation between the stages' logs. */
export function StageStepper({
  status,
  currentStage,
  stageRuns,
  selected,
  onSelect,
}: StageStepperProps) {
  const stages = resolveStages(status, currentStage, stageRuns);
  return (
    <ol aria-label="流水线阶段" className="fb-card flex divide-x divide-line overflow-hidden">
      {stages.map((stage) => {
        const { icon: Icon, cls, label } = STATE_ICON[stage.state];
        const run = stageRuns.filter((r) => r.stage === stage.key).at(-1);
        const isSelected = stage.key === selected;
        return (
          <li key={stage.key} className="min-w-0 flex-1">
            <button
              type="button"
              disabled={!run}
              aria-current={isSelected ? 'step' : undefined}
              aria-label={`${stage.label}，${label}`}
              onClick={() => onSelect(stage.key)}
              className={`flex h-full w-full min-w-0 flex-col items-center gap-1 px-2 py-2.5 text-left transition-colors disabled:cursor-default sm:flex-row sm:gap-2.5 sm:px-4 ${
                isSelected ? 'bg-raised' : run ? 'hover:bg-raised/50' : ''
              }`}
            >
              <Icon className={`h-4 w-4 shrink-0 ${cls}`} />
              <span className="min-w-0">
                <span
                  className={`block truncate text-[13px] font-medium ${run ? 'text-fg' : 'text-faint'}`}
                >
                  <span className="sm:hidden">{stage.short}</span>
                  <span className="hidden sm:inline">{stage.label}</span>
                </span>
                <span className="hidden truncate text-xs text-faint sm:block">
                  {run
                    ? `${agentName(run.agent_kind)} · ${formatDuration(run.started_at, run.finished_at)}`
                    : label}
                </span>
              </span>
            </button>
          </li>
        );
      })}
    </ol>
  );
}
