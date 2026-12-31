import { useRef, useState } from 'react';
import { Link, useNavigate, useParams } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Archive,
  ArchiveRestore,
  ChevronLeft,
  Clock,
  Ellipsis,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  SearchX,
  type LucideIcon,
} from 'lucide-react';
import { api, ApiClientError } from '../api';
import { AgentTranscript } from '../components/AgentTranscript';
import { BlockerDecisionPanel, DecisionHistory } from '../components/BlockerDecisionPanel';
import { CopyButton } from '../components/CopyButton';
import { DeleteWorkItemsDialog } from '../components/DeleteWorkItemsDialog';
import { DeliveryPanel, type DeliverPayload } from '../components/DeliveryPanel';
import { DiffViewer } from '../components/DiffViewer';
import { ExternalAssistCard, MessageToSend } from '../components/ExternalAssistCard';
import { ImagePreviewProvider } from '../components/ImagePreviewProvider';
import { Menu } from '../components/Menu';
import { ResumeActions } from '../components/ResumeActions';
import { SourceBadge } from '../components/SourceBadge';
import { StageStepper } from '../components/StageStepper';
import {
  FixCard,
  ManualVerificationCard,
  ResultCard,
  RootCauseCard,
  SolutionCard,
  SourceCard,
} from '../components/TaskOverview';
import { useToast } from '../components/ToastProvider';
import { Disclosure, EmptyState, Skeleton, Tabs } from '../components/ui';
import { primaryControl, workItemMenu, type PrimaryControl } from '../components/workItemMenu';
import { DiscardWorkspaceDialog, WorkspaceCard } from '../components/WorkspaceStatus';
import { useDecisionActions } from '../hooks/useDecisionActions';
import { useEventStream } from '../hooks/useEventStream';
import { useWorkItemActions } from '../hooks/useWorkItemActions';
import {
  isProblemWorkItem,
  type DecisionBlocker,
  type FlowBenchEvent,
  type ProgressCheckpoint,
  type StageKind,
  type StageRun,
  type WorkItem,
  type WorkItemDetail,
} from '../types';
import { assistTopics, putOffQuestions, questionMessage } from '../utils/externalAssist';
import { formatResetTime } from '../utils/pipeline';
import { workspaceSummary } from '../utils/workspace';
import {
  agentName,
  canPause,
  formatDuration,
  formatTokens,
  isRunning,
  stageLabel,
  STATUS_META,
  TONE_TEXT,
} from '../utils/workItem';

type DetailTab = 'decision' | 'overview' | 'changes' | 'runs';

export function WorkItemDetailPage() {
  // useParams already decodes the segment.
  const { id = '' } = useParams();
  const { liveEvents } = useEventStream(id);
  const query = useQuery({
    queryKey: ['work-item', id],
    queryFn: () => api.getWorkItem(id),
    enabled: Boolean(id),
    refetchInterval: 4000,
  });

  if (query.data) {
    // Keyed so that switching tasks never carries over drafts or the selected stage.
    return <TaskDetail key={id} detail={query.data} liveEvents={liveEvents} />;
  }
  if (query.isError) {
    const missing = query.error instanceof ApiClientError && query.error.status === 404;
    return (
      <div className="fb-card">
        <EmptyState
          icon={SearchX}
          title={missing ? '这项任务不存在或已被删除' : '无法加载任务'}
          action={
            <Link to="/" className="fb-btn-secondary">
              返回任务列表
            </Link>
          }
        >
          {missing ? undefined : query.error.message}
        </EmptyState>
      </div>
    );
  }
  return <Skeleton rows={4} />;
}

const CONTROL_BUTTON: Record<PrimaryControl, { label: string; icon: LucideIcon; cls: string }> = {
  pause: { label: '暂停', icon: Pause, cls: 'fb-btn-secondary' },
  resume: { label: '恢复', icon: Play, cls: 'fb-btn-primary' },
  retry: { label: '重新处理', icon: RotateCcw, cls: 'fb-btn-primary' },
  archive: { label: '归档', icon: Archive, cls: 'fb-btn-secondary' },
  unarchive: { label: '取消归档', icon: ArchiveRestore, cls: 'fb-btn-secondary' },
};

