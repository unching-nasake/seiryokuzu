import { level, type MapFx } from './mapEffects';
import { drawMapEffects } from './drawMapEffects';
import { computeOverlayBackingSize, prepareOverlay } from '../shared/boardViewport';
import { CameraState } from '../renderer/glRenderer';
import {
  AutoPaintRectHandle,
  calcProjectedTransformedRectsArea,
  calcProjectedUpsertRectsArea,
  countOwnedCellsInRect,
  MAX_AUTO_PAINT_TOTAL_CELLS,
} from '../shared/autoPaint';
import { placeFactionLabels, drawPlacedLabels } from '../shared/factionLabels';
import { renderProtectorateLines2d, renderTimelapseWarLines2d } from '../shared/timelapseWarLines';
import {
  collectDevHeatmapCells,
  collectLayerHeatmapCells,
  drawLayerHeatmapValuesFromRaw,
  LAYER_HEATMAP_VALUE_MIN_ZOOM,
  renderDevHeatmapCells,
  renderLayerHeatmapCells,
} from '../shared/layerHeatmap';
import { compressCellKeysToSpans } from '../shared/cession';
import type { EncirclementActiveMap, EncirclementTicksMap } from '../shared/encirclement';
import { cellKey, clampRectToBoard, MultiSelectCell, MultiSelectPlan } from '../shared/multiPaint';
import {
  drawOngoingSiegeOverlay,
  drawSiegeFx,
  getCachedActiveSiegeClusters,
  getCachedSiegeClusters,
  resolveVisibleOngoingSiege,
  SiegeClusterVisibilityCache,
  SiegeFxItem,
} from './siegeEffects';
import {
  ActionMode,
  AutoPaintDraft,
  AutoPaintTargets,
  CELL_BYTES,
  CessionSpan,
  FactionClusterAnchor,
  FactionDisplay,
  normalizeAutoPaintTargets,
  OverlayMode,
  PALETTE_HEX,
  TimelapseFactionMeta,
  TimelapseWarSnapshotEntry,
  UserProfile,
} from '../shared/protocol';
import {
  sabLoadSeq,
  sabTrySnapshotReadWithSeq,
  SharedBoardBuffers,
} from '../shared/sab';
import { resolveTimelapseFactionName } from '../shared/timelapse';
type CachedPlanOverlayLookup = {
  execByKey: Map<
    number,
    { kind: string; needsWar: boolean; order: number; actionCount: number; supportOwner?: number }
  >;
  satisfiedKeys: Set<number>;
  skipKeys: Set<number>;
};

const EMPTY_PLAN_LOOKUP: CachedPlanOverlayLookup = {
  execByKey: new Map(),
  satisfiedKeys: new Set(),
  skipKeys: new Set(),
};

const planOverlayLookupCache = new WeakMap<MultiSelectPlan, CachedPlanOverlayLookup>();
const spansByRowCache = new WeakMap<
  ReadonlyArray<CessionSpan>,
  Map<number, Array<[number, number]>>
>();

function getPlanOverlayLookup(plan: MultiSelectPlan | null | undefined): CachedPlanOverlayLookup {
  if (!plan) return EMPTY_PLAN_LOOKUP;
  let cached = planOverlayLookupCache.get(plan);
  if (!cached) {
    const execByKey = new Map<
      number,
      { kind: string; needsWar: boolean; order: number; actionCount: number; supportOwner?: number }
    >();
    const satisfiedKeys = new Set<number>();
    const skipKeys = new Set<number>();
    for (const item of plan.executable) {
      execByKey.set(item.key, {
        kind: item.kind,
        needsWar: item.needsWarConfirm,
        order: item.order,
        actionCount: item.actionCount ?? 1,
        ...(typeof item.supportOwner === 'number' && item.supportOwner > 0
          ? { supportOwner: item.supportOwner }
          : {}),
      });
    }
    for (const sat of plan.alreadySatisfied ?? []) {
      if (sat.key >= 0) satisfiedKeys.add(sat.key);
    }
    for (const sk of plan.skipped) {
      if (sk.key >= 0) skipKeys.add(sk.key);
    }
    cached = { execByKey, satisfiedKeys, skipKeys };
    planOverlayLookupCache.set(plan, cached);
  }
  return cached;
}

function getSortedSpansByRow(
  spans: ReadonlyArray<CessionSpan>
): Map<number, Array<[number, number]>> {
  let byRow = spansByRowCache.get(spans);
  if (!byRow) {
    byRow = new Map<number, Array<[number, number]>>();
    for (const [y, rawX1, rawX2] of spans) {
      const x1 = Math.min(rawX1, rawX2);
      const x2 = Math.max(rawX1, rawX2);
      let list = byRow.get(y);
      if (!list) {
        list = [];
        byRow.set(y, list);
      }
      list.push([x1, x2]);
    }
    for (const list of byRow.values()) {
      if (list.length > 1) {
        list.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
      }
    }
    spansByRowCache.set(spans, byRow);
  }
  return byRow;
}

import type { HighlightedLogTone } from './TopBannerStack';

let lastRawAutoPaintTargets: Parameters<typeof normalizeAutoPaintTargets>[0] | undefined;
let lastNormalizedAutoPaintTargets: AutoPaintTargets | null = null;

function getCachedNormalizedAutoPaintTargets(
  raw: Parameters<typeof normalizeAutoPaintTargets>[0]
): AutoPaintTargets {
  if (raw === lastRawAutoPaintTargets && lastNormalizedAutoPaintTargets) {
    return lastNormalizedAutoPaintTargets;
  }
  const normalized = normalizeAutoPaintTargets(raw);
  lastRawAutoPaintTargets = raw;
  lastNormalizedAutoPaintTargets = normalized;
  return normalized;
}

let lastRawHighlightCells: ReadonlyArray<[number, number]> | null = null;
let lastHighlightBoardWidth = -1;
let lastHighlightBoardHeight = -1;
let lastHighlightSpans: CessionSpan[] = [];

function getCachedHighlightSpansFromCells(
  cells: ReadonlyArray<[number, number]>,
  boardWidth: number,
  boardHeight = boardWidth
): CessionSpan[] {
  if (
    cells === lastRawHighlightCells &&
    boardWidth === lastHighlightBoardWidth &&
    boardHeight === lastHighlightBoardHeight
  ) {
    return lastHighlightSpans;
  }
  if (boardWidth <= 0 || boardHeight <= 0 || cells.length === 0) {
    lastRawHighlightCells = cells;
    lastHighlightBoardWidth = boardWidth;
    lastHighlightBoardHeight = boardHeight;
    lastHighlightSpans = [];
    return lastHighlightSpans;
  }
  const keySet = new Set<number>();
  for (const [cx, cy] of cells) {
    if (!Number.isInteger(cx) || !Number.isInteger(cy)) continue;
    if (cx < 0 || cy < 0 || cx >= boardWidth || cy >= boardHeight) continue;
    keySet.add(cy * boardWidth + cx);
  }
  const spans = compressCellKeysToSpans(keySet, boardWidth, boardHeight);
  lastRawHighlightCells = cells;
  lastHighlightBoardWidth = boardWidth;
  lastHighlightBoardHeight = boardHeight;
  lastHighlightSpans = spans;
  return spans;
}

export type ClickFxItem = MapFx;
export interface AutoPaintRectDragPreview {
  active: boolean;
  kind?: 'rect' | 'capture';
  startX: number;
  startY: number;
  curX: number;
  curY: number;
}

export interface AutoPaintRectTransformPreview {
  active: boolean;
  rectIndex: number;
  mode: 'move' | AutoPaintRectHandle;
  curRect: AutoPaintTargets['rects'][number];
}

export interface MultiSelectRectDragPreview {
  active: boolean;
  mode: 'add' | 'remove';
  startX: number;
  startY: number;
  curX: number;
  curY: number;
}

export interface CessionOverlayRegion {
  activeSpans: ReadonlyArray<CessionSpan>;
  lostSpans?: ReadonlyArray<CessionSpan>;
  targetColorId: number | null;
  isAnnexation?: boolean;
  accentColor?: string;
}

export interface CessionOverlayState {
  activeSpans: ReadonlyArray<CessionSpan>;
  lostSpans?: ReadonlyArray<CessionSpan>;
  targetColorId: number | null;
  isAnnexation: boolean;
  accentColor?: string;
  regions?: CessionOverlayRegion[];
  rectDrag?: {
    active: boolean;
    mode: 'add' | 'remove';
    startX: number;
    startY: number;
    curX: number;
    curY: number;
  } | null;
}

export interface OverlayRenderStateCache {
  staticKey?: unknown[];
  placementKey?: unknown[];
  heatKey?: unknown[];
  placedLabels?: ReturnType<typeof placeFactionLabels>;
  heatmap?: HTMLCanvasElement;
  heatmapValid?: boolean;
  layerCells?: ReturnType<typeof collectLayerHeatmapCells>;
  devCells?: ReturnType<typeof collectDevHeatmapCells>;
  lastCx: number;
  lastCy: number;
  lastZoom: number;
  lastW: number;
  lastH: number;
  hadActiveFx: boolean;
  hadActiveSiegeFx?: boolean;
  hadOngoingSiege?: boolean;
  hadVisibleSiege?: boolean;
  siegeVisibilityCache?: SiegeClusterVisibilityCache;
  lastEncirclementVersion?: number;
  visiblePulse?: boolean;
  hadLogHighlight: boolean;
  hadCessionOverlay?: boolean;
  lastPulseAt?: number;
  labelWidthCache: Map<string, number>;
}

