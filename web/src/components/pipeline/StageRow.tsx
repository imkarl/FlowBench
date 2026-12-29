import { useState } from 'react';
import { useMutation } from '@tanstack/react-query';
import { ChevronDown, X } from 'lucide-react';
import { api } from '../../api';
import type {
  AgentCatalogEntry,
  BuiltAgentCommand,
  PermissionMode,
  PipelineStageConfig,
  SessionStrategy,
  StageAgentSpec,
  StageKind,
  ThinkingLevel,
} from '../../types';
import { agentId, allowedEfforts, clampThinking } from '../../utils/pipeline';
import { STAGES } from '../../utils/workItem';
import { ListInput } from '../ListInput';
import { useToast } from '../ToastProvider';
import { Field, Switch } from '../ui';

const STAGE_HINT: Record<StageKind, string> = {
  analysis: '定位根因，找出需求歧义',
  plan: '制定改动范围和验证方案',
  implement: '在隔离 Worktree 中编码',
  verify: '审查改动并运行测试',
  integrate: '合入后解决冲突并复验',
};

const AGENT_OPTIONS = [
  { id: 'claude', label: 'Claude Code' },
  { id: 'codex', label: 'Codex' },
  { id: 'agy', label: 'Antigravity' },
  { id: 'opencode', label: 'OpenCode' },
  { id: 'custom', label: '自定义 CLI' },
];

const MANUAL_MODEL = '__manual__';

interface StageRowProps {
  stage: StageKind;
  config: PipelineStageConfig;
  agents: AgentCatalogEntry[];
  onChange: (updater: (prev: PipelineStageConfig) => PipelineStageConfig) => void;
}

