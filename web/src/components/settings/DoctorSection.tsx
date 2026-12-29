import { useQuery } from '@tanstack/react-query';
import { CheckCircle2, CircleAlert, CircleMinus, RefreshCw, type LucideIcon } from 'lucide-react';
import { api } from '../../api';
import { SettingsSection, Skeleton } from '../ui';

type CheckState = 'ok' | 'warn' | 'off';

const CHECK_ICON: Record<CheckState, { icon: LucideIcon; cls: string }> = {
  ok: { icon: CheckCircle2, cls: 'text-ok' },
  warn: { icon: CircleAlert, cls: 'text-warn' },
  off: { icon: CircleMinus, cls: 'text-faint' },
};

function Check({
  state,
  name,
  result,
  detail,
}: {
  state: CheckState;
  name: string;
  result: string;
  detail?: string | null;
}) {
  const { icon: Icon, cls } = CHECK_ICON[state];
  return (
    <div className="flex items-start gap-3 py-3">
      <Icon className={`mt-0.5 h-4 w-4 shrink-0 ${cls}`} />
      <div className="min-w-0 flex-1 text-[13px]">
        <span className="font-medium">{name}</span>
        <span className="ml-2 text-muted">{result}</span>
        {detail && <div className="mt-0.5 break-all text-xs text-faint">{detail}</div>}
      </div>
    </div>
  );
}

export function DoctorSection() {
  const { data, isError, error, isFetching, refetch } = useQuery({
    queryKey: ['doctor'],
    queryFn: api.doctor,
  });

  return (
    <SettingsSection
      title="环境自检"
      description="检查 FlowBench 依赖的命令行工具是否可用"
      action={
        <button
          type="button"
          disabled={isFetching}
          onClick={() => void refetch()}
          className="fb-btn-secondary"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${isFetching ? 'animate-spin' : ''}`} />
          {isFetching ? '检查中...' : '重新检查'}
        </button>
      }
    >
      {isError ? (
        <p className="py-3 text-[13px] text-danger">{error.message}</p>
      ) : !data ? (
        <div className="py-4">
          <Skeleton rows={3} />
        </div>
      ) : (
        <>
          <Check
            state={data.github.authenticated ? 'ok' : 'warn'}
            name="GitHub"
            result={
              data.github.authenticated
                ? `已登录${data.github.login ? ` @${data.github.login}` : ''}`
                : '未登录，请运行 gh auth login，或在“通用”中填写访问令牌'
            }
            detail={data.github.resolved_path}
          />
          {data.feishu && (
            <Check
              state={
                !data.feishu.installed ? 'off' : data.feishu.user.available ? 'ok' : 'warn'
              }
              name="飞书"
              result={
                !data.feishu.installed
                  ? '未安装 lark-cli，仅从表格导入任务时需要'
                  : data.feishu.user.available
                    ? `已登录${data.feishu.user.name ? ` ${data.feishu.user.name}` : ''}`
                    : `未登录，请运行 ${data.feishu.login_command}`
              }
              detail={data.feishu.resolved_path}
            />
          )}
          {data.agents.map((agent) => (
            <Check
              key={agent.id}
              state={agent.available ? 'ok' : 'off'}
              name={agent.display_name}
              result={agent.available ? (agent.version ?? '可用') : '未安装'}
              detail={[
                agent.resolved_path,
                agent.skipped_shims.length > 0 && `已跳过 ${agent.skipped_shims.join('、')}`,
              ]
                .filter(Boolean)
                .join('；')}
            />
          ))}
          <Check
            state="ok"
            name="数据库"
            result={`SQLite（${data.storage.journal_mode}）`}
            detail={data.storage.db_file}
          />
        </>
      )}
    </SettingsSection>
  );
}
