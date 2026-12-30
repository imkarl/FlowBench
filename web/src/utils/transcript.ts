import type { AgentRunEvent, FlowBenchEvent } from '../types';

/*
 * Rebuilds the conversation an agent shows in its own TUI from the events FlowBench recorded.
 * Each agent streams a different JSON shape; everything unknown is skipped rather than shown raw.
 */

type Json = Record<string, unknown>;

export type StepKind = 'command' | 'read' | 'edit' | 'search' | 'web' | 'agent' | 'thinking' | 'other';
export type StepStatus = 'running' | 'done' | 'failed';

export interface TranscriptStep {
  id: string;
  kind: StepKind;
  /** What the step worked on: a command, a path, a query. */
  title: string;
  /** The full input, when the title does not already say it all. */
  input: string;
  output: string;
  status: StepStatus;
}

export type TranscriptBlock =
  | { type: 'text'; id: string; text: string }
  | { type: 'progress'; id: string; time: string; step: string; detail: string; percent?: number }
  | { type: 'steps'; id: string; steps: TranscriptStep[] }
  | { type: 'conclusion'; id: string; text: string; questions: string[] }
  | { type: 'error'; id: string; text: string };

type Entry =
  | { type: 'text'; id: string; time: string; text: string; streaming: boolean }
  | { type: 'step'; id: string; step: TranscriptStep }
  | Exclude<TranscriptBlock, { type: 'text' | 'steps' }>;

const PROGRESS_MARKER = '[FLOWBENCH_PROGRESS]';
/** Enough to judge a result by; the browser should not lay out megabytes of build output. */
const MAX_DETAIL_CHARS = 20_000;

const obj = (v: unknown): Json => (v && typeof v === 'object' && !Array.isArray(v) ? (v as Json) : {});
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);
const str = (v: unknown): string => (typeof v === 'string' ? v : '');
const firstStr = (source: Json, keys: string[]): string => {
  for (const key of keys) if (str(source[key]).trim()) return str(source[key]).trim();
  return '';
};
const clip = (text: string): string =>
  text.length > MAX_DETAIL_CHARS ? `${text.slice(0, MAX_DETAIL_CHARS)}\n…（内容过长，已截断）` : text;

/** Recorded events plus the live ones not saved yet. Both carry the same timestamp for one event. */
export function mergeRunEvents(
  saved: AgentRunEvent[],
  live: FlowBenchEvent[],
  stageRunId?: string,
): AgentRunEvent[] {
  const key = (ev: AgentRunEvent) => `${ev.timestamp}|${ev.kind}`;
  const seen = new Set(saved.map(key));
  const fresh = live
    .filter((ev) => !stageRunId || ev.stage_run_id === stageRunId)
    .map((ev) => ({ timestamp: ev.timestamp, ...ev.payload }) as AgentRunEvent)
    .filter((ev) => !seen.has(key(ev)));
  return [...saved, ...fresh];
}

// --- Text: progress markers and the final JSON are protocol, not prose ---

/** Index just past the JSON object opening at `start`, or -1 when it is not complete. */
function jsonEnd(text: string, start: number): number {
  let depth = 0;
  let quoted = false;
  for (let i = start; i < text.length; i++) {
    const c = text[i];
    if (quoted) {
      if (c === '\\') i++;
      else if (c === '"') quoted = false;
    } else if (c === '"') quoted = true;
    else if (c === '{') depth++;
    else if (c === '}' && --depth === 0) return i + 1;
  }
  return -1;
}

function parseObject(text: string): Json | null {
  try {
    const value: unknown = JSON.parse(text);
    return value && typeof value === 'object' && !Array.isArray(value) ? (value as Json) : null;
  } catch {
    return null;
  }
}

/** Mirrors `looks_like_stage_handoff` in the daemon. */
function isHandoff(value: Json): boolean {
  return (
    'blockers' in value ||
    'plan_summary' in value ||
    'verdict' in value ||
    ('decision' in value && 'summary' in value) ||
    ('status' in value && 'changed_files' in value)
  );
}

function conclusionOf(id: string, handoff: Json): TranscriptBlock {
  return {
    type: 'conclusion',
    id,
    text: firstStr(handoff, ['summary', 'plan_summary', 'fix_summary']),
    questions: arr(handoff.blockers)
      .map((b) => str(obj(b).title))
      .filter(Boolean),
  };
}