/** One pipeline stage: who runs it at a glance, everything else behind the expander. */
export function StageRow({ stage, config, agents, onChange }: StageRowProps) {
  const { pushToast } = useToast();
  const [expanded, setExpanded] = useState(false);
  const [typingModel, setTypingModel] = useState(false);

  const { spec } = config;
  const label = STAGES.find((s) => s.key === stage)!.label;
  const agent = agentId(spec.agent);
  const catalog = agents.find((a) => a.id === agent);
  const models =
    catalog?.model_entries && catalog.model_entries.length > 0
      ? catalog.model_entries
      : (catalog?.models ?? []).map((id) => ({ id, display_name: null, supported_efforts: [] }));
  const model = spec.model ?? '';
  const modelEntry = models.find((m) => m.id === (model || catalog?.default_model));
  const manualModel = typingModel || (model !== '' && !models.some((m) => m.id === model));
  const efforts = allowedEfforts(agent, modelEntry);
  // A custom agent cannot run without its command, which lives in the expanded part.
  const open = expanded || agent === 'custom';
  const active = config.enabled || stage === 'integrate';

  const patchSpec = (partial: Partial<StageAgentSpec>) =>
    onChange((prev) => ({ ...prev, spec: { ...prev.spec, ...partial } }));

  const previewMut = useMutation({
    mutationFn: (current: StageAgentSpec) => api.previewCommand({ spec: current, stage }),
    onError: (e: Error) => pushToast('error', '命令预览失败', e.message),
  });
  // Edits replace the spec object, which makes an earlier preview stale.
  const preview = previewMut.variables === spec ? previewMut.data : undefined;

  const pickAgent = (next: string) => {
    const nextCatalog = agents.find((a) => a.id === next);
    const nextModel = nextCatalog?.default_model ?? null;
    const nextEntry = nextCatalog?.model_entries?.find((m) => m.id === nextModel);
    setTypingModel(false);
    patchSpec({
      agent:
        next === 'custom' ? { custom: 'my-agent' } : (next as Exclude<typeof spec.agent, object>),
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
    patchSpec({
      model: next || null,
      thinking_level: clampThinking(spec.thinking_level, agent, entry),
    });
  };

  return (
    <li aria-label={label} className="px-4 py-3">
      <div
        className={`grid grid-cols-2 items-center gap-2 lg:grid-cols-[minmax(0,1.3fr)_minmax(0,1fr)_minmax(0,1.5fr)_minmax(0,1fr)_auto] ${
          active ? '' : 'opacity-50'
        }`}
      >
        <div className="col-span-2 min-w-0 lg:col-span-1">
          <h3 className="text-sm font-medium text-fg">{label}</h3>
          <p className="truncate text-xs text-faint">{STAGE_HINT[stage]}</p>
        </div>
        <select
          aria-label={`${label} Agent`}
          value={agent}
          onChange={(e) => pickAgent(e.target.value)}
          className="fb-select"
        >
          {AGENT_OPTIONS.map((o) => (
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
              value={model}
              onChange={(e) => patchSpec({ model: e.target.value.trim() || null })}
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
          value={spec.thinking_level}
          onChange={(e) => patchSpec({ thinking_level: e.target.value as ThinkingLevel })}
          className="fb-select"
        >
          <option value="default">思考 默认</option>
          {efforts.map((level) => (
            <option key={level} value={level}>
              思考 {level}
            </option>
          ))}
        </select>
        <div className="flex items-center justify-end gap-2">
          {stage === 'integrate' ? (
            // Always on. The spacer keeps the columns aligned with the rows above.
            <span className="w-9" />
          ) : (
            <Switch
              label={`启用${label}`}
              checked={config.enabled}
              onChange={(enabled) => onChange((prev) => ({ ...prev, enabled }))}
            />
          )}
          <button
            type="button"
            aria-expanded={open}
            aria-label={`${label} 更多设置`}
            title="更多设置"
            onClick={() => setExpanded((v) => !v)}
            className="fb-icon-btn"
          >
            <ChevronDown className={`h-4 w-4 transition-transform ${open ? 'rotate-180' : ''}`} />
          </button>
        </div>
      </div>

      {active && catalog && !catalog.available && (
        <p className="mt-2 text-xs text-warn">
          本机没有找到 {catalog.display_name}，任务会在这个阶段失败。
        </p>
      )}

      {open && (
        <div className="mt-3 space-y-4 border-t border-line pt-4">
          {typeof spec.agent === 'object' && (
            <div className="grid gap-3 sm:grid-cols-2">
              <Field label="可执行文件">
                <input
                  value={spec.agent.custom}
                  onChange={(e) => patchSpec({ agent: { custom: e.target.value } })}
                  placeholder="名称或绝对路径"
                  className="fb-input"
                />
              </Field>
              <Field label="命令模板">
                <input
                  value={spec.custom_command_template ?? ''}
                  onChange={(e) => patchSpec({ custom_command_template: e.target.value || null })}
                  placeholder="my-agent --cwd {{worktree}} --prompt-file {{prompt_file}}"
                  className="fb-input"
                />
              </Field>
            </div>
          )}
          <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-5">
            <Field label="权限">
              <select
                aria-label={`${label} 权限`}
                value={spec.permission_mode}
                onChange={(e) => patchSpec({ permission_mode: e.target.value as PermissionMode })}
                className="fb-select"
              >
                <option value="read_only">只读</option>
                <option value="workspace_write">可写 Worktree</option>
                <option value="auto_approve">全部自动批准</option>
              </select>
            </Field>
            <Field label="会话">
              <select
                aria-label={`${label} 会话`}
                value={spec.session_strategy}
                onChange={(e) => patchSpec({ session_strategy: e.target.value as SessionStrategy })}
                className="fb-select"
              >
                <option value="fresh">新会话</option>
                <option value="continue_previous_if_same_agent">延续上一阶段</option>
              </select>
            </Field>
            <Field label="超时（秒）">
              <input
                type="number"
                min={30}
                value={spec.timeout_secs}
                onChange={(e) => patchSpec({ timeout_secs: Number(e.target.value) })}
                className="fb-input"
              />
            </Field>
            <Field label="预算上限（USD）">
              <input
                type="number"
                step="0.5"
                min={0}
                value={spec.max_budget_usd ?? ''}
                onChange={(e) =>
                  patchSpec({ max_budget_usd: e.target.value ? Number(e.target.value) : null })
                }
                placeholder="不限"
                className="fb-input"
              />
            </Field>
            <Field label="附加参数">
              <ListInput
                label={`${label} 附加参数`}
                separator="space"
                value={spec.extra_args}
                onChange={(extra_args) => patchSpec({ extra_args })}
                placeholder="--verbose"
              />
            </Field>
          </div>
          <div className="flex flex-wrap items-center justify-between gap-3">
            {stage !== 'integrate' ? (
              <label className="flex items-center gap-2 text-[13px]">
                <input
                  type="checkbox"
                  checked={config.require_approval_gate}
                  onChange={(e) =>
                    onChange((prev) => ({ ...prev, require_approval_gate: e.target.checked }))
                  }
                  className="h-4 w-4"
                />
                完成后暂停，等我确认再继续
              </label>
            ) : (
              <span />
            )}
            <button
              type="button"
              disabled={previewMut.isPending}
              onClick={() => previewMut.mutate(spec)}
              className="fb-btn-ghost"
            >
              预览命令
            </button>
          </div>
          {preview && <CommandPreview preview={preview} />}
        </div>
      )}
    </li>
  );
}

function CommandPreview({ preview }: { preview: BuiltAgentCommand }) {
  const proxy = preview.effective_proxy;
  const proxyText =
    proxy &&
    (proxy.mode === 'direct'
      ? '直连'
      : [proxy.http_proxy, proxy.https_proxy, proxy.all_proxy].filter(Boolean).join('，') ||
        '未检测到系统代理，直连');
  const rows = [
    { label: '执行命令', value: preview.cli_command_redacted },
    { label: '恢复会话', value: preview.preview_resume_command },
    { label: '网络代理', value: proxyText },
  ].filter((row) => row.value);
  return (
    <dl className="fb-inset space-y-2 p-3 text-xs">
      {rows.map((row) => (
        <div key={row.label}>
          <dt className="text-faint">{row.label}</dt>
          <dd className="mt-0.5 break-all font-mono text-muted">{row.value}</dd>
        </div>
      ))}
      {preview.warnings.map((w) => (
        <div key={w} className="text-warn">
          {w}
        </div>
      ))}
    </dl>
  );
}
