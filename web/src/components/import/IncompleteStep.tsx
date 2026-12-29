import { useState } from 'react';
import { Link } from 'react-router-dom';
import { useQuery } from '@tanstack/react-query';
import { api } from '../../api';
import type { IncompleteAction, StageAgentSpec } from '../../types';
import { INCOMPLETE_LABEL, needsIncompleteDecision } from '../../utils/imports';
import { agentId } from '../../utils/pipeline';
import { AgentFallbackList } from '../pipeline/AgentFallbackList';
import { AgentModelFields } from '../pipeline/AgentModelFields';
import { BulkBar, Choice, RowBody, RowCheckbox, RowList, RowTitle, type StepProps } from './shared';

const ACTIONS: Array<{ id: Exclude<IncompleteAction, 'pending'>; label: string }> = [
  { id: 'enrich', label: '用 Agent 补全' },
  { id: 'import', label: '直接导入' },
  { id: 'skip', label: '跳过' },
];

export function IncompleteStep({
  detail,
  pending,
  updateRows,
  updateSpec,
}: StepProps & {
  updateSpec: (spec: StageAgentSpec, fallbacks: StageAgentSpec[]) => void;
}) {
  const [checked, setChecked] = useState<ReadonlySet<string>>(new Set());
  const rows = detail.rows.filter(needsIncompleteDecision);
  const locked = pending || detail.enriching;
  return (
    <div className="space-y-3">
      <AgentPicker
        spec={detail.enrich_spec}
        fallbacks={detail.enrich_fallback_specs ?? []}
        disabled={locked}
        onChange={updateSpec}
      />
      <BulkBar
        rows={rows}
        checked={checked}
        onCheckedChange={setChecked}
        actions={ACTIONS}
        disabled={locked}
        onApply={(action, ids) => updateRows({ row_ids: ids, incomplete_action: action })}
      />
      <RowList label="信息不全的问题" rows={rows}>
        {(row) => (
          <div className="flex items-start gap-3">
            <RowCheckbox row={row} checked={checked} onChange={setChecked} />
            <div className="min-w-0 flex-1 space-y-2">
              <RowTitle row={row} />
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap gap-2">
                  {row.incomplete.map((reason) => (
                    <span key={reason} className="fb-chip text-warn">
                      {INCOMPLETE_LABEL[reason]}
                    </span>
                  ))}
                </div>
                <Choice
                  label={`如何处理 ${row.task_title}`}
                  value={row.incomplete_action}
                  options={ACTIONS}
                  disabled={locked}
                  onChange={(action) =>
                    updateRows({ row_ids: [row.id], incomplete_action: action })
                  }
                />
              </div>
              <RowBody row={row} />
            </div>
          </div>
        )}
      </RowList>
    </div>
  );
}

function AgentPicker({
  spec,
  fallbacks,
  disabled,
  onChange,
}: {
  spec: StageAgentSpec;
  fallbacks: StageAgentSpec[];
  disabled: boolean;
  onChange: (spec: StageAgentSpec, fallbacks: StageAgentSpec[]) => void;
}) {
  const catalog = useQuery({
    queryKey: ['agents-catalog', 'live'],
    queryFn: () => api.agentsCatalog(true),
    staleTime: 60_000,
  });
  // Typing a model ID must not wait for each save to come back.
  const [draft, setDraft] = useState(spec);
  const [draftFallbacks, setDraftFallbacks] = useState(fallbacks);
  const agents = catalog.data?.agents ?? [];
  const current = agents.find((a) => a.id === agentId(draft.agent));
  return (
    <section aria-label="补全使用的 Agent" className="fb-card space-y-3 p-4">
      <p className="text-[13px] text-muted">
        选择“用 Agent 补全”的问题会由下面的 Agent 处理：查看截图、表格文字和仓库代码，只读运行，每条单独运行一次，结果由你审核后才会导入。
      </p>
      <div className="grid gap-2 sm:grid-cols-3">
        <AgentModelFields
          label="补全"
          spec={draft}
          agents={agents}
          disabled={disabled}
          onChange={(partial) => {
            const next = {
              ...draft,
              ...partial,
              ...(partial.agent && { binary_override: null }),
            };
            setDraft(next);
            onChange(next, draftFallbacks);
          }}
        />
      </div>
      {current && !current.available && (
        <p className="text-xs text-warn">本机没有找到 {current.display_name}，补全会失败。</p>
      )}
      <AgentFallbackList
        label="补全"
        primary={draft}
        fallbacks={draftFallbacks}
        agents={agents}
        disabled={disabled}
        onChangeChain={(nextPrimary, nextFallbacks) => {
          setDraft(nextPrimary);
          setDraftFallbacks(nextFallbacks);
          onChange(nextPrimary, nextFallbacks);
        }}
      />
      <p className="text-xs text-faint">
        这里的修改只对这次导入有效，默认值在
        <Link to="/pipeline" className="fb-link mx-1">
          流水线
        </Link>
        中设置。
      </p>
    </section>
  );
}
