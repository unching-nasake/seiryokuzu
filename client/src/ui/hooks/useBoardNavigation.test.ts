import { describe, expect, it, vi } from 'vitest';
import { computeFocusBoundsView, useBoardNavigation } from './useBoardNavigation';

vi.mock('preact/hooks', () => ({ useCallback: (fn: unknown) => fn }));

it.each(['cells', 'spans'])('後発の範囲表示 %s は保留中の勢力ジャンプを失効する', kind => {
  const pending = { current: null as number | null };
  const focusOn = vi.fn();
  const nav = useBoardNavigation({
    rendererRef: { current: { focusOn, getCssSize: () => ({ width: 800, height: 600 }) } },
    buffersRef: { current: { boardWidth: 50, boardHeight: 50 } },
    pendingFocusFactionRef: pending, logicWorkerRef: { current: {} },
    timelapseModeRef: { current: false }, labelsStaleRef: { current: false },
    labelRecomputeInFlightRef: { current: true }, recomputeTimerRef: { current: null },
    focusFactionAnchorRef: {}, focusFactionRef: {}, focusLogAreaSpansRef: {},
    refreshHoverFromLastMouseRef: { current: vi.fn() },
  } as never);
  nav.focusFaction(1);
  expect(pending.current).toBe(1);
  if (kind === 'cells') nav.focusLogAreaCells([[3, 4]]);
  else nav.focusLogAreaSpans([[4, 3, 3]]);
  expect(pending.current).toBeNull();
  expect(focusOn).toHaveBeenCalledExactlyOnceWith(3.5, 4.5, 18);
});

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