function TaskDetail({
  detail,
  liveEvents,
}: {
  detail: WorkItemDetail;
  liveEvents: FlowBenchEvent[];
}) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { pushToast } = useToast();

  const { work_item: item, repository, stage_runs: stageRuns, blockers, checkpoints } = detail;
  const meta = STATUS_META[item.status];
  const StatusIcon = meta.icon;
  const isProblem = isProblemWorkItem(item);
  const isDecision = item.status === 'paused_for_decision';
  const isWaiting = item.status === 'waiting_external';
  const isWaitingQuota = item.status === 'waiting_quota';
  const listPath = item.archived_at ? '/?view=archived' : '/';

  const openBlockers = blockers.filter((b) => b.status === 'open');
  const asideRef = useRef<HTMLElement | null>(null);
  // null opens what the task needs: a decision if one is pending, otherwise the overview.
  const [pickedTab, setTab] = useState<DetailTab | null>(null);
  const tab: DetailTab =
    pickedTab && (pickedTab !== 'decision' || openBlockers.length > 0)
      ? pickedTab
      : openBlockers.length > 0
        ? 'decision'
        : 'overview';
  // null follows the latest run.
  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);

  const actions = useWorkItemActions({ onDeleted: () => navigate(listPath) });

  const { data: diff, isLoading: diffLoading } = useQuery({
    queryKey: ['diff', item.id],
    queryFn: () => api.getDiff(item.id),
    enabled: Boolean(item.worktree_path || detail.integration?.verified_head_sha),
  });

  const activeRun = stageRuns.find((r) => r.id === selectedRunId) ?? stageRuns.at(-1);

  const refresh = () => {
    for (const key of [['work-item', item.id], ['diff', item.id], ['work-items'], ['health']]) {
      void queryClient.invalidateQueries({ queryKey: key });
    }
  };

  const decision = useDecisionActions(item.id);
  const deliverMut = useMutation({
    mutationFn: (payload: DeliverPayload) => api.deliverWorkItem(item.id, payload),
    onSuccess: (updated, payload) => {
      refresh();
      // These put the task back into the pipeline, so show it running.
      if (['rebase_to_default', 'merge_to_default', 'request_changes'].includes(payload.action)) {
        openRuns();
      }
      pushToast('success', '已提交', updated.status_summary);
    },
    onError: (e: Error) => pushToast('error', '交付失败', e.message),
  });
  const [confirmingDiscard, setConfirmingDiscard] = useState(false);
  const cleanupMut = useMutation({
    mutationFn: (force: boolean) => api.cleanupWorkItem(item.id, force),
    onSuccess: (res) => {
      refresh();
      setConfirmingDiscard(false);
      pushToast('success', '清理完成', res.summary);
    },
    onError: (e: Error) => pushToast('error', '清理失败', e.message),
  });

  const openRuns = () => {
    setSelectedRunId(null);
    setTab('runs');
  };
  const selectStage = (stage: StageKind) => {
    setSelectedRunId(stageRuns.filter((r) => r.stage === stage).at(-1)?.id ?? null);
    setTab('runs');
  };

  // The waiting panel has its own resume button, which can carry the reply along.
  const control: PrimaryControl | null = isWaiting
    ? null
    : canPause(item.status)
      ? 'pause'
      : primaryControl(item);
  const controlButton = control && CONTROL_BUTTON[control];
  const runControl = () => {
    if (control === 'archive') actions.archive([item]);
    else if (control === 'unarchive') actions.unarchive([item]);
    else if (control) actions.control(item, control);
  };

  const workspace = workspaceSummary(item);
  const facts = [
    repository ? `${repository.owner}/${repository.name}` : item.repo_id,
    `${formatTokens(item)} tokens`,
    `$${item.total_cost_usd.toFixed(2)}`,
  ].filter(Boolean);

  return (
    <div className="min-w-0 space-y-4">
      <header className="space-y-2">
        <Link
          to={listPath}
          className="-ml-1 inline-flex items-center gap-0.5 text-[13px] text-muted hover:text-fg"
        >
          <ChevronLeft className="h-4 w-4" />
          {item.archived_at ? '已归档' : '任务'}
        </Link>
        <div className="flex items-start justify-between gap-4">
          <h1 className="min-w-0 break-words text-lg font-semibold leading-snug [overflow-wrap:anywhere]">
            {item.title}
          </h1>
          <div className="flex shrink-0 items-center gap-1">
            {controlButton && (
              <button
                type="button"
                disabled={actions.busy}
                onClick={runControl}
                className={controlButton.cls}
              >
                <controlButton.icon className="h-3.5 w-3.5" />
                {controlButton.label}
              </button>
            )}
            <Menu
              label="更多操作"
              trigger={<Ellipsis className="h-4 w-4" />}
              entries={workItemMenu(item, actions, control)}
            />
          </div>
        </div>
        <div className="flex min-w-0 items-start gap-2 text-[13px]">
          <StatusIcon
            className={`mt-0.5 h-4 w-4 shrink-0 ${TONE_TEXT[meta.tone]} ${meta.spin ? 'animate-spin' : ''}`}
          />
          <p className="min-w-0 break-words text-muted">
            <span className={`font-medium ${TONE_TEXT[meta.tone]}`}>{meta.label}</span>
            {isRunning(item.status) && (
              <span className="tabular-nums"> {item.overall_progress}%</span>
            )}
            {item.status_summary && ` · ${item.status_summary}`}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs tabular-nums text-faint">
          <SourceBadge item={item} />
          <span className="min-w-0 break-words">{facts.join(' · ')}</span>
        </div>
        {/* On narrow screens the side column ends up below everything else. */}
        <button
          type="button"
          onClick={() => asideRef.current?.scrollIntoView({ behavior: 'smooth' })}
          className="fb-link text-[13px] lg:hidden"
        >
          交付与工作区{workspace && `（${workspace.label}）`}
        </button>
      </header>

      <StageStepper
        status={item.status}
        currentStage={item.current_stage}
        stageRuns={stageRuns}
        selected={tab === 'runs' ? activeRun?.stage : undefined}
        onSelect={selectStage}
      />

      <div className="grid grid-cols-1 items-start gap-4 lg:grid-cols-[minmax(0,1fr)_320px]">
        <div className="min-w-0 space-y-4">
          {isWaiting && (
            <WaitingPanel
              item={item}
              blockers={blockers}
              repoId={repository?.id}
              onChanged={refresh}
            />
          )}
          {isWaitingQuota && <WaitingQuotaPanel item={item} onChanged={refresh} />}
          {(isDecision || isWaiting) && <ExternalAssistCard topics={assistTopics(blockers)} />}

          <Tabs<DetailTab>
            label="任务内容"
            value={tab}
            onChange={setTab}
            items={[
              ...(openBlockers.length > 0
                ? [
                    {
                      id: 'decision' as const,
                      label: '待决策',
                      count: openBlockers.length,
                      highlight: true,
                    },
                  ]
                : []),
              { id: 'overview', label: '概览' },
              { id: 'changes', label: '代码变更', count: diff?.files.length },
              { id: 'runs', label: '执行过程' },
            ]}
          />

          {/* Stays mounted: half-made choices must survive a look at the root cause. */}
          <div hidden={tab !== 'decision'}>
            <BlockerDecisionPanel
              key={openBlockers.map((b) => b.id).join()}
              blockers={blockers}
              isSubmitting={decision.isSubmitting}
              isGitHubIssue={!isProblem}
              isWaitingExternalSubmitting={decision.isWaitingExternalSubmitting}
              onSubmit={decision.submit}
              onWaitExternal={isDecision ? decision.waitExternal : undefined}
            />
          </div>

          {tab === 'overview' && (
            <ImagePreviewProvider>
              <FixCard detail={detail} />
              <ManualVerificationCard detail={detail} />
              <SourceCard item={item} sheetStatus={detail.sheet_status} />
              <RootCauseCard runs={stageRuns} onOpenRuns={openRuns} />
              <SolutionCard runs={stageRuns} onOpenRuns={openRuns} />
              <ResultCard runs={stageRuns} />
            </ImagePreviewProvider>
          )}

          {tab === 'changes' && <DiffViewer diff={diff} isLoading={diffLoading} />}

          {tab === 'runs' && (
            <div className="space-y-3">
              <RunView
                run={activeRun}
                runs={stageRuns}
                liveEvents={liveEvents}
                onSelectRun={setSelectedRunId}
              />
              <DecisionHistory blockers={blockers} />
              <Checkpoints checkpoints={checkpoints} />
            </div>
          )}
        </div>

        {/* Beside every tab, so delivering and cleaning up never means leaving what you read. */}
        <aside
          ref={asideRef}
          className="min-w-0 scroll-mt-20 space-y-4 lg:sticky lg:top-20 lg:max-h-[calc(100vh-6rem)] lg:overflow-y-auto"
        >
          <DeliveryPanel
            detail={detail}
            isSubmitting={deliverMut.isPending}
            onDeliver={(payload) => deliverMut.mutate(payload)}
          />
          <WorkspaceCard
            detail={detail}
            isCleaning={cleanupMut.isPending}
            onCleanup={() => cleanupMut.mutate(false)}
            onDiscard={() => setConfirmingDiscard(true)}
          />
        </aside>
      </div>

      <DeleteWorkItemsDialog deletion={actions.deletion} />
      <DiscardWorkspaceDialog
        open={confirmingDiscard}
        defaultBranch={repository?.default_branch || 'main'}
        pending={cleanupMut.isPending}
        onConfirm={() => cleanupMut.mutate(true)}
        onClose={() => setConfirmingDiscard(false)}
      />
    </div>
  );
}

