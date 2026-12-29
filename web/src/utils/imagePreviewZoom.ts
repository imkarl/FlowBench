export interface Size {
  width: number;
  height: number;
}

export interface Point {
  x: number;
  y: number;
}

/** Industry-standard minimum zoom relative to default fit-to-stage size (25%, covering <= 50%). */
export const MIN_PREVIEW_SCALE = 0.25;
/** Default maximum zoom relative to default fit-to-stage size (500%, covering >= 300%). */
export const DEFAULT_MAX_PREVIEW_SCALE = 5;
/** Upper cap for dynamic max zoom on ultra-high-resolution or very long screenshots. */
export const ABSOLUTE_MAX_PREVIEW_SCALE = 16;

export const ZOOM_STEPS: readonly number[] = [
  0.25, 0.5, 0.75, 1, 1.25, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10, 12, 16,
];

const SCALE_EPSILON = 0.01;
const WHEEL_SENSITIVITY = 0.0018;
const PINCH_SENSITIVITY = 0.01;
const MAX_NORMALIZED_WHEEL_DELTA = 240;

export function clampScale(scale: number, minScale: number, maxScale: number): number {
  if (!Number.isFinite(scale)) return 1;
  return Math.min(maxScale, Math.max(minScale, scale));
}

/**
 * Computes the rendered box that fills the preview stage along the limiting axis
 * while keeping the entire image visible and preserving its aspect ratio.
 * Small images are scaled up to fill the preview area; large images are scaled down.
 */
export function computeFitSize(stage: Size, natural: Size): Size {
  if (stage.width <= 0 || stage.height <= 0 || natural.width <= 0 || natural.height <= 0) {
    return { width: 0, height: 0 };
  }
  const ratio = Math.min(stage.width / natural.width, stage.height / natural.height);
  return {
    width: natural.width * ratio,
    height: natural.height * ratio,
  };
}

/**
 * Computes an adaptive upper zoom limit: at least 500% (well above the 300% baseline),
 * expanding up to 1600% when an ultra-tall/high-res image would otherwise remain hard to read.
 */
export function computePreviewMaxScale(natural: Size | null, fit: Size): number {
  if (!natural || natural.width <= 0 || natural.height <= 0 || fit.width <= 0 || fit.height <= 0) {
    return DEFAULT_MAX_PREVIEW_SCALE;
  }
  const nativeScale = Math.max(natural.width / fit.width, natural.height / fit.height);
  const adaptive = Math.ceil(nativeScale * 2);
  return Math.min(ABSOLUTE_MAX_PREVIEW_SCALE, Math.max(DEFAULT_MAX_PREVIEW_SCALE, adaptive));
}

/** Steps to the next discrete zoom stop cleanly, even from continuous wheel/pinch scales. */
export function getNextZoomStep(
  currentScale: number,
  direction: 'in' | 'out',
  minScale = MIN_PREVIEW_SCALE,
  maxScale = DEFAULT_MAX_PREVIEW_SCALE,
): number {
  const stops = Array.from(
    new Set([
      minScale,
      ...ZOOM_STEPS.filter((step) => step > minScale && step < maxScale),
      maxScale,
    ]),
  ).sort((a, b) => a - b);

  if (direction === 'in') {
    const next = stops.find((step) => step > currentScale + SCALE_EPSILON);
    return next ?? maxScale;
  }
  for (let i = stops.length - 1; i >= 0; i -= 1) {
    if (stops[i] < currentScale - SCALE_EPSILON) {
      return stops[i];
    }
  }
  return minScale;
}

/** Maximum pan offset from stage center before an edge of the scaled image pulls inside the stage. */
export function computeMaxPan(stage: Size, fit: Size, scale: number): Point {
  if (stage.width <= 0 || stage.height <= 0) {
    return { x: 0, y: 0 };
  }
  const baseWidth = fit.width > 0 ? fit.width : stage.width;
  const baseHeight = fit.height > 0 ? fit.height : stage.height;
  return {
    x: Math.max(0, (baseWidth * scale - stage.width) / 2),
    y: Math.max(0, (baseHeight * scale - stage.height) / 2),
  };
}

export function clampPan(pan: Point, stage: Size, fit: Size, scale: number): Point {
  const max = computeMaxPan(stage, fit, scale);
  return {
    x: Math.min(max.x, Math.max(-max.x, pan.x)),
    y: Math.min(max.y, Math.max(-max.y, pan.y)),
  };
}

export interface ZoomAroundPointParams {
  currentScale: number;
  nextScale: number;
  currentPan: Point;
  /** Cursor offset relative to the center of the preview stage. */
  cursorOffset: Point;
  stage: Size;
  fit: Size;
  minScale: number;
  maxScale: number;
}

/**
 * Updates scale and pan together so the image point under `cursorOffset` stays anchored,
 * then clamps the resulting pan within the stage bounds.
 */
export function zoomAroundPoint({
  currentScale,
  nextScale,
  currentPan,
  cursorOffset,
  stage,
  fit,
  minScale,
  maxScale,
}: ZoomAroundPointParams): { scale: number; pan: Point } {
  const clampedScale = clampScale(nextScale, minScale, maxScale);
  const safeCurrent = currentScale > 0 ? currentScale : 1;
  const ratio = clampedScale / safeCurrent;
  const rawPan: Point = {
    x: cursorOffset.x - (cursorOffset.x - currentPan.x) * ratio,
    y: cursorOffset.y - (cursorOffset.y - currentPan.y) * ratio,
  };
  return {
    scale: clampedScale,
    pan: clampPan(rawPan, stage, fit, clampedScale),
  };
}

export function normalizeWheelDelta(deltaY: number, deltaMode: number): number {
  let px = deltaY;
  if (deltaMode === 1) {
    // DOM_DELTA_LINE
    px *= 16;
  } else if (deltaMode === 2) {
    // DOM_DELTA_PAGE
    px *= 400;
  }
  return Math.min(MAX_NORMALIZED_WHEEL_DELTA, Math.max(-MAX_NORMALIZED_WHEEL_DELTA, px));
}

export function computeWheelScale(
  currentScale: number,
  deltaY: number,
  deltaMode: number,
  isPinch: boolean,
  minScale = MIN_PREVIEW_SCALE,
  maxScale = DEFAULT_MAX_PREVIEW_SCALE,
): number {
  const normalized = normalizeWheelDelta(deltaY, deltaMode);
  const sensitivity = isPinch ? PINCH_SENSITIVITY : WHEEL_SENSITIVITY;
  const factor = Math.exp(-normalized * sensitivity);
  return clampScale(currentScale * factor, minScale, maxScale);
}

/** Toggles between default fit (100%) and 200% zoom on double-click. */
export function computeDoubleClickZoom(currentScale: number, maxScale: number): number {
  if (Math.abs(currentScale - 1) > SCALE_EPSILON) {
    return 1;
  }
  return Math.min(maxScale, 2);
}

export function formatZoomPercent(scale: number): string {
  return `${Math.round(scale * 100)}%`;
}

export function deriveImageTitle(alt: string, src: string, rawSrc?: string): string {
  const trimmedAlt = alt.trim();
  if (trimmedAlt) return trimmedAlt;
  const candidate = (rawSrc || src).split('?')[0].split('#')[0];
  const segment = candidate.split(/[\\/]/).filter(Boolean).pop();
  if (!segment) return '图片预览';
  try {
    return decodeURIComponent(segment);
  } catch {
    return segment;
  }
}
