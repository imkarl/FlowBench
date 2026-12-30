import { useEffect, useMemo, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Archive,
  Ban,
  ChevronDown,
  CirclePause,
  CirclePlay,
  FolderGit2,
  Inbox,
  ListFilter,
  Plus,
  Search,
  Table2,
  TriangleAlert,
  X,
  type LucideIcon,
} from 'lucide-react';
import { api } from '../api';
import { ActiveTaskControls } from '../components/ActiveTaskControls';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { DecisionDialog } from '../components/DecisionDialog';
import { DeleteWorkItemsDialog } from '../components/DeleteWorkItemsDialog';
import { Menu } from '../components/Menu';
import { useNewTask } from '../components/newTaskContext';
import { Pagination } from '../components/Pagination';
import { AgentCooldownBanner } from '../components/pipeline/AgentCooldownBanner';
import { SearchInput } from '../components/SearchInput';
import { TaskRow } from '../components/TaskRow';
import { useToast } from '../components/ToastProvider';
import { EmptyState, Skeleton, Tabs } from '../components/ui';
import { useWorkItemActions } from '../hooks/useWorkItemActions';
import { canArchiveWorkItem, formatWorkItemRef, type WorkItem } from '../types';
import {
  FILTER_PARAMS,
  filterActiveTasks,
  hasActiveFilters,
  parseActiveFilters,
  parseActiveSort,
  sortActiveTasks,
} from '../utils/activeTasks';
import { DEFAULT_PAGE_SIZE, parsePage, parsePageSize } from '../utils/pagination';
import {
  canCancel,
  canPause,
  DONE_STATUSES,
  groupOf,
  isDoneStatus,
  STATUS_META,
  WORK_ITEM_GROUPS,
  type DoneStatus,
  type WorkItemGroup,
} from '../utils/workItem';

type View = 'all' | WorkItemGroup | 'archived';
type DoneStatusFilter = 'all' | DoneStatus;
type SchedulerConfirmAction = 'pause' | 'resume' | 'cancel';

const GROUP_RANK = new Map(WORK_ITEM_GROUPS.map((group, i) => [group.id, i] as const));

function parseView(raw: string | null): View {
  if (raw === 'archived') return raw;
  return WORK_ITEM_GROUPS.find((group) => group.id === raw)?.id ?? 'all';
}

function parseDoneStatus(raw: string | null): DoneStatusFilter {
  return DONE_STATUSES.find((status) => status === raw) ?? 'all';
}

