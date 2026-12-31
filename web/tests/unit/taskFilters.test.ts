import { describe, expect, it } from 'vitest';
import {
  completedStage,
  filterTasks,
  hasFilters,
  parseTaskFilters,
  parseTaskSort,
  sortTasks,
  TASK_LISTS,
  taskListConfig,
} from '../../src/utils/taskFilters';
import {
  ACTIVE_STATUSES,
  ATTENTION_STATUSES,
  groupOf,
  STATUS_META,
} from '../../src/utils/workItem';
import type { WorkItem, WorkItemStatus, WorkspaceResourceState } from '../../src/types';

/** Local time, because the date filters go by the calendar of the user. */
const at = (day: number, hour = 12) => new Date(2026, 11, day, hour).toISOString();
const NOW = new Date(2026, 11, 30, 15);

const task = (id: string, fields: Partial<WorkItem> = {}) =>
  ({
    id,
    source_kind: 'github_issue',
    html_url: '',
    title: id,
    status: 'queued',
    created_at: at(1),
    updated_at: at(1),
    ...fields,
  }) as WorkItem;

const REPOS = ['r1', 'r2'];
const parse = (query: string, list: keyof typeof TASK_LISTS = 'active') =>
  parseTaskFilters(new URLSearchParams(query), TASK_LISTS[list], REPOS);
const parseSort = (query: string, list: keyof typeof TASK_LISTS = 'active') =>
  parseTaskSort(new URLSearchParams(query), TASK_LISTS[list]);
const filter = (items: WorkItem[], query: string, list?: keyof typeof TASK_LISTS) =>
  filterTasks(items, parse(query, list), NOW).map((i) => i.id);
const sort = (items: WorkItem[], query: string) =>
  sortTasks(items, parseSort(query)).map((i) => i.id);

