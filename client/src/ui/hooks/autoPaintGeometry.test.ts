import { describe, expect, it } from 'vitest';
import {
  computeTransformedRect,
  hitTestRectHandle,
  TOUCH_RECT_HANDLE_THRESHOLD_PX,
} from './autoPaintGeometry';

describe('hitTestRectHandle', () => {
  const canvasRect = { left: 10, top: 20, width: 200, height: 100 };
  const cam = { cx: 10, cy: 10, zoom: 10 };
  // 矩形 (10,10)-(12,11) -> スクリーン座標は sx1=100, sx2=130, sy1=50, sy2=70（canvasRect 左上から）
  const rect = { x1: 10, y1: 10, x2: 12, y2: 11, color_id: 3 };

  it('4隅ハンドルの近くをクリックすると対応するハンドル種別を返す', () => {
    expect(hitTestRectHandle(rect, 10 + 130, 20 + 70, canvasRect, cam)).toBe('se');
    expect(hitTestRectHandle(rect, 10 + 100, 20 + 50, canvasRect, cam)).toBe('nw');
    expect(hitTestRectHandle(rect, 10 + 130, 20 + 50, canvasRect, cam)).toBe('ne');
    expect(hitTestRectHandle(rect, 10 + 100, 20 + 70, canvasRect, cam)).toBe('sw');
  });

  it('半径10px以内の誤差を許容し、範囲外では null を返す', () => {
    expect(hitTestRectHandle(rect, 10 + 130 + 6, 20 + 70 + 8, canvasRect, cam)).toBe('se');
    expect(hitTestRectHandle(rect, 10 + 130 + 7, 20 + 70 + 8, canvasRect, cam)).toBeNull();
    expect(hitTestRectHandle(rect, 10 + 115, 20 + 60, canvasRect, cam)).toBeNull();
  });

  it('1x1 矩形で極小ズームによりハンドルが重なるとき se が最優先になる', () => {
    const tiny = { x1: 10, y1: 10, x2: 10, y2: 10 };
    const tinyCam = { cx: 10, cy: 10, zoom: 2 };
    expect(hitTestRectHandle(tiny, 10 + 100, 20 + 50, canvasRect, tinyCam)).toBe('se');
  });

  it('タッチ用の広い閾値では最も近い隅ハンドルを返す', () => {
    // nw(100,50) から距離18px（マウス閾値10px外だがタッチ閾値22px内）、se(130,70) からは遠い
    expect(
      hitTestRectHandle(rect, 10 + 100 - 12, 20 + 50 - 13, canvasRect, cam)
    ).toBeNull();
    expect(
      hitTestRectHandle(
        rect,
        10 + 100 - 12,
        20 + 50 - 13,
        canvasRect,
        cam,
        TOUCH_RECT_HANDLE_THRESHOLD_PX
      )
    ).toBe('nw');
    // nw(100,50) と ne(130,50) の両方が半径22px圏内に入る位置では近い方の ne を返す
    expect(
      hitTestRectHandle(rect, 10 + 120, 20 + 50, canvasRect, cam, TOUCH_RECT_HANDLE_THRESHOLD_PX)
    ).toBe('ne');
  });
});

