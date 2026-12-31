import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { MemoryRouter } from 'react-router-dom';
import { AppRoutes } from '../../src/App';
import { Layout } from '../../src/components/Layout';
import { NewTaskProvider } from '../../src/components/NewTaskProvider';
import { ToastProvider } from '../../src/components/ToastProvider';
import { resetEventStreamHub } from '../helpers/eventStream';
import type { WorkItem } from '../../src/types';

const REPO = {
  id: 'r1',
  owner: 'acme',
  name: 'gateway',
  github_url: 'https://github.com/acme/gateway',
  local_repo_path: '/tmp/gateway',
  default_branch: 'main',
  enabled: true,
  poll_interval_secs: 60,
  issue_filter_query: 'is:issue state:open',
  initial_sync_mode: 'new_only',
  delivery_policy: { auto_push: false, auto_draft_pr: false, auto_comment_analysis: false },
  created_at: '2026-12-29T00:00:00Z',
  updated_at: '2026-12-29T00:00:00Z',
};

const ITEM = {
  id: 'r1#5',
  source_kind: 'github_issue',
  repo_id: 'r1',
  external_number: 5,
  title: '限流统计不准',
  body: '',
  assignees: [],
  labels: [],
  html_url: '',
  status: 'implementing',
  overall_progress: 40,
  status_summary: '正在编码',
  open_blocker_count: 0,
  fix_loop_count: 0,
  total_input_tokens: 0,
  total_output_tokens: 0,
  total_cost_usd: 0,
  created_at: '2026-12-29T00:00:00Z',
  updated_at: '2026-12-29T00:00:00Z',
} as unknown as WorkItem;

const stage = (agent: string, model: string) => ({
  enabled: true,
  require_approval_gate: false,
  spec: {
    agent,
    model,
    thinking_level: 'high',
    permission_mode: 'read_only',
    session_strategy: 'fresh',
    timeout_secs: 600,
    extra_args: [],
  },
});

const RESPONSES: Record<string, unknown> = {
  '/repos': { repositories: [REPO] },
  '/work-items': { work_items: [ITEM], archived_count: 0, scheduler_paused: false },
  '/work-items?archived=only': { work_items: [], archived_count: 0, scheduler_paused: false },
  '/settings/pipeline': {
    analysis: stage('claude', 'opus'),
    plan: stage('claude', 'opus'),
    implement: stage('codex', 'gpt-5.4'),
    verify: stage('claude', 'opus'),
    max_fix_loops: 2,
    allow_git_commit: true,
  },
  '/settings/prompts': {
    analysis: 'ANALYSIS_TEMPLATE',
    plan: 'PLAN_TEMPLATE',
    implement: '',
    verify: '',
    integrate: '',
    global_guardrails: '',
  },
  '/settings/server': {
    host: '127.0.0.1',
    port: 1024,
    base_url: 'http://127.0.0.1:1024',
    requires_auth: false,
    auth_token: null,
  },
};

interface Call {
  method: string;
  path: string;
  body: unknown;
}

