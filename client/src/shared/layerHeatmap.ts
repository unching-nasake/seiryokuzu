import { CameraState } from '../renderer/glRenderer';
import { CELL_BYTES, GPU_SEA_FACTION_ID } from './protocol';

/** 重ね塗り層数の数値を各セル上に描画し始める最小ズーム倍率 (px/cell) */
export const LAYER_HEATMAP_VALUE_MIN_ZOOM = 15;

export interface LayerHeatmapCell {
  x: number;
  y: number;
  layers: number;
}

/** 8B生セル配列から可視範囲の重ね塗り層数セルを収集する（16層以上の実値もそのまま取得） */
export function collectLayerHeatmapCells(
  rawCells: Uint8Array,
  boardWidth: number,
  cam: CameraState,
  cssW: number,
  cssH: number,
  boardHeight: number = boardWidth
): LayerHeatmapCell[] {
  if (
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    rawCells.byteLength < boardWidth * boardHeight * CELL_BYTES
  ) {
    return [];
  }
  const halfW = (cssW * 0.5) / cam.zoom;
  const halfH = (cssH * 0.5) / cam.zoom;
  const minX = Math.max(0, Math.floor(cam.cx - halfW));
  const maxX = Math.min(boardWidth - 1, Math.floor(cam.cx + halfW));
  const minY = Math.max(0, Math.floor(cam.cy - halfH));
  const maxY = Math.min(boardHeight - 1, Math.floor(cam.cy + halfH));

  const cells: LayerHeatmapCell[] = [];
  for (let cy = minY; cy <= maxY; cy++) {
    const rowBase = cy * boardWidth;
    for (let cx = minX; cx <= maxX; cx++) {
      const off = (rowBase + cx) * CELL_BYTES;
      if ((rawCells[off] & 1) === 0) continue;
      const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
      if (fid === 0 || fid === GPU_SEA_FACTION_ID) continue;
      const layers = rawCells[off + 2];
      if (layers === 0) continue;
      cells.push({ x: cx, y: cy, layers });
    }
  }
  return cells;
}

/** 収集済みの重ね塗り層数セル一覧を 2D Canvas へ描画する */
export function renderLayerHeatmapCells(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  cells: readonly LayerHeatmapCell[],
  hiddenKeys?: ReadonlySet<number>,
  boardWidth?: number
): void {
  if (cells.length === 0) return;

  const fontSize = Math.max(8, Math.min(20, Math.floor(cam.zoom * 0.46)));
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.lineJoin = 'round';
  ctx.font = `700 ${fontSize}px ui-monospace, "SFMono-Regular", Menlo, Consolas, monospace`;
  ctx.lineWidth = Math.max(2, fontSize * 0.24);
  ctx.strokeStyle = 'rgba(9, 14, 26, 0.85)';

  for (let i = 0; i < cells.length; i++) {
    const cell = cells[i];
    if (hiddenKeys && boardWidth !== undefined && hiddenKeys.has(cell.y * boardWidth + cell.x)) {
      continue;
    }
    const screenX = (cell.x + 0.5 - cam.cx) * cam.zoom + cssW * 0.5;
    const screenY = (cell.y + 0.5 - cam.cy) * cam.zoom + cssH * 0.5;
    const text = String(cell.layers);
    ctx.fillStyle = cell.layers >= 2 ? '#ffffff' : 'rgba(255, 255, 255, 0.78)';
    ctx.strokeText(text, screenX, screenY);
    ctx.fillText(text, screenX, screenY);
  }
}

/** 非SAB生セル配列から可視範囲の重ね塗り層数数字を直接描画する */
export function drawLayerHeatmapValuesFromRaw(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  rawCells: Uint8Array,
  boardWidth: number,
  boardHeight: number = boardWidth
): void {
  const cells = collectLayerHeatmapCells(rawCells, boardWidth, cam, cssW, cssH, boardHeight);
  renderLayerHeatmapCells(ctx, cam, cssW, cssH, cells);
}

export interface DevHeatmapCell {
  x: number;
  y: number;
  dev: number;
}

/** 可視範囲の開発度セルを収集する */
export function collectDevHeatmapCells(
  rawCells: Uint8Array,
  devCells: Uint8Array | undefined,
  boardWidth: number,
  cam: CameraState,
  cssW: number,
  cssH: number,
  boardHeight: number = boardWidth
): DevHeatmapCell[] {
  if (
    !devCells ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    rawCells.byteLength < boardWidth * boardHeight * CELL_BYTES ||
    devCells.byteLength < boardWidth * boardHeight
  ) {
    return [];
  }
  const halfW = (cssW * 0.5) / cam.zoom;
  const halfH = (cssH * 0.5) / cam.zoom;
  const minX = Math.max(0, Math.floor(cam.cx - halfW));
  const maxX = Math.min(boardWidth - 1, Math.floor(cam.cx + halfW));
  const minY = Math.max(0, Math.floor(cam.cy - halfH));
  const maxY = Math.min(boardHeight - 1, Math.floor(cam.cy + halfH));

  const cells: DevHeatmapCell[] = [];
  for (let cy = minY; cy <= maxY; cy++) {
    const rowBase = cy * boardWidth;
    for (let cx = minX; cx <= maxX; cx++) {
      const idx = rowBase + cx;
      const off = idx * CELL_BYTES;
      if ((rawCells[off] & 1) === 0) continue;
      const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
      if (fid === 0 || fid === GPU_SEA_FACTION_ID) continue;
      // 領有マスの開発度は仕様上1以上。未受信・遅延時の0も初期値1として扱う
      cells.push({ x: cx, y: cy, dev: Math.max(1, devCells[idx]) });
    }
  }
  return cells;
}

/** 収集済みの開発度セル一覧を 2D Canvas へ描画する */
export function renderDevHeatmapCells(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  cells: readonly DevHeatmapCell[],
  hiddenKeys?: ReadonlySet<number>,
  boardWidth?: number
): void {
  if (cells.length === 0) return;

  const fontSize = Math.max(8, Math.min(20, Math.floor(cam.zoom * 0.44)));
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.lineJoin = 'round';
  ctx.font = `700 ${fontSize}px ui-monospace, "SFMono-Regular", Menlo, Consolas, monospace`;
  ctx.lineWidth = Math.max(2, fontSize * 0.24);
  ctx.strokeStyle = 'rgba(9, 14, 26, 0.85)';

  for (let i = 0; i < cells.length; i++) {
    const cell = cells[i];
    if (hiddenKeys && boardWidth !== undefined && hiddenKeys.has(cell.y * boardWidth + cell.x)) {
      continue;
    }
    const screenX = (cell.x + 0.5 - cam.cx) * cam.zoom + cssW * 0.5;
    const screenY = (cell.y + 0.5 - cam.cy) * cam.zoom + cssH * 0.5;
    const text = String(cell.dev);
    ctx.fillStyle = cell.dev > 0 ? '#ffffff' : 'rgba(255, 255, 255, 0.58)';
    ctx.strokeText(text, screenX, screenY);
    ctx.fillText(text, screenX, screenY);
  }
}