describe('computeTransformedRect', () => {
  const origRect = { x1: 8, y1: 5, x2: 5, y2: 7, color_id: 2 }; // 正規化後 (5,5)-(8,7), 幅3, 高さ2

  it('move モードで盤面境界内にクランプしながら平行移動する', () => {
    expect(
      computeTransformedRect(
        { mode: 'move', startX: 6, startY: 6, origRect },
        10,
        9,
        20
      )
    ).toEqual({ x1: 9, y1: 8, x2: 12, y2: 10, color_id: 2 });

    expect(
      computeTransformedRect(
        { mode: 'move', startX: 6, startY: 6, origRect },
        -20,
        50,
        20
      )
    ).toEqual({ x1: 0, y1: 17, x2: 3, y2: 19, color_id: 2 });

    // 非正方形盤面 (1000×500) の下端へ移動しても y2 が 499 を超えない
    expect(
      computeTransformedRect(
        {
          mode: 'move',
          startX: 100,
          startY: 455,
          origRect: { x1: 100, y1: 450, x2: 110, y2: 470, color_id: 2 },
        },
        100,
        499,
        1000,
        500
      )
    ).toEqual({ x1: 100, y1: 479, x2: 110, y2: 499, color_id: 2 });
  });

  it('リサイズモードで対角頂点をアンカーにし、反転ドラッグも正規化する', () => {
    // nw をドラッグするとアンカーは右下 (8,7)
    expect(
      computeTransformedRect(
        { mode: 'nw', startX: 5, startY: 5, origRect },
        12,
        10,
        20
      )
    ).toEqual({ x1: 8, y1: 7, x2: 12, y2: 10, color_id: 2 });

    // ne をドラッグするとアンカーは左下 (5,7)
    expect(
      computeTransformedRect(
        { mode: 'ne', startX: 8, startY: 5, origRect },
        9,
        2,
        20
      )
    ).toEqual({ x1: 5, y1: 2, x2: 9, y2: 7, color_id: 2 });
  });

  it('外縁ハンドル基準の押下でも移動していない軸は伸びず、反転と盤端制限を維持する', () => {
    const rect = { x1: 5, y1: 5, x2: 8, y2: 7, color_id: 2 };
    // se ハンドル外縁 (x2+1=9, y2+1=8) で押下し、X 軸だけ +2 移動 → Y は 7 のまま
    expect(
      computeTransformedRect({ mode: 'se', startX: 9, startY: 8, origRect: rect }, 11, 8, 20, 15)
    ).toEqual({ x1: 5, y1: 5, x2: 10, y2: 7, color_id: 2 });
    // nw ハンドル外縁の1マス外 (4,4) で押下し、Y 軸だけ -2 移動 → X は 5 のまま
    expect(
      computeTransformedRect({ mode: 'nw', startX: 4, startY: 4, origRect: rect }, 4, 2, 20, 15)
    ).toEqual({ x1: 5, y1: 3, x2: 8, y2: 7, color_id: 2 });
    // ne ハンドル外縁 (9,5) で押下し、X 軸だけ反転ドラッグ (-6) → Y は 5..7 のまま
    expect(
      computeTransformedRect({ mode: 'ne', startX: 9, startY: 5, origRect: rect }, 3, 5, 20, 15)
    ).toEqual({ x1: 2, y1: 5, x2: 5, y2: 7, color_id: 2 });
    // sw ハンドル外縁 (5,8) で押下し、盤端超えまで移動 → [0, bw-1] × [0, bh-1] にクランプ
    expect(
      computeTransformedRect({ mode: 'sw', startX: 5, startY: 8, origRect: rect }, -10, 30, 20, 15)
    ).toEqual({ x1: 0, y1: 5, x2: 8, y2: 14, color_id: 2 });
  });

  it('右下・右上・左下・左上の外枠ハンドルから横/縦だけドラッグしても他軸が1マスずれず、逆向きと盤面端も正しく扱う', () => {
    const rect = { x1: 5, y1: 5, x2: 8, y2: 7, color_id: 2 };

    // se 外枠 (9, 8) から横方向だけ +2 移動 → y2 は 7 のまま維持される
    expect(
      computeTransformedRect({ mode: 'se', startX: 9, startY: 8, origRect: rect }, 11, 8, 20)
    ).toEqual({ x1: 5, y1: 5, x2: 10, y2: 7, color_id: 2 });

    // se 外枠 (9, 8) から縦方向だけ -1 移動 → x2 は 8 のまま維持される
    expect(
      computeTransformedRect({ mode: 'se', startX: 9, startY: 8, origRect: rect }, 9, 7, 20)
    ).toEqual({ x1: 5, y1: 5, x2: 8, y2: 6, color_id: 2 });

    // ne 外枠 (9, 5) から横方向だけ +1 移動 → y1 は 5 のまま
    expect(
      computeTransformedRect({ mode: 'ne', startX: 9, startY: 5, origRect: rect }, 10, 5, 20)
    ).toEqual({ x1: 5, y1: 5, x2: 9, y2: 7, color_id: 2 });

    // sw 外枠 (5, 8) から縦方向だけ +2 移動 → x1 は 5 のまま
    expect(
      computeTransformedRect({ mode: 'sw', startX: 5, startY: 8, origRect: rect }, 5, 10, 20)
    ).toEqual({ x1: 5, y1: 5, x2: 8, y2: 9, color_id: 2 });

    // nw 外枠 (5, 5) から横方向だけ -2 移動 → y1 は 5 のまま
    expect(
      computeTransformedRect({ mode: 'nw', startX: 5, startY: 5, origRect: rect }, 3, 5, 20)
    ).toEqual({ x1: 3, y1: 5, x2: 8, y2: 7, color_id: 2 });

    // se 外枠 (9, 8) からアンカー (5, 5) を越えて逆向きへドラッグ
    expect(
      computeTransformedRect({ mode: 'se', startX: 9, startY: 8, origRect: rect }, 4, 4, 20)
    ).toEqual({ x1: 3, y1: 3, x2: 5, y2: 5, color_id: 2 });

    // 盤面右端・下端 (17,17)-(19,19) の se 外枠 (20, 20) から縮小・超過クランプ
    const edgeRect = { x1: 17, y1: 17, x2: 19, y2: 19, color_id: 2 };
    expect(
      computeTransformedRect({ mode: 'se', startX: 20, startY: 20, origRect: edgeRect }, 19, 20, 20)
    ).toEqual({ x1: 17, y1: 17, x2: 18, y2: 19, color_id: 2 });
    expect(
      computeTransformedRect({ mode: 'se', startX: 20, startY: 20, origRect: edgeRect }, 25, 25, 20)
    ).toEqual({ x1: 17, y1: 17, x2: 19, y2: 19, color_id: 2 });
  });
});
