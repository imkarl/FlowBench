import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';

/** Not worth hiding less than this behind a button. */
const TOLERANCE_PX = 80;

/** Shows the beginning of long content, with a button for the rest. */
export function Clamp({ maxHeight, children }: { maxHeight: number; children: ReactNode }) {
  const contentRef = useRef<HTMLDivElement | null>(null);
  const [tooLong, setTooLong] = useState(false);
  const [open, setOpen] = useState(false);

  useLayoutEffect(() => {
    const el = contentRef.current;
    if (!el) return;
    const measure = () => setTooLong(el.offsetHeight > maxHeight + TOLERANCE_PX);
    measure();
    // Images load late and columns change width.
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [maxHeight]);

  const clamped = tooLong && !open;
  return (
    <div>
      <div
        style={clamped ? { maxHeight } : undefined}
        className={clamped ? 'fb-fade-bottom overflow-hidden' : undefined}
      >
        <div ref={contentRef} className="flow-root">
          {children}
        </div>
      </div>
      {tooLong && (
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
          className="fb-link mt-2 text-[13px]"
        >
          {open ? '收起' : '展开全文'}
        </button>
      )}
    </div>
  );
}