function splitText(entry: Extract<Entry, { type: 'text' }>): TranscriptBlock[] {
  const { text, streaming } = entry;
  const blocks: TranscriptBlock[] = [];
  let prose = '';
  const nextId = () => `${entry.id}.${blocks.length}`;
  const flush = () => {
    const cleaned = prose.replace(/```(?:json)?\s*```/g, '').trim();
    if (cleaned) blocks.push({ type: 'text', id: nextId(), text: cleaned });
    prose = '';
  };

  let pos = 0;
  while (pos < text.length) {
    const marker = text.startsWith(PROGRESS_MARKER, pos);
    const opensLine = text[pos] === '{' && /(^|\n)\s*$/.test(prose);
    if (!marker && !opensLine) {
      prose += text[pos++];
      continue;
    }

    const start = marker ? text.indexOf('{', pos) : pos;
    const end = start < 0 ? -1 : jsonEnd(text, start);
    if (end < 0) {
      // Still arriving: wait for the rest instead of flashing half an object.
      if (streaming) break;
      if (marker) {
        const eol = text.indexOf('\n', pos);
        pos = eol < 0 ? text.length : eol;
      } else {
        prose += text[pos++];
      }
      continue;
    }
    const value = parseObject(text.slice(start, end));
    if (marker) {
      flush();
      if (value && str(value.step)) {
        blocks.push({
          type: 'progress',
          id: nextId(),
          time: entry.time,
          step: str(value.step),
          detail: str(value.detail),
          percent: typeof value.percent === 'number' ? value.percent : undefined,
        });
      }
    } else if (value && isHandoff(value)) {
      flush();
      blocks.push(conclusionOf(nextId(), value));
    } else {
      prose += text.slice(pos, end);
    }
    pos = end;
  }

  if (streaming) {
    const open = prose.lastIndexOf('[');
    if (open >= 0 && PROGRESS_MARKER.startsWith(prose.slice(open))) prose = prose.slice(0, open);
  }
  flush();
  return blocks;
}

// --- Tools ---

const TOOL_KINDS: Array<[StepKind, RegExp]> = [
  ['web', /^(web_?search|web_?fetch|search_web|read_url.*)$/],
  ['command', /^(bash|shell|run_command|command_execution|exec.*)$/],
  ['edit', /(edit|write|patch|replace|file_change)/],
  ['search', /^(grep|glob|ls|list|find|codesearch|.*_search|list_dir.*|find_by_name)$/],
  ['read', /^(read|view|read_file|view_file|notebookread)$/],
  ['agent', /^(task|agent|subagent|collab_tool_call|invoke_subagent)$/],
];

function toolKind(name: string): StepKind {
  const lower = name.toLowerCase();
  // Bookkeeping such as TodoWrite touches no file.
  if (lower.startsWith('todo')) return 'other';
  return TOOL_KINDS.find(([, pattern]) => pattern.test(lower))?.[0] ?? 'other';
}

const PATH_KEYS = ['file_path', 'filePath', 'notebook_path', 'Path', 'path', 'AbsolutePath', 'TargetFile'];
const COMMAND_KEYS = ['command', 'CommandLine', 'cmd'];

/** Drops the worktree prefix: every path an agent touches starts with it. */
function shorten(text: string, cwd: string): string {
  return cwd ? text.replaceAll(`${cwd}/`, '') : text;
}

function describeTool(name: string, input: Json, cwd: string): Pick<TranscriptStep, 'kind' | 'title' | 'input'> {
  const kind = toolKind(name);
  const path = shorten(firstStr(input, PATH_KEYS), cwd);
  const command = shorten(firstStr(input, COMMAND_KEYS), cwd);

  if (kind === 'command') {
    const title = firstStr(input, ['description']) || command.split('\n')[0];
    return { kind, title: title || name, input: command === title ? '' : command };
  }
  if (kind === 'edit') {
    const lines = (text: string, sign: string) =>
      text ? text.split('\n').map((l) => `${sign} ${l}`) : [];
    const edits = arr(input.edits).length > 0 ? arr(input.edits).map(obj) : [input];
    const diff = edits.flatMap((e) => [
      ...lines(firstStr(e, ['old_string', 'oldString']), '-'),
      ...lines(firstStr(e, ['new_string', 'newString', 'content']), '+'),
    ]);
    return { kind, title: path || name, input: diff.join('\n') };
  }
  if (kind === 'read') return { kind, title: path || name, input: '' };
  if (kind === 'search') {
    const query = firstStr(input, ['pattern', 'query', 'Query', 'Pattern']);
    return { kind, title: [query, path].filter(Boolean).join(' · ') || name, input: '' };
  }
  if (kind === 'web') return { kind, title: firstStr(input, ['query', 'url', 'Url']) || name, input: '' };
  if (kind === 'agent') {
    return {
      kind,
      title: firstStr(input, ['description', 'title']) || name,
      input: firstStr(input, ['prompt']),
    };
  }
  const subject = firstStr(input, ['description', 'query', 'title', 'Action']) || path;
  return { kind, title: subject ? `${name} · ${subject}` : name, input: '' };
}

