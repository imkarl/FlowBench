import { useMemo, useState } from 'react';
import { ChevronRight, FileDiff } from 'lucide-react';
import type { WorktreeDiff } from '../types';
import { parseDiff, type DiffFile, type DiffLine } from '../utils/diff';
import { EmptyState, Skeleton } from './ui';

interface DiffViewerProps {
  diff?: WorktreeDiff;
  isLoading?: boolean;
}

const LINE_CLS: Record<DiffLine['kind'], string> = {
  meta: 'text-faint',
  hunk: 'bg-raised/60 text-faint',
  add: 'bg-ok/10 text-fg',
  del: 'bg-danger/10 text-fg',
  context: 'text-muted',
};

function Stat({ additions, deletions }: { additions: number; deletions: number }) {
  return (
    <span className="shrink-0 font-mono text-xs tabular-nums">
      <span className="text-ok">+{additions}</span>{' '}
      <span className="text-danger">−{deletions}</span>
    </span>
  );
}

function FileSection({
  file,
  stat,
}: {
  file: DiffFile;
  stat?: { additions: number; deletions: number };
}) {
  const [open, setOpen] = useState(true);
  return (
    <section aria-label={file.path} className="fb-card overflow-hidden">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className="flex w-full items-center gap-2 px-3 py-2 text-left hover:bg-raised/50"
      >
        <ChevronRight
          className={`h-3.5 w-3.5 shrink-0 text-faint transition-transform ${open ? 'rotate-90' : ''}`}
        />
        <span title={file.path} className="min-w-0 flex-1 truncate font-mono text-xs text-fg">
          {file.path}
        </span>
        {stat && <Stat {...stat} />}
      </button>
      {open && (
        <div className="overflow-x-auto border-t border-line bg-canvas font-mono text-xs">
          <div className="w-max min-w-full py-1">
            {file.lines.map((line, i) => (
              <div key={i} className={`flex leading-5 ${LINE_CLS[line.kind]}`}>
                <span className="w-12 shrink-0 select-none pr-3 text-right tabular-nums text-faint">
                  {line.number}
                </span>
                <span className="whitespace-pre pr-4">{line.text}</span>
              </div>
            ))}
          </div>
        </div>
      )}
    </section>
  );
}

export function DiffViewer({ diff, isLoading }: DiffViewerProps) {
  const [picked, setPicked] = useState<string | null>(null);
  const files = useMemo(() => parseDiff(diff?.diff_text ?? ''), [diff?.diff_text]);

  if (isLoading) return <Skeleton rows={3} />;
  if (!diff || files.length === 0) {
    return (
      <div className="fb-card">
        <EmptyState icon={FileDiff} title="还没有代码变更" />
      </div>
    );
  }

  const selected = files.some((f) => f.path === picked) ? picked : null;
  const shown = selected ? files.filter((f) => f.path === selected) : files;

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2 text-[13px] text-muted">
        {files.length > 1 ? (
          <select
            aria-label="查看文件"
            value={selected ?? ''}
            onChange={(e) => setPicked(e.target.value || null)}
            className="fb-select w-auto max-w-full"
          >
            <option value="">全部 {files.length} 个文件</option>
            {files.map((f) => (
              <option key={f.path} value={f.path}>
                {f.path}
              </option>
            ))}
          </select>
        ) : (
          <span>1 个文件</span>
        )}
        <Stat additions={diff.total_additions} deletions={diff.total_deletions} />
        <span className="font-mono text-xs text-faint">
          {diff.base_commit_sha.slice(0, 7)} → {diff.head_commit_sha.slice(0, 7)}
        </span>
      </div>
      {shown.map((file) => (
        <FileSection
          key={file.path}
          file={file}
          stat={diff.files.find((f) => f.path === file.path)}
        />
      ))}
    </div>
  );
}