export interface OverlayRenderParams {
  canvas: HTMLCanvasElement;
  ctx: CanvasRenderingContext2D | null;
  dpr: number;
  cssW: number;
  cssH: number;
  cam: CameraState;
  overlayMode: OverlayMode;
  boardWidth: number;
  boardHeight: number;
  user: UserProfile | null;
  actionMode: ActionMode;
  selectedColorId: number;
  paintColorId: number | null;
  pinnedFactionId: number;
  timelapseMode: boolean;
  showTimelapseWarLines?: boolean;
  timelapseWars?: readonly TimelapseWarSnapshotEntry[];
  protectorates?: ReadonlyArray<{ suzerain_faction_id: number; protectorate_faction_id: number }>;
  showAutoPaintTargets: boolean;
  autoPaintEditActive: boolean;
  autoPaintDraft: AutoPaintDraft | null;
  autoPaintBrushColor: number | null;
  autoPaintSelectedRectIndex: number | null;
  autoPaintShowResizeHandles?: boolean;
  autoPaintRectTransform: AutoPaintRectTransformPreview | null;
  autoPaintRectDrag: AutoPaintRectDragPreview | null;
  multiSelectActive: boolean;
  multiSelectCells: ReadonlyMap<number, MultiSelectCell>;
  multiSelectPlan: MultiSelectPlan | null;
  multiSelectCurrentCell: MultiSelectCell | null;
  multiSelectRectDrag: MultiSelectRectDragPreview | null;
  highlightedLogCells: ReadonlyArray<[number, number]> | null;
  highlightedLogSpans?: ReadonlyArray<CessionSpan> | null;
  highlightedLogTone?: HighlightedLogTone;
  cessionOverlay?: CessionOverlayState | null;
  reducedMotion: boolean;
  buffers: SharedBoardBuffers | null;
  currentBufferGen?: number | null;
  devCommittedBufferGen?: number | null;
  devTextureReady?: boolean;
  committedDevCells?: Uint8Array | null;
  committedSabSeq?: number | null;
  hasPendingBoardUpload?: boolean;
  showFactionNames: boolean;
  factionLabels: readonly FactionClusterAnchor[];
  factionMap: ReadonlyMap<number, FactionDisplay>;
  allianceLabels: ReadonlyMap<number, string> | undefined;
  getFactionRelation?: (id: number) => number;
  relationViewerFactionId?: number;
  timelapseFactionMap: ReadonlyMap<number, TimelapseFactionMeta>;
  timelapseFrameFactions?: ReadonlyArray<{ id: number; color_id: number }>;
  timelapseFrameId?: number | null;
  timelapseRawCells?: {
    raw: Uint8Array;
    boardWidth: number;
    boardHeight: number;
  } | null;
  fxList: readonly ClickFxItem[];
  siegeFxList?: readonly SiegeFxItem[];
  encirclementTicksMap?: EncirclementTicksMap | null;
  encirclementActiveMap?: EncirclementActiveMap | null;
  supplyCutTicksMap?: EncirclementTicksMap | null;
  supplyCutAbandonTicks?: number;
  encirclementVersion?: number;
  encirclementCaptureTicks?: number;
  encirclementAttackDiscountPct?: number;
  now: number;
  boardRevision?: number;
  fullBoardRevision?: number;
  visibleLayerRevision?: number;
  devRevision?: number;
  labelDirty: boolean;
  cache: OverlayRenderStateCache;
}

export interface OverlayRenderResult {
  ctx: CanvasRenderingContext2D | null;
  nextFxList: ClickFxItem[];
  nextSiegeFxList: SiegeFxItem[];
  needsRetryRedraw: boolean;
}

export function drawAutoPaintOverlay(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  overlayTargets: AutoPaintTargets,
  isEditingTargets: boolean,
  isDraftOverlay: boolean,
  transformPreview: AutoPaintRectTransformPreview | null,
  selectedRectIdx: number | null,
  showResizeHandles: boolean = true
): void {
  ctx.save();
  // 矩形範囲
  for (let i = 0; i < overlayTargets.rects.length; i++) {
    const isTransforming = Boolean(
      transformPreview && transformPreview.active && transformPreview.rectIndex === i
    );
    const r = isTransforming ? transformPreview!.curRect : overlayTargets.rects[i];
    const x1 = Math.min(r.x1, r.x2);
    const x2 = Math.max(r.x1, r.x2);
    const y1 = Math.min(r.y1, r.y2);
    const y2 = Math.max(r.y1, r.y2);
    const sx = (x1 - cam.cx) * cam.zoom + cssW * 0.5;
    const sy = (y1 - cam.cy) * cam.zoom + cssH * 0.5;
    const sw = (x2 - x1 + 1) * cam.zoom;
    const sh = (y2 - y1 + 1) * cam.zoom;
    if (sx + sw < -8 || sy + sh < -8 || sx > cssW + 8 || sy > cssH + 8) continue;

    const transformOverLimit =
      isTransforming &&
      calcProjectedTransformedRectsArea(overlayTargets.rects, i, r) >
        MAX_AUTO_PAINT_TOTAL_CELLS;

    const isSelectedRect = isEditingTargets && selectedRectIdx === i;
    const hasCustomColor = typeof r.color_id === 'number';
    if (transformOverLimit) {
      ctx.fillStyle = 'rgba(239, 68, 68, 0.34)';
      ctx.fillRect(sx, sy, sw, sh);
    } else if (hasCustomColor) {
      ctx.globalAlpha = isEditingTargets ? 0.52 : isDraftOverlay ? 0.24 : 0.3;
      ctx.fillStyle = PALETTE_HEX[r.color_id! & 0xff] ?? '#38bdf8';
      ctx.fillRect(sx, sy, sw, sh);
      ctx.globalAlpha = 1;
      ctx.lineWidth = isEditingTargets ? 3 : 2;
      ctx.strokeStyle = 'rgba(9, 14, 26, 0.72)';
      ctx.strokeRect(sx, sy, sw, sh);
    } else {
      ctx.fillStyle = isEditingTargets
        ? 'rgba(56, 189, 248, 0.22)'
        : isDraftOverlay
          ? 'rgba(250, 204, 21, 0.12)'
          : 'rgba(56, 189, 248, 0.13)';
      ctx.fillRect(sx, sy, sw, sh);
    }

    if (transformOverLimit) {
      ctx.lineWidth = 2.5;
      ctx.strokeStyle = '#ef4444';
      ctx.strokeRect(sx, sy, sw, sh);
    } else if (isSelectedRect) {
      ctx.lineWidth = 2.5;
      ctx.strokeStyle = '#facc15';
      ctx.strokeRect(sx, sy, sw, sh);
    } else {
      ctx.setLineDash([6, 4]);
      ctx.lineWidth = isEditingTargets ? 2 : 1.5;
      ctx.strokeStyle = hasCustomColor
        ? isEditingTargets
          ? 'rgba(248, 250, 252, 0.92)'
          : 'rgba(226, 232, 240, 0.75)'
        : isEditingTargets
          ? 'rgba(125, 211, 252, 0.95)'
          : isDraftOverlay
            ? 'rgba(250, 204, 21, 0.75)'
            : 'rgba(56, 189, 248, 0.72)';
      ctx.strokeRect(sx, sy, sw, sh);
      ctx.setLineDash([]);
    }

    if (isSelectedRect && showResizeHandles) {
      const corners: Array<[number, number]> = [
        [sx, sy],
        [sx + sw, sy],
        [sx, sy + sh],
        [sx + sw, sy + sh],
      ];
      for (const [hx, hy] of corners) {
        ctx.fillStyle = '#ffffff';
        ctx.strokeStyle = '#0f172a';
        ctx.lineWidth = 1.5;
        ctx.fillRect(hx - 4, hy - 4, 8, 8);
        ctx.strokeRect(hx - 4, hy - 4, 8, 8);
      }
    }

    if (sw >= 28 && sh >= 18) {
      ctx.font = '700 11px "Segoe UI", "Hiragino Sans", sans-serif';
      ctx.textAlign = 'left';
      ctx.textBaseline = 'top';
      ctx.lineWidth = 3;
      ctx.strokeStyle = 'rgba(9, 14, 26, 0.9)';
      ctx.fillStyle = transformOverLimit
        ? '#fecaca'
        : isSelectedRect
          ? '#fef08a'
          : hasCustomColor
            ? '#f8fafc'
            : '#bae6fd';
      const tag = transformOverLimit
        ? `#${i + 1} 上限超過`
        : hasCustomColor
          ? `#${i + 1} 色#${r.color_id}`
          : `#${i + 1}`;
      ctx.strokeText(tag, sx + 4, sy + 3);
      ctx.fillText(tag, sx + 4, sy + 3);
    }
  }

  // 個別マス
  const cellDrawSize = Math.max(3, cam.zoom);
  const halfMinOffset = cam.zoom < 3 ? (3 - cam.zoom) * 0.5 : 0;
  ctx.lineWidth = cam.zoom >= 8 ? 1.5 : 1;
  for (const c of overlayTargets.cells) {
    const sx = (c.x - cam.cx) * cam.zoom + cssW * 0.5 - halfMinOffset;
    const sy = (c.y - cam.cy) * cam.zoom + cssH * 0.5 - halfMinOffset;
    if (sx + cellDrawSize < -4 || sy + cellDrawSize < -4 || sx > cssW + 4 || sy > cssH + 4) {
      continue;
    }
    if (typeof c.color_id === 'number') {
      ctx.globalAlpha = isEditingTargets ? 0.85 : isDraftOverlay ? 0.42 : 0.48;
      ctx.fillStyle = PALETTE_HEX[c.color_id & 0xff] ?? '#10b981';
      ctx.fillRect(sx, sy, cellDrawSize, cellDrawSize);
      ctx.globalAlpha = 1;
      if (cam.zoom >= 5) {
        ctx.strokeStyle = 'rgba(15, 23, 42, 0.85)';
        ctx.strokeRect(sx, sy, cellDrawSize, cellDrawSize);
        if (isEditingTargets && cellDrawSize >= 6) {
          ctx.strokeStyle = 'rgba(248, 250, 252, 0.82)';
          ctx.strokeRect(sx + 1, sy + 1, cellDrawSize - 2, cellDrawSize - 2);
        }
      } else if (isEditingTargets) {
        ctx.strokeStyle = 'rgba(248, 250, 252, 0.72)';
        ctx.strokeRect(sx, sy, cellDrawSize, cellDrawSize);
      }
    } else {
      ctx.fillStyle = isEditingTargets
        ? 'rgba(16, 185, 129, 0.34)'
        : isDraftOverlay
          ? 'rgba(250, 204, 21, 0.2)'
          : 'rgba(16, 185, 129, 0.22)';
      ctx.fillRect(sx, sy, cellDrawSize, cellDrawSize);
      if (cam.zoom >= 5) {
        ctx.strokeStyle = isEditingTargets
          ? 'rgba(110, 231, 183, 0.95)'
          : isDraftOverlay
            ? 'rgba(250, 204, 21, 0.7)'
            : 'rgba(52, 211, 153, 0.75)';
        ctx.strokeRect(sx, sy, cellDrawSize, cellDrawSize);
      }
    }
  }
  ctx.restore();
}

