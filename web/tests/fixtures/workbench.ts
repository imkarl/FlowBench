import type { DecisionBlocker } from '../../src/types';

export const SAMPLE_BLOCKER: DecisionBlocker = {
  id: 'blk-01',
  work_item_id: 'repo1#1',
  stage_run_id: 'run-01',
  stage: 'analysis',
  local_key: 'blk-1',
  category: 'ambiguity',
  severity: 'blocking',
  title: '重试退避策略存在两种兼容方案',
  brief: '重试最多等 30 秒，网络慢时会提前失败。要不要放宽？',
  context: 'src/retry.rs:88 当前有 30s 总超时上限',
  impact: '影响外部调用方 SLA',
  resume_target: 'next_stage_with_decision',
  recommended_option_id: 'opt-a',
  recommendation_reason: '改动面最小且向后兼容',
  status: 'open',
  created_at: '2026-12-28T00:00:00Z',
  options: [
    {
      id: 'opt-a',
      label: '方案 A：保持 30s 总超时',
      effect: '行为不变，超过 30 秒仍会失败',
      description: '在 30s 预算内执行截断指数退避',
      pros: ['100% 向后兼容', '单文件改动'],
      cons: ['超 30s 仍快速失败'],
      effort: 'low',
      risk: 'low',
    },
    {
      id: 'opt-b',
      label: '方案 B：扩展为 60s 可配置窗口',
      effect: '慢网络下更容易成功，但要新增配置项',
      description: '新增 ClientConfig 重试配置',
      pros: ['容错率更高'],
      cons: ['可能破坏公共配置结构体'],
      effort: 'high',
      risk: 'medium',
    },
  ],
};

