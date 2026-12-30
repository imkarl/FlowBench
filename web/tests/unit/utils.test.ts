import { describe, expect, it } from 'vitest';
import { parseDiff } from '../../src/utils/diff';
import { limitSummary } from '../../src/utils/fixSummary';
import { parseIssueRef, parseRepoSlug } from '../../src/utils/issueRef';
import {
  extractMarkdownImages,
  formatMarkdownImage,
  insertImageBlock,
  removeMarkdownImage,
  resolveUploadedImageUrl,
} from '../../src/utils/markdownImages';
import { pageNumbers, parsePage, parsePageSize } from '../../src/utils/pagination';
import { DONE_STATUSES, groupOf, isDoneStatus, STATUS_META } from '../../src/utils/workItem';
import { workspaceSummary } from '../../src/utils/workspace';
import type { WorkItemStatus, WorkspaceResourceState } from '../../src/types';

describe('pagination', () => {
  it.each([
    [1, 1, [1]],
    [1, 5, [1, 2, null, 5]],
    [3, 5, [1, 2, 3, 4, 5]],
    [4, 11, [1, 2, 3, 4, 5, null, 11]],
    [6, 11, [1, null, 5, 6, 7, null, 11]],
  ])('lists the pages around page %i of %i', (current, count, expected) => {
    expect(pageNumbers(current, count)).toEqual(expected);
  });

  it('ignores page and size values the list cannot use', () => {
    expect([null, '', '0', '-1', '1.5', 'x'].map((raw) => parsePage(raw, 4))).toEqual(
      Array(6).fill(1),
    );
    expect(parsePage('9', 4)).toBe(4);
    expect([null, '7', '10', '200'].map(parsePageSize)).toEqual([20, 20, 10, 200]);
  });
});

describe('limitSummary', () => {
  it('keeps text within the limit unchanged', () => {
    const text = '修'.repeat(100);
    expect(limitSummary(` ${text}\n`)).toBe(text);
    expect(limitSummary(`${text}复`)).toBe(`${text}…`);
  });

  it.each([
    ['修复 token refresh 竞态', 6],
    ['修改src/auth/token.rs的逻辑', 6],
    ['见 `docs/说明.md` 与 web/src/api.ts', 4],
    ['fix - retry', 2],
  ])('counts words and paths in "%s" as one each', (text, count) => {
    expect(limitSummary(text, count)).toBe(text);
    expect(limitSummary(text, count - 1)).toMatch(/…$/);
  });
});

describe('parseIssueRef', () => {
  it.each([
    ['42', { number: 42 }],
    [' #42 ', { number: 42 }],
    ['# 42', { number: 42 }],
    ['issue 42', { number: 42 }],
    ['Issue #42', { number: 42 }],
    ['acme/gateway#7', { number: 7, repo: 'acme/gateway' }],
    ['https://github.com/acme/gateway/issues/7', { number: 7, repo: 'acme/gateway' }],
    ['https://github.com/acme/gateway/issues/7#issuecomment-1', { number: 7, repo: 'acme/gateway' }],
  ])('reads %j as an issue', (text, expected) => {
    expect(parseIssueRef(text)).toMatchObject(expected);
  });

  it.each([
    '',
    '0',
    '#0',
    'issue 0',
    '修复 #42 的超时',
    '42 个用例失败',
    '#42\n补充说明',
    'https://github.com/acme/gateway/pull/7',
  ])(
    'treats %j as a description',
    (text) => {
      expect(parseIssueRef(text)).toBeNull();
    },
  );
});

