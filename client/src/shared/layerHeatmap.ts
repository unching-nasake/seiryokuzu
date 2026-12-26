import { CameraState } from '../renderer/glRenderer';
import { CELL_BYTES, GPU_SEA_FACTION_ID } from './protocol';

export type HeatmapRgb = readonly [number, number, number];

/** 開発度1・重ね塗り1層（初期状態）で共通利用する灰色 RGB */
export const HEATMAP_GRAY_RGB: HeatmapRgb = [0.42, 0.48, 0.58];

/** 重ね塗り層数ヒートマップの2層以上の補間色ストップ（緑 → 黄 → 橙 → 赤紫） */
export const LAYER_HEATMAP_STOPS = {
  low: [0.2, 0.72, 0.48] as HeatmapRgb,
  midLow: [0.96, 0.84, 0.2] as HeatmapRgb,
  midHigh: [0.96, 0.4, 0.12] as HeatmapRgb,
  high: [0.9, 0.08, 0.36] as HeatmapRgb,
} as const;

/** 開発度ヒートマップの離散色定義（1=灰, 2=水色, 3=緑, 4=黄, 5以上=赤橙） */
export const DEV_HEATMAP_COLORS = {
  1: HEATMAP_GRAY_RGB,
  2: [0.18, 0.68, 0.96] as HeatmapRgb,
  3: [0.22, 0.78, 0.46] as HeatmapRgb,
  4: [0.98, 0.8, 0.18] as HeatmapRgb,
  5: [0.98, 0.32, 0.16] as HeatmapRgb,
} as const;

export interface HeatmapLegendItem {
  label: string;
  color: string;
}

function clamp01(v: number): number {
  return Math.max(0, Math.min(1, v));
}

function mixRgb(a: HeatmapRgb, b: HeatmapRgb, t: number): [number, number, number] {
  return [
    a[0] + (b[0] - a[0]) * t,
    a[1] + (b[1] - a[1]) * t,
    a[2] + (b[2] - a[2]) * t,
  ];
}

/** 0..1 RGB 配列を #rrggbb 形式へ変換する */
export function heatmapRgbToHex(rgb: HeatmapRgb): string {
  const toByte = (c: number) => Math.round(clamp01(c) * 255).toString(16).padStart(2, '0');
  return `#${toByte(rgb[0])}${toByte(rgb[1])}${toByte(rgb[2])}`;
}

/** シェーダーの layerHeatmap と同一式で重ね塗り層数の RGB 色 (0..1) を計算する */
export function evaluateLayerHeatmapRgb(layers: number, maxLayers: number): [number, number, number] {
  if (layers <= 1) {
    return [HEATMAP_GRAY_RGB[0], HEATMAP_GRAY_RGB[1], HEATMAP_GRAY_RGB[2]];
  }
  const effectiveCap = Math.max(1, Math.min(15, Math.floor(maxLayers)));
  const t = clamp01((layers - 1) / Math.max(1, effectiveCap - 1));
  if (t < 0.33) {
    return mixRgb(LAYER_HEATMAP_STOPS.low, LAYER_HEATMAP_STOPS.midLow, t / 0.33);
  }
  if (t < 0.66) {
    return mixRgb(LAYER_HEATMAP_STOPS.midLow, LAYER_HEATMAP_STOPS.midHigh, (t - 0.33) / 0.33);
  }
  return mixRgb(LAYER_HEATMAP_STOPS.midHigh, LAYER_HEATMAP_STOPS.high, (t - 0.66) / 0.34);
}

/** シェーダーの devHeatmap と同一式で開発度の RGB 色 (0..1) を計算する */
export function evaluateDevHeatmapRgb(dev: number): [number, number, number] {
  if (dev <= 1) return [DEV_HEATMAP_COLORS[1][0], DEV_HEATMAP_COLORS[1][1], DEV_HEATMAP_COLORS[1][2]];
  if (dev === 2) return [DEV_HEATMAP_COLORS[2][0], DEV_HEATMAP_COLORS[2][1], DEV_HEATMAP_COLORS[2][2]];
  if (dev === 3) return [DEV_HEATMAP_COLORS[3][0], DEV_HEATMAP_COLORS[3][1], DEV_HEATMAP_COLORS[3][2]];
  if (dev === 4) return [DEV_HEATMAP_COLORS[4][0], DEV_HEATMAP_COLORS[4][1], DEV_HEATMAP_COLORS[4][2]];
  return [DEV_HEATMAP_COLORS[5][0], DEV_HEATMAP_COLORS[5][1], DEV_HEATMAP_COLORS[5][2]];
}

/** 重ね塗り層数ヒートマップの凡例項目を最大層数に応じて返す */
export function getLayerHeatmapLegendItems(maxLayers: number): HeatmapLegendItem[] {
  const cap = Math.max(1, Math.floor(maxLayers));
  if (cap <= 1) {
    return [{ label: '1層', color: heatmapRgbToHex(HEATMAP_GRAY_RGB) }];
  }
  if (cap === 2) {
    return [
      { label: '1層', color: heatmapRgbToHex(HEATMAP_GRAY_RGB) },
      { label: '2層', color: heatmapRgbToHex(evaluateLayerHeatmapRgb(2, 2)) },
    ];
  }
  const effectiveCap = Math.min(15, cap);
  if (effectiveCap === 3) {
    return [
      { label: '1層', color: heatmapRgbToHex(HEATMAP_GRAY_RGB) },
      { label: '2層', color: heatmapRgbToHex(evaluateLayerHeatmapRgb(2, cap)) },
      { label: '最大層', color: heatmapRgbToHex(evaluateLayerHeatmapRgb(effectiveCap, cap)) },
    ];
  }
  const midLayer = Math.round((2 + effectiveCap) / 2);
  return [
    { label: '1層', color: heatmapRgbToHex(HEATMAP_GRAY_RGB) },
    { label: '2層', color: heatmapRgbToHex(evaluateLayerHeatmapRgb(2, cap)) },
    { label: '中間', color: heatmapRgbToHex(evaluateLayerHeatmapRgb(midLayer, cap)) },
    { label: '最大層', color: heatmapRgbToHex(evaluateLayerHeatmapRgb(effectiveCap, cap)) },
  ];
}

/** 開発度ヒートマップの凡例項目を返す */
export function getDevHeatmapLegendItems(cap = 5): HeatmapLegendItem[] {
  return [1, 2, 3, 4, 5].slice(0, Math.max(1, Math.min(5, cap))).map((dev) => ({
    label: String(dev),
    color: heatmapRgbToHex(evaluateDevHeatmapRgb(dev)),
  }));
}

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
