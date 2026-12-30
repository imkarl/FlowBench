import { useState } from 'react';
import { Clock, LoaderCircle, RotateCcw, Square } from 'lucide-react';
import type { EnrichReview, ImportRow, ImportRowFields } from '../../types';
import { needsReview, rowPlace } from '../../utils/imports';
import { formatResetTime } from '../../utils/pipeline';
import { Clamp } from '../Clamp';
import { Field } from '../ui';
import { Choice, RowBody, RowList, RowPlace, RowTitle, type StepProps } from './shared';

const FIELDS: Array<{ id: keyof ImportRowFields; label: string; rows: number }> = [
  { id: 'title', label: '标题', rows: 1 },
  { id: 'problem', label: '问题描述', rows: 3 },
  { id: 'steps', label: '复现步骤', rows: 3 },
  { id: 'expected', label: '期望表现', rows: 2 },
];

const RUN_LABEL: Partial<Record<ImportRow['enrichment']['status'], string>> = {
  idle: '还没有补全',
  queued: '等待补全',
  running: 'Agent 正在补全',
  waiting_quota: '等待 Agent 限额恢复后自动继续',
  failed: '补全失败',
  cancelled: '补全已取消',
  interrupted: '补全被中断，可以重新生成',
};

export function ReviewStep({
  detail,
  pending,
  updateRows,
  startEnrich,
  cancelEnrich,
}: StepProps & { startEnrich: (rowIds?: string[]) => void; cancelEnrich: () => void }) {
  const rows = detail.rows.filter(needsReview);
  const undecided = rows.filter(
    (r) => r.enrichment.status === 'succeeded' && r.enrichment.review === 'pending',
  );
  const unfinished = rows.filter(
    (r) => r.enrichment.status !== 'succeeded' && r.enrichment.review === 'pending',
  );
  const sum = (pick: (e: ImportRow['enrichment']) => number) =>
    rows.reduce((total, r) => total + pick(r.enrichment), 0);
  const tokens = sum((e) => e.input_tokens + e.output_tokens);
  const cost = sum((e) => e.cost_usd);
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center gap-2 px-4 text-[13px]">
        <span role="status" className="mr-auto text-muted">
          已补全 {rows.filter((r) => r.enrichment.status === 'succeeded').length}/{rows.length} 条
          {tokens > 0 && ` · ${tokens.toLocaleString('zh-CN')} tokens`}
          {cost > 0 && ` · $${cost.toFixed(2)}`}
        </span>
        {detail.enriching ? (
          <button type="button" onClick={cancelEnrich} className="fb-btn-secondary">
            <Square className="h-3.5 w-3.5" />
            停止补全
          </button>
        ) : (
          unfinished.length > 0 && (
            <button
              type="button"
              disabled={pending}
              onClick={() => startEnrich()}
              className="fb-btn-secondary"
            >
              <RotateCcw className="h-3.5 w-3.5" />
              补全剩余 {unfinished.length} 条
            </button>
          )
        )}
        <button
          type="button"
          disabled={pending || undecided.length === 0}
          onClick={() =>
            updateRows({ row_ids: undecided.map((r) => r.id), review: 'accepted' })
          }
          className="fb-btn-secondary"
        >
          采用全部未审核的结果
        </button>
      </div>
      <RowList label="补全结果" rows={rows}>
        {(row) => (
          <ReviewRow
            // Fresh output replaces edits made to the previous one.
            key={JSON.stringify(row.enrichment.output)}
            row={row}
            busy={detail.enriching}
            pending={pending}
            onReview={(review, fields) => updateRows({ row_ids: [row.id], review, fields })}
            onRerun={() => startEnrich([row.id])}
          />
        )}
      </RowList>
    </div>
  );
}

