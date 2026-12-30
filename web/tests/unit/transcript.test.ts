import { describe, expect, it } from 'vitest';
import {
  buildTranscript,
  mergeRunEvents,
  summarizeSteps,
  transcriptText,
  type TranscriptBlock,
} from '../../src/utils/transcript';
import type { AgentRunEvent } from '../../src/types';

const CWD = '/tmp/worktrees/demo';
const events = (...raws: unknown[]): AgentRunEvent[] =>
  raws.map((raw, i) => ({
    timestamp: `2026-12-29T07:00:${String(i).padStart(2, '0')}Z`,
    kind: 'event',
    title: '',
    raw,
  }));
const stepsOf = (block?: TranscriptBlock) => (block?.type === 'steps' ? block.steps : []);
const assistant = (...content: unknown[]) => ({ type: 'assistant', message: { content } });

describe('buildTranscript', () => {
  it('reads a Claude run as prose with tool calls grouped between messages', () => {
    const blocks = buildTranscript(
      events(
        { type: 'system', subtype: 'init', cwd: CWD },
        assistant({ type: 'thinking', thinking: '', signature: 'secret' }),
        assistant({ type: 'text', text: '先看 `app.rs`。' }),
        assistant({ type: 'tool_use', id: 't1', name: 'Read', input: { file_path: `${CWD}/src/app.rs` } }),
        { type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 't1', content: 'fn main() {}' }] } },
        { type: 'system', subtype: 'thinking_tokens' },
        { type: 'rate_limit_event', rate_limit_info: { status: 'allowed' } },
        assistant({ type: 'tool_use', id: 't2', name: 'Bash', input: { command: 'cargo test', description: 'Run tests' } }),
        { ...assistant({ type: 'text', text: '子 Agent 的话' }), parent_tool_use_id: 't2' },
        { type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 't2', content: 'boom', is_error: true }] } },
        assistant({ type: 'tool_use', id: 't3', name: 'StructuredOutput', input: { decision: 'proceed', summary: '已定位' } }),
        { type: 'result', result: '{"decision":"proceed","summary":"已定位"}', structured_output: { decision: 'proceed', summary: '已定位' } },
      ),
    );

    expect(blocks.map((b) => b.type)).toEqual(['text', 'steps', 'conclusion']);
    expect(stepsOf(blocks[1])).toMatchObject([
      { kind: 'read', title: 'src/app.rs', output: 'fn main() {}', status: 'done' },
      { kind: 'command', title: 'Run tests', input: 'cargo test', output: 'boom', status: 'failed' },
    ]);
    expect(summarizeSteps(stepsOf(blocks[1]))).toBe('运行 1 条命令，读取文件 1 次');
    expect(transcriptText(blocks)).toBe('先看 `app.rs`。\n\n已定位');
  });

  it('joins Agy deltas and turns progress markers and the final JSON into blocks', () => {
    const say = (step_index: number, state: string, text_delta?: string) => ({
      event: 'step_update',
      step_update: { conversation_id: 'c', step_index, state, step_type: 'agent_response', text_delta },
    });
    const tool = (step_index: number, state: string, name: string, parameters: object, output?: string) => ({
      event: 'step_update',
      step_update: {
        conversation_id: 'c', step_index, state, step_type: 'tool', tool_name: name,
        tool_info: { name, parameters, output },
      },
    });
    const stream = [
      { event: 'init', init: { cwd: CWD } },
      say(1, 'ACTIVE', '[FLOWBENCH_PRO'),
      say(1, 'ACTIVE', 'GRESS] {"percent": 15, "step": "理解'),
      say(1, 'DONE', '需求", "detail": "含 } 括号"}\n开始排查。'),
      tool(2, 'ACTIVE', 'write_file', { Path: `${CWD}/.flowbench/runs/r1/progress.json` }),
      tool(3, 'ACTIVE', 'run_command', { CommandLine: 'rg foo' }),
      tool(3, 'DONE', 'run_command', { CommandLine: 'rg foo' }, 'src/a.ts'),
      say(4, 'DONE', '{"verdict":"approve","summary":"通过","blockers":[{"title":"选哪个方案？"}]}'),
      { event: 'result', result: { status: 'SUCCESS', response: '重复的全文' } },
    ];

    // Half a marker is never shown while it streams in.
    expect(buildTranscript(events(...stream.slice(0, 2)))).toEqual([]);
    expect(buildTranscript(events(...stream.slice(0, 3)))).toEqual([]);

    const blocks = buildTranscript(events(...stream));
    expect(blocks).toMatchObject([
      { type: 'progress', step: '理解需求', detail: '含 } 括号', percent: 15 },
      { type: 'text', text: '开始排查。' },
      { type: 'steps', steps: [{ kind: 'command', title: 'rg foo', output: 'src/a.ts', status: 'done' }] },
      { type: 'conclusion', text: '通过', questions: ['选哪个方案？'] },
    ]);
  });

  it('reads Codex items and keeps a resumed session apart', () => {
    const blocks = buildTranscript(
      events(
        { type: 'thread.started', thread_id: 'x' },
        { type: 'item.started', item: { id: 'item_0', type: 'command_execution', command: 'ls', status: 'in_progress' } },
        { type: 'item.completed', item: { id: 'item_0', type: 'command_execution', command: 'ls', aggregated_output: 'a.txt', exit_code: 0, status: 'completed' } },
        { type: 'item.completed', item: { id: 'item_1', type: 'file_change', changes: [{ path: 'a.txt', kind: 'update' }], status: 'completed' } },
        { type: 'item.completed', item: { id: 'item_2', type: 'agent_message', text: '改好了' } },
        { type: 'thread.started', thread_id: 'x' },
        { type: 'item.completed', item: { id: 'item_0', type: 'agent_message', text: '继续' } },
        { type: 'turn.failed', error: { message: 'usage limit' } },
      ),
    );
    expect(blocks).toMatchObject([
      { type: 'steps', steps: [{ kind: 'command', title: 'ls', output: 'a.txt' }, { kind: 'edit', title: 'a.txt' }] },
      { type: 'text', text: '改好了\n继续' },
      { type: 'error', text: 'usage limit' },
    ]);
  });

  it('reads OpenCode parts', () => {
    const part = (type: string, value: object) => ({ type, sessionID: 's', part: value });
    const blocks = buildTranscript(
      events(
        part('step_start', { id: 'p0', type: 'step-start' }),
        part('reasoning', { id: 'p1', text: '想一想\n第二行' }),
        part('tool_use', { partID: 'p2', tool: 'edit', state: { status: 'error', input: { filePath: 'a.ts', oldString: 'x', newString: 'y' }, error: 'no match' } }),
        part('text', { id: 'p3', text: '完成' }),
        { type: 'error', sessionID: 's', error: { type: 'unknown', message: '断开' } },
      ),
    );
    expect(blocks).toMatchObject([
      {
        type: 'steps',
        steps: [
          { kind: 'thinking', title: '想一想' },
          { kind: 'edit', title: 'a.ts', input: '- x\n+ y', output: 'no match', status: 'failed' },
        ],
      },
      { type: 'text', text: '完成' },
      { type: 'error', text: '断开' },
    ]);
  });

  it('keeps plain-text output of custom agents, including braces that are not a result', () => {
    const line = (detail: string): AgentRunEvent => ({
      timestamp: '2026-12-29T07:00:00Z', kind: 'stdout', title: '输出', detail,
    });
    expect(buildTranscript([line('第一行'), line('{"a": 1}'), line('{ 未闭合')])).toMatchObject([
      { type: 'text', text: '第一行\n{"a": 1}\n{ 未闭合' },
    ]);
  });

  it('shows an API error once', () => {
    const message = 'API Error: blocked';
    expect(
      buildTranscript(
        events(
          { ...assistant({ type: 'text', text: message }), is_api_error_message: true },
          { type: 'result', is_error: true, result: message },
        ),
      ),
    ).toMatchObject([{ type: 'error', text: message }]);
  });
});

describe('mergeRunEvents', () => {
  it('adds only live events of this run that are not saved yet', () => {
    const [first, second] = events({ type: 'a' }, { type: 'b' });
    const live = (ev: AgentRunEvent, stage_run_id: string, event_id: number) => ({
      event_id, event_type: 'stream_log', stage_run_id, timestamp: '2026-12-29T08:00:00Z',
      payload: { ...ev } as Record<string, unknown>,
    });
    expect(
      mergeRunEvents([first], [live(first, 'r1', 1), live(second, 'r1', 2), live(second, 'r2', 3)], 'r1'),
    ).toEqual([first, second]);
  });
});
