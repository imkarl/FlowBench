import type { AgentCatalogEntry, StageAgentSpec } from '../../types';
import { agentId, agentLabel } from '../../utils/pipeline';
import { Switch } from '../ui';
import { AgentFallbackList } from './AgentFallbackList';
import { AgentModelFields } from './AgentModelFields';

const LABEL = '表格导入补全';

/** Who completes vague rows of a spreadsheet import. Uses the analysis stage's priority chain by default. */
export function ImportEnrichRow({
  spec,
  fallbacks,
  analysis,
  analysisFallbacks,
  agents,
  onChange,
}: {
  spec: StageAgentSpec | null;
  fallbacks: StageAgentSpec[];
  analysis: StageAgentSpec;
  analysisFallbacks: StageAgentSpec[];
  agents: AgentCatalogEntry[];
  onChange: (nextSpec: StageAgentSpec | null, nextFallbacks: StageAgentSpec[]) => void;
}) {
  const effective = spec ?? analysis;
  const agent = agentId(effective.agent);
  const catalog = agents.find((a) => a.id === agent);
  const analysisChain = [analysis, ...analysisFallbacks];
  const summary =
    analysisChain.length > 1
      ? analysisChain
          .map((s, idx) => `#${idx + 1} ${agentLabel(s.agent)}${s.model ? ` (${s.model})` : ''}`)
          .join(' → ')
      : [
          agentLabel(effective.agent),
          effective.model || '默认模型',
          `思考 ${effective.thinking_level === 'default' ? '默认' : effective.thinking_level}`,
        ].join(' · ');

  return (
    <section aria-label={LABEL} className="fb-card px-4 py-3">
      <div className="grid grid-cols-2 items-center gap-2 lg:grid-cols-[minmax(0,1.3fr)_minmax(0,1fr)_minmax(0,1.5fr)_minmax(0,1fr)_auto]">
        <div className="col-span-2 min-w-0 lg:col-span-1">
          <div className="flex items-center gap-1.5">
            <h3 className="text-sm font-medium text-fg">{LABEL}</h3>
            {spec && fallbacks.length > 0 && (
              <span className="fb-chip font-mono text-[11px]">#1</span>
            )}
          </div>
          <p className="text-xs text-faint">补全信息不全的问题，始终只读</p>
        </div>
        {spec ? (
          <AgentModelFields
            label={LABEL}
            spec={spec}
            agents={agents}
            onChange={(partial) => onChange({ ...spec, ...partial }, fallbacks)}
          />
        ) : (
          <p className="col-span-2 truncate text-[13px] text-muted lg:col-span-3" title={summary}>
            跟随“分诊分析”：{summary}
          </p>
        )}
        <label className="flex items-center justify-end gap-2 text-[13px] text-muted">
          单独设置
          <Switch
            label={`单独设置${LABEL}`}
            checked={spec !== null}
            onChange={(on) =>
              onChange(
                on ? { ...analysis, binary_override: null } : null,
                on ? analysisFallbacks.map((s) => ({ ...s, binary_override: null })) : [],
              )
            }
          />
        </label>
      </div>
      {catalog && !catalog.available && (
        <p className="mt-2 text-xs text-warn">
          本机没有找到 {catalog.display_name}，补全会失败。
        </p>
      )}
      {spec && (
        <AgentFallbackList
          label={LABEL}
          primary={spec}
          fallbacks={fallbacks}
          agents={agents}
          onChangeChain={(nextPrimary, nextFallbacks) => onChange(nextPrimary, nextFallbacks)}
        />
      )}
    </section>
  );
}
