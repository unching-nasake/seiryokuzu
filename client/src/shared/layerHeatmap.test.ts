import { describe, expect, it, vi } from 'vitest';
import {
  collectLayerHeatmapCells,
  drawLayerHeatmapValuesFromRaw,
  LAYER_HEATMAP_VALUE_MIN_ZOOM,
} from './layerHeatmap';
import { CELL_BYTES, GPU_SEA_FACTION_ID } from './protocol';

function createRawBoard(boardSize: number): Uint8Array {
  return new Uint8Array(boardSize * boardSize * CELL_BYTES);
}

function setCell(
  raw: Uint8Array,
  boardSize: number,
  x: number,
  y: number,
  terrain: number,
  fid: number,
  layers: number
): void {
  const off = (y * boardSize + x) * CELL_BYTES;
  raw[off] = terrain;
  raw[off + 2] = layers;
  raw[off + 4] = fid & 0xff;
  raw[off + 5] = (fid >> 8) & 0xff;
}

describe('layerHeatmap', () => {
  it('可視範囲の陸地・勢力所有・層数1以上のセルのみ収集し、16層以上の実層数も保持する', () => {
    const size = 8;
    const raw = createRawBoard(size);
    setCell(raw, size, 4, 4, 1, 3, 2);
    setCell(raw, size, 4, 5, 1, 3, 24);
    // 除外対象: 海、無所属、0層、海センチネル
    setCell(raw, size, 3, 4, 0, 3, 5);
    setCell(raw, size, 5, 4, 1, 0, 5);
    setCell(raw, size, 4, 3, 1, 3, 0);
    setCell(raw, size, 3, 3, 1, GPU_SEA_FACTION_ID, 4);

    const cells = collectLayerHeatmapCells(
      raw,
      size,
      { cx: 4, cy: 4, zoom: LAYER_HEATMAP_VALUE_MIN_ZOOM + 5 },
      100,
      100
    );

    expect(cells).toEqual([
      { x: 4, y: 4, layers: 2 },
      { x: 4, y: 5, layers: 24 },
    ]);
  });

  it('drawLayerHeatmapValuesFromRaw が非SAB生データから層数数字を描画する', () => {
    const size = 4;
    const raw = createRawBoard(size);
    setCell(raw, size, 1, 1, 1, 2, 1);
    setCell(raw, size, 2, 1, 1, 2, 18);

    const strokeText = vi.fn();
    const fillText = vi.fn();
    const ctx = {
      textAlign: '',
      textBaseline: '',
      lineJoin: '',
      font: '',
      lineWidth: 0,
      strokeStyle: '',
      fillStyle: '',
      strokeText,
      fillText,
    } as unknown as CanvasRenderingContext2D;

    drawLayerHeatmapValuesFromRaw(ctx, { cx: 1.5, cy: 1.5, zoom: 20 }, 120, 120, raw, size);

    expect(strokeText).toHaveBeenCalledTimes(2);
    expect(fillText).toHaveBeenCalledTimes(2);
    expect(fillText.mock.calls.map((c) => c[0])).toEqual(['1', '18']);
  });

  it('長方形盤面 (12x6) で右端セルの層数を正しく収集する', () => {
    const bw = 12;
    const bh = 6;
    const raw = new Uint8Array(bw * bh * CELL_BYTES);
    setCell(raw, bw, 11, 5, 1, 4, 7);
    const cells = collectLayerHeatmapCells(
      raw,
      bw,
      { cx: 10, cy: 4, zoom: 20 },
      200,
      200,
      bh
    );
    expect(cells).toEqual([{ x: 11, y: 5, layers: 7 }]);
  });
});
