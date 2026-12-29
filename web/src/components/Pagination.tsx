import { ChevronLeft, ChevronRight } from 'lucide-react';
import { pageNumbers, PAGE_SIZES } from '../utils/pagination';

interface PaginationProps {
  page: number;
  pageSize: number;
  total: number;
  onPageChange: (page: number) => void;
  onPageSizeChange: (size: number) => void;
}

/** Hidden while the list fits on one page of any size. */
export function Pagination({
  page,
  pageSize,
  total,
  onPageChange,
  onPageSizeChange,
}: PaginationProps) {
  const pageCount = Math.max(1, Math.ceil(total / pageSize));
  if (total <= PAGE_SIZES[0]) return null;
  const first = (page - 1) * pageSize + 1;
  return (
    <nav
      aria-label="分页"
      className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-1"
    >
      <span className="text-xs tabular-nums text-faint">
        第 {first}–{Math.min(page * pageSize, total)} 项，共 {total} 项
      </span>
      <div className="flex flex-wrap items-center gap-1">
        <select
          aria-label="每页条数"
          value={pageSize}
          onChange={(e) => onPageSizeChange(Number(e.target.value))}
          className="fb-select mr-2 w-28"
        >
          {PAGE_SIZES.map((size) => (
            <option key={size} value={size}>
              {size} 条/页
            </option>
          ))}
        </select>
        <button
          type="button"
          aria-label="上一页"
          disabled={page === 1}
          onClick={() => onPageChange(page - 1)}
          className="fb-icon-btn"
        >
          <ChevronLeft className="h-4 w-4" />
        </button>
        {pageNumbers(page, pageCount).map((p, i) =>
          p === null ? (
            <span key={`gap-${i}`} aria-hidden className="w-6 text-center text-faint">
              …
            </span>
          ) : (
            <button
              key={p}
              type="button"
              aria-label={`第 ${p} 页`}
              aria-current={p === page ? 'page' : undefined}
              onClick={() => onPageChange(p)}
              className={`h-8 min-w-8 rounded-lg px-2 text-[13px] font-medium tabular-nums transition-colors ${
                p === page ? 'bg-raised text-fg' : 'text-muted hover:text-fg'
              }`}
            >
              {p}
            </button>
          ),
        )}
        <button
          type="button"
          aria-label="下一页"
          disabled={page === pageCount}
          onClick={() => onPageChange(page + 1)}
          className="fb-icon-btn"
        >
          <ChevronRight className="h-4 w-4" />
        </button>
      </div>
    </nav>
  );
}
