export type UploadRect = { minX: number; minY: number; maxX: number; maxY: number };

function area(r: UploadRect) {
  return (r.maxX - r.minX + 1) * (r.maxY - r.minY + 1);
}

// 1回の転送削減と引き換えに許す余分なバイト数。行・列の順に隣接候補だけを比較する。
const CALL_BYTES = 160;
export function planUploads(input: readonly UploadRect[], width: number, height: number, stride: number) {
  let rects = input.slice();
  for (const horizontal of [true, false]) {
    if (rects.length < 2) break;
    rects.sort(horizontal
      ? (a, b) => a.minY - b.minY || a.minX - b.minX
      : (a, b) => a.minX - b.minX || a.minY - b.minY);
    const merged: UploadRect[] = [];
    for (const r of rects) {
      const prev = merged[merged.length - 1];
      if (prev) {
        const box = {
          minX: Math.min(prev.minX, r.minX), minY: Math.min(prev.minY, r.minY),
          maxX: Math.max(prev.maxX, r.maxX), maxY: Math.max(prev.maxY, r.maxY),
        };
        if ((area(box) - area(prev) - area(r)) * stride <= CALL_BYTES) {
          merged[merged.length - 1] = box;
          continue;
        }
      }
      merged.push(r);
    }
    rects = merged;
  }
  const cost = rects.reduce((sum, r) => sum + area(r) * stride + CALL_BYTES, 0);
  // 全幅の連続コピーでは行単位の詰め直しが不要。
  if (cost >= width * height * stride * 0.75 + CALL_BYTES) {
    return [{ minX: 0, minY: 0, maxX: width - 1, maxY: height - 1 }];
  }
  return rects;
}
