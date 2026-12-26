import { rasterizeLine } from '../../../shared/autoPaint';

/** セル中心を結ぶ線分を盤面の外周で切り、盤外の距離に比例する走査を避ける。 */
export function strokeSegment(x: number, y: number, endX: number, endY: number, w: number, h: number) {
  const dx = endX - x;
  const dy = endY - y;
  if (!Number.isFinite(dx) || !Number.isFinite(dy) || w <= 0 || h <= 0) return [];
  if (x >= 0 && x < w && y >= 0 && y < h && endX >= 0 && endX < w && endY >= 0 && endY < h) {
    return rasterizeLine(x, y, endX, endY);
  }
  let enter = 0;
  let exit = 1;
  function clipAxis(start: number, delta: number, size: number) {
    if (delta === 0) return start >= 0 && start < size;
    const a = (-0.5 - start) / delta;
    const b = (size - 0.5 - start) / delta;
    enter = Math.max(enter, Math.min(a, b));
    exit = Math.min(exit, Math.max(a, b));
    return enter < exit;
  }
  if (!clipAxis(x, dx, w) || !clipAxis(y, dy, h)) return [];
  const cell = (value: number, size: number) => Math.max(0, Math.min(size - 1, Math.round(value)));
  return rasterizeLine(
    cell(x + enter * dx, w), cell(y + enter * dy, h),
    cell(x + exit * dx, w), cell(y + exit * dy, h)
  );
}
