import { useEffect, useMemo, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Image, Paperclip, RefreshCw } from 'lucide-react';
import { api } from '../../api';
import type { ImportSession, ImportSheetConfig, SheetCell } from '../../types';
import { columnLetter, headerLabel, isConfigured, matchingRows } from '../../utils/imports';
import { Pagination } from '../Pagination';
import { useToast } from '../ToastProvider';
import { Skeleton, Switch } from '../ui';
import { ColumnMenu } from './ColumnMenu';

const emptyConfig = (sheetId: string, headerRow = 1): ImportSheetConfig => ({
  sheet_id: sheetId,
  header_row: headerRow,
  title_column: null,
  fields: [],
  filters: [],
  status_column: null,
});

export function ColumnsStep({
  session,
  configs,
  onChange,
}: {
  session: ImportSession;
  configs: ImportSheetConfig[];
  onChange: (next: ImportSheetConfig[]) => void;
}) {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const [activeId, setActiveId] = useState(
    configs[0]?.sheet_id ??
      session.sheets.find((s) => !s.hidden)?.sheet_id ??
      session.sheets[0].sheet_id,
  );
  const [onlyMatching, setOnlyMatching] = useState(true);
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = useState(20);
  const [refreshing, setRefreshing] = useState(false);

  const chosen = configs.find((c) => c.sheet_id === activeId);
  const headerRow = chosen?.header_row ?? 1;
  const queryKey = ['import-sheet', session.id, activeId, headerRow];
  const preview = useQuery({
    queryKey,
    queryFn: () => api.previewSheet(session.id, activeId, headerRow),
    staleTime: Infinity,
  });
  const data = preview.data?.data;
  const suggested = preview.data?.suggested;
  const config = chosen && isConfigured(chosen) ? chosen : (suggested ?? emptyConfig(activeId));

  const replace = (next: ImportSheetConfig) =>
    onChange(
      chosen
        ? configs.map((c) => (c.sheet_id === next.sheet_id ? next : c))
        : [...configs, next],
    );

  // A sheet picked before its content was known gets the suggested columns once they arrive.
  useEffect(() => {
    if (suggested && chosen && !isConfigured(chosen) && isConfigured(suggested)) {
      replace({ ...suggested, filters: chosen.filters });
    }
    // Only new suggestions matter: columns the user cleared must stay cleared.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [suggested]);

  const matching = useMemo(() => (data ? matchingRows(data, config) : []), [data, config]);
  const body = useMemo(
    () => (data?.rows ?? []).filter((r) => r.row > config.header_row),
    [data, config.header_row],
  );
  const listed = onlyMatching ? matching : body;
  const matchingNumbers = useMemo(() => new Set(matching.map((r) => r.row)), [matching]);
  const current = Math.min(page, Math.max(1, Math.ceil(listed.length / pageSize)));
  const visible = listed.slice((current - 1) * pageSize, current * pageSize);

  const reload = async () => {
    setRefreshing(true);
    try {
      queryClient.setQueryData(
        queryKey,
        await api.previewSheet(session.id, activeId, headerRow, true),
      );
    } catch (e) {
      pushToast('error', '重新读取失败', (e as Error).message);
    } finally {
      setRefreshing(false);
    }
  };

  return (
    <div className="space-y-4">
      <div role="group" aria-label="工作表" className="flex flex-wrap gap-2">
        {session.sheets.map((sheet) => {
          const included = configs.some((c) => c.sheet_id === sheet.sheet_id);
          return (
            <div
              key={sheet.sheet_id}
              className={`flex min-w-0 max-w-full items-center gap-2 rounded-lg border px-3 py-1.5 text-[13px] ${
                sheet.sheet_id === activeId ? 'border-accent/60 bg-raised' : 'border-line'
              }`}
            >
              <input
                type="checkbox"
                aria-label={`导入 ${sheet.sheet_name}`}
                checked={included}
                onChange={(e) => {
                  onChange(
                    e.target.checked
                      ? [
                          ...configs,
                          sheet.sheet_id === activeId ? config : emptyConfig(sheet.sheet_id),
                        ]
                      : configs.filter((c) => c.sheet_id !== sheet.sheet_id),
                  );
                  setActiveId(sheet.sheet_id);
                  setPage(1);
                }}
              />
              <button
                type="button"
                aria-pressed={sheet.sheet_id === activeId}
                title={sheet.sheet_name}
                className="flex min-w-0 items-baseline gap-1.5"
                onClick={() => {
                  setActiveId(sheet.sheet_id);
                  setPage(1);
                }}
              >
                <span className="max-w-72 truncate">{sheet.sheet_name}</span>
                <span className="shrink-0 text-xs text-faint">
                  {sheet.row_count} 行{sheet.hidden && ' · 已隐藏'}
                </span>
              </button>
            </div>
          );
        })}
      </div>

      {preview.isError ? (
        <div className="fb-card flex flex-wrap items-center justify-between gap-3 p-4 text-[13px]">
          <span className="min-w-0 flex-1 basis-64 text-danger [overflow-wrap:anywhere]">
            {preview.error.message}
          </span>
          <button
            type="button"
            onClick={() => void preview.refetch()}
            className="fb-btn-secondary"
          >
            重试
          </button>
        </div>
      ) : !data ? (
        <Skeleton rows={6} />
      ) : (
        <>
          <div className="flex flex-wrap items-center gap-x-5 gap-y-2 text-[13px]">
            <span role="status">
              符合条件 <b className="tabular-nums">{matching.length}</b> 条
              <span className="text-faint">，共 {body.length} 行</span>
            </span>
            <span className="inline-flex items-center gap-2 text-muted">
              <Switch label="只看符合条件的行" checked={onlyMatching} onChange={setOnlyMatching} />
              只看符合条件的行
            </span>
            <label className="inline-flex items-center gap-2 text-muted">
              表头在第
              <input
                type="number"
                min={1}
                aria-label="表头行"
                value={headerRow}
                onChange={(e) => {
                  const next = Math.floor(Number(e.target.value));
                  if (next >= 1) replace(emptyConfig(activeId, next));
                }}
                className="fb-input w-16"
              />
              行
            </label>
            <label className="inline-flex items-center gap-2 text-muted">
              状态列
              <select
                aria-label="状态列"
                value={config.status_column ?? ''}
                onChange={(e) =>
                  replace({
                    ...config,
                    status_column: e.target.value === '' ? null : Number(e.target.value),
                  })
                }
                className="fb-select w-auto max-w-56"
              >
                <option value="">不回写</option>
                {Array.from({ length: data.column_count }, (_, column) => (
                  <option key={column} value={column}>
                    {columnLetter(column)} · {headerLabel(data, config, column)}
                  </option>
                ))}
              </select>
            </label>
            <button
              type="button"
              disabled={refreshing}
              onClick={() => void reload()}
              className="fb-btn-ghost ml-auto"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${refreshing ? 'animate-spin' : ''}`} />
              重新读取
            </button>
          </div>
          {typeof config.status_column === 'number' && (
            <p className="text-xs text-faint">
              任务开始处理时，「{headerLabel(data, config, config.status_column)}
              」列会从「待认领」或「验收未通过」改为「开发中」；合入默认分支后改为「待验收」。其他取值不会改动。
            </p>
          )}

          <div className="fb-card max-h-[62vh] overflow-auto">
            <table className="border-separate border-spacing-0 text-left text-[13px]">
              <thead>
                <tr>
                  <th className="sticky left-0 top-0 z-20 w-12 border-b border-r border-line bg-surface px-2 text-center text-xs font-normal text-faint">
                    行
                  </th>
                  {Array.from({ length: data.column_count }, (_, column) => (
                    <th
                      key={column}
                      className="sticky top-0 z-10 min-w-44 max-w-72 border-b border-r border-line bg-surface px-3 py-2 align-top"
                    >
                      <span className="block text-xs font-normal text-faint">
                        {columnLetter(column)}
                      </span>
                      <ColumnMenu
                        data={data}
                        config={config}
                        column={column}
                        onChange={(next) => {
                          setPage(1);
                          replace(next);
                        }}
                      />
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {visible.map((row) => (
                  <tr key={row.row}>
                    <td className="sticky left-0 border-b border-r border-line bg-surface px-2 text-center text-xs tabular-nums text-faint">
                      {row.row}
                    </td>
                    {Array.from({ length: data.column_count }, (_, column) => (
                      <td
                        key={column}
                        className="max-w-72 border-b border-r border-line px-3 py-2 align-top text-muted"
                      >
                        <CellContent
                          cell={row.cells[column]}
                          dimmed={!matchingNumbers.has(row.row)}
                        />
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
            {listed.length === 0 && (
              <p className="px-4 py-10 text-center text-[13px] text-faint">没有符合条件的行</p>
            )}
          </div>
          <Pagination
            page={current}
            pageSize={pageSize}
            total={listed.length}
            onPageChange={setPage}
            onPageSizeChange={(size) => {
              setPageSize(size);
              setPage(1);
            }}
          />
        </>
      )}
    </div>
  );
}

function CellContent({ cell, dimmed }: { cell: SheetCell | undefined; dimmed: boolean }) {
  if (!cell) return null;
  return (
    // Dimmed here, not on the row: the fixed row number must keep hiding what scrolls below it.
    <div className={`space-y-1 [overflow-wrap:anywhere] ${dimmed ? 'opacity-40' : ''}`}>
      {cell.text && (
        <div title={cell.text} className="line-clamp-4 whitespace-pre-line">
          {cell.text}
        </div>
      )}
      {cell.images && cell.images.length > 0 && (
        <span className="fb-chip">
          <Image className="h-3 w-3" />
          {cell.images.length} 张图片
        </span>
      )}
      {cell.attachments
        ?.filter((a) => !cell.text.includes(a.name))
        .map((a) => (
          <div key={a.token} title={a.name} className="fb-chip flex w-fit max-w-full">
            <Paperclip className="h-3 w-3 shrink-0" />
            <span className="truncate">{a.name}</span>
          </div>
        ))}
    </div>
  );
}
