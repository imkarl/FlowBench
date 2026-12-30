import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { Layout } from '../../src/components/Layout';
import { ToastProvider } from '../../src/components/ToastProvider';
import { resetEventStreamHub } from '../helpers/eventStream';
import { WorkItemDetailPage } from '../../src/pages/WorkItemDetailPage';
import type { AppNotification, NotificationSettings } from '../../src/types';

describe('Notifications and Shared SSE', () => {
  it('supports Notification Center drawer filtering, read/unread state, navigation, and clearing', async () => {
    const user = userEvent.setup();
    let notifications: AppNotification[] = [
      {
        id: 'notif-1',
        kind: 'new_issue',
        severity: 'info',
        title: '发现新 Issue 任务 · #42',
        body: '修复并发刷新竞态 — 匹配仓库过滤规则，已自动入队处理',
        work_item_id: 'repo1#42',
        repo_id: 'repo1',
        repo_full_name: 'octocat/demo',
        work_item_ref: '#42',
        work_item_title: '修复并发刷新竞态',
        read_at: null,
        created_at: new Date().toISOString(),
      },
      {
        id: 'notif-2',
        kind: 'blocker_raised',
        severity: 'warning',
        title: '任务遇到卡点，等待决策 · #43',
        body: '重试策略冲突 — 请选择兼容方案',
        work_item_id: 'repo1#43',
        repo_id: 'repo1',
        repo_full_name: 'octocat/demo',
        work_item_ref: '#43',
        work_item_title: '重试策略冲突',
        stage: 'analysis',
        read_at: null,
        created_at: new Date().toISOString(),
      },
      {
        id: 'notif-3',
        kind: 'task_completed',
        severity: 'success',
        title: '任务处理完成，待审批交付 · #44',
        body: '优化构建缓存 — 全阶段流水线已通过',
        work_item_id: 'repo1#44',
        repo_id: 'repo1',
        repo_full_name: 'octocat/demo',
        work_item_ref: '#44',
        work_item_title: '优化构建缓存',
        stage: 'deliver',
        read_at: '2026-12-29T00:00:00Z',
        created_at: '2026-12-29T00:00:00Z',
      },
    ];

    let notifSettings: NotificationSettings = {
      system_notifications_enabled: false,
      on_new_issue: true,
      on_blocker: true,
      on_completed: true,
    };

    const unreadCount = () => notifications.filter((n) => !n.read_at).length;

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes('/api/v1/health')) {
        return new Response(
          JSON.stringify({
            status: 'ok',
            version: '0.1.0',
            host: '127.0.0.1',
            port: 1024,
            base_url: 'http://127.0.0.1:1024',
            requires_auth: false,
            scheduler_paused: false,
            counts: {
              total: 3,
              running: 0,
              paused_for_decision: 1,
              paused_by_user: 0,
              awaiting_approval: 1,
              unread_notifications: unreadCount(),
            },
            timestamp: new Date().toISOString(),
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/settings/notifications') && init?.method === 'PUT') {
        notifSettings = JSON.parse(String(init.body)) as NotificationSettings;
        return new Response(JSON.stringify(notifSettings), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/settings/general')) {
        return new Response(
          JSON.stringify({
            max_concurrency: 3,
            agent_binary_overrides: {},
            worktree_retention_days: 14,
            agent_proxy: { mode: 'system' },
            agent_proxy_overrides: {},
            notifications: notifSettings,
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/notifications/read-all') && init?.method === 'POST') {
        let updated = 0;
        notifications = notifications.map((n) => {
          if (!n.read_at) {
            updated += 1;
            return { ...n, read_at: new Date().toISOString() };
          }
          return n;
        });
        return new Response(
          JSON.stringify({ updated_count: updated, unread_count: unreadCount() }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/notifications/clear') && init?.method === 'POST') {
        const body = JSON.parse(String(init.body)) as { read_only?: boolean };
        const before = notifications.length;
        notifications = body.read_only ? notifications.filter((n) => !n.read_at) : [];
        return new Response(
          JSON.stringify({ deleted_count: before - notifications.length, unread_count: unreadCount() }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/notifications/') && url.endsWith('/read') && init?.method === 'POST') {
        const id = decodeURIComponent(url.split('/api/v1/notifications/')[1].replace('/read', ''));
        notifications = notifications.map((n) =>
          n.id === id ? { ...n, read_at: new Date().toISOString() } : n,
        );
        const found = notifications.find((n) => n.id === id)!;
        return new Response(JSON.stringify({ notification: found, unread_count: unreadCount() }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/notifications')) {
        return new Response(
          JSON.stringify({ notifications, unread_count: unreadCount() }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({}), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);
    vi.stubGlobal(
      'EventSource',
      class {
        addEventListener() {}
        close() {}
      },
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter initialEntries={['/']}>
            <Layout>
              <Routes>
                <Route path="/" element={<div>工作台主体</div>} />
                <Route path="/work-items/:id" element={<div>任务详情页已打开</div>} />
              </Routes>
            </Layout>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    // Top bar badge displays 2 unread notifications
    const badge = await screen.findByTestId('unread-badge');
    expect(badge).toHaveTextContent('2');

    // Open Notification Center drawer
    await user.click(screen.getByRole('button', { name: /^通知/ }));
    const dialog = await screen.findByRole('dialog', { name: '通知' });
    expect(within(dialog).getByText('发现新 Issue 任务 · #42')).toBeInTheDocument();
    expect(within(dialog).getByText('任务遇到卡点，等待决策 · #43')).toBeInTheDocument();
    expect(within(dialog).getByText('任务处理完成，待审批交付 · #44')).toBeInTheDocument();

    // Show unread only
    await user.click(within(dialog).getByRole('tab', { name: /未读/ }));
    expect(within(dialog).getByText('任务遇到卡点，等待决策 · #43')).toBeInTheDocument();
    expect(within(dialog).queryByText('任务处理完成，待审批交付 · #44')).not.toBeInTheDocument();
    expect(within(dialog).getByText('发现新 Issue 任务 · #42')).toBeInTheDocument();

    // Click notification #42 -> marks read, closes drawer, navigates to work item detail
    await user.click(within(dialog).getByText('发现新 Issue 任务 · #42'));
    await waitFor(() => {
      expect(screen.getByText('任务详情页已打开')).toBeInTheDocument();
    });
    expect(screen.queryByRole('dialog', { name: '通知' })).not.toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByTestId('unread-badge')).toHaveTextContent('1');
    });

    // Reopen drawer -> mark all read -> clear read notifications
    await user.click(screen.getByRole('button', { name: /^通知/ }));
    const dialog2 = await screen.findByRole('dialog', { name: '通知' });
    await user.click(within(dialog2).getByRole('button', { name: /全部已读/ }));
    await waitFor(() => {
      expect(screen.queryByTestId('unread-badge')).not.toBeInTheDocument();
    });
    await user.click(within(dialog2).getByRole('tab', { name: '全部' }));
    await user.click(within(dialog2).getByRole('button', { name: /清空已读/ }));
    await waitFor(() => {
      expect(within(dialog2).getByText('还没有通知')).toBeInTheDocument();
    });

    vi.unstubAllGlobals();
  });

  it('dispatches browser system notification on live SSE notification_created respecting settings', async () => {
    try {
      window.localStorage?.removeItem?.('flowbench_dispatched_notification_ids');
    } catch {
      // ignore unavailable localStorage in test runtime
    }
    const sseListeners: Record<string, Array<(ev: MessageEvent) => void>> = {};
    class MockEventSource {
      onopen: (() => void) | null = null;
      onerror: (() => void) | null = null;
      addEventListener(type: string, cb: (ev: MessageEvent) => void) {
        sseListeners[type] = sseListeners[type] ?? [];
        sseListeners[type].push(cb);
      }
      close() {}
    }

    const browserNotifInstances: Array<{
      title: string;
      options?: NotificationOptions;
      onclick: (() => void) | null;
    }> = [];
    class MockNotification {
      static permission: NotificationPermission = 'granted';
      static requestPermission = vi.fn(async () => 'granted' as NotificationPermission);
      onclick: (() => void) | null = null;
      close = vi.fn();
      constructor(title: string, options?: NotificationOptions) {
        const record = { title, options, onclick: null as (() => void) | null };
        browserNotifInstances.push(record);
        Object.defineProperty(this, 'onclick', {
          get: () => record.onclick,
          set: (fn: (() => void) | null) => {
            record.onclick = fn;
          },
        });
      }
    }

    vi.stubGlobal('EventSource', MockEventSource);
    vi.stubGlobal('Notification', MockNotification);
    const focusSpy = vi.spyOn(window, 'focus').mockImplementation(() => {});

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/api/v1/settings/general')) {
        return new Response(
          JSON.stringify({
            max_concurrency: 3,
            agent_binary_overrides: {},
            worktree_retention_days: 14,
            agent_proxy: { mode: 'system' },
            agent_proxy_overrides: {},
            notifications: {
              system_notifications_enabled: true,
              on_new_issue: true,
              on_blocker: true,
              on_completed: false,
            },
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/notifications')) {
        return new Response(JSON.stringify({ notifications: [], unread_count: 0 }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      return new Response(
        JSON.stringify({
          status: 'ok',
          version: '0.1.0',
          host: '127.0.0.1',
          port: 1024,
          base_url: 'http://127.0.0.1:1024',
          requires_auth: false,
          scheduler_paused: false,
          counts: {
            total: 0,
            running: 0,
            paused_for_decision: 0,
            paused_by_user: 0,
            awaiting_approval: 0,
            unread_notifications: 0,
          },
          timestamp: new Date().toISOString(),
        }),
        { status: 200, headers: { 'Content-Type': 'application/json' } },
      );
    });
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter initialEntries={['/']}>
            <Layout>
              <Routes>
                <Route path="/" element={<div>首页</div>} />
                <Route path="/work-items/:id" element={<div>已跳转到卡点任务</div>} />
              </Routes>
            </Layout>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    // Wait for general-settings query to warm cache
    await waitFor(() => {
      expect(qc.getQueryData(['general-settings'])).toBeDefined();
    });

    const emitNotif = (notif: AppNotification) => {
      const payload = JSON.stringify({
        event_id: 1,
        event_type: 'notification_created',
        work_item_id: notif.work_item_id,
        timestamp: notif.created_at,
        payload: notif,
      });
      for (const cb of sseListeners.notification_created ?? []) {
        cb(new MessageEvent('notification_created', { data: payload }));
      }
    };

    // 1. Blocker notification (on_blocker = true) -> triggers browser Notification
    act(() => {
      emitNotif({
        id: 'sse-notif-blocker',
        kind: 'blocker_raised',
        severity: 'warning',
        title: '任务遇到卡点，等待决策 · #99',
        body: '架构方案待拍板',
        work_item_id: 'repo1#99',
        repo_full_name: 'octocat/demo',
        work_item_ref: '#99',
        created_at: new Date().toISOString(),
      });
    });
    expect(browserNotifInstances).toHaveLength(1);
    expect(browserNotifInstances[0].title).toBe('任务遇到卡点，等待决策 · #99');

    // 2. Completed notification (on_completed = false) -> shows in-app toast, does NOT trigger browser Notification
    act(() => {
      emitNotif({
        id: 'sse-notif-done',
        kind: 'task_completed',
        severity: 'success',
        title: '任务处理完成 · #100',
        body: '全阶段已通过',
        work_item_id: 'repo1#100',
        repo_full_name: 'octocat/demo',
        work_item_ref: '#100',
        created_at: new Date().toISOString(),
      });
    });
    expect(browserNotifInstances).toHaveLength(1);
    expect(screen.getByText('任务处理完成 · #100')).toBeInTheDocument();

    // 3. Clicking the browser notification navigates directly to the work item detail page
    act(() => {
      browserNotifInstances[0].onclick?.();
    });
    await waitFor(() => {
      expect(screen.getByText('已跳转到卡点任务')).toBeInTheDocument();
    });
    expect(focusSpy).toHaveBeenCalledTimes(1);

    focusSpy.mockRestore();
    vi.unstubAllGlobals();
  });

  it('shares a single SSE EventSource across Layout and WorkItemDetailPage and deduplicates invalidations', async () => {
    resetEventStreamHub();
    const constructedUrls: string[] = [];
    const sseListeners: Record<string, Array<(ev: MessageEvent) => void>> = {};
    class MockEventSource {
      onopen: (() => void) | null = null;
      onerror: (() => void) | null = null;
      constructor(url: string) {
        constructedUrls.push(url);
      }
      addEventListener(type: string, cb: (ev: MessageEvent) => void) {
        sseListeners[type] = sseListeners[type] ?? [];
        sseListeners[type].push(cb);
      }
      close() {}
    }

    const detail = {
      work_item: {
        id: 'repo1#53',
        source_kind: 'github_issue',
        repo_id: 'repo1',
        external_number: 53,
        title: '测试共享 SSE 连接',
        body: 'body',
        author: 'octocat',
        assignees: [],
        labels: [],
        html_url: 'https://github.com/octocat/demo/issues/53',
        source_state: 'open',
        source_updated_at: '2026-12-29T07:00:00Z',
        status: 'analyzing',
        current_stage: 'analysis',
        overall_progress: 30,
        status_summary: '分析中',
        open_blocker_count: 0,
        fix_loop_count: 0,
        total_input_tokens: 0,
        total_output_tokens: 0,
        total_cost_usd: 0,
        created_at: '2026-12-29T07:00:00Z',
        updated_at: '2026-12-29T07:00:00Z',
      },
      repository: {
        id: 'repo1',
        owner: 'octocat',
        name: 'demo',
        github_url: 'https://github.com/octocat/demo',
        local_repo_path: '/tmp/demo',
        default_branch: 'main',
        enabled: true,
        poll_interval_secs: 60,
        issue_filter_query: 'is:issue state:open',
        initial_sync_mode: 'new_only',
        delivery_policy: {
          auto_push: false,
          auto_draft_pr: false,
          auto_comment_analysis: false,
        },
        created_at: '2026-12-29T00:00:00Z',
        updated_at: '2026-12-29T00:00:00Z',
      },
      stage_runs: [
        {
          id: 'run-53',
          work_item_id: 'repo1#53',
          stage: 'analysis',
          attempt: 1,
          agent_kind: 'agy',
          thinking_level: 'high',
          permission_mode: 'auto_approve',
          status: 'running',
          stage_progress: 30,
          current_step: '分析中',
          cli_command_redacted: 'agy ...',
          input_tokens: 0,
          output_tokens: 0,
          cost_usd: 0,
          artifact_dir: '/tmp/art-53',
          started_at: '2026-12-29T07:00:00Z',
        },
      ],
      blockers: [],
      checkpoints: [],
      integration: null,
    };

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/api/v1/runs/run-53/logs')) {
        return new Response(
          JSON.stringify({ run_id: 'run-53', events: [], stderr: '', raw_stdout_tail: '' }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/work-items/repo1%2353')) {
        return new Response(JSON.stringify(detail), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/notifications')) {
        return new Response(JSON.stringify({ notifications: [], unread_count: 0 }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/settings/general')) {
        return new Response(
          JSON.stringify({
            max_concurrency: 3,
            agent_binary_overrides: {},
            worktree_retention_days: 14,
            agent_proxy: { mode: 'system' },
            agent_proxy_overrides: {},
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(
        JSON.stringify({
          status: 'ok',
          version: '0.1.0',
          host: '127.0.0.1',
          port: 1024,
          base_url: 'http://127.0.0.1:1024',
          requires_auth: false,
          scheduler_paused: false,
          counts: {
            total: 1,
            running: 1,
            paused_for_decision: 0,
            paused_by_user: 0,
            awaiting_approval: 0,
            unread_notifications: 0,
          },
          timestamp: new Date().toISOString(),
        }),
        { status: 200, headers: { 'Content-Type': 'application/json' } },
      );
    });

    vi.stubGlobal('EventSource', MockEventSource);
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const invalidateSpy = vi.spyOn(qc, 'invalidateQueries');

    const { unmount } = render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter initialEntries={['/work-items/repo1%2353']}>
            <Layout>
              <Routes>
                <Route path="/work-items/:id" element={<WorkItemDetailPage />} />
              </Routes>
            </Layout>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    expect(await screen.findByText(/测试共享 SSE 连接/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole('tab', { name: '执行过程' }));
    // Both Layout and WorkItemDetailPage mounted, yet strictly ONE EventSource was opened!
    expect(constructedUrls).toEqual(['/api/v1/events/stream']);

    // Emit stream_log for an unrelated work item vs our viewed work item
    await act(async () => {
      for (const cb of sseListeners.stream_log ?? []) {
        cb(
          new MessageEvent('stream_log', {
            data: JSON.stringify({
              event_id: 101,
              event_type: 'stream_log',
              work_item_id: 'repo1#999',
              stage_run_id: 'run-999',
              timestamp: '2026-12-29T07:01:00Z',
              payload: { kind: 'stdout', title: '输出', detail: 'UNRELATED_LOG_LINE' },
            }),
          }),
        );
        cb(
          new MessageEvent('stream_log', {
            data: JSON.stringify({
              event_id: 102,
              event_type: 'stream_log',
              work_item_id: 'repo1#53',
              stage_run_id: 'run-53',
              timestamp: '2026-12-29T07:01:01Z',
              payload: { kind: 'stdout', title: '输出', detail: 'SCOPED_53_LOG_LINE' },
            }),
          }),
        );
      }
    });

    expect(await screen.findByText(/SCOPED_53_LOG_LINE/)).toBeInTheDocument();
    expect(screen.queryByText(/UNRELATED_LOG_LINE/)).not.toBeInTheDocument();

    // Emit work_item_updated once -> deduplicated across Layout & Detail (health invalidated only once!)
    invalidateSpy.mockClear();
    await act(async () => {
      for (const cb of sseListeners.work_item_updated ?? []) {
        cb(
          new MessageEvent('work_item_updated', {
            data: JSON.stringify({
              event_id: 777,
              event_type: 'work_item_updated',
              work_item_id: 'repo1#53',
              timestamp: '2026-12-29T07:02:00Z',
              payload: {},
            }),
          }),
        );
      }
    });

    const healthInvalidations = invalidateSpy.mock.calls.filter(
      ([arg]) => Array.isArray((arg as { queryKey?: unknown[] })?.queryKey) &&
        (arg as { queryKey: unknown[] }).queryKey[0] === 'health',
    );
    expect(healthInvalidations).toHaveLength(1);

    unmount();
    resetEventStreamHub();
    vi.unstubAllGlobals();
  });
});
