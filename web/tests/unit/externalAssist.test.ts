import { describe, expect, it } from 'vitest';
import type { DecisionBlocker } from '../../src/types';
import { assistMessage, assistTopics, putOffQuestions, questionMessage } from '../../src/utils/externalAssist';
import { SAMPLE_BLOCKER } from '../fixtures/workbench';

const assisted = (overrides: Partial<DecisionBlocker>): DecisionBlocker => ({
  ...SAMPLE_BLOCKER,
  status: 'resolved',
  selected_option_id: 'opt-a',
  options: SAMPLE_BLOCKER.options.map((o) =>
    o.id === 'opt-a'
      ? {
          ...o,
          external_assist: {
            party: '社区后端',
            request: '给官方帖补齐 Mac 归属',
            evidence: '',
            done_when: '筛选 Mac 时能返回官方帖',
          },
        }
      : o,
  ),
  ...overrides,
});

describe('external assist', () => {
  it('lists the help the latest decisions need, ready to be forwarded', () => {
    const topics = assistTopics([
      assisted({ id: 'old', stage_run_id: 'run-1' }),
      // A reply given when the first wait ended belongs to no run.
      { ...SAMPLE_BLOCKER, id: 'reply', stage_run_id: null, status: 'resolved', options: [] },
      assisted({ id: 'new', stage_run_id: 'run-2', title: '官方帖缺少 Mac 归属' }),
      assisted({ id: 'other', stage_run_id: 'run-2', selected_option_id: 'opt-b' }),
    ]);
    expect(topics.map((t) => t.blocker.id)).toEqual(['new']);
    expect(assistMessage(topics[0]!.blocker.title, topics[0]!.assist)).toBe(
      [
        '【官方帖缺少 Mac 归属】',
        '需要协助：\n给官方帖补齐 Mac 归属',
        '完成标准：\n筛选 Mac 时能返回官方帖',
      ].join('\n\n'),
    );
  });

  it('offers the help of every option until one is picked', () => {
    const open = assisted({ status: 'open', selected_option_id: null });
    expect(assistTopics([open]).map((t) => t.option.id)).toEqual(['opt-a']);
    // Put off by hand: what the agent wrote is still the thing to send.
    const putOff = { ...open, status: 'dismissed' as const };
    expect(assistTopics([putOff])).toHaveLength(1);
    expect(putOffQuestions([putOff])).toEqual([]);
  });

  it('keeps the question readable when it was put off without a decision', () => {
    const [question] = putOffQuestions([{ ...SAMPLE_BLOCKER, status: 'dismissed' }]);
    expect(questionMessage(question!)).toContain(SAMPLE_BLOCKER.brief);
    expect(questionMessage(question!)).toContain(SAMPLE_BLOCKER.context);
  });
});
