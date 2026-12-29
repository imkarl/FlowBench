import { useMutation, useQueryClient } from '@tanstack/react-query';
import { api } from '../../api';
import type { SheetIdentity } from '../../types';
import { imageStats, INCOMPLETE_LABEL } from '../../utils/imports';
import { useToast } from '../ToastProvider';
import { RowBody, RowList, RowTitle, type StepProps } from './shared';

export function RowsStep({ detail, pending, updateRows }: StepProps) {
  const { rows } = detail;
  const selected = rows.filter((r) => r.selected);
  if (rows.length === 0) {
    return (
      <p className="fb-card px-4 py-10 text-center text-[13px] text-faint">
        没有符合条件的问题，请返回上一步调整筛选
      </p>
    );
  }
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center gap-3 px-4 text-[13px]">
        <label className="inline-flex items-center gap-2">
          <input
            type="checkbox"
            aria-label="选择全部问题"
            disabled={pending}
            checked={selected.length === rows.length}
            onChange={(e) =>
              updateRows({ row_ids: rows.map((r) => r.id), selected: e.target.checked })
            }
          />
          <span role="status">
            将导入 <b className="tabular-nums">{selected.length}</b> 条
            <span className="text-faint">，共 {rows.length} 条</span>
          </span>
        </label>
      </div>
      <ImageStatus detail={detail} />
      <RowList label="待导入的问题" rows={rows}>
        {(row) => (
          <div className="flex items-start gap-3">
            <input
              type="checkbox"
              aria-label={`导入 ${row.task_title}`}
              className="mt-1"
              disabled={pending}
              checked={row.selected}
              onChange={(e) => updateRows({ row_ids: [row.id], selected: e.target.checked })}
            />
            <div className={`min-w-0 flex-1 space-y-2 ${row.selected ? '' : 'opacity-45'}`}>
              <RowTitle row={row} />
              {row.incomplete.length > 0 && (
                <div className="flex flex-wrap gap-2">
                  {row.incomplete.map((reason) => (
                    <span key={reason} className="fb-chip text-warn">
                      {INCOMPLETE_LABEL[reason]}
                    </span>
                  ))}
                </div>
              )}
              <RowBody row={row} />
            </div>
          </div>
        )}
      </RowList>
    </div>
  );
}

/** Download progress, and why images are missing when some could not be downloaded. */
export function ImageStatus({ detail }: Pick<StepProps, 'detail'>) {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const stats = imageStats(detail.rows.filter((r) => !r.skipped && !r.imported));
  const id = detail.session.id;
  const retry = useMutation({
    mutationFn: async (identity?: SheetIdentity) => {
      if (identity) await api.updateImport(id, { identity });
      return api.retryImportImages(id);
    },
    onSuccess: (next) => queryClient.setQueryData(['import', id], next),
    onError: (e: Error) => pushToast('error', '重试失败', e.message),
  });
  if (stats.pending > 0) {
    return (
      <p role="status" className="px-4 text-[13px] text-muted">
        正在下载图片 {stats.total - stats.pending}/{stats.total}
      </p>
    );
  }
  if (stats.failed === 0) return null;
  return (
    <div className="flex flex-wrap items-start justify-between gap-3 rounded-xl border border-warn/30 bg-warn/[0.06] px-4 py-2.5 text-[13px]">
      <div className="min-w-0 flex-1 basis-64 space-y-1">
        <p>{stats.failed} 张图片没有下载成功。可以处理后重试，也可以不带这些图片继续。</p>
        <div className="max-h-24 space-y-1 overflow-y-auto">
          {stats.errors.map((error) => (
            <p key={error} className="text-xs text-muted [overflow-wrap:anywhere]">
              {error}
            </p>
          ))}
        </div>
      </div>
      {detail.session.identity === 'bot' && (
        <button
          type="button"
          disabled={retry.isPending}
          onClick={() => retry.mutate('user')}
          className="fb-btn-secondary"
        >
          改用我的飞书账号下载
        </button>
      )}
      <button
        type="button"
        disabled={retry.isPending}
        onClick={() => retry.mutate(undefined)}
        className="fb-btn-secondary"
      >
        重新下载
      </button>
    </div>
  );
}