interface CapturePreviewCountCache {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  myFactionId: number;
  boardWidth: number;
  boardHeight: number;
  terrainRev: number;
  seq: number;
  fallbackRev: number;
  count: number;
}

const capturePreviewCountCache = new WeakMap<ArrayBuffer | SharedArrayBuffer, CapturePreviewCountCache>();

export function drawAutoPaintDragPreview(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  dragPreview: AutoPaintRectDragPreview,
  curDraftForOverlay: AutoPaintDraft | null,
  brushCid: number | null,
  buffers: SharedBoardBuffers | null,
  myFactionId: number,
  boardWidth: number,
  boardHeight = boardWidth
): void {
  const clamped = clampRectToBoard(
    dragPreview.startX,
    dragPreview.startY,
    dragPreview.curX,
    dragPreview.curY,
    boardWidth,
    boardHeight
  );
  if (!clamped) return;
  const { minX: x1, minY: y1, maxX: x2, maxY: y2 } = clamped;
  const sx = (x1 - cam.cx) * cam.zoom + cssW * 0.5;
  const sy = (y1 - cam.cy) * cam.zoom + cssH * 0.5;
  const sw = (x2 - x1 + 1) * cam.zoom;
  const sh = (y2 - y1 + 1) * cam.zoom;
  const w = x2 - x1 + 1;
  const h = y2 - y1 + 1;
  const dragArea = w * h;

  if (dragPreview.kind === 'capture') {
    let ownedLabel = '';
    if (dragArea > MAX_AUTO_PAINT_TOTAL_CELLS) {
      ownedLabel = ' (広域のため集計省略)';
    } else if (
      buffers &&
      buffers.boardWidth === boardWidth &&
      buffers.boardHeight === boardHeight &&
      myFactionId > 0
    ) {
      const seq = sabLoadSeq(buffers.ctrl);
      const fallbackRev = buffers.fallbackRev ?? -1;
      const terrainRev = buffers.terrainRev ?? 0;
      const cache = capturePreviewCountCache.get(buffers.rawCellsBuffer);
      if (
        cache &&
        cache.x1 === x1 &&
        cache.y1 === y1 &&
        cache.x2 === x2 &&
        cache.y2 === y2 &&
        cache.myFactionId === myFactionId &&
        cache.boardWidth === boardWidth && cache.boardHeight === boardHeight &&
        cache.terrainRev === terrainRev &&
        cache.seq === seq &&
        cache.fallbackRev === fallbackRev
      ) {
        ownedLabel = ` (自領土 ${cache.count.toLocaleString()}マス)`;
      } else {
        const snap = sabTrySnapshotReadWithSeq(
          buffers.ctrl,
          () =>
            countOwnedCellsInRect(
              buffers.rawCells,
              buffers.boardWidth,
              myFactionId,
              x1,
              y1,
              x2,
              y2,
              buffers.boardHeight
            ),
          2
        );
        if (snap.ok) {
          capturePreviewCountCache.set(buffers.rawCellsBuffer, {
            x1,
            y1,
            x2,
            y2,
            myFactionId,
            boardWidth, boardHeight,
            terrainRev,
            seq: snap.seq,
            fallbackRev,
            count: snap.value,
          });
          ownedLabel = ` (自領土 ${snap.value.toLocaleString()}マス)`;
        }
      }
    }
    ctx.save();
    ctx.fillStyle = 'rgba(16, 185, 129, 0.16)';
    ctx.fillRect(sx, sy, sw, sh);
    ctx.setLineDash([5, 4]);
    ctx.lineWidth = 2;
    ctx.strokeStyle = '#34d399';
    ctx.strokeRect(sx, sy, sw, sh);
    ctx.setLineDash([]);
    ctx.font = '700 12px "Segoe UI", "Hiragino Sans", sans-serif';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.lineWidth = 3;
    ctx.strokeStyle = 'rgba(9, 14, 26, 0.92)';
    ctx.fillStyle = '#a7f3d0';
    const label = `キャプチャ ${w}×${h}${ownedLabel}`;
    ctx.strokeText(label, sx + sw * 0.5, sy + sh * 0.5);
    ctx.fillText(label, sx + sw * 0.5, sy + sh * 0.5);
    ctx.restore();
    return;
  }

  const existingRects = curDraftForOverlay?.targets.rects ?? [];
  const overLimit =
    calcProjectedUpsertRectsArea(existingRects, { x1, y1, x2, y2 }) > MAX_AUTO_PAINT_TOTAL_CELLS;

  ctx.save();
  if (overLimit) {
    ctx.fillStyle = 'rgba(239, 68, 68, 0.32)';
    ctx.fillRect(sx, sy, sw, sh);
  } else if (brushCid !== null) {
    ctx.globalAlpha = 0.5;
    ctx.fillStyle = PALETTE_HEX[brushCid & 0xff] ?? '#fde047';
    ctx.fillRect(sx, sy, sw, sh);
    ctx.globalAlpha = 1;
  } else {
    ctx.fillStyle = 'rgba(250, 204, 21, 0.24)';
    ctx.fillRect(sx, sy, sw, sh);
  }
  ctx.setLineDash([5, 4]);
  ctx.lineWidth = 2;
  ctx.strokeStyle = overLimit ? '#ef4444' : '#fde047';
  ctx.strokeRect(sx, sy, sw, sh);
  ctx.setLineDash([]);
  ctx.font = '700 12px "Segoe UI", "Hiragino Sans", sans-serif';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.lineWidth = 3;
  ctx.strokeStyle = 'rgba(9, 14, 26, 0.92)';
  ctx.fillStyle = overLimit ? '#fecaca' : '#fef08a';
  const sizePart = `${w}×${h} (${dragArea.toLocaleString()}マス)`;
  const label = overLimit
    ? `${sizePart} · 上限超過`
    : brushCid !== null
      ? `${sizePart} #${brushCid}`
      : sizePart;
  ctx.strokeText(label, sx + sw * 0.5, sy + sh * 0.5);
  ctx.fillText(label, sx + sw * 0.5, sy + sh * 0.5);
  ctx.restore();
}

// 拡大時は選択全件の走査を避け、画面内と境界のマスだけをキーで引く。
export function visibleSelection(
  selected: ReadonlyMap<number, MultiSelectCell>, width: number, height: number,
  cam: Pick<CameraState, 'cx' | 'cy' | 'zoom'>, cssW: number, cssH: number
): Iterable<MultiSelectCell> {
  if (selected.size < 4096 || cam.zoom < 3) return selected.values();
  const dx = (cssW / 2 + 4) / cam.zoom;
  const dy = (cssH / 2 + 4) / cam.zoom;
  const left = Math.max(0, Math.floor(cam.cx - dx) - 1);
  const right = Math.min(width - 1, Math.ceil(cam.cx + dx));
  const top = Math.max(0, Math.floor(cam.cy - dy) - 1);
  const bottom = Math.min(height - 1, Math.ceil(cam.cy + dy));
  if ((right - left + 1) * (bottom - top + 1) >= selected.size) return selected.values();
  return (function* () {
    for (let y = top; y <= bottom; y++) {
      for (let x = left; x <= right; x++) {
        const cell = selected.get(cellKey(x, y, width));
        if (cell) yield cell;
      }
    }
  })();
}