/** Agents report progress to FlowBench through this file; it says nothing about the task. */
function isProgressFile(input: Json): boolean {
  return /\.flowbench\/runs\/[^/]+\/progress\.json$/.test(firstStr(input, PATH_KEYS));
}

function resultText(content: unknown): string {
  if (typeof content === 'string') return content;
  return arr(content)
    .map((part) => {
      const block = obj(part);
      if (block.type === 'image') return '[图片]';
      return str(block.text);
    })
    .filter(Boolean)
    .join('\n');
}

function errorText(value: unknown): string {
  if (typeof value === 'string') return value.trim();
  const e = obj(value);
  return firstStr(e, ['message', 'detail']) || firstStr(obj(e.data), ['message']) || firstStr(e, ['type']);
}

// --- Events ---

class TranscriptBuilder {
  private readonly entries: Entry[] = [];
  private readonly texts = new Map<string, Extract<Entry, { type: 'text' }>>();
  private readonly steps = new Map<string, TranscriptStep>();
  private cwd = '';
  /** Resumed runs append to the same log, and some agents number their items from zero again. */
  private session = 0;
  private time = '';

  add(ev: AgentRunEvent): void {
    this.time = ev.timestamp;
    if (!ev.raw) {
      if (ev.kind === 'stdout' && ev.detail) this.text(this.newId(), `${ev.detail}\n`);
      if (ev.kind === 'progress' && ev.title) {
        this.entries.push({
          type: 'progress',
          id: this.newId(),
          time: this.time,
          step: ev.title,
          detail: ev.detail ?? '',
          percent: ev.percent ?? undefined,
        });
      }
      return;
    }
    const raw = obj(ev.raw);
    if (raw.step_update || raw.event) this.agy(raw);
    else if (raw.part || raw.sessionID) this.opencode(raw);
    else if (raw.item || /^(thread|turn)\./.test(str(raw.type))) this.codex(raw);
    else this.claude(raw);
  }

  build(): TranscriptBlock[] {
    const blocks: TranscriptBlock[] = [];
    for (const entry of this.entries) {
      if (entry.type === 'step') {
        const last = blocks.at(-1);
        if (last?.type === 'steps') last.steps.push(entry.step);
        else blocks.push({ type: 'steps', id: entry.id, steps: [entry.step] });
        continue;
      }
      for (const block of entry.type === 'text' ? splitText(entry) : [entry]) {
        const last = blocks.at(-1);
        // Plain-text agents print line by line; keep their paragraphs together.
        if (block.type === 'text' && last?.type === 'text') {
          blocks[blocks.length - 1] = { ...last, text: `${last.text}\n${block.text}` };
        } else if (block.type === 'conclusion') {
          // The final result repeats what the last message or tool call already delivered.
          const same = blocks.some((b) => b.type === 'conclusion' && b.text === block.text);
          if (!same && (block.text || block.questions.length > 0)) blocks.push(block);
        } else if (block.type === 'error') {
          if (!blocks.some((b) => b.type === 'error' && b.text === block.text)) blocks.push(block);
        } else {
          blocks.push(block);
        }
      }
    }
    return blocks;
  }

  private newId(): string {
    return `e${this.entries.length}`;
  }

  private text(key: string, chunk: string, streaming = false): void {
    let entry = this.texts.get(key);
    if (!entry) {
      if (!chunk) return;
      entry = { type: 'text', id: this.newId(), time: this.time, text: '', streaming };
      this.texts.set(key, entry);
      this.entries.push(entry);
    }
    entry.text += chunk;
    entry.streaming = streaming;
  }

