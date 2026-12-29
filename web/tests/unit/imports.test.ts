import { describe, expect, it } from 'vitest';
import type { ImportSheetConfig, SheetCell, SheetData } from '../../src/types';
import { columnLetter, filterOptions, headerLabel, matchingRows } from '../../src/utils/imports';

const cell = (text: string, extra: Partial<SheetCell> = {}): SheetCell => ({ text, ...extra });

const data: SheetData = {
  sheet_id: 's1',
  sheet_name: '验收',
  revision: 1,
  column_count: 3,
  rows: [
    { row: 1, cells: [cell('问题 描述'), cell('指派给'), cell('状态')] },
    { row: 2, cells: [cell('A'), cell('@甲\n@乙', { mentions: ['@甲', '@乙'] }), cell('新增')] },
    { row: 3, cells: [cell('B'), cell('@甲', { mentions: ['@甲'] }), cell('')] },
    { row: 4, cells: [cell('', { images: [{ token: 't' }] }), cell(''), cell('新增')] },
    { row: 5, cells: [cell(''), cell('@甲', { mentions: ['@甲'] }), cell('新增')] },
  ],
};
const config = (filters: ImportSheetConfig['filters'] = []): ImportSheetConfig => ({
  sheet_id: 's1',
  header_row: 1,
  title_column: 0,
  fields: [{ column: 0, role: 'problem' }],
  filters,
});
const rowNumbers = (c: ImportSheetConfig) => matchingRows(data, c).map((r) => r.row);

describe('import filters', () => {
  it('names columns like a spreadsheet', () => {
    expect([0, 25, 26, 701, 702].map(columnLetter)).toEqual(['A', 'Z', 'AA', 'ZZ', 'AAA']);
    expect(headerLabel(data, config(), 0)).toBe('问题 描述');
    expect(headerLabel(data, { ...config(), header_row: 9 }, 1)).toBe('B 列');
  });

  it('leaves out the header and rows with nothing to import, but keeps screenshot-only rows', () => {
    expect(rowNumbers(config())).toEqual([2, 3, 4]);
  });

  it('matches any value within a column and all columns together', () => {
    expect(rowNumbers(config([{ column: 1, values: ['@乙', ''] }]))).toEqual([2, 4]);
    expect(
      rowNumbers(
        config([
          { column: 1, values: ['@甲'] },
          { column: 2, values: [''] },
        ]),
      ),
    ).toEqual([3]);
  });

  it('counts each person of a cell and respects only the other filters', () => {
    const filtered = config([
      { column: 1, values: ['@乙'] },
      { column: 2, values: ['新增'] },
    ]);
    expect(filterOptions(data, filtered, 1)).toEqual(
      expect.arrayContaining([
        { value: '@甲', count: 1 },
        { value: '@乙', count: 1 },
        { value: '', count: 1 },
      ]),
    );
  });
});
