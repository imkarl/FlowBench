import { useEffect, useState, type ReactNode } from 'react';
import { Link, NavLink, useNavigate } from 'react-router-dom';
import { useQuery } from '@tanstack/react-query';
import { Bell, FolderGit2, ListTodo, Plus, Search, Settings, Workflow } from 'lucide-react';
import { api } from '../api';
import { useEventStream } from '../hooks/useEventStream';
import { groupOf } from '../utils/workItem';
import { CommandPalette } from './CommandPalette';
import { FlowBenchLogo } from './FlowBenchLogo';
import { useNewTask } from './newTaskContext';
import { NotificationCenterDrawer } from './NotificationCenterDrawer';

const PAGES = [
  { to: '/', label: '任务', icon: ListTodo, keywords: '工作台 归档 archive tasks' },
  { to: '/repos', label: '仓库', icon: FolderGit2, keywords: '过滤规则 repos' },
  { to: '/pipeline', label: '流水线', icon: Workflow, keywords: '阶段 模型 agent 提示词 prompts' },
  { to: '/settings', label: '设置', icon: Settings, keywords: '通知 代理 端口 自检 settings' },
];

/** A reconnect usually takes under a second; only a lasting outage is worth reporting. */
const OFFLINE_NOTICE_DELAY_MS = 4000;

function isTyping(target: EventTarget | null): boolean {
  return (
    target instanceof HTMLElement &&
    (target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName))
  );
}

export function Layout({ children }: { children: ReactNode }) {
  const navigate = useNavigate();
  const { openNewTask } = useNewTask();
  const { connected } = useEventStream(undefined, { onNavigate: navigate });
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [notifOpen, setNotifOpen] = useState(false);
  const [offline, setOffline] = useState(false);

  // Shares its cache entry with the task page; live events keep it fresh on the other pages.
  const { data: workItems } = useQuery({
    queryKey: ['work-items'],
    queryFn: () => api.listWorkItems(),
  });
  const { data: notifications } = useQuery({
    queryKey: ['notifications'],
    queryFn: () => api.listNotifications({ limit: 150 }),
    refetchInterval: 15000,
    staleTime: 3000,
  });
  // Live events read the notification toggles from this cache entry, so keep it warm.
  useQuery({
    queryKey: ['general-settings'],
    queryFn: api.getGeneralSettings,
    staleTime: 30000,
  });

  useEffect(() => {
    if (connected) {
      setOffline(false);
      return;
    }
    const timer = window.setTimeout(() => setOffline(true), OFFLINE_NOTICE_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [connected]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setPaletteOpen((prev) => !prev);
        return;
      }
      if (
        e.key.toLowerCase() === 'c' &&
        !e.metaKey &&
        !e.ctrlKey &&
        !e.altKey &&
        !isTyping(e.target) &&
        !document.querySelector('[role="dialog"], [role="menu"]')
      ) {
        e.preventDefault();
        openNewTask();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [openNewTask]);

  const attention = (workItems?.work_items ?? []).filter(
    (item) => !item.archived_at && groupOf(item.status) === 'attention',
  ).length;
  const unread = notifications?.unread_count ?? 0;

  useEffect(() => {
    document.title = unread > 0 ? `(${unread}) FlowBench · 流工台` : 'FlowBench · 流工台';
    return () => {
      document.title = 'FlowBench · 流工台';
    };
  }, [unread]);

  return (
    <div className="min-h-screen pb-16 sm:pb-0">
      {/* No backdrop-filter here: it would capture the fixed mobile navigation inside the header. */}
      <header className="sticky top-0 z-40 border-b border-line bg-canvas">
        <div className="mx-auto flex h-14 max-w-[1200px] items-center gap-2 px-4 sm:gap-6 sm:px-6">
          <Link to="/" aria-label="FlowBench 首页" className="flex shrink-0 items-center gap-2.5">
            <FlowBenchLogo className="h-7 w-7" />
            <span className="text-sm font-semibold sm:hidden lg:inline">FlowBench</span>
          </Link>

          <nav
            aria-label="主导航"
            className="fixed inset-x-0 bottom-0 z-40 flex border-t border-line bg-canvas pb-[env(safe-area-inset-bottom)] sm:static sm:gap-1 sm:border-0 sm:pb-0"
          >
            {PAGES.map(({ to, label, icon: Icon }) => (
              <NavLink
                key={to}
                to={to}
                end={to === '/'}
                className={({ isActive }) =>
                  `flex flex-1 flex-col items-center gap-1 py-2 text-xs font-medium transition-colors sm:h-8 sm:flex-none sm:flex-row sm:gap-1.5 sm:rounded-lg sm:px-3 sm:py-0 sm:text-[13px] ${
                    isActive ? 'text-fg sm:bg-raised' : 'text-muted hover:text-fg'
                  }`
                }
              >
                <Icon className="h-5 w-5 sm:hidden" />
                <span className="flex items-center gap-1.5">
                  {label}
                  {to === '/' && attention > 0 && (
                    <span
                      data-testid="nav-attention-badge"
                      title={`${attention} 项需要处理`}
                      className="rounded-full bg-warn/15 px-1.5 text-xs font-semibold tabular-nums text-warn"
                    >
                      {attention}
                    </span>
                  )}
                </span>
              </NavLink>
            ))}
          </nav>

          <div className="ml-auto flex items-center gap-1">
            {offline && (
              <span role="status" className="mr-1 flex items-center gap-1.5 text-xs text-warn">
                <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-warn" />
                <span className="hidden md:inline">实时连接已断开，正在重连</span>
                <span className="md:hidden">重连中</span>
              </span>
            )}
            <button
              type="button"
              onClick={() => setPaletteOpen(true)}
              aria-label="搜索"
              title="搜索任务或页面（⌘K）"
              className="fb-icon-btn"
            >
              <Search className="h-4 w-4" />
            </button>
            <button
              type="button"
              onClick={() => setNotifOpen(true)}
              aria-label={unread > 0 ? `通知，${unread} 条未读` : '通知'}
              title="通知"
              className="fb-icon-btn relative"
            >
              <Bell className="h-4 w-4" />
              {unread > 0 && (
                <span
                  data-testid="unread-badge"
                  className="absolute -right-0.5 -top-0.5 min-w-4 rounded-full bg-accent px-1 text-center text-[10px] font-bold leading-4 tabular-nums text-canvas"
                >
                  {unread > 99 ? '99+' : unread}
                </span>
              )}
            </button>
            <button
              type="button"
              onClick={openNewTask}
              title="新建任务（C）"
              className="fb-btn-primary ml-2"
            >
              <Plus className="h-4 w-4" />
              新建任务
            </button>
          </div>
        </div>
      </header>

      <main className="mx-auto max-w-[1200px] px-4 py-6 sm:px-6">{children}</main>

      <CommandPalette open={paletteOpen} onClose={() => setPaletteOpen(false)} pages={PAGES} />
      <NotificationCenterDrawer open={notifOpen} onClose={() => setNotifOpen(false)} />
    </div>
  );
}
