import { describe, expect, it } from 'vitest';
import {
  completedStage,
  filterActiveTasks,
  hasActiveFilters,
  parseActiveFilters,
  parseActiveSort,
  sortActiveTasks,
} from '../../src/utils/activeTasks';
import { ACTIVE_STATUSES, groupOf, STATUS_META } from '../../src/utils/workItem';
import type { WorkItem, WorkItemStatus } from '../../src/types';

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

const filter = (items: WorkItem[], query: string) =>
  filterActiveTasks(items, parseActiveFilters(new URLSearchParams(query)), NOW).map((i) => i.id);
const sort = (items: WorkItem[], query: string) =>
  sortActiveTasks(items, parseActiveSort(new URLSearchParams(query))).map((i) => i.id);

describe('active task filters', () => {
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
    const filters = parseActiveFilters(
      new URLSearchParams('status=completed&source=x&stage=integrate&date=2026'),
    );
    expect(filters).toEqual({ status: null, source: null, stage: null, date: null });
    expect(hasActiveFilters(filters)).toBe(false);
    expect(parseActiveSort(new URLSearchParams('sort=x&order=asc'))).toBeNull();
  });

  it('does not count a custom range without dates as a filter', () => {
    const parse = (query: string) => hasActiveFilters(parseActiveFilters(new URLSearchParams(query)));
    expect(parse('date=..')).toBe(false);
    expect(parse('date=2026-12-01..')).toBe(true);
    expect(parse('date=today')).toBe(true);
  });
});

describe('active task sorting', () => {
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