function drawMultiSelectOverlay(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  params: OverlayRenderParams,
  hiddenKeys?: Set<number>
): void {
  const selectedMap = params.multiSelectCells;
  const plan = params.multiSelectPlan;
  const boardW = params.boardWidth;
  const boardH = params.boardHeight;

  if (selectedMap.size > 0) {
    const { execByKey, satisfiedKeys, skipKeys } = getPlanOverlayLookup(plan);

    ctx.save();
    const drawSize = Math.max(3, cam.zoom);
    const halfMinOffset = cam.zoom < 3 ? (3 - cam.zoom) * 0.5 : 0;
    const drawOrderNum = cam.zoom >= 18;
    const fontSize = Math.max(9, Math.min(14, Math.floor(cam.zoom * 0.34)));
    if (drawOrderNum) {
      ctx.font = `700 ${fontSize}px ui-monospace, "SFMono-Regular", Menlo, Consolas, monospace`;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.lineJoin = 'round';
    }

    for (const cell of visibleSelection(selectedMap, boardW, boardH, cam, cssW, cssH)) {
      const sx = (cell.x - cam.cx) * cam.zoom + cssW * 0.5 - halfMinOffset;
      const sy = (cell.y - cam.cy) * cam.zoom + cssH * 0.5 - halfMinOffset;
      if (sx + drawSize < -4 || sy + drawSize < -4 || sx > cssW + 4 || sy > cssH + 4) {
        continue;
      }
      const k = cellKey(cell.x, cell.y, boardW);
      const execInfo = execByKey.get(k);
      const isSatisfied = satisfiedKeys.has(k);
      const isSkipped = skipKeys.has(k);
      if (!isSkipped && (isSatisfied || execInfo)) hiddenKeys?.add(k);

      let fillStyle = 'rgba(56, 189, 248, 0.34)';
      let strokeStyle = 'rgba(125, 211, 252, 0.95)';
      let dashed = false;

      const myFactionId = params.user?.faction_id ?? 0;
      const isAllySupport =
        typeof execInfo?.supportOwner === 'number' &&
        execInfo.supportOwner > 0 &&
        execInfo.supportOwner !== myFactionId;
      const allySupportHex = isAllySupport
        ? (() => {
            const ally = params.factionMap.get(execInfo!.supportOwner!);
            return ally ? (PALETTE_HEX[ally.color_id & 0xff] ?? null) : null;
          })()
        : null;
      const hasCustomPaintColor = !isAllySupport && typeof cell.colorId === 'number';

      if (isSkipped) {
        fillStyle = 'rgba(71, 85, 105, 0.45)';
        strokeStyle = 'rgba(148, 163, 184, 0.78)';
      } else if (isSatisfied) {
        fillStyle = 'rgba(148, 163, 184, 0.16)';
        strokeStyle = 'rgba(148, 163, 184, 0.65)';
        dashed = true;
      } else if (execInfo) {
        if (execInfo.kind === 'recolor') {
          fillStyle = PALETTE_HEX[params.selectedColorId & 0xff] ?? '#38bdf8';
          strokeStyle = '#f8fafc';
        } else {
          if (execInfo.needsWar) {
            fillStyle = hasCustomPaintColor
              ? (PALETTE_HEX[cell.colorId! & 0xff] ?? 'rgba(245, 158, 11, 0.38)')
              : (allySupportHex ?? 'rgba(245, 158, 11, 0.38)');
            strokeStyle = 'rgba(251, 191, 36, 0.98)';
            dashed = true;
          } else if (execInfo.kind === 'claim') {
            fillStyle = hasCustomPaintColor
              ? (PALETTE_HEX[cell.colorId! & 0xff] ?? 'rgba(16, 185, 129, 0.36)')
              : (allySupportHex ?? 'rgba(16, 185, 129, 0.36)');
            strokeStyle = 'rgba(110, 231, 183, 0.96)';
          } else if (execInfo.kind === 'reinforce') {
            fillStyle = hasCustomPaintColor
              ? (PALETTE_HEX[cell.colorId! & 0xff] ?? 'rgba(59, 130, 246, 0.36)')
              : (allySupportHex ?? 'rgba(59, 130, 246, 0.36)');
            strokeStyle = 'rgba(147, 197, 253, 0.96)';
          } else {
            fillStyle = hasCustomPaintColor
              ? (PALETTE_HEX[cell.colorId! & 0xff] ?? 'rgba(239, 68, 68, 0.38)')
              : (allySupportHex ?? 'rgba(239, 68, 68, 0.38)');
            strokeStyle = 'rgba(252, 165, 165, 0.96)';
          }
        }
      }

      if (execInfo?.kind === 'recolor') {
        ctx.globalAlpha = 0.65;
        ctx.fillStyle = fillStyle;
        ctx.fillRect(sx, sy, drawSize, drawSize);
        ctx.globalAlpha = 1;
      } else if (!isSkipped && execInfo && (hasCustomPaintColor || allySupportHex !== null)) {
        ctx.globalAlpha = 0.78;
        ctx.fillStyle = fillStyle;
        ctx.fillRect(sx, sy, drawSize, drawSize);
        ctx.globalAlpha = 1;
      } else {
        ctx.fillStyle = fillStyle;
        ctx.fillRect(sx, sy, drawSize, drawSize);
      }

      if (cam.zoom >= 4) {
        ctx.lineWidth = cam.zoom >= 10 ? 1.8 : 1.1;
        ctx.strokeStyle = strokeStyle;
        if (dashed) ctx.setLineDash([4, 3]);
        ctx.strokeRect(
          sx + 0.5,
          sy + 0.5,
          Math.max(1, drawSize - 1),
          Math.max(1, drawSize - 1)
        );
        if (dashed) ctx.setLineDash([]);
      }

      if (isSkipped && cam.zoom >= 8) {
        ctx.beginPath();
        ctx.moveTo(sx + 2, sy + 2);
        ctx.lineTo(sx + drawSize - 2, sy + drawSize - 2);
        ctx.lineWidth = 1.4;
        ctx.strokeStyle = 'rgba(203, 213, 225, 0.85)';
        ctx.stroke();
      } else if (isSatisfied && drawOrderNum) {
        const cx = sx + drawSize * 0.5;
        const cy = sy + drawSize * 0.5;
        ctx.lineWidth = 2.5;
        ctx.strokeStyle = 'rgba(9, 14, 26, 0.85)';
        ctx.fillStyle = 'rgba(226, 232, 240, 0.85)';
        ctx.strokeText('✓', cx, cy);
        ctx.fillText('✓', cx, cy);
      } else if (drawOrderNum && execInfo) {
        const cx = sx + drawSize * 0.5;
        const cy = sy + drawSize * 0.5;
        const label =
          plan?.targetLayers != null && execInfo.actionCount > 1
            ? `+${execInfo.actionCount}`
            : String(execInfo.order);
        ctx.lineWidth = 3;
        ctx.strokeStyle = 'rgba(9, 14, 26, 0.92)';
        ctx.fillStyle = '#f8fafc';
        ctx.strokeText(label, cx, cy);
        ctx.fillText(label, cx, cy);
      }
    }

    // 順次実行中の現在処理セルを強調枠で表示
    const curCell = params.multiSelectCurrentCell;
    if (curCell) {
      const sx = (curCell.x - cam.cx) * cam.zoom + cssW * 0.5 - halfMinOffset;
      const sy = (curCell.y - cam.cy) * cam.zoom + cssH * 0.5 - halfMinOffset;
      ctx.lineWidth = 3;
      ctx.strokeStyle = '#fde047';
      ctx.strokeRect(sx - 1, sy - 1, drawSize + 2, drawSize + 2);
    }

    ctx.restore();
  }

  const multiDrag = params.multiSelectRectDrag;
  if (multiDrag && multiDrag.active) {
    const clamped = clampRectToBoard(
      multiDrag.startX,
      multiDrag.startY,
      multiDrag.curX,
      multiDrag.curY,
      boardW,
      boardH
    );
    if (clamped) {
      const { minX: x1, minY: y1, maxX: x2, maxY: y2 } = clamped;
      const sx = (x1 - cam.cx) * cam.zoom + cssW * 0.5;
      const sy = (y1 - cam.cy) * cam.zoom + cssH * 0.5;
      const sw = (x2 - x1 + 1) * cam.zoom;
      const sh = (y2 - y1 + 1) * cam.zoom;
      const isRemove = multiDrag.mode === 'remove';
      const dragPaintColor =
        !isRemove &&
        params.actionMode === 0 &&
        params.user?.permissions.can_recolor &&
        typeof params.paintColorId === 'number'
          ? params.paintColorId
          : null;

      ctx.save();
      if (dragPaintColor !== null) {
        ctx.globalAlpha = 0.34;
        ctx.fillStyle = PALETTE_HEX[dragPaintColor & 0xff] ?? 'rgba(250, 204, 21, 0.22)';
        ctx.fillRect(sx, sy, sw, sh);
        ctx.globalAlpha = 1;
      } else {
        ctx.fillStyle = isRemove ? 'rgba(239, 68, 68, 0.22)' : 'rgba(250, 204, 21, 0.22)';
        ctx.fillRect(sx, sy, sw, sh);
      }
      ctx.setLineDash([5, 4]);
      ctx.lineWidth = 2;
      ctx.strokeStyle = isRemove ? '#f87171' : '#fde047';
      ctx.strokeRect(sx, sy, sw, sh);
      ctx.setLineDash([]);
      ctx.font = '700 12px "Segoe UI", "Hiragino Sans", sans-serif';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.lineWidth = 3;
      ctx.strokeStyle = 'rgba(9, 14, 26, 0.92)';
      ctx.fillStyle = isRemove ? '#fecaca' : '#fef08a';
      const w = x2 - x1 + 1;
      const h = y2 - y1 + 1;
      const rectLabel = `${isRemove ? '解除 ' : ''}${w}×${h} (${w * h}マス)`;
      ctx.strokeText(rectLabel, sx + sw * 0.5, sy + sh * 0.5);
      ctx.fillText(rectLabel, sx + sw * 0.5, sy + sh * 0.5);
      ctx.restore();
    }
  }
}

export function drawLayerHeatmapValues(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  buf: SharedBoardBuffers,
  committedSabSeq?: number | null,
  hasPendingBoardUpload = false,
  hiddenKeys?: ReadonlySet<number>,
  cache?: OverlayRenderStateCache
): boolean {
  if (buf.ctrl && hasPendingBoardUpload) {
    // WebGL 側の転送が競合で保留中のため、別世代の層数数値を重ねず次フレームで再試行する
    return true;
  }
  const { rawCells } = buf;
  const boardWidth = buf.boardWidth;
  const boardHeight = buf.boardHeight;
  // 描画前に可視範囲の層数セルを整合スナップショットとして収集し、競合リトライ時に他オーバーレイを消去しない
  // 16層以上でも正確な実層数を描画するため、4bit量子化済み gpuTex ではなく 8bit 生セル rawCells を参照する
  if (cache?.layerCells) {
    renderLayerHeatmapCells(ctx, cam, cssW, cssH, cache.layerCells, hiddenKeys, boardWidth);
    return false;
  }
  const snap = sabTrySnapshotReadWithSeq(
    buf.ctrl,
    () => collectLayerHeatmapCells(rawCells, boardWidth, cam, cssW, cssH, boardHeight),
    2
  );
  if (!snap.ok) {
    return true;
  }
  if (
    buf.ctrl &&
    committedSabSeq !== undefined &&
    committedSabSeq !== null &&
    snap.seq !== committedSabSeq
  ) {
    return true;
  }
  if (cache && snap.value.length <= 32768) cache.layerCells = snap.value;
  renderLayerHeatmapCells(ctx, cam, cssW, cssH, snap.value, hiddenKeys, boardWidth);
  return false;
}

function drawDevHeatmapValues(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  buf: SharedBoardBuffers,
  committedSabSeq?: number | null,
  hasPendingBoardUpload = false,
  currentBufferGen?: number | null,
  devCommittedBufferGen?: number | null,
  devTextureReady?: boolean,
  committedDevCells?: Uint8Array | null,
  hiddenKeys?: ReadonlySet<number>,
  cache?: OverlayRenderStateCache
): boolean {
  // 未到着・割当失敗は次の転送通知を待つ。SABの一時競合だけ再描画する。
  if (devTextureReady === false) return false;
  if (
    currentBufferGen !== undefined &&
    currentBufferGen !== null &&
    devCommittedBufferGen !== undefined &&
    devCommittedBufferGen !== currentBufferGen
  ) {
    return false;
  }
  if (buf.ctrl && hasPendingBoardUpload) return true;
  const sourceDevCells = committedDevCells ?? buf.devCells;
  if (!sourceDevCells) return false;
  const boardWidth = buf.boardWidth;
  const boardHeight = buf.boardHeight;
  if (cache?.devCells) {
    renderDevHeatmapCells(ctx, cam, cssW, cssH, cache.devCells, hiddenKeys, boardWidth);
    return false;
  }
  const snap = sabTrySnapshotReadWithSeq(
    buf.ctrl,
    () =>
      collectDevHeatmapCells(buf.rawCells, sourceDevCells, boardWidth, cam, cssW, cssH, boardHeight),
    2
  );
  if (!snap.ok) {
    return true;
  }
  if (
    buf.ctrl &&
    committedSabSeq !== undefined &&
    committedSabSeq !== null &&
    snap.seq !== committedSabSeq
  ) {
    return true;
  }
  if (cache && snap.value.length <= 32768) cache.devCells = snap.value;
  renderDevHeatmapCells(ctx, cam, cssW, cssH, snap.value, hiddenKeys, boardWidth);
  return false;
}

