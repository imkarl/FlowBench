import { ArrowDown, ArrowUp, Plus, Trash2 } from 'lucide-react';
import type { AgentCatalogEntry, StageAgentSpec } from '../../types';
import { agentId, buildNextFallbackSpec } from '../../utils/pipeline';
import { Field } from '../ui';
import { AgentModelFields } from './AgentModelFields';

interface AgentFallbackListProps {
  label: string;
  primary: StageAgentSpec;
  fallbacks: StageAgentSpec[];
  agents: AgentCatalogEntry[];
  allowCustom?: boolean;
  disabled?: boolean;
  /** Called with the updated `[primary, ...fallbacks]` chain whenever order or items change. */
  onChangeChain: (primary: StageAgentSpec, fallbacks: StageAgentSpec[]) => void;
}

/**
 * Ordered fallback priority list (`#2`, `#3`, `#4`...) displayed underneath a primary Agent row.
 * Moving `#2` up promotes it to `#1` (`primary`) cleanly so users can rank any number of Agents.
 */
export function AgentFallbackList({
  label,
  primary,
  fallbacks,
  agents,
  allowCustom = false,
  disabled = false,
  onChangeChain,
}: AgentFallbackListProps) {
  const chain = [primary, ...fallbacks];

  const emit = (next: StageAgentSpec[]) => {
    const [head, ...rest] = next;
    onChangeChain(head, rest);
  };

  const addFallback = () => {
    const nextSpec = buildNextFallbackSpec(chain, agents, primary);
    emit([...chain, nextSpec]);
  };

  const patchAt = (chainIndex: number, partial: Partial<StageAgentSpec>) => {
    const next = chain.map((item, idx) =>
      idx === chainIndex
        ? {
            ...item,
            ...partial,
            ...(partial.agent ? { binary_override: null } : {}),
          }
        : item,
    );
    emit(next);
  };

  const move = (chainIndex: number, delta: -1 | 1) => {
    const target = chainIndex + delta;
    if (target < 0 || target >= chain.length) return;
    const next = [...chain];
    const [moved] = next.splice(chainIndex, 1);
    next.splice(target, 0, moved);
    // Preserve stage-level settings on whichever spec becomes #1.
    next[0] = {
      ...next[0],
      permission_mode: primary.permission_mode,
      session_strategy: primary.session_strategy,
      timeout_secs: primary.timeout_secs,
    };
    emit(next);
  };

  const removeAt = (chainIndex: number) => {
    if (chainIndex === 0) return;
    emit(chain.filter((_, idx) => idx !== chainIndex));
  };

  return (
    <div className="mt-2.5 space-y-2">
      {fallbacks.map((fb, fbIdx) => {
        const chainIdx = fbIdx + 1;
        const rank = chainIdx + 1;
        const id = agentId(fb.agent);
        const catalog = agents.find((a) => a.id === id);
        return (
          <div key={chainIdx} className="space-y-2">
            <div className="grid grid-cols-2 items-center gap-2 lg:grid-cols-[minmax(0,1.3fr)_minmax(0,1fr)_minmax(0,1.5fr)_minmax(0,1fr)_auto]">
              <div className="col-span-2 flex items-center gap-2 lg:col-span-1 lg:pl-3">
                <span className="fb-chip shrink-0 font-mono text-[11px]">#{rank}</span>
                <span className="truncate text-xs text-muted">限额备选优先级 {rank}</span>
              </div>
              <AgentModelFields
                label={`${label} 备选 #${rank}`}
                spec={fb}
                agents={agents}
                allowCustom={allowCustom}
                disabled={disabled}
                onChange={(partial) => patchAt(chainIdx, partial)}
              />
              <div className="flex items-center justify-end gap-1">
                <button
                  type="button"
                  disabled={disabled}
                  aria-label={`上移 ${label} 备选 #${rank}`}
                  title="提高优先级"
                  onClick={() => move(chainIdx, -1)}
                  className="fb-icon-btn"
                >
                  <ArrowUp className="h-3.5 w-3.5" />
                </button>
                <button
                  type="button"
                  disabled={disabled || chainIdx === chain.length - 1}
                  aria-label={`下移 ${label} 备选 #${rank}`}
                  title="降低优先级"
                  onClick={() => move(chainIdx, 1)}
                  className="fb-icon-btn"
                >
                  <ArrowDown className="h-3.5 w-3.5" />
                </button>
                <button
                  type="button"
                  disabled={disabled}
                  aria-label={`移除 ${label} 备选 #${rank}`}
                  title="移除备选"
                  onClick={() => removeAt(chainIdx)}
                  className="fb-icon-btn hover:text-danger"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </button>
              </div>
            </div>

            {typeof fb.agent === 'object' && (
              <div className="grid gap-3 sm:grid-cols-2 lg:pl-3">
                <Field label={`备选 #${rank} 可执行文件`}>
                  <input
                    disabled={disabled}
                    value={fb.agent.custom}
                    onChange={(e) => patchAt(chainIdx, { agent: { custom: e.target.value } })}
                    placeholder="名称或绝对路径"
                    className="fb-input"
                  />
                </Field>
                <Field label={`备选 #${rank} 命令模板`}>
                  <input
                    disabled={disabled}
                    value={fb.custom_command_template ?? ''}
                    onChange={(e) =>
                      patchAt(chainIdx, { custom_command_template: e.target.value || null })
                    }
                    placeholder="my-agent --cwd {{worktree}} --prompt-file {{prompt_file}}"
                    className="fb-input"
                  />
                </Field>
              </div>
            )}

            {catalog && !catalog.available && (
              <p className="text-xs text-warn lg:pl-3">
                本机没有找到 {catalog.display_name}，切换到备选 #{rank} 时会失败。
              </p>
            )}
          </div>
        );
      })}

      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 lg:pl-3">
        <button
          type="button"
          disabled={disabled}
          onClick={addFallback}
          className="fb-btn-ghost h-7 px-2 text-xs text-muted hover:text-fg"
        >
          <Plus className="h-3.5 w-3.5" />
          添加限额备选 Agent
        </button>
        {fallbacks.length > 0 && (
          <span className="text-xs text-faint">
            仅在触发限额/配额耗尽时按 #1 → #{chain.length} 依次自动切换；全部限额时等待自动恢复
          </span>
        )}
      </div>
    </div>
  );
}