describe('task filters', () => {
  it('offers exactly the statuses of the active group', () => {
    const active = (Object.keys(STATUS_META) as WorkItemStatus[]).filter(
      (status) => groupOf(status) === 'active',
    );
    expect([...ACTIVE_STATUSES].sort()).toEqual(active.sort());
  });

  it.each([
    ['queued', null, 'none'],
    ['analyzing', 'analysis', 'none'],
    ['queued', 'plan', 'analysis'],
    ['implementing', 'implement', 'plan'],
    ['waiting_quota', 'verify', 'implement'],
    ['integrating', 'integrate', 'verify'],
  ] as const)('takes a %s task at %s as having completed %s', (status, current_stage, expected) => {
    expect(completedStage({ status, current_stage })).toBe(expected);
  });

  it('combines status, source and completed stage', () => {
    const items = [
      task('issue', { status: 'implementing', current_stage: 'implement' }),
      task('typed', { source_kind: 'problem', status: 'implementing', current_stage: 'implement' }),
      task('sheet', { source_kind: 'problem', html_url: 'https://sheet', status: 'queued' }),
    ];
    expect(filter(items, '')).toEqual(['issue', 'typed', 'sheet']);
    expect(filter(items, 'status=implementing')).toEqual(['issue', 'typed']);
    expect(filter(items, 'source=sheet')).toEqual(['sheet']);
    expect(filter(items, 'stage=none')).toEqual(['sheet']);
    expect(filter(items, 'status=implementing&source=problem&stage=plan')).toEqual(['typed']);
  });

  it('filters by the local day a task was added, both ends included', () => {
    const items = [
      task('today', { created_at: at(30, 0) }),
      task('yesterday', { created_at: at(29, 23) }),
      task('day 24', { created_at: at(24, 0) }),
      task('day 23', { created_at: at(23, 23) }),
    ];
    expect(filter(items, 'date=today')).toEqual(['today']);
    expect(filter(items, 'date=7d')).toEqual(['today', 'yesterday', 'day 24']);
    expect(filter(items, 'date=2026-12-24..2026-12-29')).toEqual(['yesterday', 'day 24']);
    expect(filter(items, 'date=..2026-12-23')).toEqual(['day 23']);
    expect(filter(items, 'date=2026-12-30..')).toEqual(['today']);
  });

  it('ignores values it does not know', () => {
    const filters = parse('status=completed&source=x&repo=r9&stage=integrate&date=2026');
    expect(filters).toEqual({ status: null, source: null, repo: null, stage: null, uncleaned: false, date: null });
    expect(hasFilters(filters)).toBe(false);
    expect(parseSort('sort=x&order=asc')).toBeNull();
  });

  it('does not count a custom range without dates as a filter', () => {
    expect(hasFilters(parse('date=..'))).toBe(false);
    expect(hasFilters(parse('date=2026-12-01..'))).toBe(true);
    expect(hasFilters(parse('date=today'))).toBe(true);
  });

  it('filters by repository in every list', () => {
    const items = [task('one', { repo_id: 'r1' }), task('two', { repo_id: 'r2' })];
    for (const list of ['active', 'done', 'archived'] as const) {
      expect(filter(items, 'repo=r2', list)).toEqual(['two']);
    }
  });

  it('applies only what the list offers', () => {
    const query = 'status=cancelled&source=sheet&stage=plan&sort=stage';
    expect(parse(query, 'done')).toMatchObject({
      status: 'cancelled',
      source: 'sheet',
      stage: null,
    });
    // A cancelled task cannot be archived.
    expect(parse(query, 'archived').status).toBeNull();
    expect(parse('status=delivered', 'archived').status).toBe('delivered');
    expect(parseSort(query, 'active')).toEqual({ key: 'stage', order: 'desc' });
    expect(parseSort(query, 'done')).toBeNull();
    expect(parseSort('sort=title', 'archived')).toEqual({ key: 'title', order: 'asc' });
  });

  it('offers only the status in the 待处理 list', () => {
    const attention = (Object.keys(STATUS_META) as WorkItemStatus[]).filter(
      (status) => groupOf(status) === 'attention',
    );
    expect([...ATTENTION_STATUSES].sort()).toEqual(attention.sort());

    const query = 'status=failed&source=issue&repo=r1&workspace=uncleaned&date=today&sort=title';
    expect(parse(query, 'attention')).toEqual({ ...parse(''), status: 'failed' });
    expect(parseSort(query, 'attention')).toBeNull();
  });

  it('finds finished tasks with a workspace left to clean up', () => {
    const workspace = (
      worktree: WorkspaceResourceState,
      branch: WorkspaceResourceState,
      files: WorkspaceResourceState,
    ) => ({ workspace: { worktree, branch, files } });
    const items = [
      task('kept', workspace('present', 'present', 'present')),
      task('files left', workspace('cleaned', 'cleaned', 'present')),
      task('worktree lost', workspace('missing', 'cleaned', 'cleaned')),
      task('cleaned', workspace('cleaned', 'cleaned', 'cleaned')),
      task('never created', workspace('not_created', 'not_created', 'not_created')),
      task('unknown'),
    ];
    const left = ['kept', 'files left', 'worktree lost'];
    expect(filter(items, 'workspace=uncleaned', 'done')).toEqual(left);
    expect(filter(items, 'workspace=x', 'done')).toHaveLength(items.length);
    expect(filter(items, 'workspace=uncleaned', 'active')).toHaveLength(items.length);
  });

  it('has nothing to filter or sort by in the other lists', () => {
    for (const view of ['all', 'shelved', 'toString']) {
      expect(taskListConfig(view)).toBeNull();
    }
    const params = new URLSearchParams('status=queued&source=issue&repo=r1&date=today&sort=title');
    expect(hasFilters(parseTaskFilters(params, null, REPOS))).toBe(false);
    expect(parseTaskSort(params, null)).toBeNull();
  });
});

describe('task sorting', () => {
  const items = [
    task('b', { title: '任务 10', status: 'verifying', current_stage: 'verify', created_at: at(2) }),
    task('a', { title: '任务 2', status: 'queued', created_at: at(3), updated_at: at(9) }),
    task('c', { title: '任务 1', status: 'planning', current_stage: 'plan', created_at: at(1) }),
  ];

  it.each([
    ['', ['b', 'a', 'c']],
    ['sort=created', ['a', 'b', 'c']],
    ['sort=created&order=asc', ['c', 'b', 'a']],
    ['sort=status', ['a', 'c', 'b']],
    ['sort=stage', ['b', 'c', 'a']],
    ['sort=title', ['c', 'a', 'b']],
    ['sort=title&order=desc', ['b', 'a', 'c']],
  ])('orders by "%s"', (query, expected) => {
    expect(sort(items, query)).toEqual(expected);
  });

  it('puts the newest first among equals, whatever the direction', () => {
    const equal = [task('old', { created_at: at(1) }), task('new', { created_at: at(2) })];
    expect(sort(equal, 'sort=status')).toEqual(['new', 'old']);
    expect(sort(equal, 'sort=status&order=desc')).toEqual(['new', 'old']);
  });
});
