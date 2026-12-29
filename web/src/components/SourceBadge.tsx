import type { ReactNode } from 'react';
import { ExternalLink, Github, PenLine, Table2 } from 'lucide-react';
import { formatWorkItemRef, isProblemWorkItem, isSheetWorkItem, type WorkItem } from '../types';

const BADGE =
  'inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-px text-xs font-medium tabular-nums';

/** Sits above the task link that covers its row; the pseudo-element enlarges the click target. */
function BadgeLink({
  href,
  label,
  tone,
  children,
}: {
  href: string;
  label: string;
  tone: string;
  children: ReactNode;
}) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noreferrer"
      aria-label={label}
      title={label}
      className={`${BADGE} relative z-10 transition-colors after:absolute after:-inset-1 ${tone}`}
    >
      {children}
      <ExternalLink aria-hidden className="h-3 w-3" />
    </a>
  );
}

/**
 * Where a task came from, together with its number: a typed description, a row of an online
 * spreadsheet, or a GitHub issue. The badge opens the latter two.
 */
export function SourceBadge({
  item,
}: {
  item: Pick<WorkItem, 'source_kind' | 'external_number' | 'html_url'>;
}) {
  const ref = formatWorkItemRef(item);
  if (isSheetWorkItem(item)) {
    return (
      <BadgeLink
        href={item.html_url}
        label={`打开 ${ref} 的来源表格`}
        tone="bg-sheet/15 text-sheet hover:bg-sheet/30"
      >
        <Table2 aria-hidden className="h-3 w-3" />
        飞书表格 {ref}
      </BadgeLink>
    );
  }
  if (isProblemWorkItem(item)) {
    return (
      <span className={`${BADGE} bg-line text-muted`}>
        <PenLine aria-hidden className="h-3 w-3" />
        问题描述 {ref}
      </span>
    );
  }
  const issue = (
    <>
      <Github aria-hidden className="h-3 w-3" />
      Issue {ref}
    </>
  );
  if (!item.html_url) return <span className={`${BADGE} bg-issue/15 text-issue`}>{issue}</span>;
  return (
    <BadgeLink
      href={item.html_url}
      label={`在 GitHub 打开 Issue ${ref}`}
      tone="bg-issue/15 text-issue hover:bg-issue/30"
    >
      {issue}
    </BadgeLink>
  );
}