describe('markdownImages', () => {
  it('formats local paths with angle brackets when spaces exist', () => {
    expect(formatMarkdownImage('shot.png', '/tmp/uploads/01_shot.png')).toBe(
      '![shot.png](/tmp/uploads/01_shot.png)',
    );
    expect(
      formatMarkdownImage(
        '报错 [截图].png',
        '/Users/demo/Library/Application Support/FlowBench/uploads/01_image.png',
      ),
    ).toBe('![报错 截图.png](</Users/demo/Library/Application Support/FlowBench/uploads/01_image.png>)');
  });

  it('extracts and removes markdown images outside fenced code blocks', () => {
    const md = [
      '复现步骤：',
      '![shot.png](</Users/demo/Library/Application Support/FlowBench/uploads/01_shot.png>)',
      '```md',
      '![ignored.png](/tmp/uploads/02_ignored.png)',
      '```',
      '![second.webp](/tmp/uploads/03_second.webp)',
    ].join('\n');

    const images = extractMarkdownImages(md);
    expect(images).toHaveLength(2);
    expect(images[0]).toMatchObject({
      alt: 'shot.png',
      src: '/Users/demo/Library/Application Support/FlowBench/uploads/01_shot.png',
    });
    expect(images[1]).toMatchObject({
      alt: 'second.webp',
      src: '/tmp/uploads/03_second.webp',
    });

    const removed = removeMarkdownImage(md, images[0]);
    expect(removed).not.toContain('01_shot.png');
    expect(removed).toContain('复现步骤：');
    expect(removed).toContain('03_second.webp');
  });

  it('resolves local FlowBench upload paths to servable preview URLs', () => {
    expect(
      resolveUploadedImageUrl(
        '/Users/demo/Library/Application Support/FlowBench/uploads/01JK_shot.png',
      ),
    ).toBe('/api/v1/uploads/01JK_shot.png');
    expect(
      resolveUploadedImageUrl(
        '/Users/demo/Library/Application%20Support/FlowBench/uploads/01JK_shot.png',
      ),
    ).toBe('/api/v1/uploads/01JK_shot.png');
    expect(resolveUploadedImageUrl('https://example.com/a.png')).toBe('https://example.com/a.png');
  });

  it('inserts image markdown cleanly on its own line around existing text', () => {
    const res = insertImageBlock('第一行第二行', 3, 3, '![a.png](/tmp/a.png)');
    expect(res.next).toBe('第一行\n![a.png](/tmp/a.png)\n第二行');
  });
});

describe('parseRepoSlug', () => {
  it.each([
    'acme/gateway',
    'https://github.com/acme/gateway',
    'https://github.com/acme/gateway.git',
    'git@github.com:acme/gateway.git',
  ])('splits %j', (text) => {
    expect(parseRepoSlug(text)).toEqual({ owner: 'acme', name: 'gateway' });
  });

  it.each(['', 'acme', 'acme/', 'acme/gateway/extra'])('rejects %j', (text) => {
    expect(parseRepoSlug(text)).toBeNull();
  });
});

describe('parseDiff', () => {
  it('splits files and numbers lines from the hunk header', () => {
    const files = parseDiff(
      [
        'diff --git a/a.ts b/a.ts',
        'index 111..222 100644',
        '--- a/a.ts',
        '+++ b/a.ts',
        '@@ -10,3 +10,3 @@ fn',
        ' keep',
        '-old',
        '+new',
        'diff --git a/b.ts b/b.ts',
        'new file mode 100644',
        '@@ -0,0 +1 @@',
        '+--- not a header',
        '',
      ].join('\n'),
    );

    expect(files.map((f) => f.path)).toEqual(['a.ts', 'b.ts']);
    expect(files[0].lines.map((l) => [l.kind, l.number])).toEqual([
      ['hunk', undefined],
      ['context', 10],
      ['del', 11],
      ['add', 11],
    ]);
    expect(files[1].lines.map((l) => l.text)).toEqual([
      'new file mode 100644',
      '@@ -0,0 +1 @@',
      '+--- not a header',
    ]);
  });
});

describe('workspaceSummary', () => {
  type State = WorkspaceResourceState;
  it.each<[WorkItemStatus, State, State, State, string, string]>([
    ['queued', 'not_created', 'not_created', 'not_created', '未创建', 'neutral'],
    ['implementing', 'present', 'present', 'present', '保留中', 'neutral'],
    ['delivered', 'present', 'present', 'present', '未清理', 'neutral'],
    ['completed', 'present', 'present', 'present', '未清理', 'warn'],
    ['completed', 'cleaned', 'present', 'cleaned', '部分清理', 'warn'],
    ['completed', 'cleaned', 'cleaned', 'cleaned', '已清理', 'ok'],
    ['paused_by_user', 'missing', 'present', 'present', 'Worktree 丢失', 'warn'],
    // A task that never ran an agent has no files; that is not a partial cleanup.
    ['paused_by_user', 'present', 'present', 'not_created', '保留中', 'neutral'],
  ])('%s with %s/%s/%s is %s', (status, worktree, branch, files, label, tone) => {
    expect(workspaceSummary({ status, workspace: { worktree, branch, files } })).toEqual({
      label,
      tone,
    });
  });
});

describe('DONE_STATUSES', () => {
  it('matches every WorkItemStatus grouped under done', () => {
    const allStatuses = Object.keys(STATUS_META) as WorkItemStatus[];
    const groupedAsDone = allStatuses.filter((status) => groupOf(status) === 'done');

    expect([...DONE_STATUSES].sort()).toEqual([...groupedAsDone].sort());
    for (const status of allStatuses) {
      expect(isDoneStatus(status)).toBe(groupOf(status) === 'done');
    }
  });
});
