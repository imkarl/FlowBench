import { describe, expect, it } from 'vitest';
import {
  ABSOLUTE_MAX_PREVIEW_SCALE,
  DEFAULT_MAX_PREVIEW_SCALE,
  MIN_PREVIEW_SCALE,
  clampPan,
  computeDoubleClickZoom,
  computeFitSize,
  computeMaxPan,
  computePreviewMaxScale,
  computeWheelScale,
  deriveImageTitle,
  formatZoomPercent,
  getNextZoomStep,
  zoomAroundPoint,
} from '../../src/utils/imagePreviewZoom';

describe('imagePreviewZoom', () => {
  it('computes fit size filling the limiting axis for large, tall, and small images', () => {
    const stage = { width: 1000, height: 600 };

    // Large landscape image: fills width completely without cropping
    expect(computeFitSize(stage, { width: 2000, height: 1000 })).toEqual({
      width: 1000,
      height: 500,
    });

    // Large portrait image: fills height completely without cropping
    expect(computeFitSize(stage, { width: 600, height: 1800 })).toEqual({
      width: 200,
      height: 600,
    });

    // Small image: scales UP to fill preview area while keeping full image visible
    expect(computeFitSize(stage, { width: 200, height: 100 })).toEqual({
      width: 1000,
      height: 500,
    });

    // Invalid/zero dimensions fall back cleanly
    expect(computeFitSize({ width: 0, height: 600 }, { width: 200, height: 100 })).toEqual({
      width: 0,
      height: 0,
    });
  });

  it('adapts max zoom for high-resolution or ultra-tall images while staying >= 500%', () => {
    expect(MIN_PREVIEW_SCALE).toBeLessThanOrEqual(0.5);
    expect(DEFAULT_MAX_PREVIEW_SCALE).toBeGreaterThanOrEqual(3);

    // Normal screenshot keeps default 500% upper bound
    const fitNormal = computeFitSize({ width: 1000, height: 600 }, { width: 1920, height: 1080 });
    expect(computePreviewMaxScale({ width: 1920, height: 1080 }, fitNormal)).toBe(5);

    // Very tall full-page screenshot gets adaptive upper bound above 500%
    const tallNatural = { width: 1200, height: 6000 };
    const fitTall = computeFitSize({ width: 1000, height: 600 }, tallNatural);
    const tallMax = computePreviewMaxScale(tallNatural, fitTall);
    expect(tallMax).toBeGreaterThan(5);
    expect(tallMax).toBeLessThanOrEqual(ABSOLUTE_MAX_PREVIEW_SCALE);

    // Extremely tall image respects absolute cap
    const extremeNatural = { width: 1000, height: 20000 };
    const fitExtreme = computeFitSize({ width: 1000, height: 600 }, extremeNatural);
    expect(computePreviewMaxScale(extremeNatural, fitExtreme)).toBe(ABSOLUTE_MAX_PREVIEW_SCALE);
  });

  it('steps cleanly across discrete zoom stops including <= 50% and >= 300%', () => {
    expect(getNextZoomStep(1, 'out')).toBe(0.75);
    expect(getNextZoomStep(0.75, 'out')).toBe(0.5);
    expect(getNextZoomStep(0.5, 'out')).toBe(0.25);
    expect(getNextZoomStep(0.25, 'out')).toBe(0.25);

    expect(getNextZoomStep(1, 'in')).toBe(1.25);
    expect(getNextZoomStep(2.5, 'in')).toBe(3);
    expect(getNextZoomStep(4, 'in')).toBe(5);
    expect(getNextZoomStep(5, 'in')).toBe(5);

    // Continuous intermediate scale snaps cleanly to adjacent stops
    expect(getNextZoomStep(1.37, 'in')).toBe(1.5);
    expect(getNextZoomStep(1.37, 'out')).toBe(1.25);
  });

  it('toggles between 100% and 200% on double-click', () => {
    expect(computeDoubleClickZoom(1, 5)).toBe(2);
    expect(computeDoubleClickZoom(2, 5)).toBe(1);
    expect(computeDoubleClickZoom(0.5, 5)).toBe(1);
    expect(computeDoubleClickZoom(3.5, 5)).toBe(1);
  });

  it('scales smoothly on mouse wheel and trackpad pinch within bounds', () => {
    const wheelIn = computeWheelScale(1, -100, 0, false);
    const wheelOut = computeWheelScale(1, 100, 0, false);
    expect(wheelIn).toBeGreaterThan(1.1);
    expect(wheelIn).toBeLessThan(1.35);
    expect(wheelOut).toBeLessThan(0.9);
    expect(wheelOut).toBeGreaterThan(0.7);

    // Trackpad pinch (ctrlKey) uses finer sensitivity for small deltaY
    const pinchIn = computeWheelScale(1, -10, 0, true);
    expect(pinchIn).toBeGreaterThan(1.05);
    expect(pinchIn).toBeLessThan(1.2);

    // DOM_DELTA_LINE normalization
    const lineZoomIn = computeWheelScale(1, -3, 1, false);
    expect(lineZoomIn).toBeGreaterThan(1.05);

    // Clamping at boundaries
    expect(computeWheelScale(5, -200, 0, true)).toBe(5);
    expect(computeWheelScale(0.25, 200, 0, true)).toBe(0.25);
  });

  it('anchors zoom around cursor offset and clamps pan strictly to image bounds', () => {
    const stage = { width: 1000, height: 600 };
    const fit = { width: 1000, height: 500 };

    // Zooming to 2x around point (+100, +50) shifts pan so that point stays under cursor
    const zoomed = zoomAroundPoint({
      currentScale: 1,
      nextScale: 2,
      currentPan: { x: 0, y: 0 },
      cursorOffset: { x: 100, y: 50 },
      stage,
      fit,
      minScale: 0.25,
      maxScale: 5,
    });
    expect(zoomed.scale).toBe(2);
    expect(zoomed.pan).toEqual({ x: -100, y: -50 });

    // Zooming back out to 100% or 50% re-centers cleanly
    const shrunk = zoomAroundPoint({
      currentScale: 2,
      nextScale: 0.5,
      currentPan: { x: -100, y: -50 },
      cursorOffset: { x: 100, y: 50 },
      stage,
      fit,
      minScale: 0.25,
      maxScale: 5,
    });
    expect(shrunk.scale).toBe(0.5);
    expect(shrunk.pan).toEqual({ x: 0, y: 0 });

    // Portrait image zoomed to 1.5x can only pan vertically while width fits inside stage
    const portraitFit = { width: 300, height: 600 };
    expect(computeMaxPan(stage, portraitFit, 1.5)).toEqual({ x: 0, y: 150 });
    expect(clampPan({ x: 80, y: 300 }, stage, portraitFit, 1.5)).toEqual({ x: 0, y: 150 });
  });

  it('formats zoom percentages and derives clean image titles', () => {
    expect(formatZoomPercent(1)).toBe('100%');
    expect(formatZoomPercent(0.5)).toBe('50%');
    expect(formatZoomPercent(3)).toBe('300%');

    expect(deriveImageTitle('登录报错截图', '/api/v1/uploads/01_err.png')).toBe('登录报错截图');
    expect(deriveImageTitle('', '/api/v1/uploads/01_err.png?token=abc')).toBe('01_err.png');
    expect(deriveImageTitle('', '/api/v1/uploads/01_err.png', '/tmp/uploads/error%20shot.png')).toBe(
      'error shot.png',
    );
  });
});
