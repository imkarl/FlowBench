import { ExternalLink, Github, PenLine } from 'lucide-react';
import { formatWorkItemRef, isProblemWorkItem, type WorkItem } from '../types';

const BADGE =
  'inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-px text-xs font-medium tabular-nums';

/**
 * Where a task came from, together with its number: a typed description, or a GitHub issue, which
 * the badge opens.
 */
export function SourceBadge({
  item,
}: {
  item: Pick<WorkItem, 'source_kind' | 'external_number' | 'html_url'>;
}) {
  const ref = formatWorkItemRef(item);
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
  const label = `在 GitHub 打开 Issue ${ref}`;
  return (
    // Sits above the task link that covers its row; the pseudo-element enlarges the click target.
    <a
      href={item.html_url}
      target="_blank"
      rel="noreferrer"
      aria-label={label}
      title={label}
      className={`${BADGE} relative z-10 bg-issue/15 text-issue transition-colors after:absolute after:-inset-1 hover:bg-issue/30`}
    >
      {issue}
      <ExternalLink aria-hidden className="h-3 w-3" />
    </a>
  );
}
