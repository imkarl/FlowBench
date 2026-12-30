import type {
  ImportDetail,
  ImportFieldRole,
  ImportRow,
  ImportSheetConfig,
  ImportStep,
  IncompleteReason,
  SheetCell,
  SheetData,
  SheetRow,
} from '../types';

export const FIELD_ROLES: Array<{ id: ImportFieldRole; label: string }> = [
  { id: 'problem', label: '问题描述' },
  { id: 'steps', label: '复现步骤' },
  { id: 'media', label: '截图或录屏' },
  { id: 'expected', label: '期望表现' },
  { id: 'other', label: '其他' },
];

export const STEPS: Array<{ id: ImportStep; label: string }> = [
  { id: 'columns', label: '选择内容' },
  { id: 'rows', label: '确认问题' },
  { id: 'duplicates', label: '处理重复' },
  { id: 'incomplete', label: '信息不全' },
  { id: 'review', label: '审核补全' },
  { id: 'commit', label: '导入' },
];

export const INCOMPLETE_LABEL: Record<IncompleteReason, string> = {
  title_missing: '没有标题',
  title_too_short: '标题过短',
  steps_and_expected_missing: '缺少复现步骤和期望表现',
};

/** 0 → `A`, 26 → `AA`. */
export function columnLetter(index: number): string {
  let out = '';
  for (let n = index + 1; n > 0; n = Math.floor((n - 1) / 26)) {
    out = String.fromCharCode(65 + ((n - 1) % 26)) + out;
  }
  return out;
}

const isEmptyCell = (cell: SheetCell | undefined) =>
  !cell || (!cell.text.trim() && !cell.images?.length && !cell.attachments?.length);

/** Values a cell offers to its column's filter; mirrors the server. */
function filterValues(cell: SheetCell | undefined): string[] {
  if (cell?.mentions?.length) return cell.mentions;
  return [cell?.text.trim() ?? ''];
}

export function headerLabel(data: SheetData, config: ImportSheetConfig, column: number): string {
  const text = data.rows.find((r) => r.row === config.header_row)?.cells[column]?.text ?? '';
  return text.replace(/\s+/g, ' ').trim() || `${columnLetter(column)} 列`;
}

function matches(row: SheetRow, filters: ImportSheetConfig['filters']): boolean {
  return filters.every(
    (f) =>
      f.values.length === 0 || filterValues(row.cells[f.column]).some((v) => f.values.includes(v)),
  );
}

/** Rows the server will offer for import: matching the filters, with something to import. */
export function matchingRows(data: SheetData, config: ImportSheetConfig): SheetRow[] {
  const columns = config.fields.map((f) => f.column);
  if (config.title_column !== null) columns.push(config.title_column);
  return data.rows.filter(
    (row) =>
      row.row > config.header_row &&
      matches(row, config.filters) &&
      columns.some((c) => !isEmptyCell(row.cells[c])),
  );
}

/** Choices of one column with their row counts, given the filters on the other columns. */
export function filterOptions(
  data: SheetData,
  config: ImportSheetConfig,
  column: number,
): Array<{ value: string; count: number }> {
  const others = {
    ...config,
    filters: config.filters.filter((f) => f.column !== column),
  };
  const counts = new Map<string, number>();
  // Selected values stay listed even when the other filters leave them without rows.
  for (const value of config.filters.find((f) => f.column === column)?.values ?? []) {
    counts.set(value, 0);
  }
  for (const row of matchingRows(data, others)) {
    for (const value of new Set(filterValues(row.cells[column]))) {
      counts.set(value, (counts.get(value) ?? 0) + 1);
    }
  }
  return [...counts]
    .map(([value, count]) => ({ value, count }))
    .sort((a, b) => b.count - a.count || a.value.localeCompare(b.value, 'zh-CN'));
}

export const isConfigured = (config: ImportSheetConfig) =>
  config.title_column !== null || config.fields.length > 0;

/** Where a row was when the sheet was read. */
export const rowPlace = (row: ImportRow) => `${row.sheet_name} 第 ${row.row_number} 行`;

export const needsDuplicateDecision = (row: ImportRow) =>
  row.selected && Boolean(row.duplicate) && row.duplicate?.kind !== 'imported_then_deleted';

const isDuplicateSkipped = (row: ImportRow) =>
  needsDuplicateDecision(row) && row.duplicate_action === 'skip';

export const needsIncompleteDecision = (row: ImportRow) =>
  row.selected && row.incomplete.length > 0 && !isDuplicateSkipped(row);

export const needsReview = (row: ImportRow) =>
  needsIncompleteDecision(row) && row.incomplete_action === 'enrich';

/** Steps that apply to this import; the ones without any rows to decide on are left out. */
export function availableSteps(rows: ImportRow[]): ImportStep[] {
  return STEPS.map((s) => s.id).filter((step) => {
    if (step === 'duplicates') return rows.some(needsDuplicateDecision);
    if (step === 'incomplete') return rows.some(needsIncompleteDecision);
    if (step === 'review') return rows.some(needsReview);
    return true;
  });
}

/** The step holding the decision that still blocks a row. */
export function stepForBlockedRow(row: ImportRow): ImportStep {
  if (needsDuplicateDecision(row) && row.duplicate_action === 'pending') return 'duplicates';
  if (needsIncompleteDecision(row) && row.incomplete_action === 'pending') return 'incomplete';
  if (needsReview(row) && row.enrichment.review === 'pending') return 'review';
  return 'rows';
}

export function imageStats(rows: ImportRow[]) {
  const images = rows.flatMap((r) => r.images);
  const failed = images.filter((i) => i.status === 'failed');
  return {
    total: images.length,
    pending: images.filter((i) => i.status === 'pending').length,
    failed: failed.length,
    errors: [...new Set(failed.map((i) => i.error || '下载失败'))],
  };
}

export const isBusy = (detail: ImportDetail) =>
  detail.enriching || detail.rows.some((r) => r.images.some((i) => i.status === 'pending'));
