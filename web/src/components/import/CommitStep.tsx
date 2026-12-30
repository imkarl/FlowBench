import { Link } from 'react-router-dom';
import { CheckCircle2 } from 'lucide-react';
import type { ImportStartMode, ImportStep } from '../../types';
import { columnLetter, stepForBlockedRow, STEPS } from '../../utils/imports';
import { workItemPath } from '../../utils/workItem';
import { ImageStatus } from './RowsStep';
import { RowTitle, type StepProps } from './shared';

const MODES: Array<{ id: ImportStartMode; label: string; hint: string }> = [
  { id: 'queue', label: '立即排队执行', hint: '导入后自动进入流水线，由 Agent 依次处理' },
  { id: 'paused', label: '先暂停', hint: '只创建任务，需要时再逐个恢复' },
];

export function CommitStep({
  detail,
  pending,
  setStartMode,
  goTo,
}: Pick<StepProps, 'detail' | 'pending'> & {
  setStartMode: (mode: ImportStartMode) => void;
  goTo: (step: ImportStep) => void;
}) {
  const { session, rows } = detail;
  const imported = rows.filter((r) => r.imported);
  const waiting = rows.filter((r) => !r.imported && !r.skipped);
  const blocked = waiting.filter((r) => r.blocking_reason);
  const reasons = [...new Set(blocked.map((r) => r.blocking_reason!))];
  const statusColumns = session.configs.flatMap((c) =>
    typeof c.status_column === 'number'
      ? [
          `「${session.sheets.find((s) => s.sheet_id === c.sheet_id)?.sheet_name ?? c.sheet_id}」的 ${columnLetter(c.status_column)} 列`,
        ]
      : [],
  );
  return (
    <div className="space-y-4">
      {imported.length > 0 && (
        <section className="fb-card">
          <h2 className="flex items-center gap-2 border-b border-line px-4 py-3 text-sm font-semibold">
            <CheckCircle2 className="h-4 w-4 text-ok" />
            已导入 {imported.length} 条
          </h2>
          <ul className="max-h-[50vh] divide-y divide-line overflow-y-auto">
            {imported.map((row) => (
              <li key={row.id} className="px-4 py-2 text-[13px]">
                {row.work_item_id ? (
                  <Link to={workItemPath(row.work_item_id)} className="block hover:underline">
                    <RowTitle row={row} expandable={false} />
                  </Link>
                ) : (
                  <RowTitle row={row} expandable={false} />
                )}
              </li>
            ))}
          </ul>
        </section>
      )}
      {!session.finished_at && (
        <>
          <ImageStatus detail={detail} />
          {reasons.length > 0 && (
            <div className="space-y-1.5 rounded-xl border border-warn/30 bg-warn/[0.06] px-4 py-2.5 text-[13px]">
              {reasons.map((reason) => {
                const affected = blocked.filter((r) => r.blocking_reason === reason);
                const step = stepForBlockedRow(affected[0]);
                return (
                  <p key={reason}>
                    {affected.length} 条{reason}
                    {step !== 'rows' && (
                      <button type="button" onClick={() => goTo(step)} className="fb-link ml-2">
                        去{STEPS.find((s) => s.id === step)?.label}
                      </button>
                    )}
                  </p>
                );
              })}
            </div>
          )}
          <fieldset className="fb-card divide-y divide-line" disabled={pending}>
            <legend className="sr-only">导入后如何处理</legend>
            {MODES.map((mode) => (
              <label key={mode.id} className="flex items-start gap-3 px-4 py-3 text-[13px]">
                <input
                  type="radio"
                  name="start-mode"
                  className="mt-0.5"
                  checked={session.start_mode === mode.id}
                  onChange={() => setStartMode(mode.id)}
                />
                <span>
                  <span className="font-medium">{mode.label}</span>
                  <span className="mt-0.5 block text-xs text-faint">{mode.hint}</span>
                </span>
              </label>
            ))}
          </fieldset>
          {statusColumns.length > 0 && (
            <p className="text-[13px] text-muted [overflow-wrap:anywhere]">
              任务开始处理和合入默认分支后，会更新表格中的状态：{statusColumns.join('、')}。
              <button type="button" onClick={() => goTo('columns')} className="fb-link ml-1">
                修改
              </button>
            </p>
          )}
          <section className="fb-card">
            <h2 className="border-b border-line px-4 py-3 text-sm font-semibold">
              将创建 {waiting.length} 个任务
              <span className="ml-2 text-xs font-normal text-faint">
                跳过 {rows.length - waiting.length - imported.length} 条
              </span>
            </h2>
            <ul aria-label="将创建的任务" className="max-h-[50vh] divide-y divide-line overflow-y-auto">
              {waiting.map((row) => (
                <li key={row.id} className="px-4 py-2">
                  <RowTitle row={row} />
                  {row.error && (
                    <p className="mt-0.5 max-h-24 overflow-y-auto text-xs text-danger [overflow-wrap:anywhere]">
                      导入失败：{row.error}
                    </p>
                  )}
                </li>
              ))}
            </ul>
          </section>
        </>
      )}
    </div>
  );
}
