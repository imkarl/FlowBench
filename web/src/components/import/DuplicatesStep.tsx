import { useState } from 'react';
import { Link } from 'react-router-dom';
import type { DuplicateAction, ImportRow } from '../../types';
import { needsDuplicateDecision } from '../../utils/imports';
import { STATUS_META, workItemPath } from '../../utils/workItem';
import { BulkBar, Choice, RowBody, RowCheckbox, RowList, RowTitle, type StepProps } from './shared';

const ACTIONS: Array<{ id: Exclude<DuplicateAction, 'pending'>; label: string }> = [
  { id: 'skip', label: '跳过' },
  { id: 'import', label: '仍然导入' },
];

function explain(row: ImportRow): string {
  if (row.duplicate?.kind === 'similar') return '标题与已有任务相同，可能是表格行号变了';
  return row.duplicate?.title_differs
    ? '同一行导入过，但标题不同，表格可能插入或删除过行'
    : '同一行已经导入过';
}

export function DuplicatesStep({ detail, pending, updateRows }: StepProps) {
  const [checked, setChecked] = useState<ReadonlySet<string>>(new Set());
  const rows = detail.rows.filter(needsDuplicateDecision);
  const deleted = detail.rows.filter(
    (r) => r.selected && r.duplicate?.kind === 'imported_then_deleted',
  ).length;
  return (
    <div className="space-y-3">
      <BulkBar
        rows={rows}
        checked={checked}
        onCheckedChange={setChecked}
        actions={ACTIONS}
        disabled={pending}
        onApply={(action, ids) => updateRows({ row_ids: ids, duplicate_action: action })}
      />
      {deleted > 0 && (
        <p className="px-4 text-xs text-faint">
          另有 {deleted} 条曾经导入过，但任务已被删除，会照常导入。
        </p>
      )}
      <RowList label="重复的问题" rows={rows}>
        {(row) => (
          <div className="flex items-start gap-3">
            <RowCheckbox row={row} checked={checked} onChange={setChecked} />
            <div className="min-w-0 flex-1 space-y-2">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <p className="text-xs text-warn">{explain(row)}</p>
                <Choice
                  label={`如何处理 ${row.task_title}`}
                  value={row.duplicate_action}
                  options={ACTIONS}
                  disabled={pending}
                  onChange={(action) =>
                    updateRows({ row_ids: [row.id], duplicate_action: action })
                  }
                />
              </div>
              <div className="grid gap-3 md:grid-cols-2">
                <div className="fb-inset min-w-0 space-y-2 p-3">
                  <p className="text-xs text-faint">
                    已有任务
                    {row.duplicate && row.duplicate.tasks.length > 1 &&
                      ` ${row.duplicate.tasks.length} 个`}
                  </p>
                  <ul className="-m-1 max-h-64 space-y-2 overflow-y-auto p-1">
                    {row.duplicate?.tasks.map((task) => (
                      <li key={task.id} className="text-[13px]">
                        <Link
                          to={workItemPath(task.id)}
                          target="_blank"
                          title={task.title}
                          className="fb-link line-clamp-3 [overflow-wrap:anywhere]"
                        >
                          {task.title}
                        </Link>
                        <span className="text-xs text-faint">
                          {STATUS_META[task.status].label}
                          {task.archived && ' · 已归档'}
                        </span>
                      </li>
                    ))}
                  </ul>
                </div>
                <div className="fb-inset min-w-0 space-y-2 p-3">
                  <p className="text-xs text-faint">这次要导入的内容</p>
                  <RowTitle row={row} />
                  <RowBody row={row} />
                </div>
              </div>
            </div>
          </div>
        )}
      </RowList>
    </div>
  );
}
