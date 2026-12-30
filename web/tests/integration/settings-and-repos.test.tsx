import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { MemoryRouter } from 'react-router-dom';
import { ToastProvider } from '../../src/components/ToastProvider';
import { ReposPage } from '../../src/pages/ReposPage';
import { SettingsPage } from '../../src/pages/SettingsPage';
import type { GeneralSettings, NotificationSettings, Repository } from '../../src/types';

describe('SettingsPage and ReposPage', () => {
  it('configures global default proxy and per-agent proxy overrides in SettingsPage', async () => {
    const user = userEvent.setup();
    let savedGeneral: GeneralSettings | null = null;
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes('/api/v1/settings/general') && init?.method === 'PUT') {
        savedGeneral = JSON.parse(String(init.body)) as GeneralSettings;
        return new Response(JSON.stringify(savedGeneral), {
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
      if (url.includes('/api/v1/settings/server')) {
        return new Response(
          JSON.stringify({ host: '127.0.0.1', port: 1024, base_url: 'http://127.0.0.1:1024', requires_auth: false }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/settings/proxy/system')) {
        return new Response(
          JSON.stringify({ source: 'macos_scutil', http_proxy: 'http://127.0.0.1:7890' }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/service/autostart')) {
        return new Response(
          JSON.stringify({ platform: 'macos', label: 'dev.flowbench.flowbenchd', installed: true, running: true, autostart_enabled: true, service_file: '', log_file: '', daemon_binary: '' }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({ storage: { home_dir: '', db_file: '', journal_mode: 'wal' }, github: { installed: true, authenticated: true, scopes: [] }, agents: [], server: { host: '127.0.0.1', port: 1024, base_url: '', requires_auth: false } }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter initialEntries={['/settings#section-proxy']}>
            <SettingsPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    expect(await screen.findByText(/当前系统代理：http:\/\/127\.0\.0\.1:7890/)).toBeInTheDocument();
    const opencodeSelect = await screen.findByLabelText('OpenCode代理方式');
    await user.selectOptions(opencodeSelect, 'direct');

    const claudeSelect = screen.getByLabelText('Claude Code代理方式');
    await user.selectOptions(claudeSelect, 'custom');
    const claudeHttp = screen.getByLabelText('Claude Code HTTP 代理');
    await user.type(claudeHttp, 'http://127.0.0.1:8899');

    await user.click(screen.getByRole('button', { name: '保存' }));

    await waitFor(() => {
      expect(savedGeneral).not.toBeNull();
    });
    expect(savedGeneral!.agent_proxy.mode).toBe('system');
    expect(savedGeneral!.agent_proxy_overrides.opencode.mode).toBe('direct');
    expect(savedGeneral!.agent_proxy_overrides.claude.mode).toBe('custom');
    expect(savedGeneral!.agent_proxy_overrides.claude.http_proxy).toBe('http://127.0.0.1:8899');

    vi.unstubAllGlobals();
  });

  it('edits an existing repository via modal including clearing worktree_root and inline query preview', async () => {
    const user = userEvent.setup();
    let repo: Repository = {
      id: 'repo-edit-1',
      owner: 'octocat',
      name: 'demo',
      github_url: 'https://github.com/octocat/demo',
      local_repo_path: '/Users/demo/projects/demo',
      default_branch: 'main',
      worktree_root: '/tmp/custom-wt',
      enabled: true,
      poll_interval_secs: 60,
      issue_filter_query: 'is:issue state:open assignee:@me',
      initial_sync_mode: 'new_only',
      delivery_policy: {
        auto_push: false,
        auto_draft_pr: false,
        auto_comment_analysis: true,
      },
      pipeline_override: null,
      created_at: '2026-12-28T00:00:00Z',
      updated_at: '2026-12-28T00:00:00Z',
    };

    let putBody: Record<string, unknown> | null = null;
    let previewBody: Record<string, unknown> | null = null;

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/repos/repo-edit-1') && init?.method === 'PUT') {
        putBody = JSON.parse(String(init.body)) as Record<string, unknown>;
        repo = {
          ...repo,
          owner: String(putBody.owner ?? repo.owner),
          name: String(putBody.name ?? repo.name),
          github_url: `https://github.com/${String(putBody.owner ?? repo.owner)}/${String(putBody.name ?? repo.name)}`,
          local_repo_path: String(putBody.local_repo_path ?? repo.local_repo_path),
          default_branch: String(putBody.default_branch ?? repo.default_branch),
          worktree_root: (putBody.worktree_root as string | null) ?? null,
          enabled: Boolean(putBody.enabled),
          poll_interval_secs: Number(putBody.poll_interval_secs),
          issue_filter_query: String(putBody.issue_filter_query ?? ''),
          initial_sync_mode: putBody.initial_sync_mode as Repository['initial_sync_mode'],
          delivery_policy: putBody.delivery_policy as Repository['delivery_policy'],
        };
        return new Response(JSON.stringify(repo), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.endsWith('/api/v1/repos/preview-query') && init?.method === 'POST') {
        previewBody = JSON.parse(String(init.body)) as Record<string, unknown>;
        return new Response(
          JSON.stringify({
            normalized_query: `repo:${String(previewBody.owner)}/${String(previewBody.name)} ${String(previewBody.query)}`,
            not_modified: false,
            total_count: 1,
            items: [
              {
                number: 88,
                title: 'Inline preview matched issue',
                html_url: 'https://github.com/acme/flowbench-next/issues/88',
                state: 'open',
                user: { login: 'octocat' },
                labels: [{ name: 'bug' }],
                assignees: [],
                updated_at: '2026-12-28T00:00:00Z',
              },
            ],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/repos')) {
        return new Response(JSON.stringify({ repositories: [repo] }), {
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
          <MemoryRouter initialEntries={['/repos']}>
            <ReposPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    await waitFor(() => {
      expect(screen.getByText('octocat/demo')).toBeInTheDocument();
    });

    await user.click(screen.getByRole('button', { name: '设置 octocat/demo' }));
    const dialog = await screen.findByRole('dialog', { name: '仓库设置' });
    const modal = within(dialog);
    await user.click(modal.getByRole('button', { name: '更多设置' }));

    const slugInput = modal.getByLabelText('GitHub 仓库');
    const pathInput = modal.getByLabelText('本地目录');
    const branchInput = modal.getByLabelText('默认分支');
    const pollInput = modal.getByLabelText('检查间隔（秒）');
    const syncSelect = modal.getByLabelText('首次同步');
    const wtInput = modal.getByLabelText('Worktree 目录');
    const queryInput = modal.getByLabelText('Issue 过滤规则');
    const enabledCb = modal.getByLabelText('自动处理 Issue');
    const draftPrCb = modal.getByLabelText('验证通过后自动创建 Draft PR');

    expect(slugInput).toHaveValue('octocat/demo');
    expect(wtInput).toHaveValue('/tmp/custom-wt');
    expect(enabledCb).toBeChecked();
    expect(draftPrCb).not.toBeChecked();

    await user.clear(slugInput);
    await user.type(slugInput, 'https://github.com/acme/flowbench-next');
    await user.clear(pathInput);
    await user.type(pathInput, '/Users/demo/projects/flowbench-next');
    await user.clear(branchInput);
    await user.type(branchInput, 'develop');
    await user.clear(pollInput);
    await user.type(pollInput, '120');
    await user.selectOptions(syncSelect, 'import_all');
    await user.clear(wtInput);
    await user.clear(queryInput);
    await user.type(queryInput, 'is:issue state:open label:bug');
    await user.click(draftPrCb);

    // Inline query preview works right inside the edit modal
    await user.click(modal.getByRole('button', { name: '测试规则' }));
    await waitFor(() => {
      expect(modal.getByText('Inline preview matched issue')).toBeInTheDocument();
    });
    expect(previewBody).toEqual({
      owner: 'acme',
      name: 'flowbench-next',
      query: 'is:issue state:open label:bug',
    });

    // Turning polling off hides the rule but keeps it
    await user.click(enabledCb);
    expect(modal.queryByLabelText('Issue 过滤规则')).not.toBeInTheDocument();
    await user.click(modal.getByRole('button', { name: '保存' }));

    await waitFor(() => {
      expect(putBody).not.toBeNull();
    });
    expect(putBody).toEqual({
      owner: 'acme',
      name: 'flowbench-next',
      local_repo_path: '/Users/demo/projects/flowbench-next',
      default_branch: 'develop',
      worktree_root: null,
      enabled: false,
      poll_interval_secs: 120,
      issue_filter_query: 'is:issue state:open label:bug',
      initial_sync_mode: 'import_all',
      delivery_policy: {
        auto_push: true,
        auto_draft_pr: true,
        auto_comment_analysis: true,
      },
      commit_conventions: null,
    });
    expect('pipeline_override' in putBody!).toBe(false);

    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });
    expect(screen.getByText('仓库设置已保存')).toBeInTheDocument();
    expect(
      await screen.findByRole('button', { name: '设置 acme/flowbench-next' }),
    ).toBeInTheDocument();
    expect(
      screen.getByText('develop · 仅手动任务 · /Users/demo/projects/flowbench-next'),
    ).toBeInTheDocument();
    expect(screen.getByText('自动 Draft PR')).toBeInTheDocument();

    vi.unstubAllGlobals();
  });

  it('toggles system notifications, requests browser permission, and sends test notification in SettingsPage', async () => {
    const user = userEvent.setup();
    let savedNotifSettings: NotificationSettings = {
      system_notifications_enabled: false,
      on_new_issue: true,
      on_blocker: true,
      on_completed: true,
    };
    const putCalls: NotificationSettings[] = [];
    const createdBrowserNotifs: Array<{ title: string; options?: NotificationOptions }> = [];
    const requestPermissionMock = vi.fn(async () => {
      MockNotification.permission = 'granted';
      return 'granted' as NotificationPermission;
    });

    class MockNotification {
      static permission: NotificationPermission = 'default';
      static requestPermission = requestPermissionMock;
      onclick: (() => void) | null = null;
      close = vi.fn();
      constructor(title: string, options?: NotificationOptions) {
        createdBrowserNotifs.push({ title, options });
      }
    }
    vi.stubGlobal('Notification', MockNotification);

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes('/api/v1/settings/notifications') && init?.method === 'PUT') {
        savedNotifSettings = JSON.parse(String(init.body)) as NotificationSettings;
        putCalls.push(savedNotifSettings);
        return new Response(JSON.stringify(savedNotifSettings), {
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
            notifications: savedNotifSettings,
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/settings/server')) {
        return new Response(
          JSON.stringify({ host: '127.0.0.1', port: 1024, base_url: 'http://127.0.0.1:1024', requires_auth: false }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/settings/proxy/system')) {
        return new Response(JSON.stringify({ source: 'none' }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.includes('/api/v1/service/autostart')) {
        return new Response(
          JSON.stringify({ platform: 'macos', label: 'dev.flowbench.flowbenchd', installed: false, running: false, autostart_enabled: false, service_file: '', log_file: '', daemon_binary: '' }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(
        JSON.stringify({
          storage: { home_dir: '', db_file: '', journal_mode: 'wal' },
          github: { installed: true, authenticated: true, scopes: [] },
          agents: [],
          server: { host: '127.0.0.1', port: 1024, base_url: '', requires_auth: false },
        }),
        { status: 200, headers: { 'Content-Type': 'application/json' } },
      );
    });
    vi.stubGlobal('fetch', fetchMock);

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ToastProvider>
          <MemoryRouter initialEntries={['/settings#section-notifications']}>
            <SettingsPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const masterSwitch = await screen.findByRole('switch', { name: '开启系统通知' });
    expect(masterSwitch).toHaveAttribute('aria-checked', 'false');
    expect(screen.getByLabelText('发现新 Issue')).toBeDisabled();

    // Turn ON master switch -> requests browser permission & persists
    await user.click(masterSwitch);
    await waitFor(() => {
      expect(requestPermissionMock).toHaveBeenCalledTimes(1);
      expect(putCalls.length).toBeGreaterThanOrEqual(1);
    });
    expect(putCalls[0]).toEqual({
      system_notifications_enabled: true,
      on_new_issue: true,
      on_blocker: true,
      on_completed: true,
    });
    await waitFor(() => {
      expect(masterSwitch).toHaveAttribute('aria-checked', 'true');
    });

    // Turn off "任务完成"
    const completedCheckbox = screen.getByLabelText('任务完成');
    expect(completedCheckbox).not.toBeDisabled();
    await user.click(completedCheckbox);
    await waitFor(() => {
      expect(putCalls.length).toBeGreaterThanOrEqual(2);
    });
    expect(putCalls[putCalls.length - 1]).toEqual({
      system_notifications_enabled: true,
      on_new_issue: true,
      on_blocker: true,
      on_completed: false,
    });

    // Send test browser notification
    await user.click(screen.getByRole('button', { name: /发送测试通知/ }));
    await waitFor(() => {
      expect(createdBrowserNotifs.length).toBe(1);
    });
    expect(createdBrowserNotifs[0].title).toContain('FlowBench');

    vi.unstubAllGlobals();
  });

  it('configures global default commit conventions in SettingsPage', async () => {
    const user = userEvent.setup();
    let savedGeneral: Record<string, unknown> = {
      max_concurrency: 3,
      github_pat: null,
      webhook_secret: null,
      agent_binary_overrides: {},
      worktree_retention_days: 14,
      agent_proxy: { mode: 'system' },
      agent_proxy_overrides: {},
      notifications: {
        system_notifications_enabled: false,
        on_new_issue: true,
        on_blocker: true,
        on_completed: true,
      },
      default_commit_conventions: null,
    };

    const putPayloads: Array<Record<string, unknown>> = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/settings/general') && init?.method === 'PUT') {
        const body = JSON.parse(String(init.body)) as Record<string, unknown>;
        putPayloads.push(body);
        savedGeneral = { ...savedGeneral, ...body };
        return new Response(JSON.stringify(savedGeneral), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.endsWith('/api/v1/settings/general')) {
        return new Response(JSON.stringify(savedGeneral), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.endsWith('/api/v1/settings/server')) {
        return new Response(
          JSON.stringify({
            host: '127.0.0.1',
            port: 1024,
            base_url: 'http://127.0.0.1:1024',
            requires_auth: false,
            auth_token: null,
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/doctor')) {
        return new Response(
          JSON.stringify({
            server: {
              host: '127.0.0.1',
              port: 1024,
              base_url: 'http://127.0.0.1:1024',
              requires_auth: false,
            },
            storage: {
              home_dir: '/tmp/flowbench',
              db_file: '/tmp/flowbench/flowbench.db',
              journal_mode: 'wal',
            },
            github: {
              installed: true,
              authenticated: true,
              login: 'octocat',
              scopes: ['repo'],
            },
            agents: [],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/service/autostart')) {
        return new Response(
          JSON.stringify({
            platform: 'macos',
            label: 'dev.flowbench.flowbenchd',
            installed: false,
            running: false,
            autostart_enabled: false,
            service_file: '/tmp/demo.plist',
            log_file: '/tmp/demo.log',
            daemon_binary: '/tmp/flowbenchd',
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/settings/system-proxy')) {
        return new Response(
          JSON.stringify({ source: 'none' }),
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
          <MemoryRouter initialEntries={['/settings']}>
            <SettingsPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const textarea = await screen.findByLabelText('Commit 规范');
    expect(textarea).toHaveValue('');
    expect(screen.queryByRole('button', { name: '保存' })).not.toBeInTheDocument();

    await user.type(textarea, '使用中文单行提交，末尾附 (#issue)');
    await user.click(screen.getByRole('button', { name: '保存' }));

    await waitFor(() => {
      expect(putPayloads.length).toBe(1);
    });
    expect(putPayloads[0].default_commit_conventions).toBe('使用中文单行提交，末尾附 (#issue)');
    // Saving this form must not drop the notification settings it does not show
    expect(putPayloads[0].notifications).toEqual(savedGeneral.notifications);
    await waitFor(() => {
      expect(screen.queryByRole('button', { name: '保存' })).not.toBeInTheDocument();
    });

    // Clearing restores null
    await user.clear(textarea);
    await user.click(screen.getByRole('button', { name: '保存' }));

    await waitFor(() => {
      expect(putPayloads.length).toBe(2);
    });
    expect(putPayloads[1].default_commit_conventions).toBeNull();
    expect(textarea).toHaveValue('');

    // The length of fix summaries is set in the same section
    const limit = screen.getByLabelText('修复总结的字数上限');
    expect(limit).toHaveValue(100);
    fireEvent.change(limit, { target: { value: '60' } });
    await user.click(screen.getByRole('button', { name: '保存' }));
    await waitFor(() => {
      expect(putPayloads[2]?.fix_summary_limit).toBe(60);
    });

    vi.unstubAllGlobals();
  });

  it('configures per-repository commit conventions in ReposPage without forcing pipeline_override', async () => {
    const user = userEvent.setup();
    let repo: Repository = {
      id: 'repo-commit-1',
      owner: 'octocat',
      name: 'demo',
      github_url: 'https://github.com/octocat/demo',
      local_repo_path: '/Users/demo/projects/demo',
      default_branch: 'main',
      worktree_root: null,
      enabled: true,
      poll_interval_secs: 60,
      issue_filter_query: 'is:issue state:open',
      initial_sync_mode: 'new_only',
      delivery_policy: {
        auto_push: false,
        auto_draft_pr: false,
        auto_comment_analysis: false,
      },
      pipeline_override: null,
      commit_conventions: null,
      created_at: '2026-12-29T00:00:00Z',
      updated_at: '2026-12-29T00:00:00Z',
    };

    let lastRepoPut: Record<string, unknown> | null = null;

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/repos/repo-commit-1') && init?.method === 'PUT') {
        lastRepoPut = JSON.parse(String(init.body)) as Record<string, unknown>;
        repo = {
          ...repo,
          commit_conventions: (lastRepoPut.commit_conventions as string | null) ?? null,
        };
        return new Response(JSON.stringify(repo), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (url.endsWith('/api/v1/repos')) {
        return new Response(JSON.stringify({ repositories: [repo] }), {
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
          <MemoryRouter initialEntries={['/repos']}>
            <ReposPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    await user.click(await screen.findByRole('button', { name: '设置 octocat/demo' }));
    const modal = within(await screen.findByRole('dialog', { name: '仓库设置' }));
    await user.click(modal.getByRole('button', { name: '更多设置' }));
    const repoCommitInput = modal.getByLabelText('Commit 规范');
    await user.type(repoCommitInput, '本仓库使用 [[修复]/[[新增] 前缀并附 (#issue)');
    await user.click(modal.getByRole('button', { name: '保存' }));

    await waitFor(() => {
      expect(lastRepoPut).not.toBeNull();
    });
    expect(lastRepoPut!.commit_conventions).toBe('本仓库使用 [修复]/[新增] 前缀并附 (#issue)');
    expect('pipeline_override' in lastRepoPut!).toBe(false);

    await waitFor(() => {
      expect(screen.getByText('独立 Commit 规范')).toBeInTheDocument();
    });
    expect(screen.queryByText('独立流水线')).not.toBeInTheDocument();

    vi.unstubAllGlobals();
  });

  it('toggles autostart using autostart_enabled independently of installed state', async () => {
    const user = userEvent.setup();
    let autostartEnabled = true;
    const togglePayloads: boolean[] = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes('/api/v1/settings/server')) {
        return new Response(
          JSON.stringify({
            host: '127.0.0.1',
            port: 1024,
            base_url: 'http://127.0.0.1:1024',
            requires_auth: false,
            config_file: '/tmp/config.toml',
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/service/autostart') && init?.method === 'POST') {
        const body = JSON.parse(String(init.body)) as { enabled: boolean };
        togglePayloads.push(body.enabled);
        autostartEnabled = body.enabled;
        return new Response(
          JSON.stringify({
            platform: 'linux',
            label: 'dev.flowbench.flowbenchd',
            installed: true,
            running: true,
            autostart_enabled: autostartEnabled,
            service_file: '/tmp/flowbenchd.service',
            log_file: '/tmp/daemon.log',
            daemon_binary: '/usr/local/bin/flowbenchd',
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.includes('/api/v1/service/autostart')) {
        return new Response(
          JSON.stringify({
            platform: 'linux',
            label: 'dev.flowbench.flowbenchd',
            installed: true,
            running: true,
            autostart_enabled: autostartEnabled,
            service_file: '/tmp/flowbenchd.service',
            log_file: '/tmp/daemon.log',
            daemon_binary: '/usr/local/bin/flowbenchd',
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
          <MemoryRouter initialEntries={['/settings#section-server']}>
            <SettingsPage />
          </MemoryRouter>
        </ToastProvider>
      </QueryClientProvider>,
    );

    const autostartSwitch = await screen.findByRole('switch', { name: '开机自启' });
    await waitFor(() => {
      expect(autostartSwitch).toHaveAttribute('aria-checked', 'true');
    });

    await user.click(autostartSwitch);
    await waitFor(() => {
      expect(autostartSwitch).toHaveAttribute('aria-checked', 'false');
    });
    expect(await screen.findByText('已关闭开机自启')).toBeInTheDocument();

    await user.click(autostartSwitch);
    await waitFor(() => {
      expect(autostartSwitch).toHaveAttribute('aria-checked', 'true');
    });
    expect(await screen.findByText('已开启开机自启')).toBeInTheDocument();
    expect(togglePayloads).toEqual([false, true]);

    vi.unstubAllGlobals();
  });
});
