import type { BlockerOption, DecisionBlocker, ExternalAssist, StageRun, WorkItemDetail } from '../types';
import type { AnalysisHandoff } from './handoff';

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

export interface Handover {
  key: string;
  /** Why this is not solved in this repository. */
  reason: string;
  party: string;
  /** What to send. */
  message: string;
}

/** What has to be handed over for a task that needs no change here, one entry per receiver. */
export function handovers({
  work_item: item,
  stage_runs: runs,
  blockers,
}: Pick<WorkItemDetail, 'work_item' | 'stage_runs' | 'blockers'>): Handover[] {
  if (item.status !== 'external_handling' && item.status !== 'handed_over') return [];
  /** The run's conclusion, if it was that nothing has to be done here. */
  const outOfScope = (run?: StageRun): AnalysisHandoff | null => {
    const analysis = run?.handoff_json as AnalysisHandoff | null | undefined;
    return analysis?.decision === 'out_of_scope' ? analysis : null;
  };

  // Unless the user was asked, the latest run settled it by itself.
  const run = runs.at(-1);
  const analysis = outOfScope(run);
  if (analysis?.external_handling && !blockers.some((b) => b.stage_run_id === run?.id)) {
    const assist = analysis.external_handling;
    return [
      {
        key: 'analysis',
        reason: analysis.summary ?? '',
        party: assist.party ?? '',
        message: assistMessage(item.title, assist),
      },
    ];
  }
  return assistTopics(blockers).map(({ blocker, option, assist }) => {
    const concluded = outOfScope(runs.find((r) => r.id === blocker.stage_run_id));
    return {
      key: `${blocker.id}-${option.id}`,
      reason: concluded?.summary || blocker.brief || blocker.context,
      party: assist.party,
      // The question about a conclusion says nothing about the problem itself.
      message: assistMessage(concluded ? item.title : blocker.title, assist),
    };
  });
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
export function assistMessage(title: string, assist: Partial<ExternalAssist>): string {
  return message(title, [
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