/** One stage run: what executed it, how it went, and what the agent said and did. */
function RunView({
  run,
  runs,
  liveEvents,
  onSelectRun,
}: {
  run?: StageRun;
  runs: StageRun[];
  liveEvents: FlowBenchEvent[];
  onSelectRun: (id: string) => void;
}) {
  const { pushToast } = useToast();
  const [showDetails, setShowDetails] = useState(false);
  const { data: logs } = useQuery({
    queryKey: ['run-logs', run?.id],
    queryFn: () => api.getRunLogs(run!.id),
    enabled: Boolean(run),
    refetchInterval: run?.status === 'running' ? 3000 : false,
  });
  const terminalMut = useMutation({
    mutationFn: (runId: string) => api.openTerminal(runId),
    onSuccess: () => pushToast('success', '已在终端打开会话'),
    onError: (e: Error) => pushToast('error', '打开终端失败', e.message),
  });

  if (!run) {
    return (
      <div className="fb-card">
        <EmptyState icon={Play} title="还没有开始执行">
          轮到这项任务时，会自动开始并在这里实时显示 Agent 的输出。
        </EmptyState>
      </div>
    );
  }

  const attempts = runs.filter((r) => r.stage === run.stage);
  const facts = [
    agentName(run.agent_kind),
    run.model,
    run.thinking_level !== 'default' && `思考 ${run.thinking_level}`,
    formatDuration(run.started_at, run.finished_at),
    run.cost_usd > 0 && `$${run.cost_usd.toFixed(2)}`,
  ].filter(Boolean);

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-[13px]">
          <h2 className="font-semibold">{stageLabel(run.stage)}</h2>
          {attempts.length > 1 && (
            <select
              aria-label="执行记录"
              value={run.id}
              onChange={(e) => onSelectRun(e.target.value)}
              className="fb-select w-auto"
            >
              {attempts.map((r) => (
                <option key={r.id} value={r.id}>
                  第 {r.attempt} 次执行{r.rate_limited ? '（限额切换）' : ''}
                </option>
              ))}
            </select>
          )}
          <span className="text-faint">{facts.join(' · ')}</span>
        </div>
        <ResumeActions
          command={run.resume_command}
          onOpenTerminal={() => terminalMut.mutate(run.id)}
        />
      </div>

      {run.error_message && (
        <div
          role="alert"
          className={`whitespace-pre-wrap break-words rounded-lg border px-4 py-3 text-[13px] leading-relaxed ${
            run.rate_limited
              ? 'border-warn/40 bg-warn/[0.06]'
              : 'border-danger/30 bg-danger/[0.07]'
          }`}
        >
          {run.rate_limited && (
            <span className="mr-2 font-medium text-warn">[触发限额 · 已自动冷却/切换]</span>
          )}
          {run.error_message}
        </div>
      )}

      <AgentTranscript
        key={run.id}
        logs={logs}
        liveEvents={liveEvents}
        stageRunId={run.id}
        running={run.status === 'running'}
      />

      <Disclosure
        open={showDetails}
        onToggle={() => setShowDetails((v) => !v)}
        title="阶段产物与执行命令"
      >
        <div className="space-y-3">
          <CodeBlock label="执行命令" text={run.cli_command_redacted} />
          {run.handoff_json && (
            <CodeBlock label="阶段产物" text={JSON.stringify(run.handoff_json, null, 2)} />
          )}
          {logs?.stderr?.trim() && <CodeBlock label="错误输出" text={logs.stderr.trim()} />}
        </div>
      </Disclosure>
    </div>
  );
}

