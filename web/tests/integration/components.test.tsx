import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { BlockerDecisionPanel } from '../../src/components/BlockerDecisionPanel';
import { DiffViewer } from '../../src/components/DiffViewer';
import { ProxyConfigEditor } from '../../src/components/ProxyConfigEditor';
import { ResumeActions } from '../../src/components/ResumeActions';
import { StreamLogViewer } from '../../src/components/StreamLogViewer';
import { ToastProvider } from '../../src/components/ToastProvider';
import { SAMPLE_BLOCKER } from '../fixtures/workbench';
import type { DecisionBlocker } from '../../src/types';

describe('Workbench Components', () => {
  it('renders BlockerDecisionPanel with Pros/Cons, recommendation, and submits chosen decision', async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn();

    render(
      <BlockerDecisionPanel
        blockers={[SAMPLE_BLOCKER]}
        isSubmitting={false}
        onSubmit={onSubmit}
      />,
    );

    expect(screen.getByRole('radio', { name: '方案 A：保持 30s 总超时' })).toBeChecked();
    expect(screen.getByText('推荐')).toBeInTheDocument();
    expect(screen.getByText('100% 向后兼容')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: '采纳推荐并继续' })).toBeEnabled();

    // Other options stay collapsed until compared or picked
    expect(screen.queryByText('可能破坏公共配置结构体')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '对比全部优缺点' }));
    expect(screen.getByText('可能破坏公共配置结构体')).toBeInTheDocument();

    // Select Option B and add custom instruction
    await user.click(screen.getByRole('radio', { name: '方案 B：扩展为 60s 可配置窗口' }));
    await user.click(screen.getByRole('button', { name: '补充要求' }));
    await user.type(screen.getByLabelText('补充要求（可选）'), '补充向后兼容默认值');
    await user.click(screen.getByRole('button', { name: '确认并继续' }));

    expect(onSubmit).toHaveBeenCalledTimes(1);
    expect(onSubmit).toHaveBeenCalledWith({
      decisions: [
        {
          blocker_id: 'blk-01',
          selected_option_id: 'opt-b',
          custom_instruction: '补充向后兼容默认值',
        },
      ],
      resume_target_override: undefined,
    });
  });

  it('copies terminal resume command from ResumeActions', async () => {
    const user = userEvent.setup();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    });

    render(
      <ToastProvider>
        <ResumeActions command="cd '/tmp/wt/issue-1' && claude --resume 'sid-123'" />
      </ToastProvider>,
    );

    await user.click(screen.getByRole('button', { name: '复制终端恢复命令' }));
    expect(writeText).toHaveBeenCalledWith("cd '/tmp/wt/issue-1' && claude --resume 'sid-123'");
  });

  it('switches between system, custom, and direct proxy modes in ProxyConfigEditor', async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();

    const { rerender } = render(
      <ProxyConfigEditor title="默认" value={{ mode: 'system' }} onChange={onChange} />,
    );

    const modeSelect = screen.getByLabelText('默认代理方式');
    expect(modeSelect).toHaveValue('system');
    expect(screen.queryByRole('option', { name: '跟随默认' })).not.toBeInTheDocument();
    await user.selectOptions(modeSelect, 'custom');
    expect(onChange).toHaveBeenCalledWith({ mode: 'custom' });

    rerender(
      <ProxyConfigEditor
        title="默认"
        value={{ mode: 'custom', http_proxy: '' }}
        onChange={onChange}
      />,
    );
    await user.click(screen.getByLabelText('默认 HTTP 代理'));
    await user.paste('http://127.0.0.1:8888');
    expect(onChange).toHaveBeenLastCalledWith({
      mode: 'custom',
      http_proxy: 'http://127.0.0.1:8888',
    });

    await user.selectOptions(screen.getByLabelText('默认代理方式'), 'direct');
    expect(onChange).toHaveBeenLastCalledWith({ mode: 'direct', http_proxy: '' });
  });

  it('filters files interactively in DiffViewer and filters events in StreamLogViewer', async () => {
    const user = userEvent.setup();

    render(
      <ToastProvider>
        <DiffViewer
          diff={{
            branch_name: 'flowbench/ui-polish',
            base_commit_sha: '1111111aaaa',
            head_commit_sha: '2222222bbbb',
            total_additions: 2,
            total_deletions: 1,
            untracked_files: [],
            files: [
              { path: 'src/a.ts', additions: 1, deletions: 0, status: 'M' },
              { path: 'src/b.ts', additions: 1, deletions: 1, status: 'M' },
            ],
            diff_text: [
              'diff --git a/src/a.ts b/src/a.ts',
              '@@ -1 +1,2 @@',
              '+export const alpha = 1;',
              'diff --git a/src/b.ts b/src/b.ts',
              '@@ -1 +1 @@',
              '-export const beta = 0;',
              '+export const beta = 2;',
            ].join('\n'),
          }}
        />
        <StreamLogViewer
          logs={{
            run_id: 'run-1',
            stderr: '',
            raw_stdout_tail: '',
            events: [
              {
                timestamp: '2026-12-28T10:00:01Z',
                kind: 'step',
                title: 'Running cargo check',
                detail: 'workspace clean',
              },
              {
                timestamp: '2026-12-28T10:00:05Z',
                kind: 'tool',
                title: 'Edited DashboardPage.tsx',
                detail: null,
              },
            ],
          }}
          liveEvents={[]}
        />
      </ToastProvider>,
    );

    expect(screen.getByText('+export const alpha = 1;')).toBeInTheDocument();
    expect(screen.getByText('+export const beta = 2;')).toBeInTheDocument();

    // Filter diff to src/b.ts only
    await user.selectOptions(screen.getByLabelText('查看文件'), 'src/b.ts');
    expect(screen.queryByText('+export const alpha = 1;')).not.toBeInTheDocument();
    expect(screen.getByText('+export const beta = 2;')).toBeInTheDocument();

    // Filter back to all files
    await user.selectOptions(screen.getByLabelText('查看文件'), '');
    expect(screen.getByText('+export const alpha = 1;')).toBeInTheDocument();

    // Filter StreamLogViewer events
    const logSearch = screen.getByLabelText('筛选日志');
    await user.type(logSearch, 'DashboardPage');
    expect(screen.queryByText('Running cargo check')).not.toBeInTheDocument();
    expect(screen.getByText('Edited DashboardPage.tsx')).toBeInTheDocument();
  });

  it('supports deferring missing_info blockers to waiting_external with optional GitHub comment', async () => {
    const user = userEvent.setup();
    const onWaitExternal = vi.fn();
    const missingBlocker: DecisionBlocker = {
      ...SAMPLE_BLOCKER,
      id: 'blk-qa',
      local_key: 'qa-missing',
      category: 'missing_info',
      title: '缺少 QA 复测日志确认',
      context: '请确认导出重试日志是否包含超时记录',
    };

    render(
      <BlockerDecisionPanel
        blockers={[missingBlocker]}
        isSubmitting={false}
        isGitHubIssue={true}
        onSubmit={vi.fn()}
        onWaitExternal={onWaitExternal}
      />,
    );

    await user.click(screen.getByRole('button', { name: '等待外部回复…' }));
    const noteInput = screen.getByLabelText('等待外部回复说明');
    expect(noteInput).toHaveValue('缺少 QA 复测日志确认');

    await user.click(screen.getByText('同时在 GitHub Issue 发表追问评论'));
    const commentBox = screen.getByLabelText('GitHub 追问评论正文');
    await user.clear(commentBox);
    await user.type(commentBox, '请使用最新测试构建复测并回传日志');

    await user.click(screen.getByRole('button', { name: '发表评论并等待' }));
    expect(onWaitExternal).toHaveBeenCalledTimes(1);
    expect(onWaitExternal).toHaveBeenCalledWith({
      note: '缺少 QA 复测日志确认',
      post_comment: true,
      comment_body: '请使用最新测试构建复测并回传日志',
    });
  });
});
