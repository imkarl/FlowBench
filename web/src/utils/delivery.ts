import { isProblemWorkItem, type WorkItemDetail } from '../types';
import type { Tone } from './workItem';

export interface DeliveryFact {
  label: string;
  /** What happened, or that it has not happened yet. */
  text: string;
  tone: Tone;
  url?: string;
}

const pending = (label: string, text: string): DeliveryFact => ({ label, text, tone: 'neutral' });

/**
 * What has left the worktree so far: merge, push, pull request, issue comment. Pushes and comments
 * are only recorded as checkpoints, so those are matched by the titles the orchestrator gives them.
 */
export function deliveryFacts(detail: WorkItemDetail): DeliveryFact[] {
  const { work_item: item, repository, integration, checkpoints } = detail;
  const target = integration?.target_branch || repository?.default_branch || 'main';
  const landed = integration?.verified_head_sha;
  const recorded = (prefix: string) => checkpoints.filter((c) => c.title.startsWith(prefix)).at(-1);

  const facts: DeliveryFact[] = [];

  if (landed) {
    facts.push({ label: `合入 ${target}`, text: `已合入 ${landed.slice(0, 8)}`, tone: 'ok' });
  } else if (integration && item.current_stage === 'integrate' && !integration.last_error) {
    facts.push({ label: `合入 ${target}`, text: '进行中', tone: 'accent' });
  } else if (integration) {
    facts.push({ label: `合入 ${target}`, text: '上次未完成', tone: 'warn' });
  } else {
    facts.push(pending(`合入 ${target}`, '未合入'));
  }

  const pushed = [
    recorded('已推送分支 ') && '任务分支',
    (recorded('已推送默认分支 ') ||
      (landed && integration?.push_default_branch && !integration.last_error)) &&
      target,
  ].filter(Boolean);
  if (pushed.length > 0) {
    facts.push({ label: '推送', text: `已推送${pushed.join('、')}`, tone: 'ok' });
  } else if (landed && integration?.push_default_branch) {
    facts.push({ label: '推送', text: '推送失败', tone: 'danger' });
  } else {
    facts.push(pending('推送', '未推送'));
  }

  facts.push(
    item.pr_url
      ? {
          label: 'Pull Request',
          text: item.pr_number ? `#${item.pr_number}` : '已创建',
          tone: 'ok',
          url: item.pr_url,
        }
      : pending('Pull Request', '未创建'),
  );

  if (!isProblemWorkItem(item)) {
    const comment = recorded('已发送 GitHub Issue 评论');
    facts.push(
      comment
        ? { label: 'Issue 评论', text: '已发表', tone: 'ok', url: comment.detail ?? undefined }
        : pending('Issue 评论', '未发表'),
    );
  }
  return facts;
}
