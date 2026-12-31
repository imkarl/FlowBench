import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { ToastProvider } from '../../src/components/ToastProvider';
import { SAMPLE_BLOCKER } from '../fixtures/workbench';
import { resetEventStreamHub } from '../helpers/eventStream';
import { WorkItemDetailPage } from '../../src/pages/WorkItemDetailPage';

describe('WorkItemDetailPage', () => {
  it('renders problem work items cleanly in WorkItemDetailPage without GitHub issue controls', async () => {
    const user = userEvent.setup();
    const problemDetail = {
      work_item: {
        id: 'repo1#problem-1',
        source_kind: 'problem',
        repo_id: 'repo1',
        external_number: 1,
        title: '修复本地缓存失效',
        body: '详细问题描述正文',
        author: 'local',
        assignees: [],
        labels: ['bug'],
        html_url: '',
        source_state: 'open',
        source_updated_at: '2026-12-28T00:00:00Z',
        status: 'awaiting_approval',
        current_stage: 'deliver',
        overall_progress: 100,
        status_summary: '等待审批',
        open_blocker_count: 0,
        worktree_path: '/tmp/wt/problem-1',
        branch_name: 'flowbench/problem-1-fix-cache',
        fix_loop_count: 0,
        total_input_tokens: 100,
        total_output_tokens: 50,
        total_cost_usd: 0.01,
        created_at: '2026-12-28T00:00:00Z',
        updated_at: '2026-12-28T00:00:00Z',
      },
      repository: {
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
      stage_runs: [],
      blockers: [],
      checkpoints: [],
    };

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/diff')) {
        return new Response(
          JSON.stringify({
            branch_name: 'flowbench/problem-1-fix-cache',
            base_commit_sha: 'abc',
            head_commit_sha: 'def',
            diff_text: '',
            files: [],
            total_additions: 0,
            total_deletions: 0,
            untracked_files: [],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify(problemDetail), {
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
          <MemoryRouter initialEntries={['/work-items/repo1%23problem-1']}>
            <Routes>
              <Route path="/" element={<div>工作台首页</div>} />
              <Route path="/work-items/:id" element={<WorkItemDetailPage />} />
            </Routes>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    expect(await screen.findByRole('heading', { name: '修复本地缓存失效' })).toBeInTheDocument();
    expect(screen.getByText('问题描述 P-1')).toBeInTheDocument();
    // The original text and the delivery actions are visible without opening anything
    expect(
      within(screen.getByRole('region', { name: '问题描述' })).getByText('详细问题描述正文'),
    ).toBeInTheDocument();
    expect(screen.queryByRole('radio', { name: '回复 Issue' })).not.toBeInTheDocument();
    await user.click(screen.getByRole('radio', { name: '创建 Pull Request' }));
    expect(screen.getByLabelText('PR 标题')).toHaveValue('fix: 修复本地缓存失效');
    const prBodyTextarea = screen.getByLabelText('PR 正文') as HTMLTextAreaElement;
    expect(prBodyTextarea.value).toContain('详细问题描述正文');
    expect(prBodyTextarea.value).not.toContain('Closes #1');

    // Single delete from WorkItemDetailPage
    await user.click(screen.getByRole('button', { name: '更多操作' }));
    expect(screen.queryByRole('menuitem', { name: /GitHub/ })).not.toBeInTheDocument();
    await user.click(screen.getByRole('menuitem', { name: '删除…' }));
    await user.click(screen.getByRole('button', { name: '确认删除' }));
    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        '/api/v1/work-items/repo1%23problem-1',
        expect.objectContaining({ method: 'DELETE' }),
      );
    });

    vi.unstubAllGlobals();
  });

  it.each([
    ['paused_for_decision', 'open', '选择此方案时需要'],
    ['waiting_external', 'resolved', '已选方案'],
  ])('shows who has to help and what to send them while %s', async (status, blocker, picked) => {
    const user = userEvent.setup();
    const [option] = SAMPLE_BLOCKER.options;
    const detail = {
      work_item: {
        id: 'repo1#problem-2',
        source_kind: 'problem',
        repo_id: 'repo1',
        external_number: 2,
        title: '官方帖被过滤',
        body: '正文',
        author: 'local',
        assignees: [],
        labels: [],
        html_url: '',
        source_state: 'open',
        source_updated_at: '2026-12-28T00:00:00Z',
        status,
        waiting_external_note: '社区后端：官方帖缺少 Mac 归属',
        current_stage: 'analysis',
        overall_progress: 25,
        status_summary: '已挂起等待外部协助',
        open_blocker_count: 0,
        fix_loop_count: 0,
        total_input_tokens: 0,
        total_output_tokens: 0,
        total_cost_usd: 0,
        created_at: '2026-12-28T00:00:00Z',
        updated_at: '2026-12-28T00:00:00Z',
      },
      repository: null,
      stage_runs: [],
      blockers: [
        {
          ...SAMPLE_BLOCKER,
          status: blocker,
          selected_option_id: blocker === 'resolved' ? option!.id : null,
          options: [
            {
              ...option!,
              external_assist: {
                party: '社区后端',
                request: '给官方帖补齐 Mac 归属',
                evidence: '接口返回空列表',
                done_when: '筛选 Mac 时能返回官方帖',
              },
            },
          ],
        },
      ],
      checkpoints: [],
    };
    vi.stubGlobal(
      'fetch',
      vi.fn(
        async () =>
          new Response(JSON.stringify(detail), {
            status: 200,
            headers: { 'Content-Type': 'application/json' },
          }),
      ),
    );
    vi.stubGlobal(
      'EventSource',
      class {
        addEventListener() {}
        close() {}
      },
    );

    render(
      <QueryClientProvider
        client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
      >
        <ToastProvider>
          <MemoryRouter initialEntries={['/work-items/repo1%23problem-2']}>
            <Routes>
              <Route path="/work-items/:id" element={<WorkItemDetailPage />} />
            </Routes>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const card = within(await screen.findByRole('region', { name: '外部协助' }));
    expect(card.getByText('社区后端')).toBeInTheDocument();
    expect(card.getByText(`${picked}：${option!.label}`)).toBeInTheDocument();
    const message = card.getByText(/给官方帖补齐 Mac 归属/).textContent;
    expect(message).toContain('筛选 Mac 时能返回官方帖');
    // What is copied is what is shown.
    await user.click(card.getByRole('button', { name: '复制发给协助方的内容' }));
    expect(await navigator.clipboard.readText()).toBe(message);

    vi.unstubAllGlobals();
  });

  it('shows why and to whom a task has to be handed over', async () => {
    const detail = {
      work_item: {
        id: 'repo1#problem-3',
        source_kind: 'problem',
        repo_id: 'repo1',
        external_number: 3,
        title: '后台发布未区分展示端',
        body: '正文',
        author: 'local',
        assignees: [],
        labels: [],
        html_url: '',
        source_state: 'open',
        source_updated_at: '2026-12-28T00:00:00Z',
        status: 'external_handling',
        current_stage: 'analysis',
        overall_progress: 20,
        status_summary: '本仓库无需改动，需由「社区后台团队」处理',
        open_blocker_count: 0,
        fix_loop_count: 0,
        total_input_tokens: 0,
        total_output_tokens: 0,
        total_cost_usd: 0,
        created_at: '2026-12-28T00:00:00Z',
        updated_at: '2026-12-28T00:00:00Z',
      },
      repository: null,
      stage_runs: [
        {
          id: 'run-1',
          work_item_id: 'repo1#problem-3',
          stage: 'analysis',
          attempt: 1,
          agent_kind: 'claude',
          status: 'succeeded',
          stage_progress: 100,
          current_step: '',
          input_tokens: 0,
          output_tokens: 0,
          cost_usd: 0,
          artifact_dir: '',
          started_at: '2026-12-28T00:00:00Z',
          handoff_json: {
            decision: 'out_of_scope',
            summary: '问题在社区后台',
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
    };
    vi.stubGlobal(
      'fetch',
      vi.fn(
        async () =>
          new Response(JSON.stringify(detail), {
            status: 200,
            headers: { 'Content-Type': 'application/json' },
          }),
      ),
    );
    vi.stubGlobal(
      'EventSource',
      class {
        addEventListener() {}
        close() {}
      },
    );
    render(
      <QueryClientProvider
        client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
      >
        <ToastProvider>
          <MemoryRouter initialEntries={['/work-items/repo1%23problem-3']}>
            <Routes>
              <Route path="/work-items/:id" element={<WorkItemDetailPage />} />
            </Routes>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const card = within(await screen.findByRole('region', { name: '需外部处理' }));
    expect(card.getByText('社区后台团队')).toBeInTheDocument();
    expect(card.getByText('问题在社区后台')).toBeInTheDocument();
    expect(card.getByText(/发布页增加展示端选择/)).toHaveTextContent('后台发布未区分展示端');
    // Not finished yet, so it cannot be put away; processing it here after all stays possible.
    const user = userEvent.setup();
    await user.click(screen.getByRole('button', { name: '更多操作' }));
    expect(screen.getByRole('menuitem', { name: '重新处理' })).toBeInTheDocument();
    expect(screen.getByRole('menuitem', { name: '取消任务' })).toBeInTheDocument();
    expect(screen.queryByRole('menuitem', { name: '归档' })).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '转交' }));
    expect(screen.getByRole('dialog', { name: '转交任务' })).toBeInTheDocument();

    vi.unstubAllGlobals();
  });

  it.each([
    ['listed', null],
    ['archived', '2026-12-28T00:30:00Z'],
  ])('triggers manual workspace cleanup and displays post-merge cleanup state of a %s task in WorkItemDetailPage', async (_, archivedAt) => {
    const user = userEvent.setup();
    let cleaned = false;
    let cleanupCalled = false;
    resetEventStreamHub();
    const deliveredActions: string[] = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes('/api/v1/work-items/repo1%2315/deliver') && init?.method === 'POST') {
        const body = JSON.parse(String(init.body)) as { action: string };
        deliveredActions.push(body.action);
        return new Response(
          JSON.stringify({
            id: 'repo1#15',
            source_kind: 'github_issue',
            repo_id: 'repo1',
            external_number: 15,
            title: 'Merged cleanup test',
            body: 'Body',
            author: 'octocat',
            assignees: [],
            labels: [],
            html_url: 'https://github.com/octocat/demo/issues/15',
            source_state: 'open',
            source_updated_at: '2026-12-28T00:00:00Z',
            status: 'completed',
            current_stage: 'integrate',
            overall_progress: 100,
            status_summary: `completed follow-up: ${body.action}`,
            open_blocker_count: 0,
            worktree_path: null,
            branch_name: null,
            fix_loop_count: 0,
            total_input_tokens: 0,
            total_output_tokens: 0,
            total_cost_usd: 0,
            created_at: '2026-12-28T00:00:00Z',
            updated_at: '2026-12-28T00:00:00Z',
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/work-items/repo1%2315/cleanup') && init?.method === 'POST') {
        cleanupCalled = true;
        cleaned = true;
        return new Response(
          JSON.stringify({
            work_item_id: 'repo1#15',
            worktree_removed: true,
            worktree_path: '/tmp/wt/issue-15',
            worktree_pruned: true,
            empty_worktree_parent_removed: true,
            branch_deleted: true,
            branch_name: 'flowbench/issue-15-cleanup',
            temp_dirs_removed: ['/tmp/artifacts/repo1_15'],
            warnings: [],
            summary: '已清理 Worktree（含 .flowbench/ 临时目录）、本地分支 flowbench/issue-15-cleanup、1 个执行临时产物目录',
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/settings/general')) {
        return new Response(JSON.stringify({ fix_summary_limit: 12 }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/work-items/repo1%2315/commits')) {
        return new Response(
          JSON.stringify({
            merged_into: 'main',
            commits: [
              {
                sha: '2222222222222222222222222222222222222222',
                subject: 'fix(cache): drop stale entries (#15)',
                body: 'Refs #15',
                authored_at: '2026-12-28T00:00:00Z',
                committed_at: '2026-12-28T00:00:00Z',
              },
            ],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/work-items/repo1%2315/diff')) {
        return new Response(
          JSON.stringify({
            branch_name: cleaned ? 'main' : 'flowbench/issue-15-cleanup',
            base_commit_sha: '1111111',
            head_commit_sha: '2222222',
            diff_text: 'diff --git a/app.txt b/app.txt\n@@ -1 +1,2 @@\n+merged line',
            files: [{ path: 'app.txt', additions: 1, deletions: 0, status: 'M' }],
            total_additions: 1,
            total_deletions: 0,
            untracked_files: [],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/work-items/repo1%2315')) {
        return new Response(
          JSON.stringify({
            work_item: {
              id: 'repo1#15',
              source_kind: 'github_issue',
              repo_id: 'repo1',
              external_number: 15,
              title: 'Merged cleanup test',
              body: 'Body',
              author: 'octocat',
              assignees: [],
              labels: [],
              html_url: 'https://github.com/octocat/demo/issues/15',
              source_state: 'open',
              source_updated_at: '2026-12-28T00:00:00Z',
              status: 'completed',
              archived_at: archivedAt,
              current_stage: 'integrate',
              overall_progress: 100,
              status_summary: '已合入本地 main',
              open_blocker_count: 0,
              worktree_path: cleaned ? null : '/tmp/wt/issue-15',
              branch_name: cleaned ? null : 'flowbench/issue-15-cleanup',
              workspace: cleaned
                ? { worktree: 'cleaned', branch: 'cleaned', files: 'cleaned' }
                : { worktree: 'present', branch: 'present', files: 'present' },
              fix_loop_count: 0,
              total_input_tokens: 0,
              total_output_tokens: 0,
              total_cost_usd: 0,
              created_at: '2026-12-28T00:00:00Z',
              updated_at: '2026-12-28T00:00:00Z',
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
              issue_filter_query: '',
              initial_sync_mode: 'new_only',
              delivery_policy: {
                auto_push: false,
                auto_draft_pr: false,
                auto_comment_analysis: false,
              },
              created_at: '2026-12-28T00:00:00Z',
              updated_at: '2026-12-28T00:00:00Z',
            },
            stage_runs: [
              {
                id: 'run-15',
                work_item_id: 'repo1#15',
                stage: 'implement',
                attempt: 1,
                agent_kind: 'claude',
                thinking_level: 'default',
                permission_mode: 'workspace_write',
                status: 'succeeded',
                stage_progress: 100,
                current_step: '',
                cli_command_redacted: '',
                input_tokens: 0,
                output_tokens: 0,
                cost_usd: 0,
                handoff_json: {
                  status: 'completed',
                  summary: '实现细节',
                  fix_summary: '缓存过期后未清理，现已在读取时剔除。',
                  manual_verification_steps: [
                    { action: '1. 打开列表并等待缓存过期', expected: '列表重新加载' },
                  ],
                },
                artifact_dir: '',
                rate_limited: false,
                started_at: '2026-12-28T00:00:00Z',
                finished_at: '2026-12-28T00:01:00Z',
              },
            ],
            blockers: [],
            checkpoints: [],
            integration: {
              work_item_id: 'repo1#15',
              strategy: 'rebase',
              target_branch: 'main',
              push_default_branch: false,
              target_base_sha: '1111111',
              had_conflicts: false,
              conflict_files: [],
              verified_head_sha: '2222222',
              last_error: null,
              cleaned_at: cleaned ? '2026-12-28T01:00:00Z' : null,
              cleanup_summary: cleaned
                ? '已清理 Worktree（含 .flowbench/ 临时目录）、本地分支 flowbench/issue-15-cleanup、1 个执行临时产物目录'
                : null,
              updated_at: '2026-12-28T00:00:00Z',
            },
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
          <MemoryRouter initialEntries={['/work-items/repo1%2315']}>
            <Routes>
              <Route path="/work-items/:id" element={<WorkItemDetailPage />} />
            </Routes>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const fix = within(await screen.findByRole('region', { name: '修复总结' }));
    // Cut at the length set in the console
    expect(await fix.findByText('缓存过期后未清理，现已在…')).toBeInTheDocument();
    expect(await fix.findByText('fix(cache): drop stale entries (#15)')).toBeInTheDocument();
    expect(fix.getByText('22222222')).toBeInTheDocument();
    expect(fix.getByText('Refs #15')).toBeInTheDocument();
    expect(fix.getByText('已合入 main')).toBeInTheDocument();
    const steps = within(screen.getByRole('region', { name: '人工验证步骤' }));
    expect(steps.getByText('打开列表并等待缓存过期')).toBeInTheDocument();
    expect(steps.getByText('列表重新加载')).toBeInTheDocument();
    expect(steps.queryByText('来自问题的复现步骤')).not.toBeInTheDocument();

    await user.click(screen.getByRole('tab', { name: /代码变更/ }));

    const workspace = within(screen.getByRole('region', { name: '工作区' }));
    // The heading plus one per resource
    expect(workspace.getAllByText('未清理')).toHaveLength(4);
    expect(workspace.getByText('flowbench/issue-15-cleanup')).toBeInTheDocument();
    // Merged work cannot get lost, so there is nothing to discard, archived or not
    expect(workspace.queryByRole('button', { name: '放弃改动并清理' })).not.toBeInTheDocument();
    await user.click(workspace.getByRole('button', { name: /^清理 Worktree/ }));

    await waitFor(() => {
      expect(cleanupCalled).toBe(true);
    });
    await waitFor(() => {
      expect(workspace.getByText(/已清理 Worktree（含/)).toBeInTheDocument();
    });
    expect(workspace.getAllByText('已清理')).toHaveLength(4);
    expect(workspace.queryByRole('button', { name: /^清理 Worktree/ })).not.toBeInTheDocument();
    // Merged diff remains viewable via commit-range fallback even after cleanup
    expect(screen.getByText('+merged line')).toBeInTheDocument();
    // Integrating again needs the worktree, so it is no longer offered
    expect(screen.queryByRole('radio', { name: '合入 main' })).not.toBeInTheDocument();

    // Follow-up actions (push default branch, push task branch, create PR, comment) MUST remain available!
    await user.click(screen.getByRole('radio', { name: '仅推送分支' }));
    await user.click(screen.getByRole('button', { name: '推送分支' }));

    await user.click(screen.getByRole('radio', { name: '创建 Pull Request' }));
    await user.click(screen.getByRole('checkbox', { name: '创建为 Draft' }));
    expect(screen.getByRole('button', { name: '创建 PR' })).toBeEnabled();
    await user.click(screen.getByRole('checkbox', { name: '创建为 Draft' }));
    await user.click(screen.getByRole('button', { name: '创建 Draft PR' }));

    await user.click(screen.getByRole('radio', { name: '推送 main' }));
    await user.click(screen.getByRole('button', { name: '推送 main' }));

    await user.click(screen.getByRole('radio', { name: '回复 Issue' }));
    const replyInput = screen.getByLabelText('Issue 回复');
    await user.clear(replyInput);
    await user.type(replyInput, '已合入 main');
    await user.click(screen.getByRole('button', { name: '发表评论' }));
    await waitFor(() => {
      expect(deliveredActions).toEqual([
        'push_branch',
        'push_draft_pr',
        'push_default_branch',
        'comment_only',
      ]);
    });

    vi.unstubAllGlobals();
  });

  it('supports archiving and unarchiving a completed task in WorkItemDetailPage', async () => {
    resetEventStreamHub();
    const user = userEvent.setup();
    let archivedAt: string | null = null;

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/work-items/repo1%2377/archive') && init?.method === 'POST') {
        archivedAt = '2026-12-29T09:00:00Z';
        return new Response(
          JSON.stringify({
            id: 'repo1#77',
            source_kind: 'github_issue',
            repo_id: 'repo1',
            external_number: 77,
            title: '已完成详情归档测试',
            body: 'Body',
            author: 'octocat',
            assignees: [],
            labels: [],
            html_url: 'https://github.com/octocat/demo/issues/77',
            source_state: 'open',
            source_updated_at: '2026-12-29T00:00:00Z',
            status: 'completed',
            archived_at: archivedAt,
            overall_progress: 100,
            status_summary: '已完成',
            open_blocker_count: 0,
            fix_loop_count: 0,
            total_input_tokens: 100,
            total_output_tokens: 50,
            total_cost_usd: 0.05,
            created_at: '2026-12-29T00:00:00Z',
            updated_at: '2026-12-29T09:00:00Z',
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/work-items/repo1%2377/unarchive') && init?.method === 'POST') {
        archivedAt = null;
        return new Response(
          JSON.stringify({
            id: 'repo1#77',
            source_kind: 'github_issue',
            repo_id: 'repo1',
            external_number: 77,
            title: '已完成详情归档测试',
            body: 'Body',
            author: 'octocat',
            assignees: [],
            labels: [],
            html_url: 'https://github.com/octocat/demo/issues/77',
            source_state: 'open',
            source_updated_at: '2026-12-29T00:00:00Z',
            status: 'completed',
            archived_at: null,
            overall_progress: 100,
            status_summary: '已完成',
            open_blocker_count: 0,
            fix_loop_count: 0,
            total_input_tokens: 100,
            total_output_tokens: 50,
            total_cost_usd: 0.05,
            created_at: '2026-12-29T00:00:00Z',
            updated_at: '2026-12-29T09:05:00Z',
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(
        JSON.stringify({
          work_item: {
            id: 'repo1#77',
            source_kind: 'github_issue',
            repo_id: 'repo1',
            external_number: 77,
            title: '已完成详情归档测试',
            body: 'Body',
            author: 'octocat',
            assignees: [],
            labels: [],
            html_url: 'https://github.com/octocat/demo/issues/77',
            source_state: 'open',
            source_updated_at: '2026-12-29T00:00:00Z',
            status: 'completed',
            archived_at: archivedAt,
            overall_progress: 100,
            status_summary: '已完成',
            open_blocker_count: 0,
            fix_loop_count: 0,
            total_input_tokens: 100,
            total_output_tokens: 50,
            total_cost_usd: 0.05,
            created_at: '2026-12-29T00:00:00Z',
            updated_at: '2026-12-29T00:00:00Z',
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
          stage_runs: [],
          blockers: [],
          checkpoints: [],
          integration: null,
        }),
        { status: 200, headers: { 'Content-Type': 'application/json' } },
      );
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
          <MemoryRouter initialEntries={['/work-items/repo1%2377']}>
            <Routes>
              <Route path="/work-items/:id" element={<WorkItemDetailPage />} />
            </Routes>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    expect(
      await screen.findByRole('heading', { name: '已完成详情归档测试' }),
    ).toBeInTheDocument();
    expect(screen.getByRole('link', { name: '任务' })).toHaveAttribute('href', '/');

    // Archive from detail header
    await user.click(screen.getByRole('button', { name: '归档' }));
    expect(await screen.findByRole('link', { name: '已归档' })).toHaveAttribute(
      'href',
      '/?view=archived',
    );
    expect(screen.getByRole('button', { name: '取消归档' })).toBeInTheDocument();

    // Unarchive from detail header
    await user.click(screen.getByRole('button', { name: '取消归档' }));
    await waitFor(() => {
      expect(screen.queryByRole('link', { name: '已归档' })).not.toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: '归档' })).toBeInTheDocument();

    vi.unstubAllGlobals();
  });

  it.each([
    ['cancelled', null],
    ['failed', null],
    ['delivered', '2026-12-29T09:00:00Z'],
  ])(
    'discards unmerged work of a %s task (archived at %s) after confirmation',
    async (status, archivedAt) => {
      resetEventStreamHub();
      const user = userEvent.setup();
      const cleanupBodies: unknown[] = [];
      const json = (body: unknown) =>
        new Response(JSON.stringify(body), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      vi.stubGlobal(
        'fetch',
        vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
          const url = String(input);
          if (url.endsWith('/work-items/repo1%2388/cleanup')) {
            cleanupBodies.push(JSON.parse(String(init?.body)));
            return json({ work_item_id: 'repo1#88', warnings: [], summary: '已清理 Worktree' });
          }
          if (!url.endsWith('/work-items/repo1%2388')) return json({});
          const state = cleanupBodies.length > 0 ? 'cleaned' : 'present';
          return json({
            work_item: {
              id: 'repo1#88',
              source_kind: 'problem',
              repo_id: 'repo1',
              external_number: 88,
              title: '不再处理的任务',
              body: 'Body',
              author: 'local',
              assignees: [],
              labels: [],
              html_url: '',
              source_state: 'open',
              source_updated_at: '2026-12-29T00:00:00Z',
              status,
              archived_at: archivedAt,
              overall_progress: 60,
              status_summary: '',
              open_blocker_count: 0,
              workspace: { worktree: state, branch: state, files: state },
              fix_loop_count: 0,
              total_input_tokens: 0,
              total_output_tokens: 0,
              total_cost_usd: 0,
              created_at: '2026-12-29T00:00:00Z',
              updated_at: '2026-12-29T00:00:00Z',
            },
            repository: null,
            stage_runs: [],
            blockers: [],
            checkpoints: [],
            integration: null,
          });
        }),
      );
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
            <MemoryRouter initialEntries={['/work-items/repo1%2388']}>
              <Routes>
                <Route path="/work-items/:id" element={<WorkItemDetailPage />} />
              </Routes>
            </MemoryRouter>
          </ToastProvider>
        </QueryClientProvider>,
      );

      const workspace = within(await screen.findByRole('region', { name: '工作区' }));
      const discard = () => workspace.queryByRole('button', { name: '放弃改动并清理' });
      // The ordinary cleanup would be refused, so it is not offered beside it
      expect(workspace.queryByRole('button', { name: /^清理 Worktree/ })).not.toBeInTheDocument();
      expect(workspace.queryByText(/后才能清理/)).not.toBeInTheDocument();

      // Backing out leaves everything alone
      await user.click(discard()!);
      let dialog = within(screen.getByRole('dialog', { name: '放弃改动并清理？' }));
      expect(dialog.getByText(/未合入 main 的本地提交会永久丢失/)).toBeInTheDocument();
      await user.click(dialog.getByRole('button', { name: '取消' }));
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
      expect(cleanupBodies).toEqual([]);

      await user.click(discard()!);
      dialog = within(screen.getByRole('dialog', { name: '放弃改动并清理？' }));
      await user.click(dialog.getByRole('button', { name: '放弃并清理' }));
      await waitFor(() => expect(cleanupBodies).toEqual([{ force: true }]));

      // Nothing left to clean, so neither button is offered
      await waitFor(() => expect(discard()).not.toBeInTheDocument());
      expect(workspace.queryByRole('button', { name: /^清理 Worktree/ })).not.toBeInTheDocument();
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

      vi.unstubAllGlobals();
    },
  );

  it('opens overview images in a fixed-size preview modal with switching and zoom controls', async () => {
    resetEventStreamHub();
    const user = userEvent.setup();
    let fetchCount = 0;

    const overviewDetail = {
      work_item: {
        id: 'repo1#problem-9',
        source_kind: 'problem',
        repo_id: 'repo1',
        external_number: 9,
        title: '概览图片预览交互测试',
        body: [
          '第一张截图：',
          '![首屏异常](/Users/demo/FlowBench/uploads/01_first.png)',
          '',
          '第二张截图：',
          '![远程参考图](https://example.com/remote-ref.png)',
        ].join('\n'),
        author: 'local',
        assignees: [],
        labels: [],
        html_url: '',
        source_state: 'open',
        source_updated_at: '2026-12-29T00:00:00Z',
        status: 'awaiting_approval',
        current_stage: 'deliver',
        overall_progress: 100,
        status_summary: '等待审批',
        open_blocker_count: 0,
        fix_loop_count: 0,
        total_input_tokens: 100,
        total_output_tokens: 50,
        total_cost_usd: 0.01,
        created_at: '2026-12-29T00:00:00Z',
        updated_at: '2026-12-29T00:00:00Z',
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
        issue_filter_query: '',
        initial_sync_mode: 'manual_pick',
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
          id: 'run-analysis-1',
          work_item_id: 'repo1#problem-9',
          stage: 'analysis',
          attempt: 1,
          agent_kind: 'claude',
          thinking_level: 'high',
          status: 'succeeded',
          cost_usd: 0.01,
          cli_command_redacted: '',
          handoff_json: {
            root_cause: '定位到渲染问题：\n![根因截图](/Users/demo/FlowBench/uploads/02_cause.png)',
          },
          started_at: '2026-12-29T00:00:00Z',
          finished_at: '2026-12-29T00:01:00Z',
        },
      ],
      blockers: [],
      checkpoints: [],
      integration: null,
    };

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/diff')) {
        return new Response(
          JSON.stringify({
            branch_name: 'main',
            base_commit_sha: 'a',
            head_commit_sha: 'b',
            diff_text: '',
            files: [],
            total_additions: 0,
            total_deletions: 0,
            untracked_files: [],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      fetchCount += 1;
      return new Response(JSON.stringify(overviewDetail), {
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
          <MemoryRouter initialEntries={['/work-items/repo1%23problem-9']}>
            <Routes>
              <Route path="/work-items/:id" element={<WorkItemDetailPage />} />
            </Routes>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const sourceCard = await screen.findByRole('region', { name: '问题描述' });
    const firstTrigger = within(sourceCard).getByRole('button', { name: '预览图片：首屏异常' });
    // Local upload is rendered as an in-window preview button, not a target="_blank" link.
    expect(firstTrigger.closest('a')).toBeNull();

    // Remote image stays an external link until loaded, then joins the overview preview gallery.
    expect(within(sourceCard).getByRole('link', { name: /查看图片：远程参考图/ })).toHaveAttribute(
      'target',
      '_blank',
    );
    const remoteHiddenImg = sourceCard.querySelector('img[src="https://example.com/remote-ref.png"]');
    expect(remoteHiddenImg).not.toBeNull();
    fireEvent.load(remoteHiddenImg!);
    expect(
      within(sourceCard).getByRole('button', { name: '预览图片：远程参考图' }),
    ).toBeInTheDocument();

    // Click the first image in Overview -> opens in-window fixed-size preview modal at 1 / 3.
    await user.click(firstTrigger);
    const dialog = screen.getByRole('dialog', { name: '首屏异常' });
    expect(dialog).toBeInTheDocument();
    expect(within(dialog).getByText('1 / 3')).toBeInTheDocument();
    expect(within(dialog).getByRole('button', { name: '上一张' })).toBeDisabled();
    expect(within(dialog).getByRole('button', { name: '下一张' })).toBeEnabled();
    expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('100%');

    const previewImg = within(dialog).getByRole('img', { name: '首屏异常' });
    expect(previewImg).toHaveAttribute('src', '/api/v1/uploads/01_first.png');

    // Simulate stage geometry & small image intrinsic size to verify fill-to-stage fit calculation.
    const stage = within(dialog).getByTestId('image-preview-stage');
    vi.spyOn(stage, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      top: 0,
      left: 0,
      right: 1000,
      bottom: 600,
      width: 1000,
      height: 600,
      toJSON: () => ({}),
    });
    Object.defineProperty(previewImg, 'naturalWidth', { value: 200, configurable: true });
    Object.defineProperty(previewImg, 'naturalHeight', { value: 100, configurable: true });
    fireEvent.load(previewImg);
    // Double-click zooms in from 100% to 200% and toggles back to 100%.
    await user.dblClick(previewImg);
    expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('200%');
    await user.dblClick(previewImg);
    expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('100%');

    // Zoom buttons in bottom-right corner support zooming out to <= 50% and up to >= 300%.
    const zoomOutBtn = within(dialog).getByRole('button', { name: '缩小' });
    const zoomInBtn = within(dialog).getByRole('button', { name: '放大' });
    const resetBtn = within(dialog).getByRole('button', { name: '重置缩放' });

    await user.click(zoomOutBtn);
    expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('75%');
    await user.click(zoomOutBtn);
    expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('50%');
    await user.click(zoomOutBtn);
    expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('25%');
    expect(zoomOutBtn).toBeDisabled();

    await user.click(resetBtn);
    expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('100%');

    // Click zoom-in past 300% up to 500%.
    for (const expected of ['125%', '150%', '200%', '250%', '300%', '400%', '500%']) {
      await user.click(zoomInBtn);
      expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent(expected);
    }
    expect(zoomInBtn).toBeDisabled();

    // Reset back to 100% before testing wheel & trackpad pinch.
    await user.click(within(dialog).getByTestId('image-preview-zoom-ratio'));
    expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('100%');

    // Mouse wheel up zooms in and prevents default page scroll.
    const wheelInEvent = new WheelEvent('wheel', {
      deltaY: -100,
      ctrlKey: false,
      clientX: 500,
      clientY: 300,
      bubbles: true,
      cancelable: true,
    });
    stage.dispatchEvent(wheelInEvent);
    expect(wheelInEvent.defaultPrevented).toBe(true);
    await waitFor(() => {
      const pct = Number.parseInt(
        within(dialog).getByTestId('image-preview-zoom-ratio').textContent ?? '100',
        10,
      );
      expect(pct).toBeGreaterThan(100);
    });

    // Trackpad two-finger pinch (wheel + ctrlKey) zooms out and prevents browser page zoom.
    const pinchOutEvent = new WheelEvent('wheel', {
      deltaY: 45,
      ctrlKey: true,
      clientX: 500,
      clientY: 300,
      bubbles: true,
      cancelable: true,
    });
    stage.dispatchEvent(pinchOutEvent);
    expect(pinchOutEvent.defaultPrevented).toBe(true);
    await waitFor(() => {
      const pct = Number.parseInt(
        within(dialog).getByTestId('image-preview-zoom-ratio').textContent ?? '100',
        10,
      );
      expect(pct).toBeLessThan(100);
    });

    // Background query refetch while modal is open keeps modal open and preserves zoom/index.
    const zoomBeforeRefetch = within(dialog).getByTestId('image-preview-zoom-ratio').textContent;
    const prevFetchCount = fetchCount;
    await qc.invalidateQueries({ queryKey: ['work-item', 'repo1#problem-9'] });
    await waitFor(() => expect(fetchCount).toBeGreaterThan(prevFetchCount));
    expect(screen.getByRole('dialog', { name: '首屏异常' })).toBeInTheDocument();
    expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent(
      zoomBeforeRefetch!,
    );

    // Switch right via button: 1 / 3 -> 2 / 3 (remote image in SourceCard), zoom resets to 100%.
    await user.click(within(dialog).getByRole('button', { name: '下一张' }));
    expect(screen.getByRole('dialog', { name: '远程参考图' })).toBeInTheDocument();
    expect(within(dialog).getByText('2 / 3')).toBeInTheDocument();
    expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('100%');
    expect(within(dialog).getByRole('img', { name: '远程参考图' })).toHaveAttribute(
      'src',
      'https://example.com/remote-ref.png',
    );

    // Switch right via keyboard ArrowRight: 2 / 3 -> 3 / 3 (image in RootCauseCard).
    await user.keyboard('{ArrowRight}');
    expect(screen.getByRole('dialog', { name: '根因截图' })).toBeInTheDocument();
    expect(within(dialog).getByText('3 / 3')).toBeInTheDocument();
    expect(within(dialog).getByRole('button', { name: '下一张' })).toBeDisabled();
    expect(within(dialog).getByRole('img', { name: '根因截图' })).toHaveAttribute(
      'src',
      '/api/v1/uploads/02_cause.png',
    );

    // Switch left via keyboard ArrowLeft: 3 / 3 -> 2 / 3.
    await user.keyboard('{ArrowLeft}');
    expect(within(dialog).getByText('2 / 3')).toBeInTheDocument();

    // Press Escape to close the preview modal.
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    // Opening directly from RootCauseCard starts at 3 / 3 and closes on backdrop click.
    const rootCauseCard = screen.getByRole('region', { name: '问题根因' });
    await user.click(within(rootCauseCard).getByRole('button', { name: '预览图片：根因截图' }));
    expect(screen.getByRole('dialog', { name: '根因截图' })).toBeInTheDocument();
    expect(screen.getByText('3 / 3')).toBeInTheDocument();
    fireEvent.mouseDown(screen.getByTestId('image-preview-backdrop'));
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    vi.unstubAllGlobals();
  });
});
