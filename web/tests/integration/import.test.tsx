import { afterEach, describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { SourceBadge } from '../../src/components/SourceBadge';
import { ToastProvider } from '../../src/components/ToastProvider';
import { ImportPage } from '../../src/pages/ImportPage';
import type { ImportDetail, ImportRow } from '../../src/types';

function makeRow(n: number, patch: Partial<ImportRow> = {}): ImportRow {
  const prefix = '【问题记录】';
  return {
    id: `r${n}`,
    sheet_id: 's1',
    sheet_name: '验收',
    row_number: n,
    content: { title: `问题 ${n}`, sections: [] },
    selected: true,
    images: [],
    duplicate: null,
    duplicate_action: 'pending',
    incomplete: [],
    incomplete_action: 'pending',
    enrichment: {
      status: 'idle',
      output: null,
      error: null,
      review: 'pending',
      reviewed: null,
      input_tokens: 0,
      output_tokens: 0,
      cost_usd: 0,
    },
    work_item_id: null,
    imported: false,
    error: null,
    prefix,
    skipped: false,
    blocking_reason: null,
    task_title: `${prefix}问题 ${n}`,
    task_body: `正文 ${n}`,
    ...patch,
  };
}

function makeDetail(step: ImportDetail['session']['step'], rows: ImportRow[]): ImportDetail {
  return {
    session: {
      id: 'ses',
      repo_id: 'repo',
      doc_url: 'https://t.feishu.cn/wiki/T',
      doc_title: '问题记录',
      identity: 'user',
      sheets: [
        { sheet_id: 's1', sheet_name: '验收', row_count: 4, column_count: 2, hidden: false },
        { sheet_id: 's2', sheet_name: '历史', row_count: 9, column_count: 2, hidden: false },
      ],
      configs: [
        { sheet_id: 's1', header_row: 1, title_column: null, fields: [], filters: [] },
      ],
      step,
      start_mode: 'queue',
      updated_at: '2026-12-29T00:00:00Z',
      finished_at: null,
    },
    rows,
    enriching: false,
    enrich_spec: {
      agent: 'claude',
      model: null,
      thinking_level: 'default',
      permission_mode: 'read_only',
      session_strategy: 'fresh',
      timeout_secs: 300,
      extra_args: [],
    },
  };
}

const SHEET = {
  data: {
    sheet_id: 's1',
    sheet_name: '验收',
    revision: 1,
    column_count: 2,
    rows: [
      { row: 1, cells: [{ text: '问题描述' }, { text: '指派给' }] },
      { row: 2, cells: [{ text: '崩溃' }, { text: '@甲', mentions: ['@甲'] }] },
      { row: 3, cells: [{ text: '闪退' }, { text: '@乙', mentions: ['@乙'] }] },
    ],
  },
  suggested: {
    sheet_id: 's1',
    header_row: 1,
    title_column: 0,
    fields: [{ column: 0, role: 'problem' }],
    filters: [],
  },
};

/** A small server: PUT config and PATCH rows change the detail that every call returns. */
function setup(initial: ImportDetail) {
  const server = {
    detail: initial,
    calls: [] as Array<{ method: string; url: string; body: Record<string, unknown> }>,
  };
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input).replace('/api/v1', '');
      const method = init?.method ?? 'GET';
      const body = init?.body ? JSON.parse(String(init.body)) : undefined;
      if (method !== 'GET') server.calls.push({ method, url, body });
      let result: unknown = server.detail;
      if (url.includes('/sheets/')) result = SHEET;
      else if (url.startsWith('/agents/catalog')) result = { agents: [] };
      else if (method === 'PUT') {
        const { enrich_spec, ...session } = body;
        void enrich_spec;
        server.detail = { ...server.detail, session: { ...server.detail.session, ...session } };
        result = server.detail;
      } else if (method === 'PATCH') {
        const { row_ids, review, ...patch } = body;
        server.detail = {
          ...server.detail,
          rows: server.detail.rows.map((r) =>
            row_ids.includes(r.id)
              ? {
                  ...r,
                  ...patch,
                  enrichment: review ? { ...r.enrichment, review } : r.enrichment,
                }
              : r,
          ),
        };
        result = server.detail;
      }
      return new Response(JSON.stringify(result), { status: 200 });
    }),
  );
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <ToastProvider>
        <MemoryRouter initialEntries={['/import/ses']}>
          <Routes>
            <Route path="/import/:id" element={<ImportPage />} />
          </Routes>
        </MemoryRouter>
      </ToastProvider>
    </QueryClientProvider>,
  );
  return server;
}