function CodeBlock({ label, text }: { label: string; text: string }) {
  return (
    <div className="fb-inset">
      <div className="flex items-center justify-between border-b border-line py-1 pl-3 pr-1 text-xs text-faint">
        {label}
        <CopyButton label={label} text={text} />
      </div>
      <pre className="max-h-96 overflow-auto whitespace-pre-wrap break-all p-3 font-mono text-xs leading-relaxed text-muted">
        {text}
      </pre>
    </div>
  );
}

function Checkpoints({ checkpoints }: { checkpoints: ProgressCheckpoint[] }) {
  const [open, setOpen] = useState(false);
  if (checkpoints.length === 0) return null;
  return (
    <Disclosure
      open={open}
      onToggle={() => setOpen((v) => !v)}
      title={`进度记录（${checkpoints.length}）`}
    >
      <ol className="fb-card max-h-96 divide-y divide-line overflow-y-auto">
        {checkpoints.map((cp) => (
          <li key={cp.id} className="flex gap-4 px-4 py-2.5 text-[13px]">
            <time dateTime={cp.created_at} className="shrink-0 text-xs leading-5 tabular-nums text-faint">
              {new Date(cp.created_at).toLocaleTimeString('zh-CN', { hour12: false })}
            </time>
            <div className="min-w-0">
              <div className="text-fg">{cp.title}</div>
              {cp.detail && <div className="break-words text-xs text-faint">{cp.detail}</div>}
            </div>
          </li>
        ))}
      </ol>
    </Disclosure>
  );
}

