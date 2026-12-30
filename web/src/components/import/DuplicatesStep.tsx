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

const REASONS: Partial<Record<NonNullable<ImportRow['duplicate']>['kind'], string>> = {
  imported: '内容与导入过的一致',
  same_problem: '问题描述与导入过的一致，但复现步骤或期望表现不同',
  same_details: '复现步骤和期望表现与导入过的一致，但问题描述不同',
  similar: '标题与已有任务相同',
};

function explain({ duplicate }: ImportRow): string {
  if (!duplicate) return '';
  const reason = REASONS[duplicate.kind] ?? '';
  if (!duplicate.other_rows?.length) return reason;
  return `${reason}。${duplicate.other_rows.join('、')}也对应同一个任务，默认只导入最后一条`;
}

export function DuplicatesStep({ detail, pending, updateRows }: StepProps) {
  const [checked, setChecked] = useState<ReadonlySet<string>>(new Set());
  const duplicates = detail.rows.filter(needsDuplicateDecision);
  // The same content needs no confirmation: it stays out unless the user asks for it.
  const rows = duplicates.filter((r) => r.duplicate?.kind !== 'imported');
  const same = duplicates.filter((r) => r.duplicate?.kind === 'imported');
  const deleted = detail.rows.filter(
    (r) => r.selected && r.duplicate?.kind === 'imported_then_deleted',
  ).length;
  const item = (row: ImportRow) => (
    <DuplicateRow row={row} pending={pending} updateRows={updateRows} />
  );
  return (
    <div className="space-y-3">
      {rows.length > 0 && (
        <>
          <BulkBar
            rows={rows}
            checked={checked}
            onCheckedChange={setChecked}
            actions={ACTIONS}
            disabled={pending}
            onApply={(action, ids) => updateRows({ row_ids: ids, duplicate_action: action })}
          />
          <RowList label="需要确认的问题" rows={rows}>
            {(row) => (
              <div className="flex items-start gap-3">
                <RowCheckbox row={row} checked={checked} onChange={setChecked} />
                {item(row)}
              </div>
            )}
          </RowList>
        </>
      )}
      {deleted > 0 && (
        <p className="px-4 text-xs text-faint">
          另有 {deleted} 条曾经导入过，但任务已被删除，会照常导入。
        </p>
      )}
      {same.length > 0 && (
        <details className="space-y-3">
          <summary className="cursor-pointer px-4 text-[13px] text-muted hover:text-fg">
            {same.length} 条已经导入过且内容一致，默认跳过
          </summary>
          <RowList label="已经导入过的问题" rows={same}>
            {item}
          </RowList>
        </details>
      )}
    </div>
  );
}

function DuplicateRow({
  row,
  pending,
  updateRows,
}: { row: ImportRow } & Pick<StepProps, 'pending' | 'updateRows'>) {
  return (
    <div className="min-w-0 flex-1 space-y-2">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <p className="min-w-0 flex-1 basis-60 text-xs text-warn">{explain(row)}</p>
        <Choice
          label={`如何处理 ${row.task_title}`}
          value={row.duplicate_action}
          options={ACTIONS}
          disabled={pending}
          onChange={(action) => updateRows({ row_ids: [row.id], duplicate_action: action })}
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
  );
}
