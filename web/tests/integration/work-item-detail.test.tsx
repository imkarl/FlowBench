import { describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { ToastProvider } from '../../src/components/ToastProvider';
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

  it('triggers manual workspace cleanup and displays post-merge cleanup state in WorkItemDetailPage', async () => {
    const user = userEvent.setup();
    let cleaned = false;
    let cleanupCalled = false;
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
            stage_runs: [],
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

    await user.click(await screen.findByRole('tab', { name: /代码变更/ }));

    const workspace = within(screen.getByRole('region', { name: '工作区' }));
    // The heading plus one per resource
    expect(workspace.getAllByText('未清理')).toHaveLength(4);
    expect(workspace.getByText('flowbench/issue-15-cleanup')).toBeInTheDocument();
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
});