function WaitingPanel({
  item,
  blockers,
  repoId,
  onChanged,
}: {
  item: WorkItem;
  blockers: DecisionBlocker[];
  repoId?: string;
  onChanged: () => void;
}) {
  const { pushToast } = useToast();
  const [reply, setReply] = useState('');
  const isProblem = isProblemWorkItem(item);

  const pollMut = useMutation({
    mutationFn: (id: string) => api.pollRepo(id),
    onSuccess: () => {
      onChanged();
      pushToast('info', '已检查 Issue 更新');
    },
    onError: (e: Error) => pushToast('error', '检查更新失败', e.message),
  });
  const resumeMut = useMutation({
    mutationFn: () => api.retryWorkItem(item.id, { feedback: reply.trim() || undefined }),
    onSuccess: () => {
      setReply('');
      onChanged();
      pushToast('success', '任务已恢复');
    },
    onError: (e: Error) => pushToast('error', '恢复失败', e.message),
  });

  return (
    <section aria-label="等待外部回复" className="fb-card space-y-3 p-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 text-[13px]">
          <h2 className="font-semibold">
            正在等待：{item.waiting_external_note || item.status_summary}
          </h2>
          <p className="mt-0.5 text-faint">
            {isProblem
              ? '拿到信息后，在下面补充并恢复任务。'
              : 'Issue 有新评论或更新时会自动恢复；如果已经拿到答复，也可以在下面补充并立即恢复。'}
          </p>
        </div>
        {!isProblem && repoId && (
          <button
            type="button"
            disabled={pollMut.isPending}
            onClick={() => pollMut.mutate(repoId)}
            className="fb-btn-ghost"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${pollMut.isPending ? 'animate-spin' : ''}`} />
            检查 Issue 更新
          </button>
        )}
      </div>
      {putOffQuestions(blockers).map((b) => (
        <MessageToSend key={b.id} label="待确认的内容" text={questionMessage(b)} />
      ))}
      <div className="flex flex-wrap items-end gap-2">
        <textarea
          aria-label="补充外部回复信息"
          rows={2}
          value={reply}
          onChange={(e) => setReply(e.target.value)}
          placeholder="补充答复或复测结论（可选）"
          className="fb-input min-w-60 flex-1"
        />
        <button
          type="button"
          disabled={resumeMut.isPending}
          onClick={() => resumeMut.mutate()}
          className="fb-btn-primary"
        >
          {resumeMut.isPending ? '恢复中...' : reply.trim() ? '带上答复并恢复' : '直接恢复'}
        </button>
      </div>
    </section>
  );
}

function WaitingQuotaPanel({ item, onChanged }: { item: WorkItem; onChanged: () => void }) {
  const { pushToast } = useToast();
  const wakeMut = useMutation({
    mutationFn: () => api.resumeWorkItem(item.id),
    onSuccess: () => {
      onChanged();
      pushToast('success', '已唤醒任务', '已解除当前阶段候选 Agent 冷却并重新入队');
    },
    onError: (e: Error) => pushToast('error', '唤醒失败', e.message),
  });

  return (
    <section
      aria-label="等待限额恢复"
      className="fb-card flex flex-wrap items-center justify-between gap-3 border-warn/40 bg-warn/[0.04] p-4"
    >
      <div className="min-w-0 flex-1 space-y-1 text-[13px]">
        <div className="flex items-center gap-2 font-semibold text-fg">
          <Clock className="h-4 w-4 shrink-0 text-warn" />
          <span>
            等待 Agent 限额恢复 · 预计 {formatResetTime(item.quota_wait_until)} 自动继续
          </span>
        </div>
        <p className="text-muted">{item.status_summary}</p>
        <p className="text-xs text-faint">
          到期后会自动恢复并承接已有进度继续执行；你也可以前往
          <Link to="/pipeline" className="fb-link mx-1">
            流水线设置
          </Link>
          添加其他备选 Agent 立即接力。
        </p>
      </div>
      <button
        type="button"
        disabled={wakeMut.isPending}
        onClick={() => wakeMut.mutate()}
        className="fb-btn-secondary shrink-0"
      >
        <Play className="h-3.5 w-3.5" />
        {wakeMut.isPending ? '唤醒中...' : '立即尝试继续'}
      </button>
    </section>
  );
}