afterEach(() => vi.unstubAllGlobals());

describe('ImportPage', () => {
  it('suggests columns, filters by a header, and scans with that setup', async () => {
    const user = userEvent.setup();
    const server = setup(makeDetail('columns', []));
    await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('符合条件 2 条'));

    await user.click(screen.getByRole('button', { name: '设置列 指派给' }));
    await user.click(screen.getByRole('checkbox', { name: /@乙/ }));
    expect(screen.getByRole('status')).toHaveTextContent('符合条件 1 条');
    expect(screen.queryByText('崩溃')).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: '下一步：确认问题' }));
    await waitFor(() => expect(server.calls.some((c) => c.url.endsWith('/scan'))).toBe(true));
    const saved = server.calls.filter((c) => c.method === 'PUT').at(-1)!;
    expect(saved.body.configs).toEqual([
      { ...SHEET.suggested, filters: [{ column: 1, values: ['@乙'] }] },
    ]);
  });

  it('lets the user pick the status column and says what will be changed', async () => {
    const user = userEvent.setup();
    const server = setup(makeDetail('columns', []));
    const select = await screen.findByRole('combobox', { name: '状态列' });
    expect(select).toHaveValue('');
    expect(screen.queryByText(/任务开始处理时/)).not.toBeInTheDocument();

    await user.selectOptions(select, 'B · 指派给');
    expect(screen.getByText(/任务开始处理时/)).toHaveTextContent('「指派给」列');
    await user.click(screen.getByRole('button', { name: '下一步：确认问题' }));
    await waitFor(() => expect(server.calls.some((c) => c.url.endsWith('/scan'))).toBe(true));
    const saved = server.calls.filter((c) => c.method === 'PUT').at(-1)!;
    expect(saved.body.configs).toEqual([{ ...SHEET.suggested, status_column: 1 }]);
  });

  it('names the status column again before importing', async () => {
    const detail = makeDetail('commit', [makeRow(2)]);
    detail.session.configs[0].status_column = 1;
    setup(detail);
    expect(await screen.findByText(/会更新表格中的状态/)).toHaveTextContent('「验收」的 B 列');
  });

  it('applies a bulk decision to all duplicates before moving on', async () => {
    const user = userEvent.setup();
    const duplicate: ImportRow['duplicate'] = {
      kind: 'similar',
      tasks: [{ id: 'repo#problem-1', title: '旧任务', status: 'queued', archived: false }],
      other_rows: [],
    };
    const server = setup(
      makeDetail('duplicates', [makeRow(2, { duplicate }), makeRow(3, { duplicate }), makeRow(4)]),
    );
    const next = await screen.findByRole('button', { name: '下一步：导入' });
    expect(next).toBeDisabled();
    expect(screen.queryByText('问题 4')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: '全部仍然导入' }));
    await waitFor(() => expect(next).toBeEnabled());
    expect(server.calls[0].body).toEqual({ row_ids: ['r2', 'r3'], duplicate_action: 'import' });
  });

  it('asks only about changed rows and leaves the same ones out', async () => {
    const user = userEvent.setup();
    const tasks = [
      { id: 'repo#problem-1', title: '旧任务', status: 'queued' as const, archived: false },
    ];
    const server = setup(
      makeDetail('duplicates', [
        makeRow(2, {
          duplicate: { kind: 'imported', tasks, other_rows: [] },
          duplicate_action: 'skip',
          skipped: true,
        }),
        makeRow(3, {
          duplicate: { kind: 'same_problem', tasks, other_rows: ['验收 第 4 行'] },
          duplicate_action: 'skip',
          skipped: true,
        }),
        makeRow(4, {
          duplicate: { kind: 'same_details', tasks, other_rows: ['验收 第 3 行'] },
          duplicate_action: 'import',
        }),
      ]),
    );
    // The defaults are enough to go on.
    expect(await screen.findByRole('button', { name: '下一步：导入' })).toBeEnabled();
    expect(screen.getByText(/1 条已经导入过且内容一致/)).toBeInTheDocument();
    expect(screen.getByText(/但复现步骤或期望表现不同/)).toHaveTextContent('验收 第 4 行也对应');
    const last = screen.getByRole('group', { name: '如何处理 【问题记录】问题 4' });
    expect(within(last).getByRole('button', { name: '仍然导入' })).toHaveAttribute(
      'aria-pressed',
      'true',
    );
    await user.click(screen.getByRole('button', { name: '全部跳过' }));
    expect(server.calls[0].body).toEqual({ row_ids: ['r3', 'r4'], duplicate_action: 'skip' });
  });

  it('does not continue until every agent result is reviewed', async () => {
    const user = userEvent.setup();
    const row = makeRow(2, {
      incomplete: ['title_too_short'],
      incomplete_action: 'enrich',
      enrichment: {
        ...makeRow(2).enrichment,
        status: 'succeeded',
        output: {
          title: '补全标题',
          problem: '补全描述',
          steps: '',
          expected: '',
          inferred: ['期望'],
          cannot_determine: [],
          confidence: 'low',
        },
      },
    });
    const server = setup(makeDetail('review', [row]));
    const next = await screen.findByRole('button', { name: '下一步：导入' });
    expect(next).toBeDisabled();
    const title = screen.getByRole('textbox', { name: '验收 第 2 行 标题' });
    await user.clear(title);
    await user.type(title, '改过的标题');
    await user.click(screen.getByRole('button', { name: '采用' }));
    await waitFor(() => expect(next).toBeEnabled());
    expect(server.calls[0].body).toMatchObject({
      review: 'accepted',
      fields: { title: '改过的标题', problem: '补全描述' },
    });
  });

  it('shows the completion agent before any choice and changes it for this import', async () => {
    const user = userEvent.setup();
    const server = setup(makeDetail('incomplete', [makeRow(2, { incomplete: ['title_missing'] })]));
    const agent = await screen.findByRole('combobox', { name: '补全 Agent' });
    expect(agent).toHaveValue('claude');
    await user.selectOptions(agent, 'codex');
    await waitFor(() => expect(server.calls).toHaveLength(1));
    expect(server.calls[0].body).toMatchObject({ enrich_spec: { agent: 'codex' } });

    await user.selectOptions(screen.getByRole('combobox', { name: '补全 模型' }), '输入其他模型…');
    await user.type(screen.getByRole('textbox', { name: '补全 模型 ID' }), 'my-model');
    await waitFor(() =>
      expect(server.calls.at(-1)!.body).toMatchObject({
        enrich_spec: { agent: 'codex', model: 'my-model' },
      }),
    );
  });

  it('shortens a long title until it is expanded and keeps the row number visible', async () => {
    const user = userEvent.setup();
    const title = '很长的标题'.repeat(100);
    const height = vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockReturnValue(400);
    try {
      setup(makeDetail('rows', [makeRow(2, { task_title: `【问题记录】${title}` })]));
      const text = await screen.findByText(title);
      expect(text).toHaveClass('line-clamp-2');
      expect(screen.getByText('第 2 行')).toHaveClass('shrink-0');
      await user.click(screen.getByRole('button', { name: '展开标题' }));
      expect(text).not.toHaveClass('line-clamp-2');
      await user.click(screen.getByRole('button', { name: '收起标题' }));
      expect(text).toHaveClass('line-clamp-2');
    } finally {
      height.mockRestore();
    }
  });

  it('keeps the import button off while rows are blocked', async () => {
    setup(
      makeDetail('commit', [
        makeRow(2),
        makeRow(3, {
          incomplete: ['title_missing'],
          blocking_reason: '尚未选择如何处理信息不全',
        }),
      ]),
    );
    expect(
      await screen.findByRole('button', { name: '导入 2 个任务并开始执行' }),
    ).toBeDisabled();
    expect(screen.getByRole('button', { name: '去信息不全' })).toBeInTheDocument();
    const list = screen.getByRole('list', { name: '将创建的任务' });
    expect(within(list).getAllByRole('listitem')).toHaveLength(2);
  });
});

describe('SourceBadge', () => {
  it('marks imported tasks and opens their spreadsheet', () => {
    const html_url = 'https://t.feishu.cn/wiki/T?sheet=s1';
    const { rerender } = render(
      <SourceBadge item={{ source_kind: 'problem', external_number: 7, html_url }} />,
    );
    const link = screen.getByRole('link', { name: '打开 P-7 的来源表格' });
    expect(link).toHaveAttribute('href', html_url);
    expect(link).toHaveAttribute('target', '_blank');
    expect(link).toHaveTextContent('飞书表格 P-7');

    rerender(<SourceBadge item={{ source_kind: 'problem', external_number: 7, html_url: '' }} />);
    expect(screen.queryByRole('link')).not.toBeInTheDocument();
    expect(screen.getByText(/问题描述/)).toBeInTheDocument();
  });
});
