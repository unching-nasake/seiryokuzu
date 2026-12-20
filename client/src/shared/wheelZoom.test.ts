import { describe, expect, it } from 'vitest';
import { computeWheelZoomFactor } from './wheelZoom';

describe('computeWheelZoomFactor', () => {
  it('deltaY=0 や非有限値（水平スワイプ等）では null を返す', () => {
    expect(computeWheelZoomFactor(0, 0, false)).toBeNull();
    expect(computeWheelZoomFactor(-0, 0, true)).toBeNull();
    expect(computeWheelZoomFactor(Number.NaN, 0, false)).toBeNull();
    expect(computeWheelZoomFactor(Number.POSITIVE_INFINITY, 0, false)).toBeNull();
  });

  it('上下スクロールと DOM_DELTA_LINE / PAGE 正規化が正しく動作する', () => {
    const zoomIn = computeWheelZoomFactor(-100, 0, false)!;
    const zoomOut = computeWheelZoomFactor(100, 0, false)!;
    expect(zoomIn).toBeGreaterThan(1.15);
    expect(zoomIn).toBeLessThan(1.22);
    expect(zoomIn * zoomOut).toBeCloseTo(1.0, 6);

    // トラックパッドの微細スクロールは過度な倍率にならない
    const trackpadSmall = computeWheelZoomFactor(-4, 0, false)!;
    expect(trackpadSmall).toBeGreaterThan(1.0);
    expect(trackpadSmall).toBeLessThan(1.02);

    // LINE モード (deltaMode=1) は ×16 ピクセル換算
    expect(computeWheelZoomFactor(-3, 1, false)).toBeCloseTo(
      computeWheelZoomFactor(-48, 0, false)!,
      8
    );

    // ctrlKey ピンチ操作は高感度・極大値クランプで過剰拡大しない
    const pinchIn = computeWheelZoomFactor(-30, 0, true)!;
    expect(pinchIn).toBeGreaterThan(computeWheelZoomFactor(-30, 0, false)!);
    expect(computeWheelZoomFactor(-9999, 0, false)).toBeCloseTo(
      computeWheelZoomFactor(-180, 0, false)!,
      8
    );
  });
});