  private error(message: string): void {
    if (message) this.entries.push({ type: 'error', id: this.newId(), text: message });
  }

  private conclude(value: unknown): void {
    const handoff = typeof value === 'string' ? parseObject(value) : obj(value);
    if (handoff && isHandoff(handoff)) {
      this.entries.push(conclusionOf(this.newId(), handoff) as Entry);
    }
  }

  /** The final answer, unless the agent already said it. */
  private finalText(text: string): void {
    if (this.entries.some((e) => e.type === 'text' && e.text.trim())) this.conclude(text);
    else this.text(this.newId(), text);
  }

  private step(key: string, fields: Partial<TranscriptStep>): void {
    let step = this.steps.get(key);
    if (!step) {
      const id = this.newId();
      step = { id, kind: 'other', title: '', input: '', output: '', status: 'running' };
      this.steps.set(key, step);
      this.entries.push({ type: 'step', id, step });
    }
    Object.assign(step, fields);
    step.input = clip(step.input);
    step.output = clip(step.output.trim());
  }

  private thinking(key: string, text: string): void {
    if (!text.trim()) return;
    this.step(key, {
      kind: 'thinking',
      title: text.trim().split('\n')[0],
      input: text.trim(),
      status: 'done',
    });
  }

  private claude(raw: Json): void {
    if (raw.type === 'system') {
      if (raw.subtype === 'init') this.cwd = str(raw.cwd) || this.cwd;
      return;
    }
    if (raw.type === 'result') {
      if (raw.is_error === true) this.error(str(raw.result) || errorText(raw.error) || 'Agent 执行失败');
      else if (raw.structured_output) this.conclude(raw.structured_output);
      else this.finalText(str(raw.result));
      return;
    }
    if (raw.type === 'error') {
      this.error(errorText(raw.error ?? raw));
      return;
    }
    // A subagent's own steps belong to the step that started it.
    if (raw.parent_tool_use_id) return;
    if (raw.type !== 'assistant' && raw.type !== 'user') return;

    for (const item of arr(obj(raw.message).content)) {
      const block = obj(item);
      if (block.type === 'tool_result') {
        const key = str(block.tool_use_id);
        if (this.steps.has(key)) {
          this.step(key, {
            output: resultText(block.content),
            status: block.is_error === true ? 'failed' : 'done',
          });
        }
      } else if (raw.type === 'user') {
        continue;
      } else if (block.type === 'text') {
        if (raw.is_api_error_message === true) this.error(str(block.text));
        else this.text(this.newId(), str(block.text));
      } else if (block.type === 'thinking') {
        this.thinking(this.newId(), str(block.thinking));
      } else if (block.type === 'tool_use') {
        const input = obj(block.input);
        if (block.name === 'StructuredOutput') this.conclude(input);
        else if (!isProgressFile(input)) {
          this.step(str(block.id) || this.newId(), describeTool(str(block.name), input, this.cwd));
        }
      }
    }
  }

  private agy(raw: Json): void {
    if (raw.event === 'init') {
      this.cwd = str(obj(raw.init).cwd) || this.cwd;
      return;
    }
    if (raw.event === 'result') {
      const result = obj(raw.result);
      const status = str(result.status);
      if (result.error || (status && status.toUpperCase() !== 'SUCCESS')) {
        this.error(errorText(result.error) || firstStr(result, ['message', 'response']) || status);
      } else if (result.structured_output) this.conclude(result.structured_output);
      else this.finalText(str(result.response));
      return;
    }
    const update = obj(raw.step_update);
    const key = `${str(update.conversation_id)}:${String(update.step_index)}`;
    const state = str(update.state).toUpperCase();
    if (update.step_type === 'agent_response') {
      this.text(key, str(update.text_delta), state === 'ACTIVE');
    } else if (update.step_type === 'tool') {
      const info = obj(update.tool_info);
      const input = obj(info.parameters);
      if (isProgressFile(input)) return;
      const failed = state === 'ERROR' || state === 'FAILED' || Boolean(info.error);
      this.step(key, {
        ...describeTool(str(update.tool_name) || str(info.name), input, this.cwd),
        output: failed ? errorText(info.error) || str(info.output) : str(info.output),
        status: failed ? 'failed' : state === 'ACTIVE' ? 'running' : 'done',
      });
    }
  }

