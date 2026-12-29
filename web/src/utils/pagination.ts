export const PAGE_SIZES = [10, 20, 50, 100, 200];
export const DEFAULT_PAGE_SIZE = 20;

export function parsePageSize(raw: string | null): number {
  const size = Number(raw);
  return PAGE_SIZES.includes(size) ? size : DEFAULT_PAGE_SIZE;
}

/** 1-based page from the URL, kept within the pages that exist. */
export function parsePage(raw: string | null, pageCount: number): number {
  const page = Number(raw);
  return Number.isInteger(page) && page >= 1 ? Math.min(page, pageCount) : 1;
}

/** First, last and the pages around the current one; `null` stands for a gap. */
export function pageNumbers(current: number, pageCount: number): Array<number | null> {
  const pages = [...new Set([1, current - 1, current, current + 1, pageCount])]
    .filter((p) => p >= 1 && p <= pageCount)
    .sort((a, b) => a - b);
  return pages.flatMap((p, i) => {
    const skipped = i === 0 ? 0 : p - pages[i - 1] - 1;
    if (skipped === 0) return [p];
    // A gap of one page takes no more room than the page itself.
    return skipped === 1 ? [p - 1, p] : [null, p];
  });
}