/** Renders the whole console at `path` and records every request that changes something. */
function renderConsole(path: string, onMutate: (call: Call) => unknown = () => ({})) {
  resetEventStreamHub();
  const calls: Call[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const path = String(input).replace(/^.*\/api\/v1/, '');
      const method = init?.method ?? 'GET';
      let body: unknown = RESPONSES[path] ?? {};
      if (method !== 'GET') {
        const parsedBody =
          typeof init?.body === 'string' ? JSON.parse(init.body) : init?.body;
        const call = { method, path, body: parsedBody };
        calls.push(call);
        body = onMutate(call);
      }
      return new Response(JSON.stringify(body), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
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
  const { unmount } = render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <ToastProvider>
        <MemoryRouter initialEntries={[path]}>
          <NewTaskProvider>
            <Layout>
              <AppRoutes />
            </Layout>
          </NewTaskProvider>
        </MemoryRouter>
      </ToastProvider>
    </QueryClientProvider>,
  );
  return { calls, unmount, user: userEvent.setup() };
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('navigation', () => {
  it('keeps links to the former archive and prompt pages working', async () => {
    renderConsole('/archived');
    expect(await screen.findByRole('tab', { name: '已归档', selected: true })).toBeInTheDocument();
    expect(await screen.findByText('还没有归档任务')).toBeInTheDocument();
  });

  it('opens the prompts tab for the former prompts page', async () => {
    renderConsole('/prompts');
    expect(await screen.findByDisplayValue('ANALYSIS_TEMPLATE')).toBeInTheDocument();
  });

  it('opens the settings section named in the hash, including merged ones', async () => {
    renderConsole('/settings#section-autostart');
    expect(await screen.findByRole('tab', { name: '服务', selected: true })).toBeInTheDocument();
    expect(await screen.findByLabelText('端口')).toHaveValue(1024);
  });
});

describe('new task', () => {
  it('starts with a template and submits only the sections that were filled in', async () => {
    const { calls, user } = renderConsole('/', () => ITEM);
    await user.click(await screen.findByRole('button', { name: '新建任务' }));
    const dialog = within(await screen.findByRole('dialog', { name: '新建任务' }));
    const textarea = dialog.getByLabelText('任务内容');

    expect(textarea).toHaveValue(
      '## 问题描述\n\n\n## 复现步骤\n\n\n## 现状\n\n\n## 期望结果\n',
    );
    expect(dialog.getByRole('button', { name: '创建任务' })).toBeDisabled();

    // The caret is already below the first heading.
    expect(textarea).toHaveFocus();
    await user.keyboard('登录页白屏');
    expect(textarea).toHaveValue(
      '## 问题描述\n登录页白屏\n\n## 复现步骤\n\n\n## 现状\n\n\n## 期望结果\n',
    );
    await user.type(textarea, '正常显示');
    await user.click(dialog.getByRole('button', { name: '创建任务' }));

    await waitFor(() => expect(calls).toHaveLength(1));
    expect(calls[0].body).toEqual({
      repo: 'r1',
      description: '## 问题描述\n登录页白屏\n\n## 期望结果\n正常显示',
      labels: [],
    });
  });

  it('restores the template when the dialog is reopened after clearing the box', async () => {
    const { user } = renderConsole('/');
    const open = await screen.findByRole('button', { name: '新建任务' });
    await user.click(open);
    await user.clear(await screen.findByLabelText('任务内容'));
    await user.keyboard('{Escape}');
    await user.click(open);
    expect((await screen.findByLabelText<HTMLTextAreaElement>('任务内容')).value).toMatch(
      /^## 问题描述\n/,
    );
  });

  it('sends an issue link to the issue endpoint of the repository it names', async () => {
    const { calls, user } = renderConsole('/', () => ITEM);
    await user.click(await screen.findByRole('button', { name: '新建任务' }));
    const dialog = within(await screen.findByRole('dialog', { name: '新建任务' }));

    await user.click(dialog.getByLabelText('任务内容'));
    await user.paste('https://github.com/other/repo/issues/5');
    expect(await dialog.findByText('尚未接入仓库 other/repo')).toBeInTheDocument();
    expect(dialog.getByRole('button', { name: '处理 Issue #5' })).toBeDisabled();

    await user.clear(dialog.getByLabelText('任务内容'));
    await user.paste('https://github.com/acme/gateway/issues/5');
    await user.click(dialog.getByRole('button', { name: '处理 Issue #5' }));

    await waitFor(() => expect(calls).toHaveLength(1));
    expect(calls[0]).toEqual({
      method: 'POST',
      path: '/work-items/trigger',
      body: { repo: 'r1', issue_number: 5 },
    });
  });

  it('creates a task directly by entering an issue number in the GitHub Issue tab', async () => {
    const { calls, user } = renderConsole('/', () => ITEM);
    await user.click(await screen.findByRole('button', { name: '新建任务' }));
    const dialog = within(await screen.findByRole('dialog', { name: '新建任务' }));

    await user.click(dialog.getByRole('tab', { name: 'GitHub Issue' }));
    const issueInput = dialog.getByLabelText('Issue 编号');

    await user.type(issueInput, '0');
    expect(
      dialog.getByText('请输入正整数 Issue 编号（如 42 或 #42）或 GitHub Issue 链接'),
    ).toBeInTheDocument();
    expect(dialog.getByRole('button', { name: '拉取 Issue' })).toBeDisabled();

    await user.clear(issueInput);
    await user.type(issueInput, '42');
    expect(dialog.getByRole('button', { name: '处理 Issue #42' })).toBeEnabled();
    await user.click(dialog.getByRole('button', { name: '处理 Issue #42' }));

    await waitFor(() => expect(calls).toHaveLength(1));
    expect(calls[0]).toEqual({
      method: 'POST',
      path: '/work-items/trigger',
      body: { repo: 'r1', issue_number: 42 },
    });
  });

  it('auto-uploads pasted images, inserts agent path, and previews them inside the input box', async () => {
    const uploadedPath =
      '/Users/demo/Library/Application Support/FlowBench/uploads/01JKTEST_error.png';
    const { calls, user } = renderConsole('/', (call) => {
      if (call.path === '/uploads/images') {
        return {
          id: '01JKTEST_error.png',
          filename: 'error.png',
          stored_name: '01JKTEST_error.png',
          path: uploadedPath,
          url: '/api/v1/uploads/01JKTEST_error.png',
          mime_type: 'image/png',
          size_bytes: 16,
        };
      }
      return { ...ITEM, id: 'r1#problem-1', source_kind: 'problem', external_number: 1 };
    });

    await user.click(await screen.findByRole('button', { name: '新建任务' }));
    const dialog = within(await screen.findByRole('dialog', { name: '新建任务' }));
    const textarea = dialog.getByLabelText('任务内容');

    await user.clear(textarea);
    await user.type(textarea, '点击登录报错：');

    const pngFile = new File([new Uint8Array([0x89, 0x50, 0x4e, 0x47])], 'error.png', {
      type: 'image/png',
    });
    fireEvent.paste(textarea, {
      clipboardData: {
        items: [{ kind: 'file', type: 'image/png', getAsFile: () => pngFile }],
        files: [pngFile],
      },
    });

    await waitFor(() =>
      expect(textarea).toHaveValue(`点击登录报错：\n![error.png](<${uploadedPath}>)`),
    );

    // Inline thumbnail preview is rendered immediately inside the input box.
    const previewStrip = dialog.getByLabelText('已插入图片预览');
    const previewImg = within(previewStrip).getByRole('img', { name: 'error.png' });
    expect(previewImg).toHaveAttribute('src', '/api/v1/uploads/01JKTEST_error.png');

    // Clicking the thumbnail opens the lightbox; pressing Escape closes only the lightbox.
    await user.click(within(previewStrip).getByRole('button', { name: '预览图片 error.png' }));
    expect(screen.getByRole('dialog', { name: '查看大图 error.png' })).toBeInTheDocument();
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog', { name: '查看大图 error.png' })).not.toBeInTheDocument();
    expect(screen.getByRole('dialog', { name: '新建任务' })).toBeInTheDocument();

    // Switching to the GitHub-style Preview tab renders the full Markdown including the image.
    await user.click(dialog.getByRole('tab', { name: '预览' }));
    const previewPane = dialog.getByLabelText('问题描述预览');
    expect(within(previewPane).getByText('点击登录报错：')).toBeInTheDocument();
    expect(within(previewPane).getByRole('img', { name: 'error.png' })).toHaveAttribute(
      'src',
      '/api/v1/uploads/01JKTEST_error.png',
    );

    // Switching back to Edit and removing the image strips its Markdown tag cleanly.
    await user.click(dialog.getByRole('tab', { name: '编辑' }));
    await user.click(dialog.getByRole('button', { name: '移除图片 error.png' }));
    expect(dialog.getByLabelText('任务内容')).toHaveValue('点击登录报错：');
    expect(dialog.queryByLabelText('已插入图片预览')).not.toBeInTheDocument();

    // Re-paste and submit to verify the description carries the local agent-recognizable path.
    fireEvent.paste(dialog.getByLabelText('任务内容'), {
      clipboardData: {
        items: [{ kind: 'file', type: 'image/png', getAsFile: () => pngFile }],
        files: [pngFile],
      },
    });
    await waitFor(() =>
      expect(dialog.getByLabelText('任务内容')).toHaveValue(
        `点击登录报错：\n![error.png](<${uploadedPath}>)`,
      ),
    );

    const submitButton = await dialog.findByRole('button', { name: '创建任务' });
    await user.click(submitButton);
    await waitFor(() =>
      expect(calls.map((c) => c.path)).toEqual(['/uploads/images', '/uploads/images', '/work-items']),
    );
    expect(calls[2].body).toEqual({
      repo: 'r1',
      description: `点击登录报错：\n![error.png](<${uploadedPath}>)`,
      labels: [],
    });
  });
});

describe('task detail', () => {
  const run = (id: string, stage: string, handoff: object | null) => ({
    id,
    work_item_id: 'r1#5',
    stage,
    attempt: 1,
    agent_kind: 'claude',
    thinking_level: 'high',
    status: handoff ? 'succeeded' : 'cancelled',
    cost_usd: 0,
    cli_command_redacted: '',
    handoff_json: handoff,
    started_at: '2026-12-29T00:00:00Z',
  });
  const detail = (item: object, rest: object = {}) => ({
    work_item: { ...ITEM, ...item },
    repository: REPO,
    stage_runs: [],
    blockers: [],
    checkpoints: [],
    ...rest,
  });
  const ANALYSIS = {
    root_cause: '计数器**没有加锁**',
    recommended_approach: '改用原子计数',
    affected_files: ['src/limit.rs'],
  };

  afterEach(() => {
    delete RESPONSES['/work-items/r1%235'];
  });

  it('shows the original text, root cause, solution and result of the newest attempt', async () => {
    RESPONSES['/work-items/r1%235'] = detail(
      { status: 'awaiting_approval', body: '统计值偏小<!-- 模板说明 -->' },
      {
        stage_runs: [
          run('a1', 'analysis', { root_cause: '旧结论' }),
          run('a2', 'analysis', ANALYSIS),
          run('a3', 'analysis', null),
          run('p1', 'plan', { plan_summary: '把计数改为 `AtomicU64`' }),
          run('i1', 'implement', { summary: '已改为原子计数' }),
          run('v1', 'verify', {
            verdict: 'approve',
            checks: [{ name: '单元测试', command: 'cargo test', passed: true }],
          }),
        ],
      },
    );
    renderConsole('/work-items/r1%235');

    const source = within(await screen.findByRole('region', { name: 'Issue 原文' }));
    expect(source.getByText('统计值偏小')).toBeInTheDocument();
    const cause = within(screen.getByRole('region', { name: '问题根因' }));
    expect(cause.getByText('没有加锁').tagName).toBe('STRONG');
    expect(cause.queryByText('旧结论')).not.toBeInTheDocument();
    const solution = within(screen.getByRole('region', { name: '解决方案' }));
    expect(solution.getByText('AtomicU64').tagName).toBe('CODE');
    const result = within(screen.getByRole('region', { name: '实施与验证' }));
    expect(result.getByText('验证通过')).toBeInTheDocument();
    expect(result.getByLabelText('通过')).toBeInTheDocument();
  });

  const RUNS_WITH_REPRODUCTION = [
    run('a1', 'analysis', { ...ANALYSIS, reproduction_steps: ['1. 并发请求 100 次', '查看统计'] }),
    run('i1', 'implement', { summary: '已改为原子计数' }),
  ];

  it('falls back to the reproduction steps for manual verification', async () => {
    RESPONSES['/work-items/r1%235'] = detail(
      { status: 'completed' },
      { stage_runs: RUNS_WITH_REPRODUCTION },
    );
    renderConsole('/work-items/r1%235');
    const steps = within(await screen.findByRole('region', { name: '人工验证步骤' }));
    expect(steps.getByText('来自问题的复现步骤')).toBeInTheDocument();
    expect(steps.getByText('并发请求 100 次')).toBeInTheDocument();
    expect(steps.getAllByRole('listitem')).toHaveLength(2);
  });

  it('shows no manual verification steps before the fix is done', async () => {
    RESPONSES['/work-items/r1%235'] = detail(
      { status: 'verifying' },
      { stage_runs: RUNS_WITH_REPRODUCTION },
    );
    renderConsole('/work-items/r1%235');
    expect(await screen.findByRole('region', { name: '实施与验证' })).toBeInTheDocument();
    expect(screen.queryByRole('region', { name: '人工验证步骤' })).not.toBeInTheDocument();
  });

  it('does not present an older review as the verdict on reworked code', async () => {
    RESPONSES['/work-items/r1%235'] = detail(
      { status: 'verifying' },
      {
        stage_runs: [
          run('i1', 'implement', { summary: '第一版' }),
          run('v1', 'verify', { verdict: 'approve' }),
          run('i2', 'implement', { summary: '第二版' }),
        ],
      },
    );
    renderConsole('/work-items/r1%235');
    const result = within(await screen.findByRole('region', { name: '实施与验证' }));
    expect(result.getByText('第二版')).toBeInTheDocument();
    expect(result.getByText('等待验证')).toBeInTheDocument();
  });

  it('opens on the pending decision and keeps its input while reading the overview', async () => {
    RESPONSES['/work-items/r1%235'] = detail(
      { status: 'paused_for_decision', open_blocker_count: 1 },
      {
        stage_runs: [run('a1', 'analysis', ANALYSIS)],
        blockers: [
          {
            id: 'b1',
            work_item_id: 'r1#5',
            stage: 'analysis',
            local_key: 'b1',
            category: 'ambiguity',
            severity: 'blocking',
            title: '是否兼容旧格式',
            context: '',
            impact: '',
            resume_target: 'next_stage_with_decision',
            options: ['兼容', '不兼容'].map((label) => ({
              id: label,
              label,
              description: '',
              pros: [],
              cons: [],
              effort: 'low',
              risk: 'low',
            })),
            status: 'open',
            created_at: '2026-12-29T00:00:00Z',
          },
        ],
      },
    );
    const { user } = renderConsole('/work-items/r1%235');
    expect(await screen.findByRole('tab', { name: /待决策/, selected: true })).toBeInTheDocument();
    await user.click(screen.getByRole('radio', { name: /^不兼容/ }));

    await user.click(screen.getByRole('tab', { name: '概览' }));
    expect(screen.getByRole('region', { name: '问题根因' })).toBeInTheDocument();
    expect(screen.queryByRole('radio', { name: /^不兼容/ })).not.toBeInTheDocument();

    await user.click(screen.getByRole('tab', { name: /待决策/ }));
    expect(screen.getByRole('radio', { name: /^不兼容/ })).toBeChecked();
  });

  it('links what was already delivered', async () => {
    RESPONSES['/work-items/r1%235'] = detail(
      { status: 'delivered', pr_url: 'https://github.com/acme/gateway/pull/9', pr_number: 9 },
      {
        checkpoints: [
          { id: 1, title: '已推送分支 flowbench/issue-5 并创建 PR #9' },
          { id: 2, title: '已发送 GitHub Issue 评论', detail: 'https://github.com/c/1' },
        ],
      },
    );
    renderConsole('/work-items/r1%235');
    const delivery = within(await screen.findByRole('region', { name: '交付' }));
    expect(delivery.getByRole('link', { name: '#9' })).toHaveAttribute(
      'href',
      'https://github.com/acme/gateway/pull/9',
    );
    expect(delivery.getByRole('link', { name: '已发表' })).toHaveAttribute(
      'href',
      'https://github.com/c/1',
    );
    expect(delivery.getByText('已推送任务分支')).toBeInTheDocument();
    expect(delivery.getByText('未合入')).toBeInTheDocument();
  });
});

describe('task source', () => {
  const PROBLEM = {
    ...ITEM,
    id: 'r1#problem-6',
    source_kind: 'problem',
    external_number: 6,
    title: '导出按钮没有反应',
  } as unknown as WorkItem;
  const HOME = RESPONSES['/work-items'];

  afterEach(() => {
    RESPONSES['/work-items'] = HOME;
    delete RESPONSES['/work-items/r1%235'];
    delete RESPONSES['/work-items/r1%23problem-6'];
  });

  it('tells issues from typed descriptions in the list', async () => {
    RESPONSES['/work-items'] = {
      work_items: [ITEM, PROBLEM],
      archived_count: 0,
      scheduler_paused: false,
    };
    renderConsole('/');
    const issue = within(await screen.findByTestId('task-row-r1#5'));
    expect(issue.getByText('Issue #5')).toBeInTheDocument();
    const problem = within(screen.getByTestId('task-row-r1#problem-6'));
    expect(problem.getByText('问题描述 P-6')).toBeInTheDocument();
  });

  it('opens the issue on GitHub from its row', async () => {
    const url = 'https://github.com/acme/gateway/issues/5';
    RESPONSES['/work-items'] = {
      work_items: [{ ...ITEM, html_url: url }, PROBLEM],
      archived_count: 0,
      scheduler_paused: false,
    };
    renderConsole('/');
    const link = await screen.findByRole('link', { name: '在 GitHub 打开 Issue #5' });
    expect(link).toHaveAttribute('href', url);
    expect(link).toHaveAttribute('target', '_blank');
    // The rest of the row still leads to the task.
    expect(screen.getByRole('link', { name: '限流统计不准' })).toHaveAttribute(
      'href',
      '/work-items/r1%235',
    );
    expect(screen.queryByRole('link', { name: /P-6/ })).not.toBeInTheDocument();
  });

  it.each([
    [ITEM, 'Issue #5'],
    [PROBLEM, '问题描述 P-6'],
  ])('names the source on the task page', async (item, badge) => {
    RESPONSES[`/work-items/${encodeURIComponent(item.id)}`] = {
      work_item: item,
      repository: REPO,
      stage_runs: [],
      blockers: [],
      checkpoints: [],
      artifacts: [],
    };
    renderConsole(`/work-items/${encodeURIComponent(item.id)}`);
    expect(await screen.findByText(badge)).toBeInTheDocument();
  });
});

describe('task list pages', () => {
  const HOME = RESPONSES['/work-items'];
  const rows = () => screen.getAllByTestId(/^task-row-/).length;
  const pager = () => within(screen.getByRole('navigation', { name: '分页' }));

  /** 8 finished tasks, then 47 running ones. */
  const renderList = (path: string) => {
    vi.stubGlobal('scrollTo', vi.fn());
    RESPONSES['/work-items'] = {
      work_items: Array.from({ length: 55 }, (_, i) => ({
        ...ITEM,
        id: `r1#${i + 1}`,
        external_number: i + 1,
        title: `任务 ${i + 1} 号`,
        status: i < 8 ? 'completed' : 'implementing',
      })),
      archived_count: 0,
      scheduler_paused: false,
    };
    return renderConsole(path);
  };

  afterEach(() => {
    RESPONSES['/work-items'] = HOME;
  });

  it('shows 20 tasks per page, running ones before finished ones', async () => {
    const { user } = renderList('/');
    await screen.findByText('任务 9 号');
    expect(rows()).toBe(20);
    expect(pager().getByText('第 1–20 项，共 55 项')).toBeInTheDocument();
    expect(pager().getByLabelText('上一页')).toBeDisabled();
    expect(
      within(pager().getByLabelText('每页条数'))
        .getAllByRole('option')
        .map((option) => option.textContent),
    ).toEqual(['10 条/页', '20 条/页', '50 条/页', '100 条/页', '200 条/页']);

    await user.click(pager().getByLabelText('下一页'));
    expect(screen.getByText('任务 29 号')).toBeInTheDocument();
    expect(screen.queryByText('任务 28 号')).not.toBeInTheDocument();
    expect(window.scrollTo).toHaveBeenCalledWith({ top: 0 });

    await user.click(pager().getByLabelText('第 3 页'));
    expect(rows()).toBe(15);
    expect(screen.getByText('任务 8 号')).toBeInTheDocument();
    expect(pager().getByLabelText('下一页')).toBeDisabled();
  });

  it('lists each group in its own tab, starting at the first page', async () => {
    const { user } = renderList('/?page=2');
    await screen.findByText('任务 29 号');
    await user.click(screen.getByRole('tab', { name: '进行中 47' }));
    expect(pager().getByText('第 1–20 项，共 47 项')).toBeInTheDocument();

    await user.click(screen.getByRole('tab', { name: '已结束 8' }));
    expect(rows()).toBe(8);
    expect(screen.queryByRole('navigation', { name: '分页' })).not.toBeInTheDocument();

    await user.click(screen.getByRole('tab', { name: '已搁置' }));
    expect(screen.getByText('这里还没有任务')).toBeInTheDocument();
  });

  it('returns to the first page when the page size or the search changes', async () => {
    const { user } = renderList('/?page=2');
    await screen.findByText('任务 29 号');
    await user.selectOptions(pager().getByLabelText('每页条数'), '50');
    expect(rows()).toBe(50);
    expect(screen.getByText('任务 9 号')).toBeInTheDocument();

    await user.click(pager().getByLabelText('下一页'));
    expect(rows()).toBe(5);
    fireEvent.change(screen.getByLabelText('筛选任务'), { target: { value: '任务 9 号' } });
    expect(rows()).toBe(1);
    expect(screen.getByText('任务 9 号')).toBeInTheDocument();
  });

  it('searches only once the text composed in an IME is confirmed', async () => {
    const { user } = renderList('/');
    await screen.findByText('任务 9 号');
    const input = screen.getByLabelText('筛选任务');

    fireEvent.compositionStart(input);
    fireEvent.change(input, { target: { value: 'ren wu' } });
    expect(input).toHaveValue('ren wu');
    expect(rows()).toBe(20);

    fireEvent.change(input, { target: { value: '任务 9 号' } });
    fireEvent.compositionEnd(input);
    expect(input).toHaveValue('任务 9 号');
    expect(rows()).toBe(1);

    // A link to the plain list also empties the field.
    await user.click(screen.getByRole('link', { name: 'FlowBench 首页' }));
    expect(input).toHaveValue('');
    expect(rows()).toBe(20);
  });

  it('falls back to the last page when the requested one no longer exists', async () => {
    renderList('/?page=9');
    expect(await screen.findByText('任务 8 号')).toBeInTheDocument();
    expect(pager().getByLabelText('第 3 页')).toHaveAttribute('aria-current', 'page');
  });

  it('keeps the selection across pages and says how much of it is out of sight', async () => {
    const { user } = renderList('/');
    await user.click(await screen.findByLabelText('选择任务 #9 任务 9 号'));
    await user.click(pager().getByLabelText('下一页'));
    expect(screen.getByText('已选 1 项，其中 1 项在其他页')).toBeInTheDocument();

    const toolbar = within(screen.getByRole('toolbar', { name: '批量操作' }));
    await user.click(toolbar.getByText('全选本页'));
    expect(toolbar.getByText('已选 21 项，其中 1 项在其他页')).toBeInTheDocument();
    await user.click(toolbar.getByText('反选本页'));
    expect(toolbar.getByText('已选 1 项，其中 1 项在其他页')).toBeInTheDocument();
  });

  it('has no page controls while everything fits on one page', async () => {
    renderConsole('/');
    await screen.findByText('限流统计不准');
    expect(screen.queryByRole('navigation', { name: '分页' })).not.toBeInTheDocument();
  });
});

describe('active task filters and sorting', () => {
  const HOME = RESPONSES['/work-items'];
  const titles = () =>
    screen.getAllByTestId(/^task-row-/).map((row) => within(row).getAllByRole('link')[0].textContent);

  const renderActive = (path: string) => {
    const make = (n: number, fields: Partial<WorkItem>) => ({
      ...ITEM,
      id: `r1#${n}`,
      external_number: n,
      created_at: new Date(2026, 11, n, 12).toISOString(),
      ...fields,
    });
    RESPONSES['/work-items'] = {
      work_items: [
        make(1, { title: '编码任务', status: 'implementing', current_stage: 'implement' }),
        make(2, { title: '验证任务', status: 'verifying', current_stage: 'verify' }),
        make(3, { title: '排队问题', status: 'queued', source_kind: 'problem' }),
        make(4, { title: '完成任务', status: 'completed' }),
      ],
      archived_count: 0,
      scheduler_paused: false,
    };
    return renderConsole(path);
  };

  afterEach(() => {
    RESPONSES['/work-items'] = HOME;
  });

  it('is absent from the 全部 tab and combines its filters', async () => {
    const { user } = renderActive('/');
    await screen.findByText('编码任务');
    expect(screen.queryByLabelText('任务状态')).not.toBeInTheDocument();

    await user.click(screen.getByRole('tab', { name: '进行中 3' }));
    await user.click(screen.getByLabelText('选择任务 #1 编码任务'));
    await user.selectOptions(screen.getByLabelText('任务来源'), 'GitHub Issue');
    expect(titles()).toEqual(['编码任务', '验证任务']);
    expect(screen.queryByRole('toolbar', { name: '批量操作' })).not.toBeInTheDocument();
    await user.selectOptions(screen.getByLabelText('完成阶段'), '已完成编码实现');
    expect(titles()).toEqual(['验证任务']);
    expect(screen.getByText('1 / 3 项')).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText('任务状态'), '排队中');
    expect(screen.getByText('没有符合筛选条件的任务')).toBeInTheDocument();
    await user.click(screen.getAllByRole('button', { name: '清除筛选' })[0]);
    expect(titles()).toHaveLength(3);
  });

  it('combines with the search and ends with the visit to the tab', async () => {
    const { user } = renderActive('/?view=active&status=queued');
    await screen.findByText('排队问题');
    fireEvent.change(screen.getByLabelText('筛选任务'), { target: { value: '验证' } });
    expect(screen.getByText('没有匹配“验证”的任务')).toBeInTheDocument();
    await user.click(screen.getByText('清除搜索'));
    expect(titles()).toEqual(['排队问题']);

    await user.click(screen.getByRole('tab', { name: '已结束 1' }));
    expect(titles()).toEqual(['完成任务']);
    await user.click(screen.getByRole('tab', { name: '进行中 3' }));
    expect(titles()).toHaveLength(3);
  });

  it('filters by a custom range of days', async () => {
    const { user } = renderActive('/?view=active');
    await user.selectOptions(await screen.findByLabelText('添加日期'), '自定义日期');
    expect(titles()).toHaveLength(3);
    fireEvent.change(screen.getByLabelText('开始日期'), { target: { value: '2026-12-02' } });
    expect(titles()).toEqual(['验证任务', '排队问题']);
    fireEvent.change(screen.getByLabelText('结束日期'), { target: { value: '2026-12-02' } });
    expect(titles()).toEqual(['验证任务']);
    await user.click(screen.getByRole('button', { name: '清除筛选' }));
    expect(screen.queryByLabelText('开始日期')).not.toBeInTheDocument();
    expect(titles()).toHaveLength(3);
  });

  it('sorts in either direction and restores filters and sorting from the URL', async () => {
    const { user } = renderActive('/?view=active&source=issue&sort=created');
    await screen.findByText('编码任务');
    expect(screen.getByLabelText('任务来源')).toHaveValue('issue');
    expect(titles()).toEqual(['验证任务', '编码任务']);
    await user.click(screen.getByRole('button', { name: '降序' }));
    expect(titles()).toEqual(['编码任务', '验证任务']);

    await user.selectOptions(screen.getByLabelText('排序方式'), '按完成阶段');
    expect(screen.getByRole('button', { name: '降序' })).toBeInTheDocument();
    expect(titles()).toEqual(['验证任务', '编码任务']);
    await user.selectOptions(screen.getByLabelText('排序方式'), '默认排序');
    expect(screen.queryByRole('button', { name: '降序' })).not.toBeInTheDocument();
    expect(titles()).toEqual(['编码任务', '验证任务']);
  });
});

describe('filters and sorting of finished and archived tasks', () => {
  const HOME = RESPONSES['/work-items'];
  const ARCHIVED = RESPONSES['/work-items?archived=only'];
  const REPOS = RESPONSES['/repos'];
  const titles = () =>
    screen.getAllByTestId(/^task-row-/).map((row) => within(row).getAllByRole('link')[0].textContent);
  const make = (n: number, fields: Partial<WorkItem>) => ({
    ...ITEM,
    id: `r1#${n}`,
    external_number: n,
    created_at: new Date(2026, 11, n, 12).toISOString(),
    ...fields,
  });
  const SHEET = { source_kind: 'problem', html_url: 'https://feishu.cn/sheets/x' };

  afterEach(() => {
    RESPONSES['/work-items'] = HOME;
    RESPONSES['/work-items?archived=only'] = ARCHIVED;
    RESPONSES['/repos'] = REPOS;
  });

  it('combines status, source and date in the 已结束 tab', async () => {
    RESPONSES['/work-items'] = {
      work_items: [
        make(1, { title: '表格旧任务', status: 'completed', ...SHEET }),
        make(2, { title: '表格新任务', status: 'completed', ...SHEET }),
        make(3, { title: '表格取消任务', status: 'cancelled', ...SHEET }),
        make(4, { title: 'Issue 任务', status: 'completed' }),
        make(5, { title: '编码任务' }),
      ],
      archived_count: 0,
      scheduler_paused: false,
    };
    // 按完成阶段 is kept from the 进行中 tab but means nothing here.
    const { user } = renderConsole('/?view=done&sort=stage');
    await screen.findByText('Issue 任务');
    expect(screen.getByLabelText('排序方式')).toHaveValue('');
    expect(screen.queryByLabelText('完成阶段')).not.toBeInTheDocument();
    expect(screen.queryByLabelText('任务仓库')).not.toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText('任务来源'), '飞书表格');
    expect(titles()).toEqual(['表格旧任务', '表格新任务', '表格取消任务']);
    expect(screen.getByText('3 / 4 项')).toBeInTheDocument();
    await user.selectOptions(screen.getByLabelText('任务状态'), '已完成 3');
    await user.selectOptions(screen.getByLabelText('排序方式'), '按添加时间');
    expect(titles()).toEqual(['表格新任务', '表格旧任务']);

    await user.selectOptions(screen.getByLabelText('添加日期'), '自定义日期');
    fireEvent.change(screen.getByLabelText('开始日期'), { target: { value: '2026-12-03' } });
    expect(screen.getByText('没有符合筛选条件的任务')).toBeInTheDocument();
    await user.click(screen.getAllByRole('button', { name: '清除筛选' })[0]);
    expect(titles()).toHaveLength(4);
    expect(screen.getByLabelText('任务状态')).toHaveValue('');
  });

  it('filters archived tasks and keeps the order of the server by default', async () => {
    RESPONSES['/work-items?archived=only'] = {
      work_items: [
        make(1, { title: '归档 B', status: 'completed', archived_at: '2026-12-30T00:00:00Z' }),
        make(2, {
          title: '归档 A',
          status: 'completed',
          archived_at: '2026-12-29T00:00:00Z',
          ...SHEET,
        }),
      ],
      archived_count: 2,
      scheduler_paused: false,
    };
    const { user } = renderConsole('/?view=archived');
    await screen.findByText('归档 A');
    expect(titles()).toEqual(['归档 B', '归档 A']);
    expect(screen.queryByRole('option', { name: '已取消' })).not.toBeInTheDocument();
    await user.selectOptions(screen.getByLabelText('排序方式'), '按问题标题');
    expect(titles()).toEqual(['归档 A', '归档 B']);

    await user.selectOptions(screen.getByLabelText('任务状态'), '已交付');
    expect(screen.getByText('没有已交付的任务')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '查看全部已归档' }));
    await user.selectOptions(screen.getByLabelText('任务来源'), 'GitHub Issue');
    expect(titles()).toEqual(['归档 B']);
  });

  it('separates the kinds of work in the 待处理 tab once there are several', async () => {
    const serve = (items: WorkItem[]) => {
      RESPONSES['/work-items'] = { work_items: items, archived_count: 0, scheduler_paused: false };
    };
    const decision = make(1, { title: '决策任务', status: 'paused_for_decision' });
    const failed = make(2, { title: '失败任务', status: 'failed' });
    serve([decision]);
    const { unmount } = renderConsole('/?view=attention');
    await screen.findByText('决策任务');
    expect(screen.queryByRole('group', { name: '待处理状态筛选' })).not.toBeInTheDocument();
    unmount();

    serve([decision, failed]);
    const { user } = renderConsole('/?view=attention');
    await user.click(await screen.findByRole('button', { name: '失败 1' }));
    expect(titles()).toEqual(['失败任务']);
    expect(screen.queryByLabelText('任务来源')).not.toBeInTheDocument();
    expect(screen.queryByLabelText('排序方式')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '待审批' }));
    expect(screen.getByText('没有待审批的任务')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '查看全部待处理' }));
    expect(titles()).toHaveLength(2);
  });

  it('keeps the way back when the chosen status is the only filter left in 待处理', async () => {
    RESPONSES['/work-items'] = {
      work_items: [make(1, { title: '决策任务', status: 'paused_for_decision' })],
      archived_count: 0,
      scheduler_paused: false,
    };
    const { user } = renderConsole('/?view=attention&status=failed');
    expect(await screen.findByText('没有失败的任务')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '全部 1' }));
    expect(titles()).toEqual(['决策任务']);
    expect(screen.queryByRole('group', { name: '待处理状态筛选' })).not.toBeInTheDocument();
  });

  it('toggles the tasks with an uncleaned workspace in the 已结束 tab', async () => {
    const workspace = (state: 'present' | 'cleaned') => ({
      workspace: { worktree: state, branch: state, files: state },
    });
    RESPONSES['/work-items'] = {
      work_items: [
        make(1, { title: '已清理任务', status: 'completed', ...workspace('cleaned') }),
        make(2, { title: '占用空间任务', status: 'completed', ...workspace('present') }),
      ],
      archived_count: 0,
      scheduler_paused: false,
    };
    const { user } = renderConsole('/?view=done');
    const toggle = await screen.findByRole('button', { name: '工作区未清理 1' });
    await user.click(toggle);
    expect(toggle).toHaveAttribute('aria-pressed', 'true');
    expect(titles()).toEqual(['占用空间任务']);
    expect(screen.getByText('1 / 2 项')).toBeInTheDocument();
    await user.click(toggle);
    expect(titles()).toHaveLength(2);
  });

  it('leaves the workspace filter out while everything is cleaned up, unless it is on', async () => {
    const cleaned = { worktree: 'cleaned', branch: 'cleaned', files: 'cleaned' } as const;
    RESPONSES['/work-items'] = {
      work_items: [make(1, { title: '已清理任务', status: 'completed', workspace: cleaned })],
      archived_count: 0,
      scheduler_paused: false,
    };
    const { user } = renderConsole('/?view=done&workspace=uncleaned');
    expect(await screen.findByText('没有符合筛选条件的任务')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '工作区未清理' }));
    expect(titles()).toEqual(['已清理任务']);
    expect(screen.queryByRole('button', { name: '工作区未清理' })).not.toBeInTheDocument();
  });

  it('offers the repositories once there is more than one', async () => {
    RESPONSES['/repos'] = { repositories: [REPO, { ...REPO, id: 'r2', name: 'console' }] };
    RESPONSES['/work-items'] = {
      work_items: [
        make(1, { title: '网关任务', status: 'completed' }),
        make(2, { title: '控制台任务', status: 'completed', repo_id: 'r2' }),
        make(3, { title: '编码任务' }),
      ],
      archived_count: 0,
      scheduler_paused: false,
    };
    const { user } = renderConsole('/?view=done');
    await user.selectOptions(await screen.findByLabelText('任务仓库'), 'acme/console');
    expect(titles()).toEqual(['控制台任务']);

    await user.click(screen.getByRole('tab', { name: '进行中 1' }));
    expect(screen.getByLabelText('任务仓库')).toHaveValue('');
    expect(titles()).toEqual(['编码任务']);
    await user.click(screen.getByRole('tab', { name: '全部 3' }));
    expect(screen.queryByLabelText('任务仓库')).not.toBeInTheDocument();
  });
});

