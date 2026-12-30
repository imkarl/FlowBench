import { Link } from 'react-router-dom';
import { Plus, Trash2 } from 'lucide-react';
import type {
  AutoIntegrationMode,
  BlockerPolicy,
  IntegrationPolicy,
  WorktreeBootstrapConfig,
  WorktreeSyncMode,
} from '../../types';
import type { PipelineDraft } from '../../utils/pipeline';
import { ListInput } from '../ListInput';
import { Field, SettingRow, SettingsSection, Switch } from '../ui';

interface PolicyPanelProps {
  draft: PipelineDraft;
  onChange: (updater: (prev: PipelineDraft) => PipelineDraft) => void;
  /** Where the commit conventions that apply to this scope are edited. */
  commitSettingsPath: string;
}

export function PolicyPanel({ draft, onChange, commitSettingsPath }: PolicyPanelProps) {
  const {
    integration_policy: integration,
    worktree_bootstrap: bootstrap,
    blocker_policy: blocker,
  } = draft;

  const patch = (partial: Partial<PipelineDraft>) => onChange((prev) => ({ ...prev, ...partial }));
  const patchIntegration = (partial: Partial<IntegrationPolicy>) =>
    onChange((prev) => ({
      ...prev,
      integration_policy: { ...prev.integration_policy, ...partial },
    }));
  const patchBlocker = (partial: Partial<BlockerPolicy>) =>
    onChange((prev) => ({ ...prev, blocker_policy: { ...prev.blocker_policy, ...partial } }));
  const patchBootstrap = (partial: Partial<WorktreeBootstrapConfig>) =>
    onChange((prev) => ({
      ...prev,
      worktree_bootstrap: { ...prev.worktree_bootstrap, ...partial },
    }));
  const patchRule = (idx: number, partial: { path?: string; mode?: WorktreeSyncMode }) =>
    patchBootstrap({
      sync_rules: bootstrap.sync_rules.map((r, i) => (i === idx ? { ...r, ...partial } : r)),
    });

  return (
    <div className="space-y-4">
      <SettingsSection title="处理过程">
        <SettingRow
          title="自动采纳低风险推荐"
          description="只在问题属于需求歧义、且推荐方案的工作量和风险都为低时生效；其他情况仍会等你决定，自动采纳的结果会写进决策记录"
        >
          <Switch
            label="自动采纳低风险推荐"
            checked={blocker.auto_resolve_low_risk}
            onChange={(auto_resolve_low_risk) => patchBlocker({ auto_resolve_low_risk })}
          />
        </SettingRow>
        <SettingRow title="验证不通过时最多返工" description="超过次数后停下来，等你处理">
          <input
            type="number"
            min={0}
            max={10}
            aria-label="最多返工次数"
            value={draft.max_fix_loops}
            onChange={(e) => patch({ max_fix_loops: Number(e.target.value) })}
            className="fb-input w-20"
          />
          <span className="text-[13px] text-muted">次</span>
        </SettingRow>
        <SettingRow
          title="编码完成后自动提交"
          description={
            <>
              只提交到本地任务分支，不推送。
              <Link to={commitSettingsPath} className="fb-link">
                设置 Commit 规范
              </Link>
            </>
          }
        >
          <Switch
            label="编码完成后自动提交"
            checked={draft.allow_git_commit}
            onChange={(allow_git_commit) => patch({ allow_git_commit })}
          />
        </SettingRow>
      </SettingsSection>

      <SettingsSection title="完成之后">
        <SettingRow
          title="自动合入默认分支"
          description="所有阶段通过后自动合入并复验；遇到冲突或复验失败会停下来，不影响默认分支"
        >
          <select
            aria-label="自动合入默认分支"
            value={integration.auto_mode}
            onChange={(e) => patchIntegration({ auto_mode: e.target.value as AutoIntegrationMode })}
            className="fb-select w-auto"
          >
            <option value="manual">不自动合入，等我审批</option>
            <option value="rebase">自动 Rebase</option>
            <option value="merge">自动 Merge</option>
          </select>
        </SettingRow>
        {integration.auto_mode !== 'manual' && (
          <SettingRow title="自动合入后推送到远端" description="关闭时只更新本地默认分支">
            <Switch
              label="自动合入后推送到远端"
              checked={integration.auto_push_default_branch}
              onChange={(auto_push_default_branch) =>
                patchIntegration({ auto_push_default_branch })
              }
            />
          </SettingRow>
        )}
        <SettingRow
          title="合入前压缩为单个提交"
          description="编码与返工阶段要求合并为 1 个提交，并在合入默认分支前自动压缩多余提交，确保每个任务只产 1 个 Commit"
        >
          <Switch
            label="合入前压缩为单个提交"
            checked={integration.squash_commits}
            onChange={(squash_commits) => patchIntegration({ squash_commits })}
          />
        </SettingRow>
        <SettingRow
          title="合入后清理"
          description="删除隔离 Worktree、本地任务分支和临时文件；手动合入同样适用"
        >
          <Switch
            label="合入后清理"
            checked={integration.auto_cleanup_after_merge}
            onChange={(auto_cleanup_after_merge) => patchIntegration({ auto_cleanup_after_merge })}
          />
        </SettingRow>
      </SettingsSection>

      <SettingsSection
        title="Worktree 环境"
        description="新建 Worktree 时，如何准备 Git 没有跟踪的本地文件"
      >
        <SettingRow
          title="自动带入本地配置与依赖"
          description=".env*、CLAUDE.local.md 等会复制，Vendor、Pods、third_party 等依赖目录会链接"
        >
          <Switch
            label="自动带入本地配置与依赖"
            checked={bootstrap.auto_hydrate}
            onChange={(auto_hydrate) => patchBootstrap({ auto_hydrate })}
          />
        </SettingRow>
        <SettingRow
          title="读取 .worktreeinclude"
          description="按仓库内的清单同步，支持通配符和 ! 排除"
        >
          <Switch
            label="读取 .worktreeinclude"
            checked={bootstrap.respect_worktreeinclude}
            onChange={(respect_worktreeinclude) => patchBootstrap({ respect_worktreeinclude })}
          />
        </SettingRow>
        <div className="grid gap-4 py-4 sm:grid-cols-2">
          <Field
            label="不带入的文件或目录"
            hint="用逗号分隔"
          >
            <ListInput
              label="不带入的文件或目录"
              separator="comma"
              value={bootstrap.exclude_names}
              onChange={(exclude_names) => patchBootstrap({ exclude_names })}
              placeholder="scratch, Vendor/runtime"
            />
          </Field>
          <Field
            label="创建后执行的命令"
            hint="可用变量：$FLOWBENCH_MAIN_REPO_PATH、$FLOWBENCH_WORKTREE_PATH"
          >
            <input
              value={draft.post_worktree_create_hook ?? ''}
              onChange={(e) => patch({ post_worktree_create_hook: e.target.value || null })}
              placeholder="pnpm install --frozen-lockfile"
              className="fb-input"
            />
          </Field>
        </div>
        <div className="space-y-2 py-4">
          <div className="flex items-center justify-between gap-3">
            <div className="text-[13px]">
              <div className="font-medium">自定义同步规则</div>
              <div className="text-xs text-faint">优先于上面的自动规则</div>
            </div>
            <button
              type="button"
              onClick={() =>
                patchBootstrap({
                  sync_rules: [...bootstrap.sync_rules, { path: '', mode: 'copy_cow' }],
                })
              }
              className="fb-btn-ghost"
            >
              <Plus className="h-3.5 w-3.5" />
              添加规则
            </button>
          </div>
          {bootstrap.sync_rules.map((rule, idx) => (
            <div key={idx} className="flex gap-2">
              <input
                aria-label={`同步规则路径 ${idx + 1}`}
                value={rule.path}
                onChange={(e) => patchRule(idx, { path: e.target.value })}
                placeholder="相对路径或通配符，例如 .env.*"
                className="fb-input h-8 min-w-0 flex-1"
              />
              <select
                aria-label={`同步规则方式 ${idx + 1}`}
                value={rule.mode}
                onChange={(e) => patchRule(idx, { mode: e.target.value as WorktreeSyncMode })}
                className="fb-select w-auto"
              >
                <option value="copy_cow">写时复制</option>
                <option value="copy">普通复制</option>
                <option value="symlink">整体软链接</option>
                <option value="shallow_symlink">逐项软链接</option>
              </select>
              <button
                type="button"
                aria-label={`删除同步规则 ${idx + 1}`}
                onClick={() =>
                  patchBootstrap({ sync_rules: bootstrap.sync_rules.filter((_, i) => i !== idx) })
                }
                className="fb-icon-btn"
              >
                <Trash2 className="h-3.5 w-3.5" />
              </button>
            </div>
          ))}
        </div>
      </SettingsSection>
    </div>
  );
}