function drawFactionLabels(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  params: OverlayRenderParams
): void {
  const labels = params.cache.placedLabels ??= placeFactionLabels({
    ctx,
    cam,
    cssW,
    cssH,
    anchors: params.factionLabels,
    resolveFactionName: (fid) => {
      if (params.timelapseMode) {
        return (
          resolveTimelapseFactionName(
            params.timelapseFactionMap.get(fid),
            params.timelapseFrameId
          ) ?? params.factionMap.get(fid)?.name
        );
      }
      return params.allianceLabels?.get(fid) ?? params.factionMap.get(fid)?.name;
    },
    overlayMode: params.overlayMode,
    labelWidthCache: params.cache.labelWidthCache,
    priorityFactionIds: params.timelapseMode
      ? undefined
      : {
          pinnedFactionId: params.pinnedFactionId,
          myFactionId: params.user?.faction_id ?? 0,
        },
  });
  // 所属の更新から描画メタデータの同期まで、旧所属の外交色を使わない。
  const viewer = params.user?.faction_id ?? 0;
  const showRelations = !params.timelapseMode && viewer > 0 && viewer === params.relationViewerFactionId &&
    (params.overlayMode === 0 || params.overlayMode === 1);
  drawPlacedLabels(ctx, cam.zoom, params.overlayMode, labels,
    showRelations ? params.getFactionRelation : undefined);
}

const hatchPatternCache = new WeakMap<
  CanvasRenderingContext2D,
  Map<string, CanvasPattern | null>
>();

function getDiagonalHatchPattern(
  ctx: CanvasRenderingContext2D,
  strokeStyle: string,
  fillStyle?: string
): CanvasPattern | null {
  let ctxCache = hatchPatternCache.get(ctx);
  const key = `${strokeStyle}\0${fillStyle ?? ''}`;
  if (ctxCache?.has(key)) {
    return ctxCache.get(key) ?? null;
  }
  if (typeof document === 'undefined') return null;
  const tile = document.createElement('canvas');
  tile.width = 12;
  tile.height = 12;
  const tctx = tile.getContext('2d');
  if (!tctx) return null;
  if (fillStyle) {
    tctx.fillStyle = fillStyle;
    tctx.fillRect(0, 0, 12, 12);
  }
  tctx.strokeStyle = strokeStyle;
  tctx.lineWidth = 2;
  tctx.beginPath();
  tctx.moveTo(-2, 10);
  tctx.lineTo(10, -2);
  tctx.moveTo(2, 14);
  tctx.lineTo(14, 2);
  tctx.stroke();
  const pattern = ctx.createPattern(tile, 'repeat');
  if (!ctxCache) {
    ctxCache = new Map<string, CanvasPattern | null>();
    hatchPatternCache.set(ctx, ctxCache);
  } else if (ctxCache.size > 128) {
    ctxCache.clear();
  }
  ctxCache.set(key, pattern);
  return pattern;
}

// スパン配列は編集ごとに差し替わる。最後の視点だけを保持し、点滅中は輪郭も再利用する。
interface SpanView {
  key: string;
  visible: CessionSpan[];
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
  outline?: Path2D;
}
const spanViews = new WeakMap<ReadonlyArray<CessionSpan>, SpanView>();

export function visibleSpanView(
  spans: ReadonlyArray<CessionSpan>, cam: CameraState, width: number, height: number
): SpanView {
  const key = [cam.cx, cam.cy, cam.zoom, width, height].join('/');
  const old = spanViews.get(spans);
  if (old?.key === key) return old;
  const rows = getSortedSpansByRow(spans);
  const view: SpanView = {
    key, visible: [], minX: Infinity, maxX: -Infinity, minY: Infinity, maxY: -Infinity,
  };
  if (old) {
    view.minX = old.minX;
    view.maxX = old.maxX;
    view.minY = old.minY;
    view.maxY = old.maxY;
  } else {
    for (const [y, list] of rows) {
      view.minY = Math.min(view.minY, y);
      view.maxY = Math.max(view.maxY, y);
      for (const [a, b] of list) {
        view.minX = Math.min(view.minX, a);
        view.maxX = Math.max(view.maxX, b);
      }
    }
  }
  const dx = (width / 2 + 4) / cam.zoom;
  const dy = (height / 2 + 4) / cam.zoom;
  const last = Math.min(view.maxY, Math.floor(cam.cy + dy));
  for (let y = Math.max(view.minY, Math.ceil(cam.cy - dy - 1)); y <= last; y++) {
    const row = rows.get(y);
    if (!row) continue;
    for (const [a, b] of row) {
      if (a > cam.cx + dx) break;
      if (b + 1 >= cam.cx - dx) view.visible.push([y, a, b]);
    }
  }
  spanViews.set(spans, view);
  return view;
}

/** 行単位のソート済み閉区間 [x1, x2] マップを構築し、スパン集合の外周輪郭線を描画する */
function strokeSpansOutline(
  ctx: CanvasRenderingContext2D,
  spans: ReadonlyArray<CessionSpan>,
  cam: CameraState,
  cssW: number,
  cssH: number,
  boardWidth: number,
  strokeStyle: string,
  lineWidth: number,
  underlayStyle?: string,
  boardHeight = boardWidth
): void {
  const halfW = (cssW * 0.5) / cam.zoom;
  const halfH = (cssH * 0.5) / cam.zoom;
  const minVisX = Math.max(0, Math.floor(cam.cx - halfW) - 1);
  const maxVisX = Math.min(boardWidth - 1, Math.ceil(cam.cx + halfW) + 1);
  const minVisY = Math.max(0, Math.floor(cam.cy - halfH) - 1);
  const maxVisY = Math.min(boardHeight - 1, Math.ceil(cam.cy + halfH) + 1);

  const byRow = getSortedSpansByRow(spans);
  if (byRow.size === 0) return;

  const view = visibleSpanView(spans, cam, cssW, cssH);
  if (!view.outline) {
    const path = typeof Path2D === 'undefined' ? ctx : new Path2D();
    // 指定行 y の区間 [x1, x2] から隣接行 neighY の被覆区間を引いた残り（露出境界）を描画する
    const drawExposedHorizontal = (x1: number, x2: number, edgeY: number, neighY: number, cursor: number) => {
      const neigh = byRow.get(neighY);
      const sy = (edgeY - cam.cy) * cam.zoom + cssH * 0.5;
      if (!neigh || neigh.length === 0) {
        const sx1 = (x1 - cam.cx) * cam.zoom + cssW * 0.5;
        const sx2 = (x2 + 1 - cam.cx) * cam.zoom + cssW * 0.5;
        path.moveTo(sx1, sy);
        path.lineTo(sx2, sy);
        return cursor;
      }
      // 次の区間でも重なる長い隣接スパンは読み飛ばさない。
      while (cursor < neigh.length && neigh[cursor][1] < x1) cursor++;
      let cur = x1;
      for (let j = cursor; j < neigh.length; j++) {
        const [nx1, nx2] = neigh[j];
        if (nx2 < cur) continue;
        if (nx1 > x2) break;
        if (nx1 > cur) {
          const sx1 = (cur - cam.cx) * cam.zoom + cssW * 0.5;
          const sx2 = (nx1 - cam.cx) * cam.zoom + cssW * 0.5;
          path.moveTo(sx1, sy);
          path.lineTo(sx2, sy);
        }
        cur = Math.max(cur, nx2 + 1);
        if (cur > x2) break;
      }
      if (cur <= x2) {
        const sx1 = (cur - cam.cx) * cam.zoom + cssW * 0.5;
        const sx2 = (x2 + 1 - cam.cx) * cam.zoom + cssW * 0.5;
        path.moveTo(sx1, sy);
        path.lineTo(sx2, sy);
      }
      return cursor;
    };

    if (path === ctx) ctx.beginPath();
    for (let y = minVisY; y <= maxVisY; y++) {
      const list = byRow.get(y);
      if (!list) continue;
      let above = 0, below = 0;
      const syTop = (y - cam.cy) * cam.zoom + cssH * 0.5;
      const syBot = (y + 1 - cam.cy) * cam.zoom + cssH * 0.5;
      for (let i = 0; i < list.length; i++) {
        const [rawX1, rawX2] = list[i];
        const cx1 = Math.max(rawX1, minVisX);
        const cx2 = Math.min(rawX2, maxVisX);
        if (cx1 > cx2) continue;

        // 左右境界（同一行の前・次スパンと接していなければ描画）
        const touchesLeft = i > 0 && list[i - 1][1] >= rawX1 - 1;
        const touchesRight = i + 1 < list.length && list[i + 1][0] <= rawX2 + 1;
        if (!touchesLeft && rawX1 >= minVisX && rawX1 <= maxVisX) {
          const sx = (rawX1 - cam.cx) * cam.zoom + cssW * 0.5;
          path.moveTo(sx, syTop);
          path.lineTo(sx, syBot);
        }
        if (!touchesRight && rawX2 >= minVisX && rawX2 <= maxVisX) {
          const sx = (rawX2 + 1 - cam.cx) * cam.zoom + cssW * 0.5;
          path.moveTo(sx, syTop);
          path.lineTo(sx, syBot);
        }

        // 上下境界（隣接行の被覆区間との差分のみ）
        above = drawExposedHorizontal(cx1, cx2, y, y - 1, above);
        below = drawExposedHorizontal(cx1, cx2, y + 1, y + 1, below);
      }
    }
    if (path !== ctx) view.outline = path as Path2D;
  }
  const stroke = () => view.outline ? ctx.stroke(view.outline) : ctx.stroke();
  ctx.lineCap = 'square';
  if (underlayStyle) {
    ctx.lineWidth = lineWidth + 2;
    ctx.strokeStyle = underlayStyle;
    stroke();
  }
  ctx.lineWidth = lineWidth;
  ctx.strokeStyle = strokeStyle;
  stroke();
}

