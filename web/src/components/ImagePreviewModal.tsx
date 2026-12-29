import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
  type MouseEvent as ReactMouseEvent,
} from 'react';
import { createPortal } from 'react-dom';
import {
  ChevronLeft,
  ChevronRight,
  ExternalLink,
  RotateCcw,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import {
  MIN_PREVIEW_SCALE,
  clampPan,
  clampScale,
  computeDoubleClickZoom,
  computeFitSize,
  computeMaxPan,
  computePreviewMaxScale,
  computeWheelScale,
  deriveImageTitle,
  formatZoomPercent,
  getNextZoomStep,
  zoomAroundPoint,
  type Point,
  type Size,
} from '../utils/imagePreviewZoom';
import type { PreviewImageItem } from './imagePreviewContext';

export interface ImagePreviewModalProps {
  images: readonly PreviewImageItem[];
  activeIndex: number;
  onSelectIndex: (index: number) => void;
  onClose: () => void;
}

interface ViewState {
  imageId: string;
  scale: number;
  pan: Point;
  animate: boolean;
}

interface ImageMetaState {
  imageId: string;
  natural: Size | null;
  error: boolean;
}

interface SafariGestureEvent extends UIEvent {
  scale: number;
  clientX?: number;
  clientY?: number;
}

interface SafariGestureAnchor {
  baseScale: number;
  basePan: Point;
  cursorOffset: Point;
}

interface TouchPinchAnchor {
  baseDist: number;
  baseScale: number;
  basePan: Point;
  baseMidpoint: Point;
}

interface TouchPanAnchor {
  startX: number;
  startY: number;
  basePan: Point;
}

interface PointerDragAnchor {
  pointerId: number;
  startX: number;
  startY: number;
  basePan: Point;
  moved: boolean;
}

const DRAG_THRESHOLD_PX = 3;

const FOCUSABLE =
  'a[href], button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [tabindex]:not([tabindex="-1"])';

const ZERO_POINT: Point = { x: 0, y: 0 };
const ZERO_SIZE: Size = { width: 0, height: 0 };

function isPreviewControlTarget(target: EventTarget | null): boolean {
  return target instanceof Element && Boolean(target.closest('[data-preview-control="true"]'));
}

function getCursorOffset(rect: DOMRect, clientX: number, clientY: number): Point {
  if (rect.width <= 0 || rect.height <= 0) return ZERO_POINT;
  return {
    x: clientX - (rect.left + rect.width / 2),
    y: clientY - (rect.top + rect.height / 2),
  };
}

function getTouchPairMetrics(
  t1: Touch,
  t2: Touch,
  rect: DOMRect,
): { dist: number; midpoint: Point } {
  const dx = t2.clientX - t1.clientX;
  const dy = t2.clientY - t1.clientY;
  const midX = (t1.clientX + t2.clientX) / 2;
  const midY = (t1.clientY + t2.clientY) / 2;
  return {
    dist: Math.hypot(dx, dy),
    midpoint: getCursorOffset(rect, midX, midY),
  };
}

export function ImagePreviewModal({
  images,
  activeIndex,
  onSelectIndex,
  onClose,
}: ImagePreviewModalProps) {
  const titleId = useId();
  const panelRef = useRef<HTMLDivElement | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const imgRef = useRef<HTMLImageElement | null>(null);

  const safeIndex = Math.min(Math.max(activeIndex, 0), Math.max(images.length - 1, 0));
  const current = images[safeIndex];
  const currentId = current?.id ?? '';

  const [stageSize, setStageSize] = useState<Size>(ZERO_SIZE);
  const [viewState, setViewState] = useState<ViewState>({
    imageId: currentId,
    scale: 1,
    pan: ZERO_POINT,
    animate: false,
  });
  const [metaState, setMetaState] = useState<ImageMetaState>({
    imageId: currentId,
    natural: null,
    error: false,
  });
  const [dragging, setDragging] = useState(false);

  const pointerDragRef = useRef<PointerDragAnchor | null>(null);
  const safariGestureRef = useRef<SafariGestureAnchor | null>(null);
  const touchPinchRef = useRef<TouchPinchAnchor | null>(null);
  const touchPanRef = useRef<TouchPanAnchor | null>(null);

  const effectiveNatural = metaState.imageId === currentId ? metaState.natural : null;
  const imageError = metaState.imageId === currentId ? metaState.error : false;

  const fitSize = useMemo(
    () => (effectiveNatural ? computeFitSize(stageSize, effectiveNatural) : ZERO_SIZE),
    [stageSize, effectiveNatural],
  );
  const minScale = MIN_PREVIEW_SCALE;
  const maxScale = useMemo(
    () => computePreviewMaxScale(effectiveNatural, fitSize),
    [effectiveNatural, fitSize],
  );

  const rawScale = viewState.imageId === currentId ? viewState.scale : 1;
  const scale = clampScale(rawScale, minScale, maxScale);
  const rawPan = viewState.imageId === currentId ? viewState.pan : ZERO_POINT;
  const pan = useMemo(
    () => clampPan(rawPan, stageSize, fitSize, scale),
    [rawPan, stageSize, fitSize, scale],
  );
  const animate = viewState.imageId === currentId ? viewState.animate : false;

  const maxPan = useMemo(
    () => computeMaxPan(stageSize, fitSize, scale),
    [stageSize, fitSize, scale],
  );
  const canPan = !imageError && (maxPan.x > 0.5 || maxPan.y > 0.5);
  const isDefaultView =
    Math.abs(scale - 1) <= 0.005 && Math.abs(pan.x) <= 0.5 && Math.abs(pan.y) <= 0.5;
  const hasMultiple = images.length > 1;
  const canPrev = safeIndex > 0;
  const canNext = safeIndex < images.length - 1;

  // Keep latest geometry & callbacks in a ref so native non-passive listeners never go stale.
  const latestRef = useRef({
    currentId,
    scale,
    pan,
    stageSize,
    fitSize,
    minScale,
    maxScale,
    canPan,
    imageError,
    safeIndex,
    canPrev,
    canNext,
    onSelectIndex,
    onClose,
  });
  latestRef.current = {
    currentId,
    scale,
    pan,
    stageSize,
    fitSize,
    minScale,
    maxScale,
    canPan,
    imageError,
    safeIndex,
    canPrev,
    canNext,
    onSelectIndex,
    onClose,
  };

  const applyZoom = useCallback((nextScale: number, cursorOffset: Point, shouldAnimate: boolean) => {
    setViewState((prev) => {
      const latest = latestRef.current;
      const curScale =
        prev.imageId === latest.currentId
          ? clampScale(prev.scale, latest.minScale, latest.maxScale)
          : 1;
      const curPan =
        prev.imageId === latest.currentId
          ? clampPan(prev.pan, latest.stageSize, latest.fitSize, curScale)
          : ZERO_POINT;
      const next = zoomAroundPoint({
        currentScale: curScale,
        nextScale,
        currentPan: curPan,
        cursorOffset,
        stage: latest.stageSize,
        fit: latest.fitSize,
        minScale: latest.minScale,
        maxScale: latest.maxScale,
      });
      return {
        imageId: latest.currentId,
        scale: next.scale,
        pan: next.pan,
        animate: shouldAnimate,
      };
    });
  }, []);

  const stepZoom = useCallback(
    (direction: 'in' | 'out') => {
      const latest = latestRef.current;
      if (latest.imageError) return;
      const nextScale = getNextZoomStep(latest.scale, direction, latest.minScale, latest.maxScale);
      applyZoom(nextScale, ZERO_POINT, true);
    },
    [applyZoom],
  );

  const resetView = useCallback(() => {
    const latest = latestRef.current;
    setViewState({
      imageId: latest.currentId,
      scale: 1,
      pan: ZERO_POINT,
      animate: true,
    });
  }, []);

  // Measure the fixed preview stage so default fit and pan bounds stay exact across resizes.
  useLayoutEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const measure = () => {
      const rect = stage.getBoundingClientRect();
      setStageSize((prev) =>
        prev.width === rect.width && prev.height === rect.height
          ? prev
          : { width: rect.width, height: rect.height },
      );
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(stage);
    return () => observer.disconnect();
  }, []);

  // Capture intrinsic dimensions immediately if the image is already cached in memory.
  useEffect(() => {
    pointerDragRef.current = null;
    safariGestureRef.current = null;
    touchPinchRef.current = null;
    touchPanRef.current = null;
    setDragging(false);

    const img = imgRef.current;
    if (img && img.complete && img.naturalWidth > 0 && img.naturalHeight > 0) {
      setMetaState({
        imageId: currentId,
        natural: { width: img.naturalWidth, height: img.naturalHeight },
        error: false,
      });
    }
  }, [currentId]);

  // Lock background page scroll while the preview modal is open.
  useEffect(() => {
    const prevOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    return () => {
      document.body.style.overflow = prevOverflow;
    };
  }, []);

  // Focus management, focus trap, and keyboard shortcuts (Esc, arrows, +, -, 0).
  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    const panel = panelRef.current;
    if (panel && !panel.contains(document.activeElement)) {
      panel.focus();
    }

    const onKeyDown = (e: KeyboardEvent) => {
      const latest = latestRef.current;
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopImmediatePropagation();
        latest.onClose();
        return;
      }
      if (e.key === 'ArrowLeft') {
        if (latest.canPrev) {
          e.preventDefault();
          latest.onSelectIndex(latest.safeIndex - 1);
        }
        return;
      }
      if (e.key === 'ArrowRight') {
        if (latest.canNext) {
          e.preventDefault();
          latest.onSelectIndex(latest.safeIndex + 1);
        }
        return;
      }
      if (e.key === '+' || e.key === '=') {
        e.preventDefault();
        stepZoom('in');
        return;
      }
      if (e.key === '-' || e.key === '_') {
        e.preventDefault();
        stepZoom('out');
        return;
      }
      if (e.key === '0') {
        e.preventDefault();
        resetView();
        return;
      }
      if (e.key !== 'Tab' || !panel) return;
      const focusable = Array.from(panel.querySelectorAll<HTMLElement>(FOCUSABLE));
      const first = focusable[0];
      const last = focusable.at(-1);
      if (!first || !last) return;
      const active = document.activeElement;
      if (e.shiftKey ? active === first || active === panel : active === last) {
        e.preventDefault();
        (e.shiftKey ? last : first).focus();
      }
    };

    window.addEventListener('keydown', onKeyDown, true);
    return () => {
      window.removeEventListener('keydown', onKeyDown, true);
      previous?.focus?.();
    };
  }, [stepZoom, resetView]);

  // Attach non-passive wheel, Safari trackpad gesture, and touch pinch/pan listeners.
  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;

    const onWheel = (e: WheelEvent) => {
      if (latestRef.current.imageError) return;
      e.preventDefault();
      e.stopPropagation();
      if (safariGestureRef.current) return;
      if (e.deltaY === 0) return;

      const rect = stage.getBoundingClientRect();
      const cursorOffset = getCursorOffset(rect, e.clientX, e.clientY);
      const isPinch = e.ctrlKey;

      setViewState((prev) => {
        const latest = latestRef.current;
        const curScale =
          prev.imageId === latest.currentId
            ? clampScale(prev.scale, latest.minScale, latest.maxScale)
            : 1;
        const curPan =
          prev.imageId === latest.currentId
            ? clampPan(prev.pan, latest.stageSize, latest.fitSize, curScale)
            : ZERO_POINT;
        const nextScale = computeWheelScale(
          curScale,
          e.deltaY,
          e.deltaMode,
          isPinch,
          latest.minScale,
          latest.maxScale,
        );
        const next = zoomAroundPoint({
          currentScale: curScale,
          nextScale,
          currentPan: curPan,
          cursorOffset,
          stage: latest.stageSize,
          fit: latest.fitSize,
          minScale: latest.minScale,
          maxScale: latest.maxScale,
        });
        return {
          imageId: latest.currentId,
          scale: next.scale,
          pan: next.pan,
          animate: false,
        };
      });
    };

    const onGestureStart = (event: Event) => {
      if (latestRef.current.imageError) return;
      const e = event as SafariGestureEvent;
      e.preventDefault();
      const rect = stage.getBoundingClientRect();
      const cursorOffset =
        typeof e.clientX === 'number' && typeof e.clientY === 'number'
          ? getCursorOffset(rect, e.clientX, e.clientY)
          : ZERO_POINT;
      safariGestureRef.current = {
        baseScale: latestRef.current.scale,
        basePan: latestRef.current.pan,
        cursorOffset,
      };
    };

    const onGestureChange = (event: Event) => {
      const e = event as SafariGestureEvent;
      e.preventDefault();
      const anchor = safariGestureRef.current;
      if (!anchor || latestRef.current.imageError) return;
      const latest = latestRef.current;
      const rect = stage.getBoundingClientRect();
      const cursorOffset =
        typeof e.clientX === 'number' && typeof e.clientY === 'number'
          ? getCursorOffset(rect, e.clientX, e.clientY)
          : anchor.cursorOffset;
      const next = zoomAroundPoint({
        currentScale: anchor.baseScale,
        nextScale: anchor.baseScale * e.scale,
        currentPan: anchor.basePan,
        cursorOffset,
        stage: latest.stageSize,
        fit: latest.fitSize,
        minScale: latest.minScale,
        maxScale: latest.maxScale,
      });
      setViewState({
        imageId: latest.currentId,
        scale: next.scale,
        pan: next.pan,
        animate: false,
      });
    };

    const onGestureEnd = (event: Event) => {
      event.preventDefault();
      safariGestureRef.current = null;
    };

    const onTouchStart = (e: TouchEvent) => {
      if (isPreviewControlTarget(e.target) || latestRef.current.imageError) return;
      if (e.touches.length === 2) {
        e.preventDefault();
        touchPanRef.current = null;
        const rect = stage.getBoundingClientRect();
        const { dist, midpoint } = getTouchPairMetrics(e.touches[0], e.touches[1], rect);
        if (dist > 0) {
          touchPinchRef.current = {
            baseDist: dist,
            baseScale: latestRef.current.scale,
            basePan: latestRef.current.pan,
            baseMidpoint: midpoint,
          };
        }
      } else if (e.touches.length === 1 && latestRef.current.canPan) {
        touchPinchRef.current = null;
        touchPanRef.current = {
          startX: e.touches[0].clientX,
          startY: e.touches[0].clientY,
          basePan: latestRef.current.pan,
        };
      }
    };

    const onTouchMove = (e: TouchEvent) => {
      if (latestRef.current.imageError) return;
      if (e.touches.length === 2 && touchPinchRef.current) {
        e.preventDefault();
        const anchor = touchPinchRef.current;
        const latest = latestRef.current;
        const rect = stage.getBoundingClientRect();
        const { dist, midpoint } = getTouchPairMetrics(e.touches[0], e.touches[1], rect);
        if (dist <= 0 || anchor.baseDist <= 0) return;

        const nextScale = clampScale(
          anchor.baseScale * (dist / anchor.baseDist),
          latest.minScale,
          latest.maxScale,
        );
        const ix = (anchor.baseMidpoint.x - anchor.basePan.x) / anchor.baseScale;
        const iy = (anchor.baseMidpoint.y - anchor.basePan.y) / anchor.baseScale;
        const nextPan = clampPan(
          {
            x: midpoint.x - ix * nextScale,
            y: midpoint.y - iy * nextScale,
          },
          latest.stageSize,
          latest.fitSize,
          nextScale,
        );
        setViewState({
          imageId: latest.currentId,
          scale: nextScale,
          pan: nextPan,
          animate: false,
        });
      } else if (e.touches.length === 1 && touchPanRef.current) {
        e.preventDefault();
        const anchor = touchPanRef.current;
        const latest = latestRef.current;
        const nextPan = clampPan(
          {
            x: anchor.basePan.x + (e.touches[0].clientX - anchor.startX),
            y: anchor.basePan.y + (e.touches[0].clientY - anchor.startY),
          },
          latest.stageSize,
          latest.fitSize,
          latest.scale,
        );
        setViewState({
          imageId: latest.currentId,
          scale: latest.scale,
          pan: nextPan,
          animate: false,
        });
      }
    };

    const onTouchEnd = (e: TouchEvent) => {
      if (e.touches.length < 2) {
        touchPinchRef.current = null;
      }
      if (e.touches.length === 0) {
        touchPanRef.current = null;
      }
    };

    stage.addEventListener('wheel', onWheel, { passive: false });
    stage.addEventListener('gesturestart', onGestureStart, { passive: false });
    stage.addEventListener('gesturechange', onGestureChange, { passive: false });
    stage.addEventListener('gestureend', onGestureEnd, { passive: false });
    stage.addEventListener('touchstart', onTouchStart, { passive: false });
    stage.addEventListener('touchmove', onTouchMove, { passive: false });
    stage.addEventListener('touchend', onTouchEnd);
    stage.addEventListener('touchcancel', onTouchEnd);

    return () => {
      stage.removeEventListener('wheel', onWheel);
      stage.removeEventListener('gesturestart', onGestureStart);
      stage.removeEventListener('gesturechange', onGestureChange);
      stage.removeEventListener('gestureend', onGestureEnd);
      stage.removeEventListener('touchstart', onTouchStart);
      stage.removeEventListener('touchmove', onTouchMove);
      stage.removeEventListener('touchend', onTouchEnd);
      stage.removeEventListener('touchcancel', onTouchEnd);
    };
  }, []);

  if (!current) return null;

  const title = deriveImageTitle(current.alt, current.src, current.rawSrc);
  const hasExplicitFit = fitSize.width > 0 && fitSize.height > 0;
  const zoomText = formatZoomPercent(scale);

  const handleStageDoubleClick = (e: ReactMouseEvent<HTMLDivElement>) => {
    if (isPreviewControlTarget(e.target) || imageError) return;
    const stage = stageRef.current;
    const targetScale = computeDoubleClickZoom(scale, maxScale);
    if (targetScale === 1) {
      resetView();
      return;
    }
    const cursorOffset = stage
      ? getCursorOffset(stage.getBoundingClientRect(), e.clientX, e.clientY)
      : ZERO_POINT;
    applyZoom(targetScale, cursorOffset, true);
  };

  const handlePointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || e.pointerType === 'touch') return;
    if (isPreviewControlTarget(e.target) || !canPan) return;
    pointerDragRef.current = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      basePan: pan,
      moved: false,
    };
  };

  const handlePointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = pointerDragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    const dx = e.clientX - drag.startX;
    const dy = e.clientY - drag.startY;
    if (!drag.moved) {
      if (Math.hypot(dx, dy) < DRAG_THRESHOLD_PX) return;
      drag.moved = true;
      e.currentTarget.setPointerCapture?.(e.pointerId);
      setDragging(true);
    }
    const nextPan = clampPan(
      {
        x: drag.basePan.x + dx,
        y: drag.basePan.y + dy,
      },
      stageSize,
      fitSize,
      scale,
    );
    setViewState({
      imageId: currentId,
      scale,
      pan: nextPan,
      animate: false,
    });
  };

  const finishPointerDrag = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = pointerDragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    if (drag.moved && e.currentTarget.hasPointerCapture?.(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
    pointerDragRef.current = null;
    setDragging(false);
  };

  const cursorClass = imageError
    ? 'cursor-default'
    : dragging
      ? 'cursor-grabbing'
      : canPan
        ? 'cursor-grab'
        : 'cursor-zoom-in';

  const modal = (
    <div
      data-testid="image-preview-backdrop"
      className="fixed inset-0 z-[60] flex items-center justify-center bg-black/75 p-4 backdrop-blur-[2px] animate-fb-fade"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={panelRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        className="flex h-[min(86vh,760px)] w-[min(92vw,1120px)] flex-col overflow-hidden rounded-xl border border-line-strong bg-surface shadow-2xl shadow-black/70 outline-none animate-fb-rise"
      >
        <div className="flex h-12 shrink-0 items-center justify-between gap-3 border-b border-line bg-surface px-4">
          <div className="flex min-w-0 items-center gap-2.5">
            <h2 id={titleId} title={title} className="truncate text-sm font-medium text-fg">
              {title}
            </h2>
            {hasMultiple && (
              <span
                aria-live="polite"
                className="shrink-0 rounded-md bg-raised px-2 py-0.5 text-xs font-medium tabular-nums text-muted"
              >
                {safeIndex + 1} / {images.length}
              </span>
            )}
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <a
              href={current.src}
              target="_blank"
              rel="noreferrer"
              aria-label="在新窗口打开图片"
              title="在新窗口打开图片"
              className="fb-icon-btn"
            >
              <ExternalLink className="h-4 w-4" />
            </a>
            <button
              type="button"
              onClick={onClose}
              aria-label="关闭图片预览"
              title="关闭 (Esc)"
              className="fb-icon-btn"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        <div
          ref={stageRef}
          data-testid="image-preview-stage"
          onDoubleClick={handleStageDoubleClick}
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={finishPointerDrag}
          onPointerCancel={finishPointerDrag}
          style={{ touchAction: 'none' }}
          className={`relative flex min-h-0 flex-1 items-center justify-center overflow-hidden bg-canvas select-none ${cursorClass}`}
        >
          {imageError ? (
            <div className="flex flex-col items-center gap-3 px-6 text-center">
              <p className="text-sm text-muted">图片加载失败</p>
              <a
                href={current.src}
                target="_blank"
                rel="noreferrer"
                data-preview-control="true"
                className="fb-btn-secondary"
              >
                <ExternalLink className="h-3.5 w-3.5" />
                在新窗口打开
              </a>
            </div>
          ) : (
            <img
              key={current.id}
              ref={imgRef}
              src={current.src}
              alt={current.alt || title}
              draggable={false}
              referrerPolicy={current.isLocalUpload ? undefined : 'no-referrer'}
              onLoad={(e) => {
                const el = e.currentTarget;
                if (el.naturalWidth > 0 && el.naturalHeight > 0) {
                  setMetaState({
                    imageId: currentId,
                    natural: { width: el.naturalWidth, height: el.naturalHeight },
                    error: false,
                  });
                }
              }}
              onError={() => {
                setMetaState({
                  imageId: currentId,
                  natural: null,
                  error: true,
                });
              }}
              style={{
                ...(hasExplicitFit
                  ? { width: `${fitSize.width}px`, height: `${fitSize.height}px` }
                  : undefined),
                transform: `translate3d(${pan.x}px, ${pan.y}px, 0) scale(${scale})`,
                transformOrigin: 'center center',
              }}
              className={`select-none will-change-transform ${
                hasExplicitFit ? 'max-h-none max-w-none shrink-0' : 'h-full w-full object-contain'
              } ${animate ? 'transition-transform duration-150 ease-out' : ''}`}
            />
          )}

          {hasMultiple && (
            <>
              <button
                type="button"
                data-preview-control="true"
                aria-label="上一张"
                title="上一张 (←)"
                disabled={!canPrev}
                onClick={() => onSelectIndex(safeIndex - 1)}
                className="absolute left-3 top-1/2 z-10 flex h-10 w-10 -translate-y-1/2 items-center justify-center rounded-full border border-line-strong bg-surface/85 text-fg shadow-lg shadow-black/40 backdrop-blur-sm transition-colors hover:bg-raised disabled:cursor-not-allowed disabled:opacity-35"
              >
                <ChevronLeft className="h-5 w-5" />
              </button>
              <button
                type="button"
                data-preview-control="true"
                aria-label="下一张"
                title="下一张 (→)"
                disabled={!canNext}
                onClick={() => onSelectIndex(safeIndex + 1)}
                className="absolute right-3 top-1/2 z-10 flex h-10 w-10 -translate-y-1/2 items-center justify-center rounded-full border border-line-strong bg-surface/85 text-fg shadow-lg shadow-black/40 backdrop-blur-sm transition-colors hover:bg-raised disabled:cursor-not-allowed disabled:opacity-35"
              >
                <ChevronRight className="h-5 w-5" />
              </button>
            </>
          )}

          <div
            data-preview-control="true"
            role="group"
            aria-label="缩放控制"
            className="absolute bottom-4 right-4 z-10 flex items-center gap-0.5 rounded-lg border border-line-strong bg-surface/90 p-1 shadow-lg shadow-black/50 backdrop-blur-sm"
          >
            <button
              type="button"
              aria-label="缩小"
              title="缩小 (-)"
              disabled={imageError || scale <= minScale + 0.001}
              onClick={() => stepZoom('out')}
              className="fb-icon-btn h-7 w-7"
            >
              <ZoomOut className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              data-testid="image-preview-zoom-ratio"
              title="点击重置缩放为 100% (0)"
              disabled={imageError || isDefaultView}
              onClick={resetView}
              className="min-w-[3.25rem] rounded-md px-1.5 py-1 text-center text-xs font-medium tabular-nums text-fg transition-colors hover:bg-raised disabled:cursor-default disabled:opacity-100 disabled:hover:bg-transparent"
            >
              {zoomText}
            </button>
            <button
              type="button"
              aria-label="放大"
              title="放大 (+)"
              disabled={imageError || scale >= maxScale - 0.001}
              onClick={() => stepZoom('in')}
              className="fb-icon-btn h-7 w-7"
            >
              <ZoomIn className="h-3.5 w-3.5" />
            </button>
            <span aria-hidden="true" className="mx-0.5 h-4 w-px bg-line" />
            <button
              type="button"
              aria-label="重置缩放"
              title="适应窗口 (0)"
              disabled={imageError || isDefaultView}
              onClick={resetView}
              className="fb-icon-btn h-7 w-7"
            >
              <RotateCcw className="h-3.5 w-3.5" />
            </button>
          </div>
        </div>
      </div>
    </div>
  );

  return typeof document !== 'undefined' ? createPortal(modal, document.body) : modal;
}
