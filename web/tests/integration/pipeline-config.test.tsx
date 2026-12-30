import { describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { ToastProvider } from '../../src/components/ToastProvider';
import { PipelineConfigPage } from '../../src/pages/PipelineConfigPage';
import { WorkItemDetailPage } from '../../src/pages/WorkItemDetailPage';
import type { PipelineConfig } from '../../src/types';

describe('PipelineConfigPage', () => {
  it('allows configuring each stage Agent and Model in PipelineConfigPage', async () => {
    const user = userEvent.setup();
    const pipeline: PipelineConfig = {
      analysis: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'claude',
          model: 'sonnet',
          thinking_level: 'high',
          permission_mode: 'read_only',
          session_strategy: 'fresh',
          timeout_secs: 600,
          extra_args: [],
        },
      },
      plan: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'claude',
          model: 'opus',
          thinking_level: 'high',
          permission_mode: 'read_only',
          session_strategy: 'fresh',
          timeout_secs: 600,
          extra_args: [],
        },
      },
      implement: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'codex',
          model: 'gpt-5.4',
          thinking_level: 'high',
          permission_mode: 'workspace_write',
          session_strategy: 'fresh',
          timeout_secs: 1200,
          extra_args: [],
        },
      },
      verify: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'claude',
          model: 'opus',
          thinking_level: 'high',
          permission_mode: 'read_only',
          session_strategy: 'fresh',
          timeout_secs: 900,
          extra_args: [],
        },
      },
      max_fix_loops: 2,
      allow_git_commit: true,
    };

    let savedBody: PipelineConfig | null = null;
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes('/api/v1/settings/pipeline') && init?.method === 'PUT') {
        savedBody = JSON.parse(String(init.body)) as PipelineConfig;
        return new Response(JSON.stringify(savedBody), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/settings/pipeline')) {
        return new Response(JSON.stringify(pipeline), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/agents/catalog')) {
        return new Response(
          JSON.stringify({
            agents: [
              {
                agent: 'claude',
                id: 'claude',
                display_name: 'Claude Code',
                available: true,
                resolved_path: '/Users/demo/.local/bin/claude',
                skipped_shims: [],
                models: ['opus', 'sonnet', 'haiku'],
                default_model: 'sonnet',
                supports_thinking: true,
              },
              {
                agent: 'agy',
                id: 'agy',
                display_name: 'Antigravity (agy)',
                available: true,
                resolved_path: '/Users/demo/.local/bin/agy',
                skipped_shims: [],
                models: ['gemini-4-neon', 'gemini-4-carbon'],
                model_entries: [
                  {
                    id: 'gemini-4-neon',
                    display_name: 'Gemini Neon',
                    supported_efforts: ['low', 'medium', 'high', 'xhigh'],
                  },
                  {
                    id: 'gemini-4-carbon',
                    display_name: 'Gemini Carbon',
                    supported_efforts: ['low', 'medium', 'high'],
                  },
                ],
                default_model: 'gemini-4-neon',
                supports_thinking: true,
              },
            ],
          }),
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
          <MemoryRouter initialEntries={['/pipeline']}>
            <PipelineConfigPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const analysisAgentSelect = await screen.findByLabelText('分诊分析 Agent');
    await user.selectOptions(analysisAgentSelect, 'agy');
    const analysisModelSelect = screen.getByLabelText('分诊分析 模型');
    await user.selectOptions(analysisModelSelect, 'gemini-4-neon');
    const analysisThinkingSelect = screen.getByLabelText('分诊分析 思考等级');
    await user.selectOptions(analysisThinkingSelect, 'xhigh');
    // Switching to gemini-4-carbon (which only supports low/medium/high) auto-clamps xhigh -> high!
    await user.selectOptions(analysisModelSelect, 'gemini-4-carbon');
    await user.click(screen.getByRole('button', { name: '保存' }));

    await waitFor(() => {
      expect(savedBody).not.toBeNull();
    });
    expect(savedBody!.analysis.spec.agent).toBe('agy');
    expect(savedBody!.analysis.spec.model).toBe('gemini-4-carbon');
    expect(savedBody!.analysis.spec.thinking_level).toBe('high');

    vi.unstubAllGlobals();
  });

  it('configures worktree bootstrap auto-hydrate, sync rules, and exclusions in PipelineConfigPage', async () => {
    const user = userEvent.setup();
    const pipeline: PipelineConfig = {
      analysis: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'claude',
          model: 'sonnet',
          thinking_level: 'high',
          permission_mode: 'read_only',
          session_strategy: 'fresh',
          timeout_secs: 600,
          extra_args: [],
        },
      },
      plan: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'claude',
          model: 'opus',
          thinking_level: 'high',
          permission_mode: 'read_only',
          session_strategy: 'fresh',
          timeout_secs: 600,
          extra_args: [],
        },
      },
      implement: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'codex',
          model: 'gpt-5.4',
          thinking_level: 'high',
          permission_mode: 'workspace_write',
          session_strategy: 'fresh',
          timeout_secs: 1200,
          extra_args: [],
        },
      },
      verify: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'claude',
          model: 'opus',
          thinking_level: 'high',
          permission_mode: 'read_only',
          session_strategy: 'fresh',
          timeout_secs: 900,
          extra_args: [],
        },
      },
      max_fix_loops: 2,
      allow_git_commit: true,
      worktree_bootstrap: {
        auto_hydrate: true,
        respect_worktreeinclude: true,
        sync_rules: [],
        exclude_names: [],
      },
    };

    let savedBody: PipelineConfig | null = null;
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes('/api/v1/settings/pipeline') && init?.method === 'PUT') {
        savedBody = JSON.parse(String(init.body)) as PipelineConfig;
        return new Response(JSON.stringify(savedBody), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/settings/pipeline')) {
        return new Response(JSON.stringify(pipeline), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/agents/catalog')) {
        return new Response(JSON.stringify({ agents: [] }), {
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
          <MemoryRouter initialEntries={['/pipeline?tab=policy']}>
            <PipelineConfigPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const autoHydrateCb = await screen.findByLabelText('自动带入本地配置与依赖');
    const includeCb = screen.getByLabelText('读取 .worktreeinclude');
    expect(autoHydrateCb).toBeChecked();
    expect(includeCb).toBeChecked();

    await user.click(includeCb);
    expect(includeCb).not.toBeChecked();

    await user.click(screen.getByRole('button', { name: '添加规则' }));
    await user.type(screen.getByLabelText('同步规则路径 1'), 'Vendor/runtime');
    await user.selectOptions(screen.getByLabelText('同步规则方式 1'), 'copy_cow');

    await user.type(screen.getByLabelText('不带入的文件或目录'), 'scratch, Vendor/tmp');
    await user.click(screen.getByRole('button', { name: '保存' }));

    await waitFor(() => {
      expect(savedBody).not.toBeNull();
    });
    expect(savedBody!.worktree_bootstrap).toEqual({
      auto_hydrate: true,
      respect_worktreeinclude: false,
      sync_rules: [{ path: 'Vendor/runtime', mode: 'copy_cow' }],
      exclude_names: ['scratch', 'Vendor/tmp'],
    });
    expect(savedBody!.integrate).toBeDefined();

    vi.unstubAllGlobals();
  });

  it('configures Stage 5 integrate check Agent/Model in PipelineConfigPage and triggers rebase/merge in WorkItemDetailPage', async () => {
    const user = userEvent.setup();
    const pipeline: PipelineConfig = {
      analysis: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'claude',
          model: 'sonnet',
          thinking_level: 'high',
          permission_mode: 'read_only',
          session_strategy: 'fresh',
          timeout_secs: 600,
          extra_args: [],
        },
      },
      plan: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'claude',
          model: 'opus',
          thinking_level: 'high',
          permission_mode: 'read_only',
          session_strategy: 'fresh',
          timeout_secs: 600,
          extra_args: [],
        },
      },
      implement: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'codex',
          model: 'gpt-5.4',
          thinking_level: 'high',
          permission_mode: 'workspace_write',
          session_strategy: 'fresh',
          timeout_secs: 1200,
          extra_args: [],
        },
      },
      verify: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'claude',
          model: 'opus',
          thinking_level: 'high',
          permission_mode: 'read_only',
          session_strategy: 'fresh',
          timeout_secs: 900,
          extra_args: [],
        },
      },
      integrate: {
        enabled: true,
        require_approval_gate: false,
        spec: {
          agent: 'claude',
          model: 'opus',
          thinking_level: 'high',
          permission_mode: 'workspace_write',
          session_strategy: 'fresh',
          timeout_secs: 1200,
          extra_args: [],
        },
      },
      max_fix_loops: 2,
      allow_git_commit: true,
    };

    let savedPipeline: PipelineConfig | null = null;
    const deliveredBodies: Array<Record<string, unknown>> = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes('/api/v1/settings/pipeline') && init?.method === 'PUT') {
        savedPipeline = JSON.parse(String(init.body)) as PipelineConfig;
        return new Response(JSON.stringify(savedPipeline), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/settings/pipeline')) {
        return new Response(JSON.stringify(pipeline), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/agents/catalog')) {
        return new Response(
          JSON.stringify({
            agents: [
              {
                agent: 'claude',
                id: 'claude',
                display_name: 'Claude Code',
                available: true,
                skipped_shims: [],
                models: ['opus', 'sonnet'],
                default_model: 'opus',
                supports_thinking: true,
              },
              {
                agent: 'agy',
                id: 'agy',
                display_name: 'Antigravity (agy)',
                available: true,
                skipped_shims: [],
                models: ['gemini-4-neon'],
                model_entries: [
                  {
                    id: 'gemini-4-neon',
                    display_name: 'Gemini Neon',
                    supported_efforts: ['low', 'medium', 'high', 'xhigh'],
                  },
                ],
                default_model: 'gemini-4-neon',
                supports_thinking: true,
              },
            ],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/work-items/repo1%239/deliver') && init?.method === 'POST') {
        const body = JSON.parse(String(init.body)) as Record<string, unknown>;
        deliveredBodies.push(body);
        return new Response(
          JSON.stringify({
            id: 'repo1#9',
            source_kind: 'github_issue',
            repo_id: 'repo1',
            external_number: 9,
            title: 'Support rebase check',
            body: 'Body',
            author: 'octocat',
            assignees: [],
            labels: [],
            html_url: 'https://github.com/octocat/demo/issues/9',
            source_state: 'open',
            source_updated_at: '2026-12-28T00:00:00Z',
            status: 'queued',
            current_stage: 'integrate',
            overall_progress: 90,
            status_summary: '已发起 Rebase 变基到 develop',
            open_blocker_count: 0,
            worktree_path: '/tmp/wt/issue-9',
            branch_name: 'flowbench/issue-9',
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
      if (url.includes('/api/v1/work-items/repo1%239/diff')) {
        return new Response(
          JSON.stringify({
            branch_name: 'flowbench/issue-9',
            base_commit_sha: 'aaa',
            head_commit_sha: 'bbb',
            diff_text: '',
            files: [],
            total_additions: 1,
            total_deletions: 0,
            untracked_files: [],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/work-items/repo1%239')) {
        return new Response(
          JSON.stringify({
            work_item: {
              id: 'repo1#9',
              source_kind: 'github_issue',
              repo_id: 'repo1',
              external_number: 9,
              title: 'Support rebase check',
              body: 'Body',
              author: 'octocat',
              assignees: [],
              labels: [],
              html_url: 'https://github.com/octocat/demo/issues/9',
              source_state: 'open',
              source_updated_at: '2026-12-28T00:00:00Z',
              status: 'awaiting_approval',
              current_stage: 'deliver',
              overall_progress: 100,
              status_summary: '等待审批交付',
              open_blocker_count: 0,
              worktree_path: '/tmp/wt/issue-9',
              branch_name: 'flowbench/issue-9',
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
              default_branch: 'develop',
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
            integration: null,
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({ repositories: [] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    // 1. Configure Stage 5 (integrate) Agent & Model
    const qc1 = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const { unmount } = render(
      <QueryClientProvider client={qc1}>
        <ToastProvider>
          <MemoryRouter initialEntries={['/pipeline']}>
            <PipelineConfigPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const integrateAgentSelect = await screen.findByLabelText('合入校验 Agent');
    await user.selectOptions(integrateAgentSelect, 'agy');
    await user.selectOptions(screen.getByLabelText('合入校验 模型'), 'gemini-4-neon');

    // Configure auto-integration mode (manual -> rebase), auto push, and auto cleanup toggles
    await user.click(screen.getByRole('tab', { name: '执行策略' }));
    const autoModeSelect = screen.getByLabelText('自动合入默认分支');
    expect(autoModeSelect).toHaveValue('manual');
    expect(screen.queryByLabelText('自动合入后推送到远端')).not.toBeInTheDocument();
    expect(screen.getByLabelText('合入前压缩为单个提交')).toBeChecked();
    expect(screen.getByLabelText('合入后清理')).toBeChecked();

    await user.selectOptions(autoModeSelect, 'rebase');
    const autoPushCb = screen.getByLabelText('自动合入后推送到远端');
    expect(autoPushCb).not.toBeChecked();
    await user.click(autoPushCb);
    expect(autoPushCb).toBeChecked();

    await user.click(screen.getByRole('button', { name: '保存' }));

    await waitFor(() => {
      expect(savedPipeline).not.toBeNull();
    });
    expect(savedPipeline!.integrate?.spec.agent).toBe('agy');
    expect(savedPipeline!.integrate?.spec.model).toBe('gemini-4-neon');
    expect(savedPipeline!.integration_policy).toEqual({
      auto_mode: 'rebase',
      auto_push_default_branch: true,
      auto_cleanup_after_merge: true,
      squash_commits: true,
    });
    unmount();

    // 2. Trigger Rebase (push=false default) & Merge (push=true toggled) in WorkItemDetailPage
    const qc2 = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc2}>
        <ToastProvider>
          <MemoryRouter initialEntries={['/work-items/repo1%239']}>
            <Routes>
              <Route path="/work-items/:id" element={<WorkItemDetailPage />} />
            </Routes>
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const squashCb = await screen.findByLabelText('合入前压缩为单个提交');
    expect(squashCb).toBeChecked();
    const pushCb = await screen.findByLabelText('合入后推送到 origin/develop');
    expect(pushCb).not.toBeChecked();
    expect(screen.getByLabelText('合入方式')).toHaveValue('rebase');

    await user.click(screen.getByRole('button', { name: '合入 develop' }));
    await waitFor(() => {
      expect(deliveredBodies.length).toBe(1);
    });
    expect(deliveredBodies[0].action).toBe('rebase_to_default');
    expect(deliveredBodies[0].push_default_branch).toBe(false);
    expect(deliveredBodies[0].squash_commits).toBe(true);

    // Toggle squash=false & push=true, and trigger Merge
    await user.click(squashCb);
    expect(squashCb).not.toBeChecked();
    const pushCb2 = await screen.findByLabelText('合入后推送到 origin/develop');
    await user.click(pushCb2);
    expect(pushCb2).toBeChecked();

    await user.selectOptions(screen.getByLabelText('合入方式'), 'merge');
    await user.click(screen.getByRole('button', { name: '合入并推送 develop' }));
    await waitFor(() => {
      expect(deliveredBodies.length).toBe(2);
    });
    expect(deliveredBodies[1].action).toBe('merge_to_default');
    expect(deliveredBodies[1].push_default_branch).toBe(true);
    expect(deliveredBodies[1].squash_commits).toBe(false);

    vi.unstubAllGlobals();
  });

  it('toggles and saves blocker_policy.auto_resolve_low_risk in PipelineConfigPage', async () => {
    const user = userEvent.setup();
    let savedPipeline: PipelineConfig | null = null;
    const baseCfg: PipelineConfig = {
      analysis: {
        enabled: true,
        require_approval_gate: false,
        prompt_override: null,
        spec: {
          agent: 'claude',
          model: 'claude-sonnet-5-6',
          thinking_level: 'high',
          permission_mode: 'read_only',
          session_strategy: 'fresh',
          timeout_secs: 600,
          extra_args: [],
        },
      },
      plan: {
        enabled: true,
        require_approval_gate: false,
        prompt_override: null,
        spec: {
          agent: 'claude',
          model: 'claude-opus-5-6',
          thinking_level: 'high',
          permission_mode: 'read_only',
          session_strategy: 'fresh',
          timeout_secs: 600,
          extra_args: [],
        },
      },
      implement: {
        enabled: true,
        require_approval_gate: false,
        prompt_override: null,
        spec: {
          agent: 'codex',
          model: null,
          thinking_level: 'high',
          permission_mode: 'workspace_write',
          session_strategy: 'fresh',
          timeout_secs: 1200,
          extra_args: [],
        },
      },
      verify: {
        enabled: true,
        require_approval_gate: false,
        prompt_override: null,
        spec: {
          agent: 'claude',
          model: 'claude-opus-5-6',
          thinking_level: 'high',
          permission_mode: 'read_only',
          session_strategy: 'fresh',
          timeout_secs: 900,
          extra_args: [],
        },
      },
      max_fix_loops: 2,
      allow_git_commit: true,
      post_worktree_create_hook: null,
      blocker_policy: { auto_resolve_low_risk: false },
    };

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes('/api/v1/settings/pipeline') && init?.method === 'PUT') {
        savedPipeline = JSON.parse(String(init.body)) as PipelineConfig;
        return new Response(JSON.stringify(savedPipeline), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/settings/pipeline')) {
        return new Response(JSON.stringify(baseCfg), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/repos')) {
        return new Response(JSON.stringify({ repositories: [] }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/agents/catalog')) {
        return new Response(JSON.stringify({ agents: [] }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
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
          <MemoryRouter initialEntries={['/pipeline?tab=policy']}>
            <PipelineConfigPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const toggle = await screen.findByLabelText('自动采纳低风险推荐');
    expect(toggle).not.toBeChecked();
    await user.click(toggle);
    expect(toggle).toBeChecked();

    await user.click(screen.getByRole('button', { name: '保存' }));
    await waitFor(() => {
      expect(savedPipeline).not.toBeNull();
    });
    expect(savedPipeline!.blocker_policy?.auto_resolve_low_risk).toBe(true);

    vi.unstubAllGlobals();
  });

  it('sets a separate agent for spreadsheet import and returns to following analysis', async () => {
    const user = userEvent.setup();
    const stage = {
      enabled: true,
      require_approval_gate: false,
      spec: {
        agent: 'agy' as const,
        model: 'gemini-4-neon',
        thinking_level: 'xhigh' as const,
        permission_mode: 'auto_approve' as const,
        session_strategy: 'fresh' as const,
        timeout_secs: 600,
        extra_args: [],
      },
    };
    let saved: PipelineConfig = {
      analysis: stage,
      plan: stage,
      implement: stage,
      verify: stage,
      max_fix_loops: 2,
      allow_git_commit: true,
    };
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        if (init?.method === 'PUT') saved = JSON.parse(String(init.body)) as PipelineConfig;
        const body = url.includes('/settings/pipeline')
          ? saved
          : url.includes('/agents/catalog')
            ? { agents: [] }
            : { repositories: [] };
        return new Response(JSON.stringify(body), { status: 200 });
      }),
    );
    render(
      <QueryClientProvider
        client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
      >
        <ToastProvider>
          <MemoryRouter>
            <PipelineConfigPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );
    const follow = '跟随“分诊分析”：Antigravity · gemini-4-neon · 思考 xhigh';
    expect(await screen.findByText(follow)).toBeInTheDocument();
    const toggle = screen.getByRole('switch', { name: '单独设置表格导入补全' });
    await user.click(toggle);
    await user.selectOptions(screen.getByRole('combobox', { name: '表格导入补全 Agent' }), 'claude');
    await user.click(screen.getByRole('button', { name: '保存' }));
    await waitFor(() => expect(saved.import_enrich?.agent).toBe('claude'));
    expect(saved.analysis.spec.agent).toBe('agy');

    await user.click(toggle);
    await user.click(await screen.findByRole('button', { name: '保存' }));
    await waitFor(() => expect(saved.import_enrich).toBeNull());
    expect(screen.getByText(follow)).toBeInTheDocument();
    vi.unstubAllGlobals();
  });

  it('configures 3+ prioritized fallback agents per stage, reorders priorities, and clears active cooldowns', async () => {
    const user = userEvent.setup();
    const stage = {
      enabled: true,
      require_approval_gate: false,
      spec: {
        agent: 'claude' as const,
        model: 'claude-opus-5-6',
        thinking_level: 'high' as const,
        permission_mode: 'workspace_write' as const,
        session_strategy: 'fresh' as const,
        timeout_secs: 600,
        extra_args: [],
      },
      fallback_specs: [],
    };
    let saved: PipelineConfig = {
      analysis: stage,
      plan: stage,
      implement: stage,
      verify: stage,
      max_fix_loops: 2,
      allow_git_commit: true,
    };
    let cooldowns = [
      {
        key: 'claude:*',
        agent_kind: 'claude',
        scope: 'agent',
        model: null,
        reason: "You've hit your 5-hour limit · resets 6am",
        resets_at: new Date(Date.now() + 3600_000).toISOString(),
        reset_time_exact: true,
        created_at: new Date().toISOString(),
        updated_at: new Date().toISOString(),
      },
    ];
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        if (url.includes('/agents/cooldowns') && init?.method === 'DELETE') {
          cooldowns = [];
          return new Response(JSON.stringify({ cleared: true, key: 'claude:*', cooldowns }), {
            status: 200,
          });
        }
        if (url.includes('/agents/cooldowns')) {
          return new Response(JSON.stringify({ cooldowns }), { status: 200 });
        }
        if (url.includes('/settings/pipeline') && init?.method === 'PUT') {
          saved = JSON.parse(String(init.body)) as PipelineConfig;
        }
        const body = url.includes('/settings/pipeline')
          ? saved
          : url.includes('/agents/catalog')
            ? {
                agents: [
                  { id: 'claude', display_name: 'Claude Code', available: true, models: ['claude-opus-5-6'], default_model: 'claude-opus-5-6' },
                  { id: 'codex', display_name: 'Codex', available: true, models: ['gpt-5.4'], default_model: 'gpt-5.4' },
                  { id: 'agy', display_name: 'Antigravity', available: true, models: ['gemini-4-neon'], default_model: 'gemini-4-neon' },
                ],
              }
            : { repositories: [] };
        return new Response(JSON.stringify(body), { status: 200 });
      }),
    );

    render(
      <QueryClientProvider
        client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
      >
        <ToastProvider>
          <MemoryRouter>
            <PipelineConfigPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    // Cooldown banner is shown and can be cleared
    expect(await screen.findByText('1 个 Agent 正处于限额冷却中')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '解除冷却' }));
    await waitFor(() =>
      expect(screen.queryByText('1 个 Agent 正处于限额冷却中')).not.toBeInTheDocument(),
    );

    // Add 2 fallbacks to `编码实现` to form a 3-Agent chain (#1 claude -> #2 codex -> #3 agy)
    const implRow = screen.getByRole('listitem', { name: '编码实现' });
    const addBtn = within(implRow).getByRole('button', { name: '添加限额备选 Agent' });
    await user.click(addBtn);
    await user.click(addBtn);

    expect(within(implRow).getByRole('combobox', { name: '编码实现 备选 #2 Agent' })).toHaveValue(
      'codex',
    );
    expect(within(implRow).getByRole('combobox', { name: '编码实现 备选 #3 Agent' })).toHaveValue(
      'agy',
    );

    // Move #2 (codex) up to #1 -> chain becomes #1 codex -> #2 claude -> #3 agy
    await user.click(within(implRow).getByRole('button', { name: '上移 编码实现 备选 #2' }));
    await user.click(screen.getByRole('button', { name: '保存' }));

    await waitFor(() => expect(saved.implement.spec.agent).toBe('codex'));
    expect(saved.implement.fallback_specs?.map((s) => s.agent)).toEqual(['claude', 'agy']);
    vi.unstubAllGlobals();
  });
});