/** 水平スパン集合に対して半透明パルス塗り・白斜線ハッチング・外周輪郭線（ズームアウト時は破線枠）を描画する */
function drawHatchedSpansRegion(
  ctx: CanvasRenderingContext2D,
  spans: ReadonlyArray<CessionSpan>,
  cam: CameraState,
  cssW: number,
  cssH: number,
  boardWidth: number,
  pulse: number,
  fillColor: string,
  borderColor: string,
  bboxStrokeColor: string,
  underlayColor?: string,
  boardHeight = boardWidth
): void {
  const drawH = Math.max(cam.zoom, 4);
  const minOff = (drawH - cam.zoom) * 0.5;
  const { minX, maxX, minY, maxY, visible } = visibleSpanView(spans, cam, cssW, cssH);

  // 1. ベース色（半透明パルス塗り）
  ctx.globalAlpha = 0.34 + pulse * 0.16;
  ctx.fillStyle = fillColor;
  for (const [y, rawX1, rawX2] of visible) {
    const x1 = Math.min(rawX1, rawX2);
    const x2 = Math.max(rawX1, rawX2);
    const sx = (x1 - cam.cx) * cam.zoom + cssW * 0.5 - minOff;
    const sy = (y - cam.cy) * cam.zoom + cssH * 0.5 - minOff;
    const sw = Math.max(drawH, (x2 - x1 + 1) * cam.zoom + minOff * 2);
    if (sx + sw < -4 || sy + drawH < -4 || sx > cssW + 4 || sy > cssH + 4) continue;
    ctx.fillRect(sx, sy, sw, drawH);
  }
  ctx.globalAlpha = 1;

  // 2. 白斜線ハッチング
  const hatch =
    cam.zoom >= 3 ? getDiagonalHatchPattern(ctx, 'rgba(255, 255, 255, 0.55)', undefined) : null;
  if (hatch) {
    ctx.fillStyle = hatch;
    for (const [y, rawX1, rawX2] of visible) {
      const x1 = Math.min(rawX1, rawX2);
      const x2 = Math.max(rawX1, rawX2);
      const sx = (x1 - cam.cx) * cam.zoom + cssW * 0.5;
      const sy = (y - cam.cy) * cam.zoom + cssH * 0.5;
      const sw = (x2 - x1 + 1) * cam.zoom;
      if (sx + sw < -4 || sy + cam.zoom < -4 || sx > cssW + 4 || sy > cssH + 4) continue;
      ctx.fillRect(sx, sy, sw, cam.zoom);
    }
  }

  // 3. 外周輪郭線、広域ズームアウト時は破線枠
  if (cam.zoom >= 3) {
    strokeSpansOutline(
      ctx,
      spans,
      cam,
      cssW,
      cssH,
      boardWidth,
      borderColor,
      Math.max(2.2, Math.min(4, cam.zoom * 0.18)),
      underlayColor,
      boardHeight
    );
  } else if (maxX >= minX && maxY >= minY) {
    const bx = (minX - cam.cx) * cam.zoom + cssW * 0.5 - 3;
    const by = (minY - cam.cy) * cam.zoom + cssH * 0.5 - 3;
    const bw = Math.max(8, (maxX - minX + 1) * cam.zoom + 6);
    const bh = Math.max(8, (maxY - minY + 1) * cam.zoom + 6);
    ctx.setLineDash([6, 4]);
    if (underlayColor) {
      ctx.lineWidth = 4.2;
      ctx.strokeStyle = underlayColor;
      ctx.strokeRect(bx, by, bw, bh);
    }
    ctx.lineWidth = 2.2;
    ctx.strokeStyle = bboxStrokeColor;
    ctx.strokeRect(bx, by, bw, bh);
    ctx.setLineDash([]);
  }
}

/** 割譲1方向分（失効斜線・有効領域・中核非中核化マーカー）を描画する */
const coreViews = new WeakMap<SpanView, {
  raw: SharedBoardBuffers['rawCells']; seq: number; rev?: number; terrain?: number; geography?: number; generation?: number;
  width: number; height: number; coords: number[];
}>();

export function visibleCessionCores(spans: readonly CessionSpan[], cam: CameraState,
  cssW: number, cssH: number, buffers: SharedBoardBuffers): readonly number[] {
  const view = visibleSpanView(spans, cam, cssW, cssH);
  const { boardWidth, boardHeight, fallbackRev, terrainRev, rawCells } = buffers;
  const old = coreViews.get(view);
  const seq = sabLoadSeq(buffers.ctrl);
  if (old && old.raw === rawCells && old.width === boardWidth && old.height === boardHeight &&
      old.seq === seq && !(seq & 1) && old.rev === fallbackRev && old.terrain === terrainRev && old.geography === buffers.geographyTerrainRev && old.generation === buffers.geographyRev) {
    return old.coords;
  }
  const halfW = (cssW * 0.5) / cam.zoom;
  const halfH = (cssH * 0.5) / cam.zoom;
  const minVisX = Math.max(0, Math.floor(cam.cx - halfW));
  const maxVisX = Math.min(boardWidth - 1, Math.ceil(cam.cx + halfW));
  const minVisY = Math.max(0, Math.floor(cam.cy - halfH));
  const maxVisY = Math.min(boardHeight - 1, Math.ceil(cam.cy + halfH));

  const coreCoords: number[] = [];
  const snap = sabTrySnapshotReadWithSeq(
    buffers.ctrl,
    () => {
      coreCoords.length = 0;
      for (const [y, rawX1, rawX2] of view.visible) {
        if (y < minVisY || y > maxVisY) continue;
        const x1 = Math.max(minVisX, Math.min(rawX1, rawX2));
        const x2 = Math.min(maxVisX, Math.max(rawX1, rawX2));
        if (x1 > x2) continue;
        const rowBase = y * boardWidth;
        for (let x = x1; x <= x2; x++) {
          const off = (rowBase + x) * CELL_BYTES;
          if ((buffers.rawCells[off + 3] & 1) !== 0) {
            coreCoords.push(x, y);
          }
        }
      }
      return true;
    },
    2
  );
  if (!snap.ok) return [];
  if (buffers.ctrl || fallbackRev !== undefined) {
    coreViews.set(view, { raw: rawCells, seq: snap.seq, rev: fallbackRev, terrain: terrainRev, geography: buffers.geographyTerrainRev, generation: buffers.geographyRev,
      width: boardWidth, height: boardHeight, coords: coreCoords });
  }
  return coreCoords;
}

function drawCessionOverlayRegion(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  boardWidth: number,
  region: CessionOverlayRegion,
  buffers: SharedBoardBuffers | null,
  pulse: number,
  boardHeight: number
): void {
  const targetHex =
    region.targetColorId !== null
      ? (PALETTE_HEX[region.targetColorId & 0xff] ?? '#38bdf8')
      : '#38bdf8';

  // 1. 失効済み領土（提案後に失われたマス）をグレー斜線で表示
  if (region.lostSpans && region.lostSpans.length > 0) {
    const lostPattern = getDiagonalHatchPattern(
      ctx,
      'rgba(148, 163, 184, 0.55)',
      'rgba(30, 41, 59, 0.45)'
    );
    ctx.fillStyle = lostPattern ?? 'rgba(71, 85, 105, 0.45)';
    const drawH = Math.max(cam.zoom, 3);
    const minOff = (drawH - cam.zoom) * 0.5;
    for (const [y, rawX1, rawX2] of visibleSpanView(region.lostSpans, cam, cssW, cssH).visible) {
      const x1 = Math.min(rawX1, rawX2);
      const x2 = Math.max(rawX1, rawX2);
      const sx = (x1 - cam.cx) * cam.zoom + cssW * 0.5 - minOff;
      const sy = (y - cam.cy) * cam.zoom + cssH * 0.5 - minOff;
      const sw = Math.max(drawH, (x2 - x1 + 1) * cam.zoom + minOff * 2);
      if (sx + sw < -4 || sy + drawH < -4 || sx > cssW + 4 || sy > cssH + 4) continue;
      ctx.fillRect(sx, sy, sw, drawH);
    }
  }

  // 2. 有効割譲対象領域（受取勢力色の半透明塗り＋斜線ハッチング＋外周輪郭線）
  if (region.activeSpans.length > 0) {
    const isAnnex = Boolean(region.isAnnexation);
    const accent = region.accentColor ?? (isAnnex ? '#f87171' : '#fde047');
    const borderColor = isAnnex
      ? `rgba(248, 113, 113, ${(0.8 + pulse * 0.2).toFixed(3)})`
      : region.accentColor
        ? accent
        : `rgba(253, 224, 71, ${(0.76 + pulse * 0.24).toFixed(3)})`;
    drawHatchedSpansRegion(
      ctx,
      region.activeSpans,
      cam,
      cssW,
      cssH,
      boardWidth,
      pulse,
      targetHex,
      borderColor,
      accent,
      undefined,
      boardHeight
    );

    // 3. ズーム時に「非中核化される中核マス」を強調表示
    if (
      cam.zoom >= 8 &&
      buffers &&
      buffers.boardWidth === boardWidth &&
      buffers.boardHeight === boardHeight
    ) {
      const coreCoords = visibleCessionCores(region.activeSpans, cam, cssW, cssH, buffers);
      if (coreCoords.length > 0) {
        ctx.strokeStyle = 'rgba(251, 146, 60, 0.95)';
        ctx.lineWidth = Math.max(1.5, Math.min(2.6, cam.zoom * 0.1));
        ctx.setLineDash([3, 2]);
        const rectSize = Math.max(2, cam.zoom - 3);
        for (let i = 0; i < coreCoords.length; i += 2) {
          const sx = (coreCoords[i] - cam.cx) * cam.zoom + cssW * 0.5;
          const sy = (coreCoords[i + 1] - cam.cy) * cam.zoom + cssH * 0.5;
          ctx.strokeRect(sx + 1.5, sy + 1.5, rectSize, rectSize);
        }
        ctx.setLineDash([]);
      }
    }
  }
}

