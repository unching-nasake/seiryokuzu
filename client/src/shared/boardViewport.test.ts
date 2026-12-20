import { expect, it, vi } from 'vitest';
import {
  computeOverlayBackingSize,
  computePinchState,
  movePinch,
  prepareOverlay,
  reconcilePinchOnPointerEnd,
} from './boardViewport';

it('中点の移動量だけパンして新しい中点を軸にズームする', () => {
  const renderer = { panBy: vi.fn(), zoomAt: vi.fn() };
  const pointers = new Map([[1, { x: 0, y: 2 }], [2, { x: 10, y: 2 }]]);
  const initial = computePinchState(pointers);
  pointers.set(2, { x: 20, y: 2 });
  const next = movePinch(renderer, pointers, initial);
  expect(renderer.panBy).toHaveBeenCalledWith(5, 0);
  expect(renderer.zoomAt).toHaveBeenCalledWith(10, 2, 2);
  pointers.set(2, { x: 20.01, y: 2 });
  const afterSmall = movePinch(renderer, pointers, next, 0.002);
  expect(renderer.zoomAt).toHaveBeenCalledOnce();
  expect(afterSmall.dist).toBe(next.dist);
  expect(afterSmall.midX).toBeCloseTo(10.005);
});

it('1回ごとに閾値未満のゆっくりしたピンチでも累積して拡大・縮小する', () => {
  let zoom = 1;
  let panX = 0;
  const renderer = {
    panBy: vi.fn((dx: number) => {
      panX += dx;
    }),
    zoomAt: vi.fn((_x: number, _y: number, factor: number) => {
      zoom *= factor;
    }),
  };
  const pointers = new Map([
    [1, { x: 0, y: 0 }],
    [2, { x: 100, y: 0 }],
  ]);
  let state = computePinchState(pointers);

  // 1イベントあたり 0.1px（0.1% < 閾値 0.2%）ずつ 20 回広げる（計 +2px = 1.02倍）
  for (let i = 1; i <= 20; i++) {
    pointers.set(2, { x: 100 + i * 0.1, y: 0 });
    state = movePinch(renderer, pointers, state, 0.002);
  }
  expect(renderer.zoomAt).toHaveBeenCalled();
  expect(zoom).toBeCloseTo(1.02, 4);
  expect(panX).toBeCloseTo(1, 5);
});

it('端数DPRでも軸別の丸め後倍率を使い、矩形盤面の四隅がWebGLと入力座標に一致する', () => {
  const cssW = 1001;
  const cssH = 501;
  const dpr = 1.25; // 1001*1.25=1251.25 -> 1251, 501*1.25=626.25 -> 626
  const { width: backingW, height: backingH } = computeOverlayBackingSize(cssW, cssH, dpr);
  expect(backingW).toBe(1251);
  expect(backingH).toBe(626);

  const setTransform = vi.fn();
  const clearRect = vi.fn();
  const canvas = {
    width: backingW,
    height: backingH,
    getContext: vi.fn(() => ({ canvas: null as unknown, setTransform, clearRect })),
  } as unknown as HTMLCanvasElement;

  prepareOverlay(canvas, null, dpr, cssW, cssH);
  expect(setTransform).toHaveBeenCalledWith(backingW / cssW, 0, 0, backingH / cssH, 0, 0);
  expect(clearRect).toHaveBeenCalledWith(0, 0, cssW, cssH);

  // 1000x500 の矩形盤面の四隅で WebGL・2Dオーバーレイ・入力座標 (screenToBoard) を照合
  const [scaleX, , , scaleY] = setTransform.mock.calls[0] as number[];
  const boardW = 1000;
  const boardH = 500;
  const cam = { cx: 500, cy: 250, zoom: 0.9 };
  const corners: Array<[number, number]> = [
    [0, 0],
    [boardW, 0],
    [0, boardH],
    [boardW, boardH],
  ];

  for (const [bx, by] of corners) {
    // 2D オーバーレイ CSS 座標 -> 2D バッキングピクセル座標 -> 画面上の正規化位置 (0..1)
    const sx = (bx - cam.cx) * cam.zoom + cssW * 0.5;
    const sy = (by - cam.cy) * cam.zoom + cssH * 0.5;
    const overlayNormX = (sx * scaleX) / backingW;
    const overlayNormY = (sy * scaleY) / backingH;

    // WebGL シェーダー: fragCoord = norm * drawingBufferSize, cssPos = (fragCoord / drawingBufferSize) * u_resolution
    const webglNormX = sx / cssW;
    const webglNormY = sy / cssH;
    expect(overlayNormX).toBeCloseTo(webglNormX, 12);
    expect(overlayNormY).toBeCloseTo(webglNormY, 12);

    // 入力座標 (screenToBoard 逆変換) が元の盤面角に一致する
    const inputBx = (overlayNormX * cssW - cssW * 0.5) / cam.zoom + cam.cx;
    const inputBy = (overlayNormY * cssH - cssH * 0.5) / cam.zoom + cam.cy;
    expect(inputBx).toBeCloseTo(bx, 10);
    expect(inputBy).toBeCloseTo(by, 10);
  }
});

it('3本指から1本離したとき残りの2指でピンチ基準を取り直し、微小移動で跳ばず重複終了を無視する', () => {
  const renderer = { panBy: vi.fn(), zoomAt: vi.fn() };
  // A/B でピンチ開始
  const pointers = new Map([
    [1, { x: 0, y: 0 }],
    [2, { x: 100, y: 0 }],
  ]);
  let pinch = computePinchState(pointers);

  // C を離れた位置へ追加してから A を離す → B/C の組で基準を再初期化
  pointers.set(3, { x: 300, y: 200 });
  const endA = reconcilePinchOnPointerEnd(pointers, 1, pinch);
  expect(endA.hadPointer).toBe(true);
  pinch = endA.nextPinch!;
  expect(pinch.midX).toBeCloseTo(200);
  expect(pinch.midY).toBeCloseTo(100);

  // 重複終了（すでに削除済みの A）は無視し基準を変えない
  const dupA = reconcilePinchOnPointerEnd(pointers, 1, pinch);
  expect(dupA.hadPointer).toBe(false);
  expect(dupA.nextPinch).toBe(pinch);

  // B を 1px だけ動かしても中点移動は 0.5px に収まり跳ばない
  pointers.set(2, { x: 101, y: 0 });
  movePinch(renderer, pointers, pinch, 0.002);
  const [panDx, panDy] = renderer.panBy.mock.calls[0] as [number, number];
  expect(Math.abs(panDx)).toBeLessThanOrEqual(1);
  expect(Math.abs(panDy)).toBeLessThanOrEqual(1);

  // C を離して残り1本になったらピンチ解除（パン継続へ移行可能）
  const endC = reconcilePinchOnPointerEnd(pointers, 3, pinch);
  expect(endC.hadPointer).toBe(true);
  expect(endC.nextPinch).toBeNull();
  expect(pointers.size).toBe(1);
});