describe('confirmations', () => {
  const HOME = RESPONSES['/work-items'];

  afterEach(() => {
    RESPONSES['/work-items'] = HOME;
  });

  it('pauses all tasks only after confirming', async () => {
    const { calls, user } = renderConsole('/', () => ({
      affected_ids: ['r1#5'],
      skipped_decision_ids: [],
      scheduler_paused: true,
    }));
    await screen.findByText('限流统计不准');
    await user.click(screen.getByRole('button', { name: '调度控制' }));
    await user.click(screen.getByRole('menuitem', { name: '全部暂停…' }));
    const dialog = within(await screen.findByRole('dialog', { name: '暂停调度和 1 项任务？' }));
    expect(calls).toEqual([]);

    await user.click(dialog.getByRole('button', { name: '取消' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
    expect(calls).toEqual([]);

    await user.click(screen.getByRole('button', { name: '调度控制' }));
    await user.click(screen.getByRole('menuitem', { name: '全部暂停…' }));
    const reopen = within(await screen.findByRole('dialog', { name: '暂停调度和 1 项任务？' }));
    await user.click(reopen.getByRole('button', { name: '全部暂停' }));
    await waitFor(() => expect(calls.map((c) => c.path)).toEqual(['/work-items/pause-all']));
  });

  it('resumes all tasks only after confirming from both the menu and the paused banner', async () => {
    RESPONSES['/work-items'] = {
      work_items: [
        { ...ITEM, id: 'r1#5', status: 'paused_by_user' },
        { ...ITEM, id: 'r1#6', external_number: 6, title: '等客户回复', status: 'waiting_external' },
      ],
      archived_count: 0,
      scheduler_paused: true,
    };
    const { calls, user } = renderConsole('/', () => ({
      affected_ids: ['r1#5'],
      skipped_decision_ids: [],
      scheduler_paused: false,
    }));
    await screen.findByText('限流统计不准');

    // Trigger from the paused scheduler banner and cancel first
    await user.click(screen.getByRole('button', { name: '恢复调度' }));
    const bannerDialog = within(
      await screen.findByRole('dialog', { name: '恢复调度和 1 项已暂停任务？' }),
    );
    expect(bannerDialog.getByText(/待决策和等待外部回复的任务不会自动恢复/)).toBeInTheDocument();
    expect(calls).toEqual([]);
    await user.click(bannerDialog.getByRole('button', { name: '取消' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
    expect(calls).toEqual([]);

    // Trigger from the scheduler control menu and confirm
    await user.click(screen.getByRole('button', { name: '调度控制' }));
    await user.click(screen.getByRole('menuitem', { name: '全部恢复…' }));
    const menuDialog = within(
      await screen.findByRole('dialog', { name: '恢复调度和 1 项已暂停任务？' }),
    );
    expect(calls).toEqual([]);
    await user.click(menuDialog.getByRole('button', { name: '全部恢复' }));
    await waitFor(() => expect(calls.map((c) => c.path)).toEqual(['/work-items/resume-all']));
  });

  it('cancels all tasks only after confirming', async () => {
    const { calls, user } = renderConsole('/', () => ({
      affected_ids: ['r1#5'],
      skipped_decision_ids: [],
    }));
    await screen.findByText('限流统计不准');
    await user.click(screen.getByRole('button', { name: '调度控制' }));
    await user.click(screen.getByRole('menuitem', { name: '取消全部未完成任务…' }));
    const dialog = within(await screen.findByRole('dialog', { name: '取消 1 项未完成任务？' }));
    expect(calls).toEqual([]);

    await user.click(dialog.getByRole('button', { name: '全部取消' }));
    await waitFor(() => expect(calls.map((c) => c.path)).toEqual(['/work-items/cancel-all']));
  });

  it('removes a repository only after confirming', async () => {
    const { calls, user } = renderConsole('/repos', () => ({ deleted: true }));
    await user.click(await screen.findByRole('button', { name: '更多操作 acme/gateway' }));
    await user.click(screen.getByRole('menuitem', { name: '移除仓库…' }));
    const dialog = within(await screen.findByRole('dialog', { name: '移除 acme/gateway？' }));
    expect(dialog.getByText(/永久删除它的全部任务记录/)).toBeInTheDocument();
    expect(calls).toEqual([]);

    await user.click(dialog.getByRole('button', { name: '移除仓库' }));
    await waitFor(() =>
      expect(calls).toEqual([{ method: 'DELETE', path: '/repos/r1', body: undefined }]),
    );
  });
});

describe('unsaved changes', () => {
  it('keeps pipeline edits across tabs and can discard them', async () => {
    const { calls, user } = renderConsole('/pipeline');
    const thinking = await screen.findByLabelText('分诊分析 思考等级');
    expect(screen.queryByRole('button', { name: '保存' })).not.toBeInTheDocument();

    await user.selectOptions(thinking, 'low');
    expect(screen.getByText('有未保存的修改')).toBeInTheDocument();
    await user.click(screen.getByRole('tab', { name: '执行策略' }));
    await user.click(screen.getByRole('tab', { name: '阶段与模型' }));
    expect(screen.getByLabelText('分诊分析 思考等级')).toHaveValue('low');

    await user.click(screen.getByRole('button', { name: '放弃' }));
    expect(screen.getByLabelText('分诊分析 思考等级')).toHaveValue('high');
    expect(screen.queryByRole('button', { name: '保存' })).not.toBeInTheDocument();
    expect(calls).toEqual([]);
  });

  it('rejects ports the service cannot use before switching address', async () => {
    const { calls, user } = renderConsole('/settings#section-server', ({ body }) => ({
      ...(body as object),
      base_url: 'http://127.0.0.1:2048',
      requires_auth: false,
      rebind_scheduled: false,
    }));
    const port = await screen.findByLabelText('端口');
    const save = screen.getByRole('button', { name: '保存并切换' });
    expect(save).toBeDisabled();

    await user.clear(port);
    await user.type(port, '80');
    expect(screen.getByText('请填写 1024 到 65535 之间的端口')).toBeInTheDocument();
    expect(save).toBeDisabled();

    await user.clear(port);
    await user.type(port, '2048');
    await user.click(save);
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(calls[0]).toEqual({
      method: 'PUT',
      path: '/settings/server',
      body: { host: '127.0.0.1', port: 2048, auth_token: null, apply_immediately: true },
    });
  });
});
