import { Link } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Clock, RotateCcw } from 'lucide-react';
import { api } from '../../api';
import { agentLabel, formatResetTime } from '../../utils/pipeline';
import { useToast } from '../ToastProvider';

/**
 * Displays active rate-limit cooldowns across Agents/models and lets the user clear them early.
 * Hidden automatically when no Agent is cooled down.
 */
export function AgentCooldownBanner({ showPipelineLink = false }: { showPipelineLink?: boolean }) {
  const queryClient = useQueryClient();
  const { pushToast } = useToast();

  const { data } = useQuery({
    queryKey: ['agent-cooldowns'],
    queryFn: api.listAgentCooldowns,
    refetchInterval: 15_000,
  });

  const cooldowns = data?.cooldowns ?? [];

  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: ['agent-cooldowns'] });
    void queryClient.invalidateQueries({ queryKey: ['work-items'] });
    void queryClient.invalidateQueries({ queryKey: ['health'] });
  };

  const clearOneMut = useMutation({
    mutationFn: (key: string) => api.clearAgentCooldown(key),
    onSuccess: () => {
      refresh();
      pushToast('success', '已解除限额冷却', '等待恢复的任务会自动重新入队');
    },
    onError: (e: Error) => pushToast('error', '解除冷却失败', e.message),
  });

  const clearAllMut = useMutation({
    mutationFn: api.clearAllAgentCooldowns,
    onSuccess: () => {
      refresh();
      pushToast('success', '已解除全部限额冷却', '等待恢复的任务会自动重新入队');
    },
    onError: (e: Error) => pushToast('error', '解除冷却失败', e.message),
  });

  if (cooldowns.length === 0) return null;

  return (
    <section
      aria-label="Agent 限额冷却状态"
      className="fb-card space-y-2.5 border-warn/40 bg-warn/[0.04] px-4 py-3"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2 text-[13px]">
          <Clock className="h-4 w-4 shrink-0 text-warn" />
          <span className="font-medium text-fg">
            {cooldowns.length} 个 Agent 正处于限额冷却中
          </span>
          <span className="text-xs text-faint">
            新任务会自动跳过冷却项并切换至下一优先级；到期后自动恢复
          </span>
        </div>
        <div className="flex items-center gap-2">
          {showPipelineLink && (
            <Link to="/pipeline" className="fb-link text-xs">
              配置备选优先级
            </Link>
          )}
          {cooldowns.length > 1 && (
            <button
              type="button"
              disabled={clearAllMut.isPending}
              onClick={() => clearAllMut.mutate()}
              className="fb-btn-ghost text-xs"
            >
              <RotateCcw className="h-3.5 w-3.5" />
              全部解除
            </button>
          )}
        </div>
      </div>

      <ul className="divide-y divide-line/60 text-xs">
        {cooldowns.map((cd) => {
          const scopeLabel =
            cd.scope === 'agent'
              ? '整个 Agent'
              : cd.model
                ? `模型 ${cd.model}`
                : '默认模型';
          return (
            <li
              key={cd.key}
              className="flex flex-wrap items-center justify-between gap-2 py-2 first:pt-1 last:pb-0"
            >
              <div className="min-w-0 flex-1 space-y-0.5">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-medium text-fg">{agentLabel(cd.agent_kind)}</span>
                  <span className="fb-chip">{scopeLabel}</span>
                  <span className="text-warn">
                    预计 {formatResetTime(cd.resets_at)} 恢复
                    {!cd.reset_time_exact && '（默认冷却）'}
                  </span>
                </div>
                <p className="truncate text-faint" title={cd.reason}>
                  {cd.reason}
                </p>
              </div>
              <button
                type="button"
                disabled={clearOneMut.isPending}
                onClick={() => clearOneMut.mutate(cd.key)}
                className="fb-btn-ghost shrink-0 text-xs"
              >
                <RotateCcw className="h-3 w-3" />
                解除冷却
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
