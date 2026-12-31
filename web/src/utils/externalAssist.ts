import type { BlockerOption, DecisionBlocker, ExternalAssist } from '../types';

export interface AssistTopic {
  blocker: DecisionBlocker;
  /** The option that cannot go ahead without outside help. */
  option: BlockerOption;
  assist: ExternalAssist;
}

/** Only the latest run that raised blockers counts, earlier ones have been dealt with. */
function latestBlockers(blockers: DecisionBlocker[]): DecisionBlocker[] {
  const runId = blockers.filter((b) => b.stage_run_id).at(-1)?.stage_run_id;
  return runId ? blockers.filter((b) => b.stage_run_id === runId) : [];
}

function assistOptions(blocker: DecisionBlocker): AssistTopic[] {
  return blocker.options.flatMap((option) =>
    option.external_assist ? [{ blocker, option, assist: option.external_assist }] : [],
  );
}

/** The outside help the picked options need, or could need as long as nothing is picked. */
export function assistTopics(blockers: DecisionBlocker[]): AssistTopic[] {
  return latestBlockers(blockers).flatMap((blocker) =>
    assistOptions(blocker).filter(
      ({ option }) => blocker.status !== 'resolved' || option.id === blocker.selected_option_id,
    ),
  );
}

/** Questions put off without a decision for which the agent wrote nothing to send. */
export function putOffQuestions(blockers: DecisionBlocker[]): DecisionBlocker[] {
  return latestBlockers(blockers).filter(
    (b) => b.status === 'dismissed' && assistOptions(b).length === 0,
  );
}

function message(title: string, sections: Array<[string, string | undefined]>): string {
  return [
    `【${title}】`,
    ...sections.flatMap(([label, text]) => (text?.trim() ? [`${label}：\n${text.trim()}`] : [])),
  ].join('\n\n');
}

/** What to send to the helping party, who knows neither the task nor the repository. */
export function assistMessage({ blocker, assist }: AssistTopic): string {
  return message(blocker.title, [
    ['需要协助', assist.request],
    ['依据', assist.evidence],
    ['完成标准', assist.done_when],
  ]);
}

export function questionMessage(blocker: DecisionBlocker): string {
  return message(blocker.title, [
    ['需要确认', blocker.brief],
    ['依据', blocker.context],
  ]);
}