/** 割譲編集・提案確認用のグラフィカルオーバーレイ（最大2方向の斜線ハッチング＋発光輪郭線＋中核非中核化マーカー）を描画する */
function drawCessionOverlay(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  boardWidth: number,
  overlay: CessionOverlayState,
  buffers: SharedBoardBuffers | null,
  now: number,
  reducedMotion: boolean,
  boardHeight = boardWidth
): void {
  const pulse = reducedMotion ? 0.65 : 0.5 + 0.5 * Math.sin(now * 0.0055);
  ctx.save();

  drawCessionOverlayRegion(ctx, cam, cssW, cssH, boardWidth, overlay, buffers, pulse, boardHeight);
  for (const region of overlay.regions ?? []) {
    drawCessionOverlayRegion(
      ctx,
      cam,
      cssW,
      cssH,
      boardWidth,
      region,
      buffers,
      pulse,
      boardHeight
    );
  }

  // 4. 矩形選択ドラッグ中のプレビュー枠
  if (overlay.rectDrag && overlay.rectDrag.active) {
    const clamped = clampRectToBoard(
      overlay.rectDrag.startX,
      overlay.rectDrag.startY,
      overlay.rectDrag.curX,
      overlay.rectDrag.curY,
      boardWidth,
      boardHeight
    );
    if (clamped) {
      const { minX: x1, minY: y1, maxX: x2, maxY: y2 } = clamped;
      const sx = (x1 - cam.cx) * cam.zoom + cssW * 0.5;
      const sy = (y1 - cam.cy) * cam.zoom + cssH * 0.5;
      const sw = (x2 - x1 + 1) * cam.zoom;
      const sh = (y2 - y1 + 1) * cam.zoom;
      const isRemove = overlay.rectDrag.mode === 'remove';
      ctx.fillStyle = isRemove ? 'rgba(239, 68, 68, 0.22)' : 'rgba(250, 204, 21, 0.22)';
      ctx.fillRect(sx, sy, sw, sh);
      ctx.setLineDash([5, 4]);
      ctx.lineWidth = 2;
      ctx.strokeStyle = isRemove ? '#f87171' : '#fde047';
      ctx.strokeRect(sx, sy, sw, sh);
      ctx.setLineDash([]);
      const w = x2 - x1 + 1;
      const h = y2 - y1 + 1;
      const rectLabel = `${isRemove ? '解除 ' : '割譲選択 '}${w}×${h}`;
      ctx.font = '700 12px "Segoe UI", "Hiragino Sans", sans-serif';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.lineWidth = 3;
      ctx.strokeStyle = 'rgba(9, 14, 26, 0.92)';
      ctx.fillStyle = isRemove ? '#fecaca' : '#fef08a';
      ctx.strokeText(rectLabel, sx + sw * 0.5, sy + sh * 0.5);
      ctx.fillText(rectLabel, sx + sw * 0.5, sy + sh * 0.5);
    }
  }

  ctx.restore();
}

/** 行動ログ・通知から指定された範囲を割譲モード風の斜線ハッチング＋発光輪郭線でハイライト描画する */
export function drawLogHighlightOverlay(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  boardWidth: number,
  cells: ReadonlyArray<[number, number]> | null | undefined,
  spans: ReadonlyArray<CessionSpan> | null | undefined,
  now: number,
  reducedMotion: boolean,
  tone: HighlightedLogTone = 'default',
  boardHeight = boardWidth
): void {
  const targetSpans =
    spans && spans.length > 0
      ? spans
      : cells && cells.length > 0
        ? getCachedHighlightSpansFromCells(cells, boardWidth, boardHeight)
        : [];
  if (targetSpans.length === 0) return;

  const pulse = reducedMotion ? 0.65 : 0.5 + 0.5 * Math.sin(now * 0.0055);
  const isDanger = tone === 'danger';
  const fillColor = isDanger ? '#ef4444' : '#38bdf8';
  const borderColor = isDanger
    ? `rgba(253, 224, 71, ${(0.82 + pulse * 0.18).toFixed(3)})`
    : `rgba(253, 224, 71, ${(0.76 + pulse * 0.24).toFixed(3)})`;

  ctx.save();
  drawHatchedSpansRegion(
    ctx,
    targetSpans,
    cam,
    cssW,
    cssH,
    boardWidth,
    pulse,
    fillColor,
    borderColor,
    isDanger ? '#f87171' : '#fde047',
    'rgba(9, 14, 26, 0.82)',
    boardHeight
  );
  ctx.restore();
}

