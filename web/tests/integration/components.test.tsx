import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { AgentTranscript } from '../../src/components/AgentTranscript';
import { BlockerDecisionPanel } from '../../src/components/BlockerDecisionPanel';
import { DiffViewer } from '../../src/components/DiffViewer';
import { ImagePreviewModal } from '../../src/components/ImagePreviewModal';
import { ProxyConfigEditor } from '../../src/components/ProxyConfigEditor';
import { ResumeActions } from '../../src/components/ResumeActions';
import { StageDots } from '../../src/components/StageDots';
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
    expect(screen.getByRole('button', { name: '采纳推荐并继续' })).toBeEnabled();

    // Only what is needed to decide shows at first
    expect(screen.getByText(SAMPLE_BLOCKER.brief!)).toBeInTheDocument();
    expect(screen.getByText('慢网络下更容易成功，但要新增配置项')).toBeInTheDocument();
    expect(screen.queryByText(SAMPLE_BLOCKER.context)).not.toBeInTheDocument();
    expect(screen.queryByText('100% 向后兼容')).not.toBeInTheDocument();
    expect(screen.queryByText('改动面最小且向后兼容')).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: '技术依据' }));
    expect(screen.getByText(SAMPLE_BLOCKER.context)).toBeInTheDocument();
    expect(screen.getByText('影响：影响外部调用方 SLA')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: '方案详情' }));
    expect(screen.getByText('100% 向后兼容')).toBeInTheDocument();
    expect(screen.getByText('可能破坏公共配置结构体')).toBeInTheDocument();
    expect(screen.getByText('新增 ClientConfig 重试配置')).toBeInTheDocument();
    expect(screen.getByText('改动面最小且向后兼容')).toBeInTheDocument();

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

  it('falls back to the evidence and descriptions of blockers recorded without a summary', async () => {
    const user = userEvent.setup();
    render(
      <BlockerDecisionPanel
        blockers={[
          {
            ...SAMPLE_BLOCKER,
            brief: '',
            context: '`src/retry.rs` 有总超时上限',
            options: SAMPLE_BLOCKER.options.map((o) => ({ ...o, effect: undefined })),
          },
        ]}
        isSubmitting={false}
        onSubmit={vi.fn()}
      />,
    );

    expect(screen.getByText('src/retry.rs').tagName).toBe('CODE');
    expect(screen.queryByRole('button', { name: '技术依据' })).not.toBeInTheDocument();
    expect(screen.getByText('在 30s 预算内执行截断指数退避')).toHaveClass('line-clamp-2');

    await user.click(screen.getByRole('button', { name: '方案详情' }));
    expect(screen.getByText('在 30s 预算内执行截断指数退避')).not.toHaveClass('line-clamp-2');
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

  it('filters files interactively in DiffViewer', async () => {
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
  });

  it('shows what the agent says, with tool calls folded and raw events hidden', async () => {
    const user = userEvent.setup();
    const raw = (second: number, value: unknown) => ({
      timestamp: `2026-12-28T10:00:0${second}Z`,
      kind: 'event',
      title: 'RAW_EVENT_TITLE',
      detail: 'RAW_EVENT_DETAIL',
      raw: value,
    });
    const logs = {
      run_id: 'run-1',
      stderr: '',
      raw_stdout_tail: 'RAW_STDOUT',
      events: [
        raw(1, { type: 'assistant', message: { content: [{ type: 'text', text: '已**定位**问题' }] } }),
        raw(2, {
          type: 'assistant',
          message: {
            content: [
              { type: 'tool_use', id: 't1', name: 'Bash', input: { command: 'cargo check', description: '检查编译' } },
            ],
          },
        }),
      ],
    };
    const view = (running: boolean) => (
      <ToastProvider>
        <AgentTranscript logs={logs} liveEvents={[]} running={running} />
      </ToastProvider>
    );
    const { rerender } = render(view(true));

    expect(screen.getByText('定位').tagName).toBe('STRONG');
    expect(screen.queryByText(/RAW_/)).not.toBeInTheDocument();
    // The step in progress is named; its command stays folded.
    expect(screen.getByText('检查编译')).toBeInTheDocument();
    expect(screen.queryByText('cargo check')).not.toBeInTheDocument();

    rerender(view(false));
    expect(screen.queryByText('检查编译')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '运行 1 条命令' }));
    await user.click(screen.getByRole('button', { name: '检查编译' }));
    expect(screen.getByText('cargo check')).toBeInTheDocument();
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

  it('waits for outside help when the picked option needs it, unless told to go on', async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn();
    const [first, second] = SAMPLE_BLOCKER.options;
    const blocker: DecisionBlocker = {
      ...SAMPLE_BLOCKER,
      options: [
        {
          ...first!,
          external_assist: {
            party: '社区后端',
            request: '给官方帖补齐 Mac 归属',
            evidence: '接口返回空列表',
            done_when: '筛选 Mac 时能返回官方帖',
          },
        },
        second!,
      ],
    };
    render(
      <BlockerDecisionPanel
        blockers={[blocker]}
        isSubmitting={false}
        onSubmit={onSubmit}
        onWaitExternal={vi.fn()}
      />,
    );

    expect(screen.getByText('需要外部协助：社区后端')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: '等待外部回复…' })).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '方案详情' }));
    expect(screen.getByText('筛选 Mac 时能返回官方帖')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: '采纳并等待协助' }));
    expect(onSubmit.mock.lastCall![0].resume_target_override).toBeUndefined();

    await user.selectOptions(screen.getByLabelText('恢复策略'), '不等待，进入下一阶段');
    await user.click(screen.getByRole('button', { name: '采纳推荐并继续' }));
    expect(onSubmit.mock.lastCall![0].resume_target_override).toBe('next_stage_with_decision');

    // An option that needs nobody else is not affected.
    await user.selectOptions(screen.getByLabelText('恢复策略'), '不等待，进入下一阶段');
    await user.click(screen.getByRole('radio', { name: second!.label }));
    expect(screen.getByRole('option', { name: '按建议继续' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: '等待外部回复…' })).toBeInTheDocument();
  });

  it('leads to the handover when everything is left to someone outside', () => {
    const [first, second] = SAMPLE_BLOCKER.options;
    const blocker = (stage: string): DecisionBlocker => ({
      ...SAMPLE_BLOCKER,
      stage,
      options: [
        {
          ...first!,
          external_assist: {
            party: '社区后台团队',
            request: '发布页增加展示端选择',
            evidence: '发布页没有展示端选项',
            done_when: '发布时可以选择展示端',
            closes_task: true,
          },
        },
        second!,
      ],
    });
    const panel = (stage: string) => (
      <BlockerDecisionPanel blockers={[blocker(stage)]} isSubmitting={false} onSubmit={vi.fn()} />
    );
    const { rerender } = render(panel('analysis'));
    expect(screen.getByText('完全由外部处理：社区后台团队')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: '采纳并转交' })).toBeInTheDocument();

    // Once code may have been changed the task waits instead.
    rerender(panel('implement'));
    expect(screen.getByRole('button', { name: '采纳并等待协助' })).toBeInTheDocument();
  });

  it('fits images to the fixed preview stage and handles Safari gesture and keyboard zoom in ImagePreviewModal', async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();

    const resizeCallbacks: ResizeObserverCallback[] = [];
    const OriginalRO = globalThis.ResizeObserver;
    globalThis.ResizeObserver = class {
      constructor(cb: ResizeObserverCallback) {
        resizeCallbacks.push(cb);
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    } as typeof ResizeObserver;

    try {
      render(
        <ImagePreviewModal
          images={[
            {
              id: 'img-1',
              src: '/api/v1/uploads/small.png',
              alt: '小图示例',
              isLocalUpload: true,
            },
          ]}
          activeIndex={0}
          onSelectIndex={vi.fn()}
          onClose={onClose}
        />,
      );

      const dialog = screen.getByRole('dialog', { name: '小图示例' });
      // Single image hides navigation arrows and index counter.
      expect(within(dialog).queryByRole('button', { name: '上一张' })).not.toBeInTheDocument();
      expect(within(dialog).queryByRole('button', { name: '下一张' })).not.toBeInTheDocument();
      expect(within(dialog).queryByText('1 / 1')).not.toBeInTheDocument();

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
      act(() => {
        for (const cb of resizeCallbacks) {
          cb([], {} as ResizeObserver);
        }
      });

      const img = within(dialog).getByRole('img', { name: '小图示例' });
      Object.defineProperty(img, 'naturalWidth', { value: 200, configurable: true });
      Object.defineProperty(img, 'naturalHeight', { value: 100, configurable: true });
      fireEvent.load(img);

      // Small 200x100 image scales up cleanly to fill the 1000x600 preview stage without cropping.
      expect(img).toHaveStyle({ width: '1000px', height: '500px' });

      // Safari trackpad pinch gesture (gesturestart / gesturechange / gestureend)
      const gestureStart = new Event('gesturestart', { bubbles: true, cancelable: true });
      Object.assign(gestureStart, { scale: 1, clientX: 500, clientY: 300 });
      fireEvent(stage, gestureStart);
      expect(gestureStart.defaultPrevented).toBe(true);

      const gestureChange = new Event('gesturechange', { bubbles: true, cancelable: true });
      Object.assign(gestureChange, { scale: 1.8, clientX: 500, clientY: 300 });
      fireEvent(stage, gestureChange);
      expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('180%');

      const gestureEnd = new Event('gestureend', { bubbles: true, cancelable: true });
      Object.assign(gestureEnd, { scale: 1.8 });
      fireEvent(stage, gestureEnd);

      // Keyboard zoom shortcuts (+, -, 0)
      await user.keyboard('0');
      expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('100%');
      await user.keyboard('+');
      expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('125%');
      await user.keyboard('-');
      expect(within(dialog).getByTestId('image-preview-zoom-ratio')).toHaveTextContent('100%');

      await user.click(within(dialog).getByRole('button', { name: '关闭图片预览' }));
      expect(onClose).toHaveBeenCalledTimes(1);
    } finally {
      globalThis.ResizeObserver = OriginalRO;
    }
  });

  it('names the hovered stage and its time in StageDots', async () => {
    const user = userEvent.setup();
    const { container, rerender } = render(
      <StageDots
        item={{
          status: 'implementing',
          current_stage: 'implement',
          stage_timings: [
            { stage: 'analysis', runs: 1, finished_ms: 95_000 },
            {
              stage: 'implement',
              runs: 2,
              finished_ms: 60_000,
              running_since: new Date(Date.now() - 3_600_000).toISOString(),
            },
          ],
        }}
      />,
    );
    const segment = (stage: string) => container.querySelector(`[data-stage="${stage}"]`)!;
    expect(screen.queryByRole('tooltip')).not.toBeInTheDocument();

    await user.hover(segment('analysis'));
    expect(screen.getByRole('tooltip')).toHaveTextContent('分诊分析完成耗时 1 分 35 秒');

    // Earlier runs and the one in progress add up.
    await user.hover(segment('implement'));
    expect(screen.getByRole('tooltip')).toHaveTextContent(
      '编码实现进行中耗时 1 小时 1 分（共 2 次）',
    );

    await user.hover(segment('verify'));
    expect(screen.getByRole('tooltip')).toHaveTextContent(/^验证审查未开始$/);
    await user.unhover(segment('verify'));
    expect(screen.queryByRole('tooltip')).not.toBeInTheDocument();
    expect(segment('integrate')).toBeNull();

    rerender(
      <StageDots
        item={{
          status: 'completed',
          current_stage: 'deliver',
          stage_timings: [{ stage: 'integrate', runs: 1, finished_ms: 8_000 }],
        }}
      />,
    );
    await user.hover(segment('integrate'));
    expect(screen.getByRole('tooltip')).toHaveTextContent('合入校验完成耗时 8 秒');
  });
});
