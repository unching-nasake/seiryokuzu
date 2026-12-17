export interface PinchState {
  /** 最後にズームを適用した時点の2指間距離 */
  dist: number;
  midX: number;
  midY: number;
}

/** 2本以上のポインタ座標からピンチ基準（距離・中点）を算出する */
export function computePinchState(pointers: Map<number, { x: number; y: number }>): PinchState {
  const pts = Array.from(pointers.values());
  return {
    dist: Math.max(1, Math.hypot(pts[1].x - pts[0].x, pts[1].y - pts[0].y)),
    midX: (pts[0].x + pts[1].x) * 0.5,
    midY: (pts[0].y + pts[1].y) * 0.5,
  };
}

export function movePinch(
  renderer: { panBy(x: number, y: number): void; zoomAt(x: number, y: number, factor: number): void },
  pointers: Map<number, { x: number; y: number }>,
  prev: PinchState | null,
  threshold = 0
): PinchState {
  const next = computePinchState(pointers);
  if (!prev) return next;
  renderer.panBy(next.midX - prev.midX, next.midY - prev.midY);
  const factor = next.dist / prev.dist;
  if (Number.isFinite(factor) && factor > 0 && Math.abs(factor - 1) > threshold) {
    renderer.zoomAt(next.midX, next.midY, factor);
    return next;
  }
  // 閾値未満の微小ズームは捨てずに基準距離を維持し、後続イベントの移動を累積する
  return {
    dist: prev.dist,
    midX: next.midX,
    midY: next.midY,
  };
}

/** 2D オーバーレイの物理解像度サイズを WebGL キャンバスと同じ丸め規則で算出する */
export function computeOverlayBackingSize(
  cssW: number,
  cssH: number,
  dpr: number
): { width: number; height: number } {
  return {
    width: Math.max(1, Math.floor(cssW * dpr)),
    height: Math.max(1, Math.floor(cssH * dpr)),
  };
}

export function prepareOverlay(
  canvas: HTMLCanvasElement,
  previous: CanvasRenderingContext2D | null,
  dpr: number,
  cssW: number,
  cssH: number
) {
  const ctx = previous?.canvas === canvas ? previous : canvas.getContext('2d');
  if (ctx) {
    const safeCssW = Math.max(1, cssW);
    const safeCssH = Math.max(1, cssH);
    const scaleX = canvas.width > 0 ? canvas.width / safeCssW : dpr;
    const scaleY = canvas.height > 0 ? canvas.height / safeCssH : dpr;
    ctx.setTransform(scaleX, 0, 0, scaleY, 0, 0);
    ctx.clearRect(0, 0, safeCssW, safeCssH);
  }
  return ctx;
}