function ReviewRow({
  row,
  busy,
  pending,
  onReview,
  onRerun,
}: {
  row: ImportRow;
  busy: boolean;
  pending: boolean;
  onReview: (review: EnrichReview, fields?: ImportRowFields) => void;
  onRerun: () => void;
}) {
  const { status, output, review, reviewed, error, waiting_until } = row.enrichment;
  const initial = reviewed ?? output;
  const [fields, setFields] = useState<ImportRowFields>({
    title: initial?.title ?? '',
    problem: initial?.problem ?? '',
    steps: initial?.steps ?? '',
    expected: initial?.expected ?? '',
  });
  const active = status === 'queued' || status === 'running' || status === 'waiting_quota';
  const edited = Boolean(reviewed) && FIELDS.some((f) => fields[f.id] !== reviewed![f.id]);
  const options: Array<{ id: Exclude<EnrichReview, 'pending'>; label: string }> = [
    ...(output ? [{ id: 'accepted' as const, label: '采用' }] : []),
    { id: 'keep_original', label: '保留原文' },
    { id: 'skip', label: '跳过' },
  ];
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <RowPlace row={row} className="flex-1 basis-40 text-xs" />
        <div className="flex flex-wrap items-center gap-2">
          {!active && (
            <button
              type="button"
              disabled={busy || pending}
              onClick={onRerun}
              className="fb-btn-ghost"
            >
              <RotateCcw className="h-3.5 w-3.5" />
              重新生成
            </button>
          )}
          <Choice
            label={`审核 ${rowPlace(row)}`}
            value={edited ? 'pending' : review}
            options={options}
            disabled={active || pending}
            onChange={(next) => onReview(next, next === 'accepted' ? fields : undefined)}
          />
        </div>
      </div>
      {edited && <p className="text-xs text-warn">修改还没有生效，请再次点击“采用”</p>}
      <div className="grid gap-3 md:grid-cols-2">
        <div className="fb-inset min-w-0 space-y-2 p-3">
          <p className="text-xs text-faint">{review === 'accepted' ? '将导入的内容' : '表格原文'}</p>
          <RowTitle row={row} showPlace={false} />
          <RowBody row={row} maxHeight={360} />
        </div>
        <div className="fb-inset min-w-0 space-y-3 p-3">
          <p className="text-xs text-faint">补全结果</p>
          {status !== 'succeeded' ? (
            <div className="space-y-1 text-[13px]">
              <p
                className={
                  status === 'failed'
                    ? 'text-danger'
                    : status === 'waiting_quota'
                      ? 'text-warn'
                      : 'text-muted'
                }
              >
                {status === 'running' && (
                  <LoaderCircle className="mr-1.5 inline h-3.5 w-3.5 animate-spin" />
                )}
                {status === 'waiting_quota' && (
                  <Clock className="mr-1.5 inline h-3.5 w-3.5" />
                )}
                {status === 'waiting_quota' && waiting_until
                  ? `等待限额恢复 · 预计 ${formatResetTime(waiting_until)} 自动继续`
                  : RUN_LABEL[status]}
              </p>
              {error && (
                <Clamp maxHeight={120}>
                  <p className="text-xs text-faint [overflow-wrap:anywhere]">{error}</p>
                </Clamp>
              )}
            </div>
          ) : (
            <>
              {FIELDS.map((f) => (
                <Field key={f.id} label={f.label}>
                  <textarea
                    aria-label={`${rowPlace(row)} ${f.label}`}
                    rows={f.rows}
                    disabled={pending}
                    value={fields[f.id]}
                    placeholder="未填写"
                    onChange={(e) => setFields((prev) => ({ ...prev, [f.id]: e.target.value }))}
                    className="fb-input max-h-60 [field-sizing:content]"
                  />
                </Field>
              ))}
              <Notes label="由 Agent 推断" items={output?.inferred} tone="text-warn" />
              <Notes label="无法确定" items={output?.cannot_determine} tone="text-muted" />
            </>
          )}
        </div>
      </div>
    </div>
  );
}

function Notes({ label, items, tone }: { label: string; items?: string[]; tone: string }) {
  if (!items?.length) return null;
  return (
    <div className="text-xs">
      <p className={tone}>{label}</p>
      <Clamp maxHeight={120}>
        <ul className="mt-1 list-disc space-y-0.5 pl-4 text-muted [overflow-wrap:anywhere]">
          {items.map((item) => (
            <li key={item}>{item}</li>
          ))}
        </ul>
      </Clamp>
    </div>
  );
}
