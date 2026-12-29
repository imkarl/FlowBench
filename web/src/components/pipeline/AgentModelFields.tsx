import { useState } from 'react';
import { X } from 'lucide-react';
import type { AgentCatalogEntry, AgentKind, StageAgentSpec, ThinkingLevel } from '../../types';
import { AGENT_OPTIONS, agentId, allowedEfforts, clampThinking } from '../../utils/pipeline';

const MANUAL_MODEL = '__manual__';

/** Agent, model and thinking level as three controls in a row; the parent lays them out. */
export function AgentModelFields({
  label,
  spec,
  agents,
  allowCustom = false,
  disabled = false,
  onChange,
}: {
  label: string;
  spec: StageAgentSpec;
  agents: AgentCatalogEntry[];
  /** Custom agents also need a command, which only the stage editor offers. */
  allowCustom?: boolean;
  disabled?: boolean;
  onChange: (partial: Partial<StageAgentSpec>) => void;
}) {
  const [typingModel, setTypingModel] = useState(false);
  const agent = agentId(spec.agent);
  const options = AGENT_OPTIONS.filter((o) => o.id !== 'custom' || allowCustom || agent === o.id);
  const catalog = agents.find((a) => a.id === agent);
  const models =
    catalog?.model_entries && catalog.model_entries.length > 0
      ? catalog.model_entries
      : (catalog?.models ?? []).map((id) => ({ id, display_name: null, supported_efforts: [] }));
  const model = spec.model ?? '';
  const modelEntry = models.find((m) => m.id === (model || catalog?.default_model));
  const manualModel = typingModel || (model !== '' && !models.some((m) => m.id === model));
  const efforts = allowedEfforts(agent, modelEntry);

  const pickAgent = (next: string) => {
    const nextCatalog = agents.find((a) => a.id === next);
    const nextModel = nextCatalog?.default_model ?? null;
    const nextEntry = nextCatalog?.model_entries?.find((m) => m.id === nextModel);
    setTypingModel(false);
    onChange({
      agent:
        next === 'custom' ? { custom: 'my-agent' } : (next as Exclude<AgentKind, object>),
      model: nextModel,
      thinking_level:
        next === 'opencode' ? 'default' : clampThinking(spec.thinking_level, next, nextEntry),
    });
  };
  const pickModel = (next: string) => {
    if (next === MANUAL_MODEL) {
      setTypingModel(true);
      return;
    }
    const entry = models.find((m) => m.id === (next || catalog?.default_model));
    onChange({
      model: next || null,
      thinking_level: clampThinking(spec.thinking_level, agent, entry),
    });
  };

  return (
    <>
      <select
        aria-label={`${label} Agent`}
        disabled={disabled}
        value={agent}
        onChange={(e) => pickAgent(e.target.value)}
        className="fb-select"
      >
        {options.map((o) => (
          <option key={o.id} value={o.id}>
            {o.label}
          </option>
        ))}
      </select>
      {manualModel ? (
        <div className="relative">
          <input
            aria-label={`${label} 模型 ID`}
            autoFocus={typingModel}
            disabled={disabled}
            value={model}
            onChange={(e) => onChange({ model: e.target.value.trim() || null })}
            placeholder="输入模型 ID"
            className="fb-input h-8 pr-8"
          />
          <button
            type="button"
            aria-label="改为从列表选择模型"
            title="从列表选择"
            onClick={() => {
              setTypingModel(false);
              pickModel('');
            }}
            className="absolute right-2 top-1/2 -translate-y-1/2 p-0.5 text-faint hover:text-fg"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      ) : (
        <select
          aria-label={`${label} 模型`}
          disabled={disabled}
          value={model}
          onChange={(e) => pickModel(e.target.value)}
          className="fb-select"
        >
          <option value="">
            默认模型{catalog?.default_model ? `（${catalog.default_model}）` : ''}
          </option>
          {models.map((m) => (
            <option key={m.id} value={m.id}>
              {m.display_name || m.id}
            </option>
          ))}
          <option value={MANUAL_MODEL}>输入其他模型…</option>
        </select>
      )}
      <select
        aria-label={`${label} 思考等级`}
        title={catalog?.effort_note ?? undefined}
        disabled={disabled}
        value={spec.thinking_level}
        onChange={(e) => onChange({ thinking_level: e.target.value as ThinkingLevel })}
        className="fb-select"
      >
        <option value="default">思考 默认</option>
        {efforts.map((level) => (
          <option key={level} value={level}>
            思考 {level}
          </option>
        ))}
      </select>
    </>
  );
}
