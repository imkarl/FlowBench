import { describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { Layout } from '../../src/components/Layout';
import { NewTaskProvider } from '../../src/components/NewTaskProvider';
import { ToastProvider } from '../../src/components/ToastProvider';
import { resetEventStreamHub } from '../helpers/eventStream';
import { DashboardPage } from '../../src/pages/DashboardPage';
import { SAMPLE_BLOCKER } from '../fixtures/workbench';
import type { WorkItem } from '../../src/types';

describe('DashboardPage', () => {
  it('offers the decision, not pause or resume, on paused_for_decision items in DashboardPage', async () => {
    const user = userEvent.setup();
    const decisionItem: WorkItem = {
      id: 'repo1#1',
      source_kind: 'github_issue',
      repo_id: 'repo1',
      external_number: 1,
      title: 'Ambiguous retry issue',
      body: 'Body',
      author: 'octocat',
      assignees: ['octocat'],
      labels: ['bug'],
      html_url: 'https://github.com/octocat/demo/issues/1',
      source_state: 'open',
      source_updated_at: '2026-12-28T00:00:00Z',
      status: 'paused_for_decision',
      current_stage: 'analysis',
      overall_progress: 25,
      status_summary: '等待卡点决策',
      open_blocker_count: 1,
      fix_loop_count: 0,
      latest_agent: 'claude',
      latest_session_id: 'sid-1',
      latest_resume_command: "cd '/tmp/wt' && claude --resume 'sid-1'",
      total_input_tokens: 100,
      total_output_tokens: 50,
      total_cost_usd: 0.01,
      created_at: '2026-12-28T00:00:00Z',
      updated_at: '2026-12-28T00:00:00Z',
    };

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/api/v1/work-items')) {
        return new Response(
          JSON.stringify({ work_items: [decisionItem], scheduler_paused: false }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({ repositories: [] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter>
            <DashboardPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText('Ambiguous retry issue')).toBeInTheDocument();
    });

    expect(screen.getByRole('button', { name: '去决策 #1 Ambiguous retry issue' })).toBeEnabled();

    await user.click(screen.getByRole('button', { name: '更多操作 #1 Ambiguous retry issue' }));
    expect(screen.queryByRole('menuitem', { name: '暂停' })).not.toBeInTheDocument();
    expect(screen.queryByRole('menuitem', { name: '恢复' })).not.toBeInTheDocument();
    expect(screen.getByRole('menuitem', { name: '取消任务' })).toBeEnabled();

    vi.unstubAllGlobals();
  });

  it('settles a decision in a dialog without leaving the task list', async () => {
    const user = userEvent.setup();
    let submitted: unknown = null;
    const makeItem = (): WorkItem => ({
      id: 'repo1#1',
      source_kind: 'github_issue',
      repo_id: 'repo1',
      external_number: 1,
      title: 'Ambiguous retry issue',
      body: 'Body',
      author: 'octocat',
      assignees: [],
      labels: [],
      html_url: 'https://github.com/octocat/demo/issues/1',
      source_state: 'open',
      source_updated_at: '2026-12-28T00:00:00Z',
      status: submitted ? 'queued' : 'paused_for_decision',
      current_stage: 'analysis',
      overall_progress: 25,
      status_summary: '等待卡点决策',
      open_blocker_count: submitted ? 0 : 1,
      fix_loop_count: 0,
      total_input_tokens: 0,
      total_output_tokens: 0,
      total_cost_usd: 0,
      created_at: '2026-12-28T00:00:00Z',
      updated_at: '2026-12-28T00:00:00Z',
    });
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      let body: unknown = { repositories: [] };
      if (url.endsWith('/work-items/repo1%231/decisions')) {
        submitted = JSON.parse(String(init?.body));
        body = makeItem();
      } else if (url.endsWith('/work-items/repo1%231')) {
        body = {
          work_item: makeItem(),
          stage_runs: [],
          blockers: [{ ...SAMPLE_BLOCKER, status: submitted ? 'resolved' : 'open' }],
          checkpoints: [],
        };
      } else if (url.includes('/api/v1/work-items')) {
        body = { work_items: [makeItem()], scheduler_paused: false };
      }
      return new Response(JSON.stringify(body), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter>
            <Routes>
              <Route path="/" element={<DashboardPage />} />
              <Route path="/work-items/:id" element={<p>详情页</p>} />
            </Routes>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    await user.click(await screen.findByRole('button', { name: '去决策 #1 Ambiguous retry issue' }));
    const dialog = await screen.findByRole('dialog', { name: '有一个问题需要你决定' });
    expect(screen.queryByText('详情页')).not.toBeInTheDocument();
    expect(within(dialog).getByRole('link', { name: '查看任务详情' })).toHaveAttribute(
      'href',
      '/work-items/repo1%231',
    );
    await user.click(within(dialog).getByRole('radio', { name: '方案 B：扩展为 60s 可配置窗口' }));

    // Escape closes only the dialog on top, so the choice underneath survives.
    await user.click(within(dialog).getByRole('button', { name: '等待外部回复…' }));
    expect(screen.getByRole('dialog', { name: '等待外部回复' })).toBeInTheDocument();
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog', { name: '等待外部回复' })).not.toBeInTheDocument();
    expect(
      within(dialog).getByRole('radio', { name: '方案 B：扩展为 60s 可配置窗口' }),
    ).toBeChecked();

    await user.click(within(dialog).getByRole('button', { name: '确认并继续' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
    expect(submitted).toEqual({
      decisions: [{ blocker_id: 'blk-01', selected_option_id: 'opt-b' }],
    });
    expect(screen.getByText('决策已提交')).toBeInTheDocument();
    expect(screen.queryByText('详情页')).not.toBeInTheDocument();
    await waitFor(() =>
      expect(screen.queryByRole('button', { name: /^去决策/ })).not.toBeInTheDocument(),
    );

    vi.unstubAllGlobals();
  });

  it('submits a problem description without a GitHub issue number in DashboardPage', async () => {
    const user = userEvent.setup();
    let postedProblem: Record<string, unknown> | null = null;
    const createdItem: WorkItem = {
      id: 'repo1#problem-1',
      source_kind: 'problem',
      repo_id: 'repo1',
      external_number: 1,
      title: '登录超时后无法重新请求',
      body: '登录超时后无法重新请求\n点击刷新按钮无响应',
      author: 'local',
      assignees: [],
      labels: ['bug', 'auth'],
      html_url: '',
      source_state: 'open',
      source_updated_at: '2026-12-28T00:00:00Z',
      status: 'queued',
      overall_progress: 0,
      status_summary: '已添加问题描述，等待进入自动化流水线',
      open_blocker_count: 0,
      fix_loop_count: 0,
      total_input_tokens: 0,
      total_output_tokens: 0,
      total_cost_usd: 0,
      created_at: '2026-12-28T00:00:00Z',
      updated_at: '2026-12-28T00:00:00Z',
    };

    const items: WorkItem[] = [];
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/work-items') && init?.method === 'POST') {
        postedProblem = JSON.parse(String(init.body)) as Record<string, unknown>;
        items.push(createdItem);
        return new Response(JSON.stringify(createdItem), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/work-items')) {
        return new Response(JSON.stringify({ work_items: items, scheduler_paused: false }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/repos')) {
        return new Response(
          JSON.stringify({
            repositories: [
              {
                id: 'repo1',
                owner: 'octocat',
                name: 'demo',
                github_url: 'https://github.com/octocat/demo',
                local_repo_path: '/tmp/demo',
                default_branch: 'main',
                enabled: false,
                poll_interval_secs: 60,
                issue_filter_query: '',
                initial_sync_mode: 'manual_pick',
                delivery_policy: {
                  auto_push: false,
                  auto_draft_pr: false,
                  auto_comment_analysis: false,
                },
                created_at: '2026-12-28T00:00:00Z',
                updated_at: '2026-12-28T00:00:00Z',
              },
            ],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({}), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter>
            <NewTaskProvider>
              <DashboardPage />
            </NewTaskProvider>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    await user.click(await screen.findByRole('button', { name: '新建任务' }));
    const repoSelect = await screen.findByLabelText('目标仓库');
    await waitFor(() => {
      expect((repoSelect as HTMLSelectElement).options.length).toBeGreaterThan(0);
    });
    await user.selectOptions(repoSelect, 'repo1');

    await user.clear(screen.getByLabelText('任务内容'));
    await user.type(
      screen.getByLabelText('任务内容'),
      '登录超时后无法重新请求\n点击刷新按钮无响应',
    );
    await user.click(screen.getByRole('button', { name: '更多选项' }));
    await user.type(screen.getByLabelText('标签'), 'bug, auth');
    await user.click(screen.getByRole('button', { name: '创建任务' }));

    await waitFor(() => {
      expect(postedProblem).not.toBeNull();
    });
    expect(postedProblem).toEqual({
      repo: 'repo1',
      description: '登录超时后无法重新请求\n点击刷新按钮无响应',
      labels: ['bug', 'auth'],
    });

    expect(
      await screen.findByRole('link', { name: '登录超时后无法重新请求' }),
    ).toBeInTheDocument();
    expect(screen.getByText('问题描述 P-1')).toBeInTheDocument();
    expect(screen.getByText('octocat/demo')).toBeInTheDocument();
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    vi.unstubAllGlobals();
  });

  it('supports single delete and batch select-all / clear / invert-selection / batch delete in DashboardPage', async () => {
    const user = userEvent.setup();
    const makeItem = (num: number, title: string, source_kind: 'github_issue' | 'problem' = 'problem'): WorkItem => ({
      id: source_kind === 'problem' ? `repo1#problem-${num}` : `repo1#${num}`,
      source_kind,
      repo_id: 'repo1',
      external_number: num,
      title,
      body: `Body ${num}`,
      author: 'local',
      assignees: [],
      labels: [],
      html_url: '',
      source_state: 'open',
      source_updated_at: '2026-12-28T00:00:00Z',
      status: 'completed',
      overall_progress: 100,
      status_summary: '已完成',
      open_blocker_count: 0,
      fix_loop_count: 0,
      total_input_tokens: 0,
      total_output_tokens: 0,
      total_cost_usd: 0,
      created_at: '2026-12-28T00:00:00Z',
      updated_at: '2026-12-28T00:00:00Z',
    });

    let items = [
      makeItem(1, '任务一'),
      makeItem(2, '任务二'),
      makeItem(3, '任务三'),
    ];
    let batchDeletedIds: string[] | null = null;
    const singleDeletedUrls: string[] = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/work-items/batch-delete') && init?.method === 'POST') {
        const body = JSON.parse(String(init.body)) as { ids: string[] };
        batchDeletedIds = body.ids;
        items = items.filter((i) => !body.ids.includes(i.id));
        return new Response(
          JSON.stringify({ deleted_ids: body.ids, not_found_ids: [] }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/work-items/') && init?.method === 'DELETE') {
        singleDeletedUrls.push(url);
        const id = decodeURIComponent(url.split('/api/v1/work-items/')[1]);
        items = items.filter((i) => i.id !== id);
        return new Response(JSON.stringify({ deleted: true, id }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/work-items')) {
        return new Response(JSON.stringify({ work_items: items, scheduler_paused: false }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      return new Response(JSON.stringify({ repositories: [] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter>
            <DashboardPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const cb1 = await screen.findByLabelText('选择任务 P-1 任务一');
    const cb2 = screen.getByLabelText('选择任务 P-2 任务二');
    const cb3 = screen.getByLabelText('选择任务 P-3 任务三');

    // Select item 1 -> invert -> items 2 & 3 selected
    await user.click(cb1);
    expect(cb1).toBeChecked();
    await user.click(screen.getByRole('button', { name: '反选' }));
    expect(cb1).not.toBeChecked();
    expect(cb2).toBeChecked();
    expect(cb3).toBeChecked();

    // Select all -> all 3 checked
    await user.click(screen.getByRole('button', { name: '全选' }));
    expect(cb1).toBeChecked();
    expect(cb2).toBeChecked();
    expect(cb3).toBeChecked();

    // Clear -> none checked and the batch toolbar goes away
    await user.click(screen.getByRole('button', { name: '清除选择' }));
    expect(cb1).not.toBeChecked();
    expect(cb2).not.toBeChecked();
    expect(cb3).not.toBeChecked();
    expect(screen.queryByRole('toolbar', { name: '批量操作' })).not.toBeInTheDocument();

    // Select item 1, invert to select 2 & 3, then batch delete
    await user.click(cb1);
    await user.click(screen.getByRole('button', { name: '反选' }));
    expect(screen.getByText('已选 2 项')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '删除' }));
    await user.click(screen.getByRole('button', { name: '确认删除' }));

    await waitFor(() => {
      expect(batchDeletedIds).toEqual(['repo1#problem-2', 'repo1#problem-3']);
    });
    await waitFor(() => {
      expect(screen.queryByText('任务二')).not.toBeInTheDocument();
      expect(screen.queryByText('任务三')).not.toBeInTheDocument();
    });
    expect(screen.getByText('任务一')).toBeInTheDocument();

    // Single delete remaining item 1
    await user.click(screen.getByRole('button', { name: '更多操作 P-1 任务一' }));
    await user.click(screen.getByRole('menuitem', { name: '删除…' }));
    await user.click(screen.getByRole('button', { name: '确认删除' }));

    await waitFor(() => {
      expect(singleDeletedUrls).toContain('/api/v1/work-items/repo1%23problem-1');
    });
    await waitFor(() => {
      expect(screen.queryByText('任务一')).not.toBeInTheDocument();
    });

    vi.unstubAllGlobals();
  });

  it('filters by view tab and controls the scheduler in DashboardPage', async () => {
    const user = userEvent.setup();
    let pausedAllCalled = false;

    const items: WorkItem[] = [
      {
        id: 'repo1#1',
        source_kind: 'github_issue',
        repo_id: 'repo1',
        external_number: 1,
        title: 'Blocked item',
        body: '',
        author: 'octocat',
        assignees: [],
        labels: [],
        html_url: '',
        source_state: 'open',
        source_updated_at: '2026-12-28T00:00:00Z',
        status: 'paused_for_decision',
        current_stage: 'analysis',
        overall_progress: 30,
        status_summary: '等待决策',
        open_blocker_count: 1,
        fix_loop_count: 0,
        total_input_tokens: 0,
        total_output_tokens: 0,
        total_cost_usd: 0.05,
        created_at: '2026-12-28T00:00:00Z',
        updated_at: '2026-12-28T00:00:00Z',
      },
      {
        id: 'repo1#2',
        source_kind: 'github_issue',
        repo_id: 'repo1',
        external_number: 2,
        title: 'Running item',
        body: '',
        author: 'octocat',
        assignees: [],
        labels: [],
        html_url: '',
        source_state: 'open',
        source_updated_at: '2026-12-28T00:00:00Z',
        status: 'implementing',
        current_stage: 'implement',
        overall_progress: 60,
        status_summary: '正在编码',
        open_blocker_count: 0,
        fix_loop_count: 0,
        total_input_tokens: 0,
        total_output_tokens: 0,
        total_cost_usd: 0.12,
        created_at: '2026-12-28T00:00:00Z',
        updated_at: '2026-12-28T00:00:00Z',
      },
    ];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/work-items/pause-all') && init?.method === 'POST') {
        pausedAllCalled = true;
        return new Response(
          JSON.stringify({
            affected_ids: ['repo1#2'],
            skipped_decision_ids: ['repo1#1'],
            scheduler_paused: true,
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/work-items')) {
        return new Response(
          JSON.stringify({ work_items: items, scheduler_paused: pausedAllCalled }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({ repositories: [] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter>
            <DashboardPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText('Blocked item')).toBeInTheDocument();
      expect(screen.getByText('Running item')).toBeInTheDocument();
    });

    // The attention tab filters out the running item
    await user.click(screen.getByRole('tab', { name: /待处理/ }));
    expect(screen.getByText('Blocked item')).toBeInTheDocument();
    expect(screen.queryByText('Running item')).not.toBeInTheDocument();

    // Back to all
    await user.click(screen.getByRole('tab', { name: /全部/ }));
    expect(screen.getByText('Running item')).toBeInTheDocument();

    // Open scheduler control dropdown & trigger pause-all via confirmation dialog
    await user.click(screen.getByRole('button', { name: /调度控制/ }));
    await user.click(screen.getByRole('menuitem', { name: '全部暂停…' }));
    const pauseDialog = within(
      await screen.findByRole('dialog', { name: '暂停调度和 1 项任务？' }),
    );
    expect(pausedAllCalled).toBe(false);
    await user.click(pauseDialog.getByRole('button', { name: '全部暂停' }));
    await waitFor(() => {
      expect(pausedAllCalled).toBe(true);
    });

    vi.unstubAllGlobals();
  });

  it('truncates long titles and summaries in the DashboardPage list', async () => {
    const longTitle = `这是一个超长的任务标题_${'very_long_segment_'.repeat(16)}`;
    const longSummary = `[合入校验] 已自动无冲突合并多个主仓重叠文件（${'crates/flowbench-orchestrator/src/lib.rs, '.repeat(12)}）并完成清理`;
    const longBranch = `flowbench/problem-99-${'feature-branch-segment-'.repeat(8)}`;
    const longCmd = `cd '/tmp/${'nested/'.repeat(20)}worktree' && claude --resume 'session-id-1234567890'`;

    const longItems: WorkItem[] = [
      {
        id: 'repo1#problem-99',
        source_kind: 'problem',
        repo_id: 'repo1',
        external_number: 99,
        title: longTitle,
        body: 'Body',
        author: 'local',
        assignees: [],
        labels: ['bug'],
        html_url: '',
        source_state: 'open',
        source_updated_at: '2026-12-29T00:00:00Z',
        status: 'implementing',
        current_stage: 'implement',
        overall_progress: 65,
        status_summary: longSummary,
        open_blocker_count: 0,
        branch_name: longBranch,
        fix_loop_count: 0,
        latest_agent: 'claude',
        latest_session_id: 'session-id-1234567890',
        latest_resume_command: longCmd,
        total_input_tokens: 100,
        total_output_tokens: 50,
        total_cost_usd: 0.123,
        created_at: '2026-12-29T00:00:00Z',
        updated_at: '2026-12-29T00:00:00Z',
      },
      {
        id: 'repo1#100',
        source_kind: 'github_issue',
        repo_id: 'repo1',
        external_number: 100,
        title: `卡点_${longTitle}`,
        body: 'Body',
        author: 'octocat',
        assignees: [],
        labels: [],
        html_url: 'https://github.com/octocat/demo/issues/100',
        source_state: 'open',
        source_updated_at: '2026-12-29T00:00:00Z',
        status: 'paused_for_decision',
        current_stage: 'analysis',
        overall_progress: 25,
        status_summary: longSummary,
        open_blocker_count: 2,
        fix_loop_count: 0,
        latest_agent: 'agy',
        total_input_tokens: 0,
        total_output_tokens: 0,
        total_cost_usd: 0.01,
        created_at: '2026-12-29T00:00:00Z',
        updated_at: '2026-12-29T00:00:00Z',
      },
    ];

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/api/v1/work-items')) {
        return new Response(JSON.stringify({ work_items: longItems, scheduler_paused: false }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      return new Response(JSON.stringify({ repositories: [] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter>
            <DashboardPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const titleLink = await screen.findByRole('link', { name: longTitle });
    expect(titleLink).toHaveAttribute('title', longTitle);
    expect(titleLink.className).toContain('truncate');
    expect(titleLink.parentElement!.className).toContain('min-w-0');

    for (const id of ['repo1#problem-99', 'repo1#100']) {
      const summary = within(screen.getByTestId(`task-row-${id}`)).getByText(longSummary);
      expect(summary).toHaveAttribute('title', longSummary);
      expect(summary.className).toContain('truncate');
      expect(summary.className).toContain('min-w-0');
      expect(summary.parentElement!.className).toContain('min-w-0');
    }

    vi.unstubAllGlobals();
  });

  it('lists waiting_external items as shelved in DashboardPage and takes the reply they wait for', async () => {
    const user = userEvent.setup();
    const waitingItem: WorkItem = {
      id: 'repo1#18',
      source_kind: 'github_issue',
      repo_id: 'repo1',
      external_number: 18,
      title: '导出任务超时确认',
      body: 'Body',
      author: 'qa',
      assignees: [],
      labels: ['bug'],
      html_url: 'https://github.com/octocat/demo/issues/18',
      source_state: 'open',
      source_updated_at: '2026-12-29T06:00:00Z',
      status: 'waiting_external',
      current_stage: 'analysis',
      waiting_external_since: '2026-12-29T06:05:00Z',
      waiting_external_note: '等待 QA 用最新包复测',
      waiting_external_baseline_updated_at: '2026-12-29T06:00:00Z',
      overall_progress: 25,
      status_summary: '已挂起等待外部回复：等待 QA 用最新包复测',
      open_blocker_count: 0,
      fix_loop_count: 0,
      total_input_tokens: 100,
      total_output_tokens: 50,
      total_cost_usd: 0.05,
      created_at: '2026-12-29T00:00:00Z',
      updated_at: '2026-12-29T06:05:00Z',
    };

    const replies: unknown[] = [];
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes('/api/v1/work-items/repo1%2318')) {
        if (url.endsWith('/retry')) replies.push(JSON.parse(String(init?.body)));
        const detail = {
          work_item: waitingItem,
          repository: null,
          stage_runs: [],
          blockers: [
            {
              ...SAMPLE_BLOCKER,
              status: 'resolved',
              selected_option_id: SAMPLE_BLOCKER.options[0]!.id,
              options: [
                {
                  ...SAMPLE_BLOCKER.options[0]!,
                  external_assist: {
                    party: 'QA 团队',
                    request: '用最新包复测导出',
                    evidence: '旧包导出超时',
                    done_when: '给出复测结论',
                  },
                },
              ],
            },
          ],
          checkpoints: [],
        };
        return new Response(JSON.stringify(url.endsWith('/retry') ? waitingItem : detail), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/work-items')) {
        return new Response(JSON.stringify({ work_items: [waitingItem], scheduler_paused: false }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      return new Response(JSON.stringify({ repositories: [] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter>
            <DashboardPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    expect(await screen.findByText('等待回复')).toBeInTheDocument();
    await user.click(screen.getByRole('tab', { name: /待处理/ }));
    expect(screen.queryByText('导出任务超时确认')).not.toBeInTheDocument();
    await user.click(screen.getByRole('tab', { name: '进行中' }));
    expect(screen.queryByText('导出任务超时确认')).not.toBeInTheDocument();
    await user.click(screen.getByRole('tab', { name: '已搁置 1' }));
    // Nothing resumes the task without passing the place for the reply.
    await user.click(screen.getByRole('button', { name: '更多操作 #18 导出任务超时确认' }));
    expect(screen.queryByRole('menuitem', { name: '恢复' })).not.toBeInTheDocument();
    await user.keyboard('{Escape}');

    await user.click(screen.getByRole('button', { name: '填写答复 #18 导出任务超时确认' }));
    const dialog = within(screen.getByRole('dialog', { name: '填写答复' }));
    expect(dialog.getByText('正在等待：等待 QA 用最新包复测')).toBeInTheDocument();
    expect(await dialog.findByText('QA 团队')).toBeInTheDocument();
    expect(dialog.getByText(/用最新包复测导出/)).toBeInTheDocument();
    expect(dialog.getByRole('button', { name: '直接恢复' })).toBeEnabled();
    await user.type(dialog.getByLabelText('补充外部回复信息'), '新包已正常');
    await user.click(dialog.getByRole('button', { name: '带上答复并恢复' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
    expect(replies).toEqual([{ feedback: '新包已正常' }]);

    vi.unstubAllGlobals();
  });

  it('hands a shelved task over from the list and moves it to the finished ones', async () => {
    const user = userEvent.setup();
    let status = 'external_handling';
    const item = () => ({
      id: 'repo1#problem-273',
      source_kind: 'problem',
      repo_id: 'repo1',
      external_number: 273,
      title: '后台发布未区分展示端',
      body: '新建帖子时不能选择展示端',
      author: 'local',
      assignees: [],
      labels: [],
      html_url: '',
      source_state: 'open',
      source_updated_at: '2026-12-29T06:00:00Z',
      status,
      current_stage: 'analysis',
      overall_progress: 25,
      status_summary: '本仓库无需改动，需由「社区后台团队」处理',
      open_blocker_count: 0,
      fix_loop_count: 0,
      total_input_tokens: 0,
      total_output_tokens: 0,
      total_cost_usd: 0,
      created_at: '2026-12-29T00:00:00Z',
      updated_at: '2026-12-29T06:05:00Z',
    });
    const json = (body: unknown) =>
      new Response(JSON.stringify(body), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/work-items/repo1%23problem-273/complete-handover')) {
        expect(init?.method).toBe('POST');
        status = 'handed_over';
        return json(item());
      }
      if (url.endsWith('/work-items/repo1%23problem-273')) {
        return json({
          work_item: item(),
          repository: null,
          stage_runs: [
            {
              id: 'run-1',
              stage: 'analysis',
              status: 'succeeded',
              handoff_json: {
                decision: 'out_of_scope',
                summary: '发布页属于社区后台，本仓库没有相关代码',
                external_handling: {
                  party: '社区后台团队',
                  request: '发布页增加展示端选择',
                  evidence: '发布页没有展示端选项',
                  done_when: '发布时可以选择展示端',
                },
              },
            },
          ],
          blockers: [],
          checkpoints: [],
        });
      }
      if (url.includes('/work-items')) return json({ work_items: [item()], scheduler_paused: false });
      return json({ repositories: [] });
    });
    vi.stubGlobal('fetch', fetchMock);

    render(
      <QueryClientProvider
        client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
      >
        <ToastProvider>
          <MemoryRouter>
            <DashboardPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    await user.click(await screen.findByRole('tab', { name: '已搁置 1' }));
    await user.click(screen.getByRole('button', { name: '转交 P-273 后台发布未区分展示端' }));
    const dialog = within(screen.getByRole('dialog', { name: '转交任务' }));
    expect(dialog.getByText('新建帖子时不能选择展示端')).toBeInTheDocument();
    expect(await dialog.findByText('发布页属于社区后台，本仓库没有相关代码')).toBeInTheDocument();
    expect(dialog.getByText('社区后台团队')).toBeInTheDocument();
    const message = dialog.getByText(/发布页增加展示端选择/).textContent;
    await user.click(dialog.getByRole('button', { name: '复制转交内容' }));
    expect(await navigator.clipboard.readText()).toBe(message);

    await user.click(dialog.getByRole('button', { name: '完成转交' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
    await user.click(await screen.findByRole('tab', { name: '已结束 1' }));
    expect(screen.getByText('已转交')).toBeInTheDocument();
    expect(
      screen.getByRole('button', { name: '归档 P-273 后台发布未区分展示端' }),
    ).toBeInTheDocument();

    vi.unstubAllGlobals();
  });

  it('shows 删除中... spinner and disables delete modal buttons while deletion is pending', async () => {
    const user = userEvent.setup();
    let resolveDelete: (() => void) | null = null;
    const item: WorkItem = {
      id: 'repo1#53',
      source_kind: 'github_issue',
      repo_id: 'repo1',
      external_number: 53,
      title: '待删除任务',
      body: 'body',
      author: 'octocat',
      assignees: [],
      labels: [],
      html_url: 'https://github.com/octocat/demo/issues/53',
      source_state: 'open',
      source_updated_at: '2026-12-29T07:00:00Z',
      status: 'paused_for_decision',
      current_stage: 'analysis',
      overall_progress: 25,
      status_summary: '待决策',
      open_blocker_count: 1,
      fix_loop_count: 0,
      total_input_tokens: 0,
      total_output_tokens: 0,
      total_cost_usd: 0,
      created_at: '2026-12-29T07:00:00Z',
      updated_at: '2026-12-29T07:00:00Z',
    };

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (init?.method === 'DELETE' && url.includes('/api/v1/work-items/repo1%2353')) {
        await new Promise<void>((resolve) => {
          resolveDelete = resolve;
        });
        return new Response(JSON.stringify({ deleted: true, id: 'repo1#53' }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/work-items')) {
        return new Response(JSON.stringify({ work_items: [item], scheduler_paused: false }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      return new Response(JSON.stringify({ repositories: [] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter>
            <DashboardPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    await user.click(await screen.findByRole('button', { name: '更多操作 #53 待删除任务' }));
    await user.click(screen.getByRole('menuitem', { name: '删除…' }));
    const dialog = await screen.findByRole('dialog');
    const confirmBtn = within(dialog).getByRole('button', { name: '确认删除' });
    await user.click(confirmBtn);

    const pendingBtn = await within(dialog).findByRole('button', { name: '删除中...' });
    expect(pendingBtn).toBeDisabled();
    expect(within(dialog).getByRole('button', { name: '取消' })).toBeDisabled();

    resolveDelete!();
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });

    vi.unstubAllGlobals();
  });

  it('archives completed tasks into the archived view and supports unarchive', async () => {
    resetEventStreamHub();
    const user = userEvent.setup();
    const makeItem = (
      num: number,
      title: string,
      status: WorkItem['status'],
      archivedAt: string | null = null,
    ): WorkItem => ({
      id: `repo1#${num}`,
      source_kind: 'github_issue',
      repo_id: 'repo1',
      external_number: num,
      title,
      body: `Body ${num}`,
      author: 'octocat',
      assignees: [],
      labels: [],
      html_url: `https://github.com/octocat/demo/issues/${num}`,
      source_state: 'open',
      source_updated_at: '2026-12-29T00:00:00Z',
      status,
      archived_at: archivedAt,
      overall_progress: status === 'completed' || status === 'delivered' ? 100 : 50,
      status_summary:
        status === 'completed'
          ? '已合入默认分支'
          : status === 'delivered'
            ? '已交付 PR'
            : '正在编码实现',
      open_blocker_count: 0,
      fix_loop_count: 0,
      total_input_tokens: 100,
      total_output_tokens: 50,
      total_cost_usd: 0.12,
      created_at: '2026-12-29T00:00:00Z',
      updated_at: '2026-12-29T00:00:00Z',
    });

    let allItems: WorkItem[] = [
      makeItem(11, '已完成任务 A', 'completed'),
      makeItem(12, '已交付任务 B', 'delivered'),
      makeItem(13, '编码中任务 C', 'implementing'),
      makeItem(14, '待审批任务 D', 'awaiting_approval'),
      makeItem(15, '已完成任务 E', 'completed'),
    ];
    let batchArchivedPayload: string[] | null = null;
    let batchUnarchivedPayload: string[] | null = null;

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/work-items/batch-archive') && init?.method === 'POST') {
        const body = JSON.parse(String(init.body)) as { ids: string[] };
        batchArchivedPayload = body.ids;
        const archivedIds: string[] = [];
        allItems = allItems.map((i) => {
          if (body.ids.includes(i.id) && (i.status === 'completed' || i.status === 'delivered')) {
            archivedIds.push(i.id);
            return { ...i, archived_at: '2026-12-29T08:00:00Z' };
          }
          return i;
        });
        return new Response(
          JSON.stringify({ archived_ids: archivedIds, skipped_ids: [], not_found_ids: [] }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/work-items/batch-unarchive') && init?.method === 'POST') {
        const body = JSON.parse(String(init.body)) as { ids: string[] };
        batchUnarchivedPayload = body.ids;
        const unarchivedIds: string[] = [];
        allItems = allItems.map((i) => {
          if (body.ids.includes(i.id) && i.archived_at) {
            unarchivedIds.push(i.id);
            return { ...i, archived_at: null };
          }
          return i;
        });
        return new Response(
          JSON.stringify({ unarchived_ids: unarchivedIds, skipped_ids: [], not_found_ids: [] }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/work-items/') && url.endsWith('/archive') && init?.method === 'POST') {
        const id = decodeURIComponent(
          url.split('/api/v1/work-items/')[1].replace('/archive', ''),
        );
        allItems = allItems.map((i) =>
          i.id === id ? { ...i, archived_at: '2026-12-29T08:00:00Z' } : i,
        );
        const updated = allItems.find((i) => i.id === id)!;
        return new Response(JSON.stringify(updated), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/work-items/') && url.endsWith('/unarchive') && init?.method === 'POST') {
        const id = decodeURIComponent(
          url.split('/api/v1/work-items/')[1].replace('/unarchive', ''),
        );
        allItems = allItems.map((i) => (i.id === id ? { ...i, archived_at: null } : i));
        const updated = allItems.find((i) => i.id === id)!;
        return new Response(JSON.stringify(updated), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/work-items?archived=only')) {
        const archived = allItems.filter((i) => Boolean(i.archived_at));
        return new Response(
          JSON.stringify({
            work_items: archived,
            archived_count: archived.length,
            scheduler_paused: false,
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/work-items')) {
        const active = allItems.filter((i) => !i.archived_at);
        const archivedCount = allItems.filter((i) => Boolean(i.archived_at)).length;
        return new Response(
          JSON.stringify({
            work_items: active,
            archived_count: archivedCount,
            scheduler_paused: false,
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/health')) {
        const active = allItems.filter((i) => !i.archived_at);
        const archivedCount = allItems.filter((i) => Boolean(i.archived_at)).length;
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
              total: active.length,
              archived: archivedCount,
              running: 1,
              paused_for_decision: 0,
              paused_by_user: 0,
              awaiting_approval: 1,
              unread_notifications: 0,
            },
            timestamp: '2026-12-29T08:00:00Z',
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
      if (url.includes('/api/v1/repos')) {
        return new Response(
          JSON.stringify({
            repositories: [
              {
                id: 'repo1',
                owner: 'octocat',
                name: 'demo',
                github_url: 'https://github.com/octocat/demo',
                local_repo_path: '/tmp/demo',
                default_branch: 'main',
                enabled: true,
                poll_interval_secs: 60,
                issue_filter_query: '',
                initial_sync_mode: 'new_only',
                delivery_policy: {
                  auto_push: false,
                  auto_draft_pr: false,
                  auto_comment_analysis: false,
                },
                created_at: '2026-12-29T00:00:00Z',
                updated_at: '2026-12-29T00:00:00Z',
              },
            ],
          }),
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
                <Route path="/" element={<DashboardPage />} />
              </Routes>
            </Layout>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    // 1. Only completed and delivered items display the Archive button
    await screen.findByText('已完成任务 A');
    expect(screen.getByRole('button', { name: '归档 #11 已完成任务 A' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: '归档 #12 已交付任务 B' })).toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: '归档 #13 编码中任务 C' }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: '归档 #14 待审批任务 D' }),
    ).not.toBeInTheDocument();

    // 2. Clicking Archive on item #11 moves it out of the console list
    await user.click(screen.getByRole('button', { name: '归档 #11 已完成任务 A' }));
    await waitFor(() => {
      expect(screen.queryByText('已完成任务 A')).not.toBeInTheDocument();
    });
    expect(await screen.findByRole('tab', { name: '已归档 1' })).toBeInTheDocument();

    // 3. Batch selection with mixed items only offers batch archive for archivable ones (#12, #15)
    await user.click(screen.getByLabelText('选择任务 #12 已交付任务 B'));
    await user.click(screen.getByLabelText('选择任务 #13 编码中任务 C'));
    await user.click(screen.getByLabelText('选择任务 #15 已完成任务 E'));
    await user.click(screen.getByRole('button', { name: '归档其中 2 项' }));
    await waitFor(() => {
      expect(batchArchivedPayload).toEqual(['repo1#12', 'repo1#15']);
    });
    await waitFor(() => {
      expect(screen.queryByText('已交付任务 B')).not.toBeInTheDocument();
    });
    expect(screen.getByText('编码中任务 C')).toBeInTheDocument();

    // 4. The archived tab lists every archived item
    await user.click(await screen.findByRole('tab', { name: '已归档 3' }));
    expect(await screen.findByText('已完成任务 A')).toBeInTheDocument();
    expect(screen.getByText('已交付任务 B')).toBeInTheDocument();
    expect(screen.queryByText('编码中任务 C')).not.toBeInTheDocument();

    // 5. Search archived items by status
    await user.type(screen.getByLabelText('筛选任务'), '已交付');
    expect(screen.getByText('已交付任务 B')).toBeInTheDocument();
    expect(screen.queryByText('已完成任务 A')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '清除搜索' }));

    // 6. Single unarchive item #11
    await user.click(screen.getByRole('button', { name: '取消归档 #11 已完成任务 A' }));
    await waitFor(() => {
      expect(screen.queryByText('已完成任务 A')).not.toBeInTheDocument();
    });

    // 7. Batch unarchive the remaining items #12 and #15
    await user.click(screen.getByLabelText('选择任务 #12 已交付任务 B'));
    await user.click(screen.getByRole('button', { name: '全选' }));
    await user.click(screen.getByRole('button', { name: '取消归档' }));
    await waitFor(() => {
      expect(batchUnarchivedPayload).toEqual(['repo1#12', 'repo1#15']);
    });
    await waitFor(() => {
      expect(screen.getByText('还没有归档任务')).toBeInTheDocument();
    });

    vi.unstubAllGlobals();
  });

  it('filters done tab items by status (completed, delivered, cancelled) with URL sync and search/pagination integration', async () => {
    const user = userEvent.setup();
    vi.stubGlobal('scrollTo', vi.fn());

    const makeItem = (
      num: number,
      title: string,
      status: WorkItem['status'],
    ): WorkItem => ({
      id: `repo1#${num}`,
      source_kind: 'github_issue',
      repo_id: 'repo1',
      external_number: num,
      title,
      body: `Body ${num}`,
      author: 'octocat',
      assignees: [],
      labels: [],
      html_url: `https://github.com/octocat/demo/issues/${num}`,
      source_state: 'open',
      source_updated_at: '2026-12-29T00:00:00Z',
      status,
      overall_progress: status === 'cancelled' ? 20 : 100,
      status_summary: '',
      open_blocker_count: 0,
      fix_loop_count: 0,
      total_input_tokens: 0,
      total_output_tokens: 0,
      total_cost_usd: 0,
      created_at: '2026-12-29T00:00:00Z',
      updated_at: '2026-12-29T00:00:00Z',
    });

    let items: WorkItem[] = [
      makeItem(1, '编码中任务', 'implementing'),
      ...Array.from({ length: 11 }, (_, i) => makeItem(10 + i, `已完成任务 ${i + 1}`, 'completed')),
      makeItem(30, '已交付 PR 任务', 'delivered'),
      makeItem(40, '已取消任务 A', 'cancelled'),
      makeItem(41, '已取消任务 B', 'cancelled'),
    ];
    let batchDeletedIds: string[] | null = null;

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/work-items/batch-delete') && init?.method === 'POST') {
        const body = JSON.parse(String(init.body)) as { ids: string[] };
        batchDeletedIds = body.ids;
        items = items.filter((i) => !body.ids.includes(i.id));
        return new Response(
          JSON.stringify({ deleted_ids: body.ids, not_found_ids: [] }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/work-items')) {
        return new Response(
          JSON.stringify({ work_items: items, archived_count: 0, scheduler_paused: false }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({ repositories: [] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter initialEntries={['/?view=done&status=cancelled']}>
            <DashboardPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    // 1. Direct navigation with ?view=done&status=cancelled restores the cancelled filter
    expect(await screen.findByText('已取消任务 A')).toBeInTheDocument();
    expect(screen.getByText('已取消任务 B')).toBeInTheDocument();
    expect(screen.queryByText('已完成任务 1')).not.toBeInTheDocument();
    expect(screen.queryByText('已交付 PR 任务')).not.toBeInTheDocument();
    expect(screen.queryByText('编码中任务')).not.toBeInTheDocument();

    const statusSelect = screen.getByLabelText('任务状态');
    expect(statusSelect).toHaveValue('cancelled');
    expect(within(statusSelect).getAllByRole('option').map((option) => option.textContent)).toEqual([
      '全部状态',
      '已完成 11',
      '已交付 1',
      '已转交',
      '已取消 2',
    ]);

    // 2. Search combines with the active status filter and offers reset actions when empty
    const searchInput = screen.getByLabelText('筛选任务');
    await user.type(searchInput, 'PR');
    expect(screen.getByText('没有匹配“PR”的已取消任务')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '查看全部已结束' }));
    expect(screen.getByText('已交付 PR 任务')).toBeInTheDocument();
    expect(statusSelect).toHaveValue('');
    await user.click(screen.getByRole('button', { name: '清除搜索' }));

    // 3. Switch to 已完成, paginate to page 2 (10 per page), then switching status resets to page 1
    await user.selectOptions(statusSelect, 'completed');
    expect(screen.getByText('已完成任务 1')).toBeInTheDocument();
    expect(screen.queryByText('已取消任务 A')).not.toBeInTheDocument();
    await user.selectOptions(screen.getByLabelText('每页条数'), '10');
    await user.click(screen.getByLabelText('下一页'));
    expect(screen.getByText('已完成任务 11')).toBeInTheDocument();
    expect(screen.queryByText('已完成任务 1')).not.toBeInTheDocument();

    // Selecting an item then switching status filter clears selection and resets page to 1
    await user.click(screen.getByLabelText('选择任务 #20 已完成任务 11'));
    expect(screen.getByRole('toolbar', { name: '批量操作' })).toBeInTheDocument();
    await user.selectOptions(statusSelect, 'cancelled');
    expect(screen.queryByRole('toolbar', { name: '批量操作' })).not.toBeInTheDocument();
    expect(screen.getByText('已取消任务 A')).toBeInTheDocument();
    expect(screen.getByText('已取消任务 B')).toBeInTheDocument();

    // 4. Batch delete all filtered cancelled items and verify empty state for that status
    await user.click(screen.getByLabelText('选择任务 #40 已取消任务 A'));
    await user.click(screen.getByRole('button', { name: '全选' }));
    await user.click(screen.getByRole('button', { name: '删除' }));
    await user.click(screen.getByRole('button', { name: '确认删除' }));
    await waitFor(() => {
      expect(batchDeletedIds).toEqual(['repo1#40', 'repo1#41']);
    });
    expect(await screen.findByText('没有已取消的任务')).toBeInTheDocument();
    expect(statusSelect).toHaveValue('cancelled');

    // 5. Clicking 查看全部已结束 recovers all remaining ended items
    await user.click(screen.getByRole('button', { name: '查看全部已结束' }));
    expect(screen.getByText('已完成任务 1')).toBeInTheDocument();

    // 6. Leaving 已结束 tab resets the status filter
    await user.selectOptions(statusSelect, 'delivered');
    expect(screen.getByText('已交付 PR 任务')).toBeInTheDocument();
    expect(screen.queryByText('已完成任务 1')).not.toBeInTheDocument();

    await user.click(screen.getByRole('tab', { name: '进行中 1' }));
    expect(screen.getByLabelText('任务状态')).toHaveValue('');
    expect(screen.getByText('编码中任务')).toBeInTheDocument();

    await user.click(screen.getByRole('tab', { name: '已结束 12' }));
    expect(screen.getByLabelText('任务状态')).toHaveValue('');
    expect(screen.getByText('已完成任务 1')).toBeInTheDocument();

    vi.unstubAllGlobals();
  });
});