export function DashboardPage() {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const { openNewTask } = useNewTask();

  // View, filters, sorting, search and page live in the URL, so returning from a task restores the same list.
  const [params, setParams] = useSearchParams();
  const view = parseView(params.get('view'));
  const doneStatus: DoneStatusFilter =
    view === 'done' ? parseDoneStatus(params.get('status')) : 'all';
  const activeFilters = useMemo(() => parseActiveFilters(params), [params]);
  const activeSort = useMemo(() => parseActiveSort(params), [params]);
  const filtered = view === 'active' && hasActiveFilters(activeFilters);
  const search = params.get('q') ?? '';
  /** An empty value removes the parameter. */
  const updateParams = (changes: Record<string, string>) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        for (const [key, value] of Object.entries(changes)) {
          if (value) next.set(key, value);
          else next.delete(key);
        }
        // Filters belong to one view; the sorting is kept for the next visit.
        if (next.get('view') !== prev.get('view')) {
          for (const key of FILTER_PARAMS) next.delete(key);
        }
        // Any other change makes a different list, which starts at its first page.
        if (!('page' in changes)) next.delete('page');
        return next;
      },
      { replace: true },
    );
  const setParam = (key: string, value: string) => updateParams({ [key]: value });

  const [selectedIds, setSelectedIds] = useState<ReadonlySet<string>>(() => new Set());
  const [confirmAction, setConfirmAction] = useState<SchedulerConfirmAction | null>(null);
  // Held here, not in the row: live updates may move the row to another page while deciding.
  const [deciding, setDeciding] = useState<WorkItem | null>(null);
  const actions = useWorkItemActions();

  const active = useQuery({
    queryKey: ['work-items'],
    queryFn: () => api.listWorkItems(),
    refetchInterval: 5000,
  });
  const archived = useQuery({
    queryKey: ['work-items', 'archived'],
    queryFn: () => api.listWorkItems({ archived: 'only' }),
    enabled: view === 'archived',
  });
  const { data: reposResp } = useQuery({ queryKey: ['repos'], queryFn: api.listRepos });

  const repoNames = useMemo(
    () =>
      new Map((reposResp?.repositories ?? []).map((r) => [r.id, `${r.owner}/${r.name}`] as const)),
    [reposResp],
  );
  const openItems = useMemo(
    () => (active.data?.work_items ?? []).filter((item) => !item.archived_at),
    [active.data],
  );
  const schedulerPaused = active.data?.scheduler_paused ?? false;
  const totalCost = openItems.reduce((sum, item) => sum + item.total_cost_usd, 0);
  const pausable = openItems.filter((item) => canPause(item.status)).length;
  const resumable = openItems.filter((item) => item.status === 'paused_by_user').length;
  const cancellable = openItems.filter((item) => canCancel(item.status)).length;

  const counts = useMemo(() => {
    const byGroup: Record<WorkItemGroup, number> = { attention: 0, active: 0, shelved: 0, done: 0 };
    for (const item of openItems) byGroup[groupOf(item.status)] += 1;
    return byGroup;
  }, [openItems]);

  const doneStatusCounts = useMemo(() => {
    const byStatus: Record<DoneStatus, number> = { completed: 0, delivered: 0, cancelled: 0 };
    for (const item of openItems) {
      if (isDoneStatus(item.status)) byStatus[item.status] += 1;
    }
    return byStatus;
  }, [openItems]);

  const query = view === 'archived' ? archived : active;
  const listed = useMemo(() => {
    const rank = (item: WorkItem) => GROUP_RANK.get(groupOf(item.status)) ?? 0;
    const source =
      view === 'archived'
        ? (archived.data?.work_items ?? [])
        : view === 'all'
          ? [...openItems].sort((a, b) => rank(a) - rank(b))
          : view === 'active'
            ? sortActiveTasks(
                filterActiveTasks(
                  openItems.filter((item) => groupOf(item.status) === 'active'),
                  activeFilters,
                ),
                activeSort,
              )
            : openItems.filter(
                (item) =>
                  groupOf(item.status) === view &&
                  (view !== 'done' || doneStatus === 'all' || item.status === doneStatus),
              );
    const q = search.trim().toLowerCase();
    if (!q) return source;
    return source.filter((item) =>
      [
        repoNames.get(item.repo_id) ?? '',
        formatWorkItemRef(item),
        item.title,
        item.body,
        item.status_summary,
        STATUS_META[item.status].label,
        ...item.labels,
      ]
        .join(' ')
        .toLowerCase()
        .includes(q),
    );
  }, [
    view,
    doneStatus,
    activeFilters,
    activeSort,
    archived.data,
    openItems,
    search,
    repoNames,
  ]);

  const pageSize = parsePageSize(params.get('size'));
  const page = parsePage(params.get('page'), Math.max(1, Math.ceil(listed.length / pageSize)));
  const visible = listed.slice((page - 1) * pageSize, page * pageSize);
  const paged = listed.length > visible.length;

  // The selection spans pages: live updates move tasks between them while the user is choosing.
  const selected = listed.filter((item) => selectedIds.has(item.id));
  const selectedElsewhere = selected.filter((item) => !visible.includes(item));
  const archivable = selected.filter(canArchiveWorkItem);
  const selecting = selected.length > 0;
  const clearSelection = () => setSelectedIds(new Set());

  useEffect(() => {
    if (!selecting) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !document.querySelector('[role="dialog"], [role="menu"]')) {
        setSelectedIds(new Set());
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [selecting]);

  const toggleSelect = (item: WorkItem) =>
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (!next.delete(item.id)) next.add(item.id);
      return next;
    });

  const changePage = (key: 'page' | 'size', value: number, defaultValue: number) => {
    setParam(key, value === defaultValue ? '' : String(value));
    window.scrollTo({ top: 0 });
  };

  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: ['work-items'] });
    void queryClient.invalidateQueries({ queryKey: ['health'] });
  };
  const pauseAllMut = useMutation({
    mutationFn: api.pauseAll,
    onSuccess: (res) => {
      setConfirmAction(null);
      refresh();
      pushToast('info', `已暂停全部任务（${res.affected_ids.length} 项）`, '排队任务不会再启动');
    },
    onError: (e: Error) => pushToast('error', '全部暂停失败', e.message),
  });
  const resumeAllMut = useMutation({
    mutationFn: api.resumeAll,
    onSuccess: (res) => {
      setConfirmAction(null);
      refresh();
      pushToast(
        'success',
        `已恢复调度（${res.affected_ids.length} 项任务）`,
        res.skipped_decision_ids.length > 0
          ? `${res.skipped_decision_ids.length} 项任务仍在等待你决策`
          : undefined,
      );
    },
    onError: (e: Error) => pushToast('error', '全部恢复失败', e.message),
  });
  const cancelAllMut = useMutation({
    mutationFn: api.cancelAll,
    onSuccess: (res) => {
      setConfirmAction(null);
      refresh();
      pushToast('success', `已取消 ${res.affected_ids.length} 项任务`, '记录与恢复命令已保留');
    },
    onError: (e: Error) => pushToast('error', '全部取消失败', e.message),
  });

  const applyFilters = (changes: Record<string, string>) => {
    clearSelection();
    updateParams(changes);
  };
  const clearFilters = () =>
    applyFilters(Object.fromEntries(FILTER_PARAMS.map((key) => [key, ''])));

  const renderEmpty = () => {
    if (search.trim()) {
      return (
        <EmptyState
          icon={Search}
          title={
            doneStatus !== 'all'
              ? `没有匹配“${search.trim()}”的${STATUS_META[doneStatus].label}任务`
              : `没有匹配“${search.trim()}”的任务`
          }
          action={
            <>
              <button
                type="button"
                onClick={() => setParam('q', '')}
                className="fb-btn-secondary"
              >
                清除搜索
              </button>
              {doneStatus !== 'all' && (
                <button
                  type="button"
                  onClick={() => {
                    clearSelection();
                    setParam('status', '');
                  }}
                  className="fb-btn-ghost"
                >
                  查看全部已结束
                </button>
              )}
              {filtered && (
                <button type="button" onClick={clearFilters} className="fb-btn-ghost">
                  清除筛选
                </button>
              )}
            </>
          }
        />
      );
    }
    if (view === 'archived') {
      return (
        <EmptyState icon={Archive} title="还没有归档任务">
          已完成或已交付的任务可以归档，不再占用任务列表。
        </EmptyState>
      );
    }
    if (view === 'done' && doneStatus !== 'all') {
      const meta = STATUS_META[doneStatus];
      return (
        <EmptyState
          icon={meta.icon}
          title={`没有${meta.label}的任务`}
          action={
            counts.done > 0 ? (
              <button
                type="button"
                onClick={() => {
                  clearSelection();
                  setParam('status', '');
                }}
                className="fb-btn-secondary"
              >
                查看全部已结束
              </button>
            ) : undefined
          }
        />
      );
    }
    if (filtered && counts.active > 0) {
      return (
        <EmptyState
          icon={ListFilter}
          title="没有符合筛选条件的任务"
          action={
            <button type="button" onClick={clearFilters} className="fb-btn-secondary">
              清除筛选
            </button>
          }
        />
      );
    }
    if (view !== 'all') {
      return (
        <EmptyState
          icon={Inbox}
          title={view === 'attention' ? '没有需要你处理的任务' : '这里还没有任务'}
        />
      );
    }
    if (reposResp && reposResp.repositories.length === 0) {
      return (
        <EmptyState
          icon={FolderGit2}
          title="接入第一个仓库"
          action={
            <Link to="/repos?new=1" className="fb-btn-primary">
              接入仓库
            </Link>
          }
        >
          接入后，FlowBench 会自动处理符合条件的 Issue，遇到需要你拍板的地方才会停下来。
        </EmptyState>
      );
    }
    return (
      <EmptyState
        icon={Inbox}
        title="还没有任务"
        action={
          <button type="button" onClick={openNewTask} className="fb-btn-primary">
            <Plus className="h-4 w-4" />
            新建任务
          </button>
        }
      >
        描述一个问题，或指定一个 GitHub Issue，就可以开始。
      </EmptyState>
    );
  };

  return (
    <div className="min-w-0 space-y-4">
      <h1 className="sr-only">任务</h1>

      <AgentCooldownBanner showPipelineLink />

      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-3">
        <Tabs<View>
          label="任务筛选"
          value={view}
          onChange={(next) => {
            clearSelection();
            setParam('view', next === 'all' ? '' : next);
          }}
          items={[
            { id: 'all', label: '全部', count: openItems.length },
            ...WORK_ITEM_GROUPS.map((group) => ({
              ...group,
              count: counts[group.id],
              highlight: group.id === 'attention',
            })),
            { id: 'archived', label: '已归档', count: active.data?.archived_count },
          ]}
        />

        <div className="flex w-full items-center gap-2 sm:w-auto">
          <SearchInput
            label="筛选任务"
            placeholder="筛选标题、编号、仓库"
            value={search}
            onChange={(next) => setParam('q', next)}
          />
          <Link to="/import" title="从飞书表格导入任务" className="fb-btn-ghost px-2">
            <Table2 className="h-4 w-4" />
            从表格导入
          </Link>
          <Menu
            label="调度控制"
            triggerClassName="fb-btn-ghost px-2"
            trigger={
              <>
                <span
                  className={`h-1.5 w-1.5 rounded-full ${schedulerPaused ? 'bg-warn' : 'bg-ok'}`}
                />
                {schedulerPaused ? '调度已暂停' : '自动调度中'}
                <ChevronDown className="h-3.5 w-3.5 text-faint" />
              </>
            }
            entries={[
              !schedulerPaused && {
                label: '全部暂停…',
                icon: CirclePause,
                disabled: pauseAllMut.isPending,
                onSelect: () => setConfirmAction('pause'),
              },
              {
                label: '全部恢复…',
                icon: CirclePlay,
                disabled: resumeAllMut.isPending,
                onSelect: () => setConfirmAction('resume'),
              },
              'separator',
              {
                label: '取消全部未完成任务…',
                icon: Ban,
                danger: true,
                disabled: cancellable === 0,
                onSelect: () => setConfirmAction('cancel'),
              },
            ]}
          />
        </div>
      </div>

      {view === 'active' && (
        <ActiveTaskControls
          filters={activeFilters}
          sort={activeSort}
          shown={listed.length}
          total={counts.active}
          onFilter={applyFilters}
          onClearFilters={clearFilters}
          onSort={updateParams}
        />
      )}

      {view === 'done' && (
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-xs text-faint">状态</span>
          <div
            role="group"
            aria-label="已结束状态筛选"
            className="flex flex-wrap items-center gap-1.5"
          >
            {(
              [
                { id: 'all', label: '全部', count: counts.done },
                ...DONE_STATUSES.map((status) => ({
                  id: status,
                  label: STATUS_META[status].label,
                  count: doneStatusCounts[status],
                  icon: STATUS_META[status].icon,
                })),
              ] as Array<{
                id: DoneStatusFilter;
                label: string;
                count: number;
                icon?: LucideIcon;
              }>
            ).map((option) => {
              const isSelected = option.id === doneStatus;
              const Icon = option.icon;
              return (
                <button
                  key={option.id}
                  type="button"
                  aria-pressed={isSelected}
                  onClick={() => {
                    if (option.id === doneStatus) return;
                    clearSelection();
                    setParam('status', option.id === 'all' ? '' : option.id);
                  }}
                  className={`inline-flex h-7 shrink-0 items-center gap-1.5 rounded-full border px-2.5 text-xs font-medium transition-colors ${
                    isSelected
                      ? 'border-line-strong bg-raised text-fg'
                      : 'border-line text-muted hover:border-line-strong hover:text-fg'
                  }`}
                >
                  {Icon && (
                    <Icon
                      aria-hidden
                      className={`h-3.5 w-3.5 ${isSelected ? 'text-fg' : 'text-faint'}`}
                    />
                  )}
                  {option.label}
                  {option.count > 0 && (
                    <span className="tabular-nums text-faint">{option.count}</span>
                  )}
                </button>
              );
            })}
          </div>
        </div>
      )}

      {schedulerPaused && (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-warn/30 bg-warn/[0.06] py-2 pl-4 pr-2 text-[13px]">
          <span>调度已暂停，新任务会停在排队状态。</span>
          <button
            type="button"
            disabled={resumeAllMut.isPending}
            onClick={() => setConfirmAction('resume')}
            className="fb-btn-secondary"
          >
            恢复调度
          </button>
        </div>
      )}

      {query.isLoading ? (
        <Skeleton rows={5} />
      ) : query.isError && !query.data ? (
        <div className="fb-card">
          <EmptyState
            icon={TriangleAlert}
            title="无法加载任务"
            action={
              <button
                type="button"
                onClick={() => void query.refetch()}
                className="fb-btn-secondary"
              >
                重试
              </button>
            }
          >
            {query.error.message}
          </EmptyState>
        </div>
      ) : visible.length === 0 ? (
        <div className="fb-card">{renderEmpty()}</div>
      ) : (
        <div className="space-y-4">
          <ul className="fb-card divide-y divide-line">
            {visible.map((item) => (
              <TaskRow
                key={item.id}
                item={item}
                repoName={repoNames.get(item.repo_id) ?? item.repo_id}
                selected={selectedIds.has(item.id)}
                selecting={selecting}
                onToggleSelect={() => toggleSelect(item)}
                onDecide={() => setDeciding(item)}
                actions={actions}
              />
            ))}
          </ul>
          <Pagination
            page={page}
            pageSize={pageSize}
            total={listed.length}
            onPageChange={(next) => changePage('page', next, 1)}
            onPageSizeChange={(next) => changePage('size', next, DEFAULT_PAGE_SIZE)}
          />
          {view === 'all' && totalCost > 0 && !search && (
            <p className="px-1 text-xs tabular-nums text-faint">
              列表内任务累计模型开销 ${totalCost.toFixed(2)}
            </p>
          )}
        </div>
      )}

      {selecting && (
        <div className="sticky bottom-20 z-20 sm:bottom-4">
          <div
            role="toolbar"
            aria-label="批量操作"
            className="mx-auto flex w-fit max-w-full flex-wrap items-center gap-1 rounded-xl border border-line-strong bg-raised py-1.5 pl-4 pr-1.5 shadow-2xl shadow-black/50 animate-fb-rise"
          >
            <span className="mr-2 text-[13px] tabular-nums">
              已选 {selected.length} 项
              {selectedElsewhere.length > 0 && `，其中 ${selectedElsewhere.length} 项在其他页`}
            </span>
            <button
              type="button"
              disabled={visible.every((item) => selectedIds.has(item.id))}
              onClick={() =>
                setSelectedIds(new Set([...selectedElsewhere, ...visible].map((item) => item.id)))
              }
              className="fb-btn-ghost hover:bg-line"
            >
              {paged ? '全选本页' : '全选'}
            </button>
            <button
              type="button"
              onClick={() =>
                setSelectedIds(
                  new Set(
                    [
                      ...selectedElsewhere,
                      ...visible.filter((item) => !selectedIds.has(item.id)),
                    ].map((item) => item.id),
                  ),
                )
              }
              className="fb-btn-ghost hover:bg-line"
            >
              {paged ? '反选本页' : '反选'}
            </button>
            <span aria-hidden className="mx-1 h-4 w-px bg-line-strong" />
            {view === 'archived' ? (
              <button
                type="button"
                disabled={actions.busy}
                onClick={() => actions.unarchive(selected)}
                className="fb-btn-ghost text-fg hover:bg-line"
              >
                取消归档
              </button>
            ) : (
              <button
                type="button"
                disabled={archivable.length === 0 || actions.busy}
                title={archivable.length === 0 ? '只有已完成或已交付的任务可以归档' : undefined}
                onClick={() => actions.archive(archivable)}
                className="fb-btn-ghost text-fg hover:bg-line"
              >
                归档
                {archivable.length > 0 && archivable.length < selected.length
                  ? `其中 ${archivable.length} 项`
                  : ''}
              </button>
            )}
            <button
              type="button"
              onClick={() => actions.requestDelete(selected)}
              className="fb-btn-ghost text-danger hover:bg-danger/10 hover:text-danger"
            >
              删除
            </button>
            <button
              type="button"
              aria-label="清除选择"
              title="清除选择（Esc）"
              onClick={clearSelection}
              className="fb-icon-btn hover:bg-line"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>
      )}

      {deciding && (
        <DecisionDialog key={deciding.id} item={deciding} onClose={() => setDeciding(null)} />
      )}
      <DeleteWorkItemsDialog deletion={actions.deletion} />
      <ConfirmDialog
        open={confirmAction === 'pause'}
        title={pausable > 0 ? `暂停调度和 ${pausable} 项任务？` : '暂停全部调度？'}
        confirmLabel="全部暂停"
        pendingLabel="暂停中..."
        pending={pauseAllMut.isPending}
        tone="primary"
        onConfirm={() => pauseAllMut.mutate()}
        onClose={() => setConfirmAction(null)}
      >
        <p>
          {pausable > 0
            ? '运行中的 Agent 会停止，进行中和排队中的任务会进入暂停状态，新任务不会再自动启动。待决策任务不受影响，之后可随时恢复。'
            : '全局调度会暂停，之后新进入的任务会停在排队状态，直到你恢复调度。待决策任务不受影响。'}
        </p>
      </ConfirmDialog>
      <ConfirmDialog
        open={confirmAction === 'resume'}
        title={
          resumable > 0
            ? schedulerPaused
              ? `恢复调度和 ${resumable} 项已暂停任务？`
              : `恢复 ${resumable} 项已暂停任务？`
            : '恢复全部调度？'
        }
        confirmLabel="全部恢复"
        pendingLabel="恢复中..."
        pending={resumeAllMut.isPending}
        tone="primary"
        onConfirm={() => resumeAllMut.mutate()}
        onClose={() => setConfirmAction(null)}
      >
        <p>
          {resumable > 0
            ? schedulerPaused
              ? `全局调度会重新开启，${resumable} 项手动暂停的任务会重新排队继续执行。待决策和等待外部回复的任务不会自动恢复。`
              : `${resumable} 项手动暂停的任务会重新排队继续执行。待决策和等待外部回复的任务不会自动恢复。`
            : '全局调度会重新开启，排队中和后续新增的任务会自动开始处理。待决策和等待外部回复的任务不会自动恢复。'}
        </p>
      </ConfirmDialog>
      <ConfirmDialog
        open={confirmAction === 'cancel'}
        title={`取消 ${cancellable} 项未完成任务？`}
        confirmLabel="全部取消"
        pendingLabel="取消中..."
        pending={cancelAllMut.isPending}
        onConfirm={() => cancelAllMut.mutate()}
        onClose={() => setConfirmAction(null)}
      >
        <p>运行中的 Agent 会被终止。记录、Worktree 与恢复命令都会保留，之后可以逐项重试。</p>
      </ConfirmDialog>
    </div>
  );
}