/** 2D オーバーレイキャンバス（自動塗り範囲・複数選択・層数・勢力名・エフェクト）の1フレーム描画 */
export function renderOverlayFrame(params: OverlayRenderParams): OverlayRenderResult {
  const { canvas, dpr, cssW, cssH, cam, now, cache } = params;
  const activeFx = !level || params.timelapseMode
    ? []
    : params.fxList.filter((fx) => now - fx.startedAt < (fx.duration ?? 650));
  // タイムラプス再生中はライブ盤面の包囲・陥落一時演出を表示せず破棄する
  const activeSiegeFx = !level || params.timelapseMode
    ? []
    : (params.siegeFxList ?? []).filter((fx) => now - fx.startedAt < fx.durationMs);
  const hasActiveFx = activeFx.length > 0;
  const hasActiveSiegeFx = activeSiegeFx.length > 0;
  const hasTickSiege = Boolean(params.encirclementTicksMap && params.encirclementTicksMap.size > 0);
  const effectiveActiveMap =
    (params.encirclementAttackDiscountPct ?? 1) > 0 ? params.encirclementActiveMap : null;
  const encVersion = params.encirclementVersion ?? 0;
  const captureTicks = params.encirclementCaptureTicks ?? 0;
  const supplyCutLimitTicks = params.supplyCutAbandonTicks ?? 0;
  const siegeVis = resolveVisibleOngoingSiege(
    cache.siegeVisibilityCache,
    cam,
    cssW,
    cssH,
    params.encirclementTicksMap,
    effectiveActiveMap,
    encVersion,
    params.boardWidth,
    params.boardHeight,
    captureTicks,
    params.timelapseMode,
    params.supplyCutTicksMap,
    supplyCutLimitTicks
  );
  const hasOngoingSiege = siegeVis.hasOngoingSiege;
  const hasVisibleSiege = siegeVis.hasVisibleSiege;
  const hasLogHighlight = Boolean(
    !params.timelapseMode &&
      ((params.highlightedLogCells && params.highlightedLogCells.length > 0) ||
        (params.highlightedLogSpans && params.highlightedLogSpans.length > 0))
  );
  const hasCessionOverlay = Boolean(
    !params.timelapseMode &&
      params.cessionOverlay &&
      (params.cessionOverlay.activeSpans.length > 0 ||
        (params.cessionOverlay.lostSpans?.length ?? 0) > 0 ||
        params.cessionOverlay.regions?.some(r => r.activeSpans.length || r.lostSpans?.length) ||
        params.cessionOverlay.rectDrag?.active)
  );
  const visible = (spans?: readonly CessionSpan[] | null) =>
    !!spans?.length && visibleSpanView(spans, cam, cssW, cssH).visible.length > 0;
  const logSpans = params.highlightedLogSpans?.length ? params.highlightedLogSpans
    : hasLogHighlight && params.highlightedLogCells
      ? getCachedHighlightSpansFromCells(params.highlightedLogCells, params.boardWidth, params.boardHeight)
      : null;
  cache.visiblePulse = (hasLogHighlight && visible(logSpans)) ||
    (hasCessionOverlay && (visible(params.cessionOverlay?.activeSpans) ||
      params.cessionOverlay?.regions?.some(r => visible(r.activeSpans)) === true));
  const animateOverlay = (cache.visiblePulse || hasVisibleSiege) && !params.reducedMotion;

  const { width: targetW, height: targetH } = computeOverlayBackingSize(cssW, cssH, dpr);
  const resized = canvas.width !== targetW || canvas.height !== targetH;
  const camMoved = cam.cx !== cache.lastCx || cam.cy !== cache.lastCy || cam.zoom !== cache.lastZoom;
  // 同じ Map を更新する通知（改名・選択など）は labelDirty でも失効させる。
  const key = [
    canvas, dpr, cssW, cssH, cam.cx, cam.cy, cam.zoom, params.boardWidth, params.boardHeight,
    params.buffers, params.currentBufferGen, params.buffers?.terrainRev,
    params.fullBoardRevision ?? params.committedSabSeq,
    params.overlayMode === 2 ? params.visibleLayerRevision ?? params.boardRevision : undefined,
    params.overlayMode, params.timelapseMode, params.timelapseFrameId,
    params.timelapseRawCells?.raw, params.factionLabels, params.factionMap, params.allianceLabels,
    params.timelapseFactionMap, params.showFactionNames, params.pinnedFactionId, params.user?.faction_id,
    params.relationViewerFactionId,
    params.multiSelectActive, params.multiSelectCells, params.multiSelectCells.size, params.multiSelectPlan,
    ...(params.overlayMode === 7 ? [params.devRevision, params.devCommittedBufferGen,
      params.devTextureReady, params.committedDevCells] : []),
  ];
  const changed = resized || params.labelDirty || !cache.staticKey ||
    key.some((v, i) => cache.staticKey![i] !== v);
  if (changed) {
    cache.staticKey = key;
    // 配置の入力だけを比較する。外交色は描画時に解決するため再配置を要しない。
    const viewport = [canvas, dpr, cssW, cssH, cam.cx, cam.cy, cam.zoom, params.boardWidth,
      params.boardHeight, params.buffers, params.currentBufferGen, params.buffers?.terrainRev,
      params.fullBoardRevision, params.overlayMode, params.timelapseMode, params.timelapseFrameId];
    const placement: unknown[] = [...viewport, params.pinnedFactionId, params.user?.faction_id];
    for (const anchor of params.factionLabels) {
      // placeFactionLabels と同じ棄却範囲。画面外のアンカー移動は配置に影響しない。
      const x = (anchor.centerX - cam.cx) * cam.zoom + cssW * 0.5;
      const y = (anchor.centerY - cam.cy) * cam.zoom + cssH * 0.5;
      if (x < -2000 || x > cssW + 2000 || y < -120 || y > cssH + 120) continue;
      const id = anchor.factionId;
      placement.push(id, anchor.centerX, anchor.centerY, anchor.cellCount, anchor.spanW, anchor.spanH,
        anchor.isPrimary, params.allianceLabels?.get(id) ?? params.factionMap.get(id)?.name);
    }
    const differs = (prev: unknown[] | undefined, next: unknown[]) =>
      !prev || prev.length !== next.length || next.some((v, i) => v !== prev[i]);
    if (resized || params.timelapseMode || params.fullBoardRevision === undefined ||
        differs(cache.placementKey, placement)) cache.placedLabels = undefined;
    cache.placementKey = placement;
    const heat = [...viewport, params.overlayMode === 2 ? params.visibleLayerRevision : params.devRevision,
      params.devCommittedBufferGen, params.devTextureReady, params.committedDevCells,
      params.multiSelectActive, params.multiSelectCells, params.multiSelectCells.size, params.multiSelectPlan];
    if (resized || params.timelapseMode || params.fullBoardRevision === undefined ||
        params.multiSelectActive || differs(cache.heatKey, heat)) {
      cache.layerCells = undefined;
      cache.devCells = undefined;
      cache.heatmapValid = false;
    }
    cache.heatKey = heat;
  }
  if (
    !resized &&
    !camMoved &&
    !changed &&
    !hasActiveFx &&
    !cache.hadActiveFx &&
    !hasActiveSiegeFx &&
    !cache.hadActiveSiegeFx &&
    Boolean(cache.hadOngoingSiege) === hasOngoingSiege &&
    Boolean(cache.hadVisibleSiege) === hasVisibleSiege &&
    (!hasVisibleSiege || cache.lastEncirclementVersion === encVersion) &&
    // 点滅だけの更新は最大20Hz。カメラ・選択・エフェクトの更新は遅延させない。
    (!animateOverlay || (cache.lastPulseAt !== undefined && now - cache.lastPulseAt < 50)) &&
    cache.hadLogHighlight === hasLogHighlight &&
    Boolean(cache.hadCessionOverlay) === hasCessionOverlay &&
    cssW === cache.lastW &&
    cssH === cache.lastH
  ) {
    return {
      ctx: params.ctx,
      nextFxList: activeFx,
      nextSiegeFxList: activeSiegeFx,
      needsRetryRedraw: false,
    };
  }

  if (resized) {
    canvas.width = targetW;
    canvas.height = targetH;
  }
  cache.lastCx = cam.cx;
  cache.lastCy = cam.cy;
  cache.lastZoom = cam.zoom;
  cache.lastW = cssW;
  cache.lastH = cssH;
  cache.hadActiveFx = hasActiveFx;
  cache.hadActiveSiegeFx = hasActiveSiegeFx;
  cache.hadOngoingSiege = hasOngoingSiege;
  cache.hadVisibleSiege = hasVisibleSiege;
  cache.lastEncirclementVersion = encVersion;
  cache.hadLogHighlight = hasLogHighlight;
  cache.hadCessionOverlay = hasCessionOverlay;
  cache.lastPulseAt = animateOverlay ? now : undefined;

  const ctx = prepareOverlay(canvas, params.ctx, dpr, cssW, cssH);
  if (!ctx) {
    return {
      ctx: null,
      nextFxList: activeFx,
      nextSiegeFxList: activeSiegeFx,
      needsRetryRedraw: false,
    };
  }

  // 継続中の包囲エフェクト描画（画面内のみ・タイムラプス中は非表示）
  if (hasVisibleSiege) {
    const clusters =
      siegeVis.clusters ??
      (hasTickSiege && params.encirclementTicksMap
        ? getCachedSiegeClusters(
            params.encirclementTicksMap,
            encVersion,
            params.boardWidth,
            params.boardHeight,
            captureTicks
          )
        : getCachedActiveSiegeClusters(
            params.encirclementActiveMap,
            encVersion,
            params.boardWidth,
            params.boardHeight
          ));
    drawOngoingSiegeOverlay(
      ctx,
      cam,
      cssW,
      cssH,
      clusters,
      hasTickSiege ? captureTicks : 0,
      now,
      params.reducedMotion
    );
  }

  // 自動塗りの範囲・マス指定オーバーレイ描画（編集中は下書き、通常時は下書きプレビューまたは有効な個人設定を表示）
  const curUser = params.user;
  const isEditingTargets = params.autoPaintEditActive;
  const curDraftForOverlay = params.autoPaintDraft;
  const isDraftOverlay =
    !isEditingTargets &&
    !params.timelapseMode &&
    params.showAutoPaintTargets &&
    Boolean(curUser && curUser.faction_id > 0 && curUser.faction_allow_auto_paint !== false) &&
    curDraftForOverlay?.mode === 'targeted';
  const overlayTargets: AutoPaintTargets | null = isEditingTargets
    ? (curDraftForOverlay?.targets ?? null)
    : isDraftOverlay
      ? curDraftForOverlay!.targets
      : !params.timelapseMode &&
          params.showAutoPaintTargets &&
          curUser?.auto_paint_enabled &&
          curUser.faction_id > 0 &&
          curUser.faction_allow_auto_paint !== false &&
          curUser.auto_paint_mode === 'targeted' &&
          curUser.auto_paint_targets
        ? getCachedNormalizedAutoPaintTargets(curUser.auto_paint_targets)
        : null;

  if (overlayTargets && (overlayTargets.rects.length > 0 || overlayTargets.cells.length > 0)) {
    drawAutoPaintOverlay(
      ctx,
      cam,
      cssW,
      cssH,
      overlayTargets,
      isEditingTargets,
      isDraftOverlay,
      isEditingTargets ? params.autoPaintRectTransform : null,
      isEditingTargets ? params.autoPaintSelectedRectIndex : null,
      params.autoPaintShowResizeHandles ?? true
    );
  }

  if (isEditingTargets && params.autoPaintRectDrag && params.autoPaintRectDrag.active) {
    drawAutoPaintDragPreview(
      ctx,
      cam,
      cssW,
      cssH,
      params.autoPaintRectDrag,
      curDraftForOverlay,
      params.autoPaintBrushColor,
      params.buffers,
      curUser?.faction_id ?? 0,
      params.boardWidth,
      params.boardHeight
    );
  }

  const heatMode = (params.overlayMode === 2 || params.overlayMode === 7) &&
    cam.zoom >= LAYER_HEATMAP_VALUE_MIN_ZOOM;
  const hiddenHeatmapKeys = heatMode && cam.zoom >= 18 &&
    params.multiSelectActive && !params.timelapseMode && params.multiSelectCells.size
    ? new Set<number>() : undefined;
  if (params.multiSelectActive && !params.timelapseMode) {
    drawMultiSelectOverlay(ctx, cam, cssW, cssH, params, hiddenHeatmapKeys);
  }

  if (hasCessionOverlay && params.cessionOverlay) {
    drawCessionOverlay(
      ctx,
      cam,
      cssW,
      cssH,
      params.boardWidth,
      params.cessionOverlay,
      params.buffers,
      now,
      params.reducedMotion,
      params.boardHeight
    );
  }

  if (hasLogHighlight) {
    drawLogHighlightOverlay(
      ctx,
      cam,
      cssW,
      cssH,
      params.boardWidth,
      params.highlightedLogCells,
      params.highlightedLogSpans,
      now,
      params.reducedMotion,
      params.highlightedLogTone,
      params.boardHeight
    );
  }

  let needsRetryRedraw = false;
  // 静止中の外交色更新でも数字を再描画しない。等倍で最大16MiB。
  const reuse = heatMode && !params.timelapseMode && targetW * targetH <= 4194304 &&
    typeof ctx.drawImage === 'function' &&
    typeof document !== 'undefined' && !!document.createElement;
  if (!reuse) {
    cache.heatmap = undefined;
    cache.heatmapValid = false;
  }
  if (heatMode && !cache.heatmapValid) {
    let target = ctx;
    if (reuse) {
      const layer = cache.heatmap ??= document.createElement('canvas');
      if (layer.width !== targetW) layer.width = targetW;
      if (layer.height !== targetH) layer.height = targetH;
      target = prepareOverlay(layer, null, dpr, cssW, cssH) ?? ctx;
    }
    if (params.overlayMode === 2 && cam.zoom >= LAYER_HEATMAP_VALUE_MIN_ZOOM) {
      if (!params.timelapseMode && params.buffers) {
        needsRetryRedraw = drawLayerHeatmapValues(
          target,
          cam,
          cssW,
          cssH,
          params.buffers,
          params.committedSabSeq,
          params.hasPendingBoardUpload,
          hiddenHeatmapKeys,
          cache
        );
      } else if (params.timelapseMode && params.timelapseRawCells) {
        drawLayerHeatmapValuesFromRaw(
          target,
          cam,
          cssW,
          cssH,
          params.timelapseRawCells.raw,
          params.timelapseRawCells.boardWidth,
          params.timelapseRawCells.boardHeight
        );
      }
    } else if (
      params.overlayMode === 7 &&
      cam.zoom >= LAYER_HEATMAP_VALUE_MIN_ZOOM &&
      !params.timelapseMode &&
      params.buffers?.devCells
    ) {
      needsRetryRedraw = drawDevHeatmapValues(
        target,
        cam,
        cssW,
        cssH,
        params.buffers,
        params.committedSabSeq,
        params.hasPendingBoardUpload,
        params.currentBufferGen,
        params.devCommittedBufferGen,
        params.devTextureReady,
        params.committedDevCells,
        hiddenHeatmapKeys,
        cache
      );
    }
    cache.heatmapValid = target !== ctx && !needsRetryRedraw;
  }
  if (cache.heatmapValid && cache.heatmap) {
    ctx.save();
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.drawImage(cache.heatmap, 0, 0);
    ctx.restore();
  }

  if (
    params.timelapseMode &&
    params.showTimelapseWarLines &&
    params.timelapseWars &&
    params.timelapseWars.length > 0
  ) {
    renderTimelapseWarLines2d(ctx, {
      cam,
      cssW,
      cssH,
      anchors: params.factionLabels,
      wars: params.timelapseWars,
    });
  }

  if (
    params.overlayMode === 6 &&
    params.protectorates &&
    params.protectorates.length > 0
  ) {
    const factionColorById = new Map<number, number>();
    if (params.timelapseMode) {
      if (params.timelapseFrameFactions && params.timelapseFrameFactions.length > 0) {
        for (const f of params.timelapseFrameFactions) {
          factionColorById.set(f.id, f.color_id);
        }
      } else {
        for (const [id, meta] of params.timelapseFactionMap) {
          factionColorById.set(id, meta.color_id);
        }
      }
    } else {
      for (const [id, f] of params.factionMap) {
        factionColorById.set(id, f.color_id);
      }
    }
    renderProtectorateLines2d(ctx, {
      cam,
      cssW,
      cssH,
      anchors: params.factionLabels,
      protectorates: params.protectorates,
      factionColorById,
    });
  }

  if (params.showFactionNames) {
    drawFactionLabels(ctx, cam, cssW, cssH, params);
  }

  if (hasActiveFx) {
    drawMapEffects(ctx, cam, cssW, cssH, activeFx, now, params.reducedMotion);
  }

  if (hasActiveSiegeFx) {
    drawSiegeFx(ctx, cam, cssW, cssH, activeSiegeFx, now, params.reducedMotion || level === 1);
  }

  return {
    ctx,
    nextFxList: activeFx,
    nextSiegeFxList: activeSiegeFx,
    needsRetryRedraw,
  };
}
