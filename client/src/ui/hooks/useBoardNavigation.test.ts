import { describe, expect, it } from 'vitest';
import { computeFocusBoundsView } from './useBoardNavigation';

describe('computeFocusBoundsView', () => {
  it('小さい矩形や単一マスでは中心に合わせつつ上限ズーム18にクランプする', () => {
    const single = computeFocusBoundsView(10, 20, 10, 20, 1280, 720);
    expect(single.cx).toBe(10.5);
    expect(single.cy).toBe(20.5);
    expect(single.targetZoom).toBe(18);

    const small = computeFocusBoundsView(10, 20, 14, 24, 1280, 720);
    expect(small.cx).toBe(12.5);
    expect(small.cy).toBe(22.5);
    expect(small.targetZoom).toBe(18);
  });

  it('中規模・横長矩形では画面幅・高さの60%に収まるズームを算出する', () => {
    const medium = computeFocusBoundsView(0, 0, 49, 49, 1280, 720);
    expect(medium.cx).toBe(25);
    expect(medium.cy).toBe(25);
    expect(medium.targetZoom).toBeCloseTo((720 * 0.6) / 50, 5);

    const wide = computeFocusBoundsView(10, 20, 209, 69, 1280, 720);
    expect(wide.cx).toBe(110);
    expect(wide.cy).toBe(45);
    expect(wide.targetZoom).toBeCloseTo((1280 * 0.6) / 200, 5);
  });

  it('大きい矩形や狭い画面でもズーム1未満まで縮小して全体が収まるようにする', () => {
    const mobileLarge = computeFocusBoundsView(0, 0, 299, 299, 390, 700);
    expect(mobileLarge.cx).toBe(150);
    expect(mobileLarge.cy).toBe(150);
    expect(mobileLarge.targetZoom).toBeCloseTo((390 * 0.6) / 300, 5);
    expect(mobileLarge.targetZoom).toBeLessThan(1);
  });
});
