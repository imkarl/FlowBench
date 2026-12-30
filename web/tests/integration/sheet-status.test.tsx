import { afterEach, describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { SourceCard } from '../../src/components/TaskOverview';
import { ToastProvider } from '../../src/components/ToastProvider';
import type { SheetStatus, WorkItem } from '../../src/types';

const item = {
  id: 'repo#problem-1',
  source_kind: 'problem',
  html_url: 'https://t.feishu.cn/wiki/T?sheet=s1',
  body: '正文',
  labels: [],
} as unknown as WorkItem;

function show(patch: Partial<SheetStatus> | null) {
  const status: SheetStatus | null = patch && {
    column: 8,
    header: '状态',
    row_number: 3,
    phase: 'in_progress',
    pending: false,
    result: null,
    ...patch,
  };
  render(
    <QueryClientProvider client={new QueryClient()}>
      <ToastProvider>
        <SourceCard item={item} sheetStatus={status} />
      </ToastProvider>
    </QueryClientProvider>,
  );
}

const result = (outcome: 'updated' | 'skipped' | 'failed', message: string) => ({
  phase: 'in_progress' as const,
  outcome,
  message,
  at: '2026-12-30T00:00:00Z',
});

afterEach(() => vi.unstubAllGlobals());

describe('sheet status of an imported task', () => {
  it('stays out of the way without a status column', () => {
    show(null);
    expect(screen.queryByRole('group', { name: '表格状态' })).not.toBeInTheDocument();
  });

  it('shows what was changed', () => {
    show({ result: result('updated', 'I3：「待认领」→「开发中」') });
    const line = within(screen.getByRole('group', { name: '表格状态' }));
    expect(line.getByText('I3：「待认领」→「开发中」')).toBeInTheDocument();
    expect(line.queryByRole('button')).not.toBeInTheDocument();
  });

  it('does not show the result of an earlier phase', () => {
    show({
      phase: 'ready_for_acceptance',
      pending: true,
      result: result('updated', 'I3：「待认领」→「开发中」'),
    });
    expect(screen.getByRole('group', { name: '表格状态' })).toHaveTextContent('正在更新…');
  });

  it('explains why nothing was changed and offers another try', async () => {
    const fetch = vi.fn(async () => new Response('{}', { status: 200 }));
    vi.stubGlobal('fetch', fetch);
    show({ result: result('skipped', 'I3 当前是「验收通过」，没有修改') });
    expect(screen.getByText('I3 当前是「验收通过」，没有修改')).toBeInTheDocument();
    await userEvent.click(screen.getByRole('button', { name: '重试' }));
    await waitFor(() =>
      expect(fetch).toHaveBeenCalledWith(
        '/api/v1/work-items/repo%23problem-1/sheet-status/retry',
        expect.objectContaining({ method: 'POST' }),
      ),
    );
  });
});
