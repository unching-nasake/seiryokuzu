import { AutoPaintRectHandle } from '../../shared/autoPaint';
import { AutoPaintRect } from '../../shared/protocol';

export interface CanvasBoundsLike {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface CameraLike {
  cx: number;
  cy: number;
  zoom: number;
}

export interface AutoPaintRectTransformInput {
  mode: 'move' | AutoPaintRectHandle;
  startX: number;
  startY: number;
  origRect: AutoPaintRect;
}

export const MOUSE_RECT_HANDLE_THRESHOLD_PX = 10;
export const TOUCH_RECT_HANDLE_THRESHOLD_PX = 22;

/**
 * 選択中の自動塗り矩形の4隅リサイズハンドルをスクリーン座標でヒットテストする
 */
export function hitTestRectHandle(
  rectData: AutoPaintRect,
  clientX: number,
  clientY: number,
  canvasRect: CanvasBoundsLike,
  cam: CameraLike,
  thresholdPx = MOUSE_RECT_HANDLE_THRESHOLD_PX
): AutoPaintRectHandle | null {
  const x1 = Math.min(rectData.x1, rectData.x2);
  const x2 = Math.max(rectData.x1, rectData.x2);
  const y1 = Math.min(rectData.y1, rectData.y2);
  const y2 = Math.max(rectData.y1, rectData.y2);
  const px = clientX - canvasRect.left;
  const py = clientY - canvasRect.top;
  const sx1 = (x1 - cam.cx) * cam.zoom + canvasRect.width * 0.5;
  const sx2 = (x2 + 1 - cam.cx) * cam.zoom + canvasRect.width * 0.5;
  const sy1 = (y1 - cam.cy) * cam.zoom + canvasRect.height * 0.5;
  const sy2 = (y2 + 1 - cam.cy) * cam.zoom + canvasRect.height * 0.5;
  const handles: Array<{ kind: AutoPaintRectHandle; hx: number; hy: number }> = [
    { kind: 'se', hx: sx2, hy: sy2 },
    { kind: 'nw', hx: sx1, hy: sy1 },
    { kind: 'ne', hx: sx2, hy: sy1 },
    { kind: 'sw', hx: sx1, hy: sy2 },
  ];
  // 極小表示で4隅が互いに重なり合う場合は se 優先の固定順、それ以外は最近接ハンドルを選ぶ
  const compactRect = sx2 - sx1 < thresholdPx && sy2 - sy1 < thresholdPx;
  let bestKind: AutoPaintRectHandle | null = null;
  let bestDist = Infinity;
  for (const h of handles) {
    const d = Math.hypot(px - h.hx, py - h.hy);
    if (d <= thresholdPx) {
      if (compactRect) return h.kind;
      if (d < bestDist) {
        bestDist = d;
        bestKind = h.kind;
      }
    }
  }
  return bestKind;
}

/**
 * 矩形の移動・コーナーリサイズ後の正規化座標を計算する
 */
export function computeTransformedRect(
  tr: AutoPaintRectTransformInput,
  curBx: number,
  curBy: number,
  boardWidth: number,
  boardHeight = boardWidth
): AutoPaintRect {
  const ox1 = Math.min(tr.origRect.x1, tr.origRect.x2);
  const ox2 = Math.max(tr.origRect.x1, tr.origRect.x2);
  const oy1 = Math.min(tr.origRect.y1, tr.origRect.y2);
  const oy2 = Math.max(tr.origRect.y1, tr.origRect.y2);
  if (tr.mode === 'move') {
    const w = ox2 - ox1;
    const h = oy2 - oy1;
    const dx = curBx - tr.startX;
    const dy = curBy - tr.startY;
    const nx1 = Math.max(0, Math.min(boardWidth - 1 - w, ox1 + dx));
    const ny1 = Math.max(0, Math.min(boardHeight - 1 - h, oy1 + dy));
    return {
      ...tr.origRect,
      x1: nx1,
      y1: ny1,
      x2: nx1 + w,
      y2: ny1 + h,
    };
  }
  const origCornerX = tr.mode === 'nw' || tr.mode === 'sw' ? ox1 : ox2;
  const origCornerY = tr.mode === 'nw' || tr.mode === 'ne' ? oy1 : oy2;
  const ax = tr.mode === 'nw' || tr.mode === 'sw' ? ox2 : ox1;
  const ay = tr.mode === 'nw' || tr.mode === 'ne' ? oy2 : oy1;
  const dx = curBx - tr.startX;
  const dy = curBy - tr.startY;
  const movedX = Math.max(0, Math.min(boardWidth - 1, origCornerX + dx));
  const movedY = Math.max(0, Math.min(boardHeight - 1, origCornerY + dy));
  return {
    ...tr.origRect,
    x1: Math.min(ax, movedX),
    y1: Math.min(ay, movedY),
    x2: Math.max(ax, movedX),
    y2: Math.max(ay, movedY),
  };
}
