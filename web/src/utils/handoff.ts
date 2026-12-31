import type { ExternalAssist, StageKind, StageRun } from '../types';

/*
 * Conclusions each stage leaves behind. They are written by agents and every field is optional on
 * the server, so nothing here may be assumed present.
 */

export interface AnalysisHandoff {
  decision?: string;
  /** What to forward when the decision is `out_of_scope`. */
  external_handling?: Partial<ExternalAssist> | null;
  summary?: string;
  root_cause?: string;
  recommended_approach?: string;
  confidence?: number;
  affected_files?: string[];
  reproduction_steps?: string[];
  risks_and_edge_cases?: string[];
}

export interface PlanHandoff {
  plan_summary?: string;
  file_changes?: Array<{ path: string; action: string; purpose: string }>;
  test_plan?: Array<{ case_name: string; test_file?: string; expected?: string }>;
  verification_commands?: string[];
  rollback_and_risk_notes?: string[];
}

export interface ImplementHandoff {
  summary?: string;
  /** Short summary of the whole fix; missing from older runs. */
  fix_summary?: string;
  /** What a person does to confirm the fix; missing from older runs. */
  manual_verification_steps?: Array<{ action?: string; expected?: string }>;
  changed_files?: string[];
  notes_for_reviewer?: string;
}

export interface VerifyHandoff {
  verdict?: string;
  summary?: string;
  checks?: Array<{ name: string; command?: string; passed?: boolean; output_excerpt?: string }>;
  blocking_issues?: Array<{ issue: string; file?: string; line?: number | null }>;
  non_blocking_notes?: string[];
  draft_pr?: { title?: string; body_markdown?: string } | null;
  draft_issue_reply_markdown?: string | null;
}

interface HandoffByStage {
  analysis: AnalysisHandoff;
  plan: PlanHandoff;
  implement: ImplementHandoff;
  verify: VerifyHandoff;
}

/** The newest conclusion of a stage; earlier attempts without one are skipped. */
export function latestHandoff<S extends StageKind & keyof HandoffByStage>(
  runs: StageRun[],
  stage: S,
): HandoffByStage[S] | null {
  const run = runs.filter((r) => r.stage === stage && r.handoff_json).at(-1);
  return (run?.handoff_json as HandoffByStage[S] | undefined) ?? null;
}