  private codex(raw: Json): void {
    if (raw.type === 'thread.started') this.session++;
    if (raw.type === 'turn.failed') this.error(errorText(raw.error));
    const item = obj(raw.item);
    if (!raw.item) return;

    const key = str(item.id) ? `${this.session}:${str(item.id)}` : this.newId();
    const completed = raw.type === 'item.completed';
    const failed = item.status === 'failed' || item.status === 'declined';
    const status: StepStatus = failed ? 'failed' : completed ? 'done' : 'running';
    const type = str(item.type);
    switch (type) {
      case 'agent_message':
        if (completed) this.text(key, str(item.text));
        break;
      case 'reasoning':
        if (completed) this.thinking(key, str(item.text));
        break;
      case 'error':
        this.error(errorText(item));
        break;
      case 'file_change': {
        const paths = arr(item.changes).map((c) => shorten(str(obj(c).path), this.cwd));
        this.step(key, {
          kind: 'edit',
          title: paths.length > 1 ? `${paths[0]} 等 ${paths.length} 个文件` : (paths[0] ?? type),
          input: paths.length > 1 ? paths.join('\n') : '',
          status,
        });
        break;
      }
      case 'mcp_tool_call':
        this.step(key, {
          kind: 'other',
          title: [str(item.server), str(item.tool)].filter(Boolean).join(' · ') || type,
          output: errorText(item.error) || resultText(obj(item.result).content),
          status,
        });
        break;
      case 'todo_list':
        this.step(key, {
          kind: 'other',
          title: '更新待办',
          input: arr(item.items)
            .map((t) => `${obj(t).completed ? '✓' : '○'} ${str(obj(t).text)}`)
            .join('\n'),
          status,
        });
        break;
      default:
        this.step(key, {
          ...describeTool(type, item, this.cwd),
          output: str(item.aggregated_output),
          status,
        });
    }
  }

  private opencode(raw: Json): void {
    if (raw.type === 'error') {
      this.error(errorText(raw.error));
      return;
    }
    const part = obj(raw.part);
    const key = str(part.id) || str(part.partID) || this.newId();
    if (raw.type === 'text') this.text(key, str(part.text));
    else if (raw.type === 'reasoning') this.thinking(key, str(part.text));
    else if (raw.type === 'tool_use') {
      const state = obj(part.state);
      const input = obj(state.input);
      if (isProgressFile(input)) return;
      const failed = state.status === 'error';
      this.step(key, {
        ...describeTool(str(part.tool), input, this.cwd),
        output: failed ? errorText(state.error) : str(state.output),
        status: failed ? 'failed' : 'done',
      });
    }
  }
}

export function buildTranscript(events: AgentRunEvent[]): TranscriptBlock[] {
  const builder = new TranscriptBuilder();
  for (const ev of events) builder.add(ev);
  return builder.build();
}

const STEP_COUNTS: Array<[StepKind, (n: number) => string]> = [
  ['edit', (n) => `修改文件 ${n} 次`],
  ['command', (n) => `运行 ${n} 条命令`],
  ['read', (n) => `读取文件 ${n} 次`],
  ['search', (n) => `搜索代码 ${n} 次`],
  ['web', (n) => `查询网页 ${n} 次`],
  ['agent', (n) => `启动 ${n} 个子 Agent`],
  ['other', (n) => `使用其他工具 ${n} 次`],
];

/** One line for a run of steps, e.g. "修改文件 2 次，运行 3 条命令". */
export function summarizeSteps(steps: TranscriptStep[]): string {
  const parts = STEP_COUNTS.flatMap(([kind, label]) => {
    const n = steps.filter((s) => s.kind === kind).length;
    return n > 0 ? [label(n)] : [];
  });
  return parts.join('，') || '思考';
}

/** What the agent said, without its tool calls. */
export function transcriptText(blocks: TranscriptBlock[]): string {
  return blocks
    .flatMap((b) => {
      if (b.type === 'steps') return [];
      if (b.type === 'progress') return [[b.step, b.detail].filter(Boolean).join('：')];
      if (b.type === 'conclusion') return [[b.text, ...b.questions.map((q) => `- ${q}`)].join('\n').trim()];
      return [b.text];
    })
    .join('\n\n');
}
