import { formatAp } from './apFormat';
import {
  AutoPaintApMode,
  AutoPaintDraft,
  AutoPaintMode,
  AutoPaintPctStep,
  AutoPaintRect,
  AutoPaintStrategy,
  AutoPaintTargets,
  CELL_BYTES,
  MAX_LAYERS_LIMIT,
  normalizeAutoPaintTargets,
  PALETTE_SIZE,
  UserProfile,
} from './protocol';

/** 自動塗りの矩形範囲最大件数 */
export const MAX_AUTO_PAINT_RECTS = 32;
/** 自動塗りの個別マス最大件数 */
export const MAX_AUTO_PAINT_CELLS = 2000;
/** 自動塗りの矩形範囲合計面積上限 */
export const MAX_AUTO_PAINT_TOTAL_CELLS = 50_000;
/** 塊クリックキャプチャ時の最大走査セル数（自動塗り保存上限と同等） */
const MAX_AUTO_PAINT_CLUSTER_SCAN_CELLS =
  MAX_AUTO_PAINT_TOTAL_CELLS + MAX_AUTO_PAINT_CELLS;
/** 自動塗り範囲エディタの Undo 履歴最大件数 */
const MAX_AUTO_PAINT_UNDO = 40;
/** 自動塗りの消費割合4段階ステップ */
export const AUTO_PAINT_PCT_STEPS: ReadonlyArray<{ value: AutoPaintPctStep; label: string }> = [
  { value: 25, label: '小' },
  { value: 50, label: '中' },
  { value: 75, label: '大' },
  { value: 100, label: '全部' },
];
/** 自動塗りのデフォルト消費割合 */
const DEFAULT_AUTO_PAINT_PCT: AutoPaintPctStep = 50;
/** 自動塗りのデフォルト温存AP */
const DEFAULT_AUTO_PAINT_RESERVE_AP = 50;
/** 自動塗りの温存AP設定上限 */
export const MAX_AUTO_PAINT_RESERVE_AP = 9_999;

/** 任意の数値をもっとも近い4段階（25 / 50 / 75 / 100）へ正規化する */
export function normalizeAutoPaintPct(pct?: number | null): AutoPaintPctStep {
  if (typeof pct !== 'number' || !Number.isFinite(pct)) {
    return DEFAULT_AUTO_PAINT_PCT;
  }
  if (pct <= 37) return 25;
  if (pct <= 62) return 50;
  if (pct <= 87) return 75;
  return 100;
}

/** 消費割合に対応する日本語ラベル（小 / 中 / 大 / 全部）を返す */
export function getAutoPaintPctLabel(pct: number): string {
  const norm = normalizeAutoPaintPct(pct);
  return AUTO_PAINT_PCT_STEPS.find((s) => s.value === norm)?.label ?? '中';
}

/** 温存APを 0〜MAX_AUTO_PAINT_RESERVE_AP の整数へ正規化する */
export function normalizeAutoPaintReserveAp(reserveAp?: number | null): number {
  if (typeof reserveAp !== 'number' || !Number.isFinite(reserveAp)) {
    return DEFAULT_AUTO_PAINT_RESERVE_AP;
  }
  return Math.min(MAX_AUTO_PAINT_RESERVE_AP, Math.max(0, Math.trunc(reserveAp)));
}

/** 自動塗りのAP消費方式と設定値の短い要約文字列を返す */
export function formatAutoPaintApSummary(
  apMode: AutoPaintApMode,
  pct: number,
  reserveAp: number
): string {
  if (apMode === 'reserve') {
    return `${formatAp(normalizeAutoPaintReserveAp(reserveAp))}AP温存`;
  }
  const norm = normalizeAutoPaintPct(pct);
  return `${norm}%(${getAutoPaintPctLabel(norm)})`;
}

export type AutoPaintEditTool = 'cell' | 'rect' | 'capture' | 'eyedropper' | 'erase' | 'pan';
export type AutoPaintRectHandle = 'nw' | 'ne' | 'sw' | 'se';
export type AutoPaintCaptureColorMode = 'colors' | 'faction';
export type AutoPaintCaptureMergeMode = 'merge' | 'replace';
export type AutoPaintCaptureSelectMode = 'rect' | 'cluster';
export type AutoPaintCaptureLimitReason = 'rects' | 'area' | 'cells' | null;
/** キャプチャ時に通常状態で矩形圧縮対象とする最小同色面積 */
export const AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA = 9;

export interface CaptureAutoPaintTargetsResult {
  targets: AutoPaintTargets;
  capturedCells: number;
  truncatedCells: number;
  generatedRects: number;
  generatedCells: number;
  limitReason: AutoPaintCaptureLimitReason;
  changed: boolean;
}

export interface RawOwnedRectScan {
  rx1: number;
  ry1: number;
  rw: number;
  rh: number;
  capturedCells: number;
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
  rawBuf: Int16Array;
}

export interface RawOwnedClusterScan {
  keys: number[];
  colors: Uint8Array;
  boardWidth: number;
  boardHeight: number;
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
  truncated: boolean;
}

export interface OwnedColorGridSnapshot {
  minX: number;
  minY: number;
  width: number;
  height: number;
  capturedCells: number;
  colors: Int16Array;
}

export interface CaptureAutoPaintTargetsFromSnapshotParams {
  existingTargets: AutoPaintTargets;
  snapshot: OwnedColorGridSnapshot | null;
  colorMode?: AutoPaintCaptureColorMode;
  mergeMode?: AutoPaintCaptureMergeMode;
  replaceBounds?: { x1: number; y1: number; x2: number; y2: number } | null;
  maxRects?: number;
  maxTotalCells?: number;
  maxCells?: number;
}

export interface AutoPaintTargetsSummary {
  rectAreaTotal: number;
  uniqueCells: number;
  landCells: number;
  seaCells: number;
  actionableExpand: number;
  actionableReinforce: number;
  actionableRecolor: number;
  nonWarEnemyCells: number;
  alreadyDoneCells: number;
}

/** 戦争状態と生存勢力一覧に応じて自動塗り方針・対象勢力IDを正規化する */
export function resolveAutoPaintStrategy(params: {
  strategy: AutoPaintStrategy;
  strategyFactionId: number;
  myFactionId: number;
  warFactionIds: ReadonlySet<number>;
  existingFactionIds: ReadonlySet<number>;
}): { strategy: AutoPaintStrategy; strategyFactionId: number } {
  const { strategy, strategyFactionId, myFactionId, warFactionIds, existingFactionIds } = params;
  if (strategy === 'invade') {
    if (warFactionIds.size === 0) {
      return { strategy: 'default', strategyFactionId: 0 };
    }
    if (warFactionIds.size === 1) {
      return { strategy: 'invade', strategyFactionId: 0 };
    }
    if (strategyFactionId > 0 && warFactionIds.has(strategyFactionId)) {
      return { strategy: 'invade', strategyFactionId };
    }
    return { strategy: 'invade', strategyFactionId: 0 };
  }
  if (strategy === 'defend') {
    if (
      strategyFactionId > 0 &&
      strategyFactionId !== myFactionId &&
      existingFactionIds.has(strategyFactionId)
    ) {
      return { strategy: 'defend', strategyFactionId };
    }
    return { strategy: 'defend', strategyFactionId: 0 };
  }
  return { strategy: 'default', strategyFactionId: 0 };
}

/** 単一矩形の面積（セル数）を返す */
export function calcAutoPaintRectArea(r: AutoPaintRect): number {
  return (Math.abs(r.x2 - r.x1) + 1) * (Math.abs(r.y2 - r.y1) + 1);
}

/** 矩形配列の単純合計面積（重複含む、サーバー上限チェックと一致）を返す */
export function calcAutoPaintRectsArea(rects: readonly AutoPaintRect[]): number {
  return rects.reduce((sum, r) => sum + calcAutoPaintRectArea(r), 0);
}

/** 矩形を既存一覧へ追加・上書きしたときの予想合計面積を返す（同一座標の既存矩形は二重加算しない） */
export function calcProjectedUpsertRectsArea(
  rects: readonly AutoPaintRect[],
  nextRect: AutoPaintRect
): number {
  const nb = normalizeRectCoords(nextRect);
  const hasSameCoords = rects.some((r) => {
    const rb = normalizeRectCoords(r);
    return rb.x1 === nb.x1 && rb.y1 === nb.y1 && rb.x2 === nb.x2 && rb.y2 === nb.y2;
  });
  return hasSameCoords
    ? calcAutoPaintRectsArea(rects)
    : calcAutoPaintRectsArea(rects) + calcAutoPaintRectArea(nextRect);
}

/** 既存矩形 rectIndex を nextRect へ変形・移動したときの予想合計面積を返す（同一座標の別矩形への統合分を除外） */
export function calcProjectedTransformedRectsArea(
  rects: readonly AutoPaintRect[],
  rectIndex: number,
  nextRect: AutoPaintRect
): number {
  const nb = normalizeRectCoords(nextRect);
  let total = calcAutoPaintRectArea(nextRect);
  for (let i = 0; i < rects.length; i++) {
    if (i === rectIndex) continue;
    const rb = normalizeRectCoords(rects[i]);
    if (rb.x1 === nb.x1 && rb.y1 === nb.y1 && rb.x2 === nb.x2 && rb.y2 === nb.y2) {
      continue;
    }
    total += calcAutoPaintRectArea(rects[i]);
  }
  return total;
}

/** AutoPaintTargets を正規化しつつディープコピーする */
export function cloneAutoPaintTargets(t?: AutoPaintTargets | null): AutoPaintTargets {
  return normalizeAutoPaintTargets(t);
}

/** UserProfile から自動塗り下書きオブジェクトを生成する */
export function buildAutoPaintDraftFromUser(user: UserProfile | null): AutoPaintDraft {
  return {
    enabled: Boolean(user?.auto_paint_enabled),
    pct: normalizeAutoPaintPct(user?.auto_paint_pct),
    ap_mode: user?.auto_paint_ap_mode === 'reserve' ? 'reserve' : 'ratio',
    reserve_ap: normalizeAutoPaintReserveAp(user?.auto_paint_reserve_ap),
    mode: user?.auto_paint_mode ?? 'all',
    target_layers: user?.auto_paint_target_layers ?? 0,
    targets: cloneAutoPaintTargets(user?.auto_paint_targets),
    strategy: user?.auto_paint_strategy ?? 'default',
    strategy_faction_id: user?.auto_paint_strategy_faction_id ?? 0,
  };
}

/** WSイベントまたはHTTPレスポンスの自動塗り設定を検証・正規化して UserProfile へマージする */
export function applyAutoPaintSyncToUser(
  prev: UserProfile,
  payload: unknown
): UserProfile | null {
  if (!payload || typeof payload !== 'object' || Array.isArray(payload)) {
    return null;
  }
  const rec = payload as Record<string, unknown>;
  if (typeof rec.auto_paint_enabled !== 'boolean') {
    return null;
  }
  const incomingVersion =
    typeof rec.auto_paint_version === 'number' &&
    Number.isFinite(rec.auto_paint_version) &&
    rec.auto_paint_version >= 0
      ? Math.trunc(rec.auto_paint_version)
      : undefined;
  if (
    incomingVersion !== undefined &&
    typeof prev.auto_paint_version === 'number' &&
    Number.isFinite(prev.auto_paint_version) &&
    incomingVersion < prev.auto_paint_version
  ) {
    return null;
  }

  const pct = normalizeAutoPaintPct(
    typeof rec.auto_paint_pct === 'number' ? rec.auto_paint_pct : prev.auto_paint_pct
  );
  const apMode: AutoPaintApMode =
    rec.auto_paint_ap_mode === 'reserve'
      ? 'reserve'
      : rec.auto_paint_ap_mode === 'ratio'
        ? 'ratio'
        : prev.auto_paint_ap_mode === 'reserve'
          ? 'reserve'
          : 'ratio';
  const reserveAp = normalizeAutoPaintReserveAp(
    typeof rec.auto_paint_reserve_ap === 'number'
      ? rec.auto_paint_reserve_ap
      : prev.auto_paint_reserve_ap
  );
  const mode: AutoPaintMode =
    rec.auto_paint_mode === 'targeted'
      ? 'targeted'
      : rec.auto_paint_mode === 'all'
        ? 'all'
        : (prev.auto_paint_mode ?? 'all');
  const targetLayers =
    typeof rec.auto_paint_target_layers === 'number' &&
    Number.isFinite(rec.auto_paint_target_layers)
      ? Math.min(MAX_LAYERS_LIMIT, Math.max(0, Math.trunc(rec.auto_paint_target_layers)))
      : (prev.auto_paint_target_layers ?? 0);
  const targets =
    rec.auto_paint_targets !== undefined
      ? normalizeAutoPaintTargets(rec.auto_paint_targets as AutoPaintTargets)
      : normalizeAutoPaintTargets(prev.auto_paint_targets);
  const strategy: AutoPaintStrategy =
    rec.auto_paint_strategy === 'invade' ||
    rec.auto_paint_strategy === 'defend' ||
    rec.auto_paint_strategy === 'default'
      ? rec.auto_paint_strategy
      : (prev.auto_paint_strategy ?? 'default');
  const strategyFactionId =
    strategy === 'default'
      ? 0
      : typeof rec.auto_paint_strategy_faction_id === 'number' &&
          Number.isFinite(rec.auto_paint_strategy_faction_id)
        ? Math.max(0, Math.trunc(rec.auto_paint_strategy_faction_id))
        : (prev.auto_paint_strategy_faction_id ?? 0);

  return {
    ...prev,
    auto_paint_enabled: rec.auto_paint_enabled,
    auto_paint_pct: pct,
    auto_paint_ap_mode: apMode,
    auto_paint_reserve_ap: reserveAp,
    auto_paint_mode: mode,
    auto_paint_target_layers: targetLayers,
    auto_paint_targets: targets,
    auto_paint_strategy: strategy,
    auto_paint_strategy_faction_id: strategyFactionId,
    ...(incomingVersion !== undefined
      ? { auto_paint_version: incomingVersion }
      : typeof prev.auto_paint_version === 'number'
        ? { auto_paint_version: prev.auto_paint_version }
        : {}),
  };
}

/** 2つの AutoPaintTargets が順序・座標・色指定まで一致するか判定する */
export function areAutoPaintTargetsEqual(a: AutoPaintTargets, b: AutoPaintTargets): boolean {
  if ((a.alliance_support ?? true) !== (b.alliance_support ?? true)) return false;
  if (a.rects.length !== b.rects.length || a.cells.length !== b.cells.length) {
    return false;
  }
  for (let i = 0; i < a.rects.length; i++) {
    const ra = a.rects[i];
    const rb = b.rects[i];
    if (
      ra.x1 !== rb.x1 ||
      ra.y1 !== rb.y1 ||
      ra.x2 !== rb.x2 ||
      ra.y2 !== rb.y2 ||
      (ra.color_id ?? null) !== (rb.color_id ?? null)
    ) {
      return false;
    }
  }
  for (let i = 0; i < a.cells.length; i++) {
    const ca = a.cells[i];
    const cb = b.cells[i];
    if (
      ca.x !== cb.x ||
      ca.y !== cb.y ||
      (ca.color_id ?? null) !== (cb.color_id ?? null)
    ) {
      return false;
    }
  }
  return true;
}

/** 編集済みの項目だけ元の比較値を維持し、未編集項目は比較元ごと更新する。 */
export function resumeAutoPaintDraft(draft: AutoPaintDraft, latest: AutoPaintDraft): AutoPaintDraft {
  const baseValues = draft.editBase;
  if (!baseValues) return draft;
  const next = { ...draft };
  const editBase = { ...baseValues };
  function follow<K extends keyof typeof editBase>(key: K) {
    const untouched = key === 'targets'
      ? areAutoPaintTargetsEqual(draft.targets, editBase.targets)
      : draft[key] === editBase[key];
    if (untouched) {
      next[key] = latest[key];
      editBase[key] = latest[key];
    }
  }
  for (const key of Object.keys(baseValues) as (keyof typeof editBase)[]) follow(key);
  return { ...next, editBase };
}

/** 2つの AutoPaintDraft が全フィールド一致するか判定する */
export function areAutoPaintDraftsEqual(a: AutoPaintDraft, b: AutoPaintDraft): boolean {
  return (
    a.enabled === b.enabled &&
    a.pct === b.pct &&
    a.ap_mode === b.ap_mode &&
    a.reserve_ap === b.reserve_ap &&
    a.mode === b.mode &&
    a.target_layers === b.target_layers &&
    // 範囲モードでは通常モード用の方針設定を使用・表示しないため比較対象外とする
    (a.mode !== 'all' ||
      (a.strategy === b.strategy && a.strategy_faction_id === b.strategy_faction_id)) &&
    areAutoPaintTargetsEqual(a.targets, b.targets)
  );
}

/** Bresenham アルゴリズムで2点間の全格子点を重複なく列挙する */
export function rasterizeLine(
  x0: number,
  y0: number,
  x1: number,
  y1: number
): Array<{ x: number; y: number }> {
  const pts: Array<{ x: number; y: number }> = [];
  let cx = Math.trunc(x0);
  let cy = Math.trunc(y0);
  const tx = Math.trunc(x1);
  const ty = Math.trunc(y1);
  const dx = Math.abs(tx - cx);
  const dy = Math.abs(ty - cy);
  const sx = cx < tx ? 1 : -1;
  const sy = cy < ty ? 1 : -1;
  let err = dx - dy;

  while (true) {
    pts.push({ x: cx, y: cy });
    if (cx === tx && cy === ty) break;
    const e2 = err * 2;
    if (e2 > -dy) {
      err -= dy;
      cx += sx;
    }
    if (e2 < dx) {
      err += dx;
      cy += sy;
    }
  }
  return pts;
}

/** 指定座標を含む最前面（末尾側）の矩形インデックスを返す（なければ -1） */
export function findTopAutoPaintRectAt(rects: AutoPaintRect[], bx: number, by: number): number {
  for (let i = rects.length - 1; i >= 0; i--) {
    const r = rects[i];
    const x1 = Math.min(r.x1, r.x2);
    const x2 = Math.max(r.x1, r.x2);
    const y1 = Math.min(r.y1, r.y2);
    const y2 = Math.max(r.y1, r.y2);
    if (bx >= x1 && bx <= x2 && by >= y1 && by <= y2) {
      return i;
    }
  }
  return -1;
}

/**
 * 指定座標の自動塗りターゲットを削除する。
 * 個別マスがあれば個別マスだけ削除して終了し（下の矩形を巻き込まない）、
 * 個別マスがなく rectsAllowed !== false の場合のみ最前面の矩形を1件削除する。
 */
export function eraseAutoPaintTargetAt(
  targets: AutoPaintTargets,
  bx: number,
  by: number,
  opts?: { rectsAllowed?: boolean }
): {
  targets: AutoPaintTargets;
  changed: boolean;
  erasedKind: 'cell' | 'rect' | null;
  erasedRectIndex: number;
} {
  if (targets.cells.some((c) => c.x === bx && c.y === by)) {
    return {
      targets: {
        ...targets,
        rects: targets.rects,
        cells: targets.cells.filter((c) => !(c.x === bx && c.y === by)),
      },
      changed: true,
      erasedKind: 'cell',
      erasedRectIndex: -1,
    };
  }

  if (opts?.rectsAllowed !== false) {
    const hitIdx = findTopAutoPaintRectAt(targets.rects, bx, by);
    if (hitIdx >= 0) {
      return {
        targets: {
          ...targets,
          rects: targets.rects.filter((_, idx) => idx !== hitIdx),
          cells: targets.cells,
        },
        changed: true,
        erasedKind: 'rect',
        erasedRectIndex: hitIdx,
      };
    }
  }

  return {
    targets,
    changed: false,
    erasedKind: null,
    erasedRectIndex: -1,
  };
}

/** 矩形配列の要素順序を移動した新しい配列を返す */
export function reorderAutoPaintRect(
  rects: AutoPaintRect[],
  fromIdx: number,
  toIdx: number
): AutoPaintRect[] {
  if (
    fromIdx < 0 ||
    fromIdx >= rects.length ||
    toIdx < 0 ||
    toIdx >= rects.length ||
    fromIdx === toIdx
  ) {
    return rects;
  }
  const next = rects.slice();
  const [moved] = next.splice(fromIdx, 1);
  next.splice(toIdx, 0, moved);
  return next;
}

/**
 * 同一座標矩形の上書き・追加を行う。
 * 既存矩形の後続に交差する矩形がある場合は最前面（末尾）へ移動して優先順位を保つ。
 */
export function upsertAutoPaintRect(
  rects: AutoPaintRect[],
  nextRect: AutoPaintRect
): {
  rects: AutoPaintRect[];
  status: 'added' | 'updated' | 'unchanged';
  selectedIndex: number;
  movedToFront: boolean;
} {
  const nb = normalizeRectCoords(nextRect);
  const normRect: AutoPaintRect = {
    x1: nb.x1,
    y1: nb.y1,
    x2: nb.x2,
    y2: nb.y2,
    ...(typeof nextRect.color_id === 'number' ? { color_id: nextRect.color_id } : {}),
  };
  const existingIdx = rects.findIndex((r) => {
    const rb = normalizeRectCoords(r);
    return rb.x1 === nb.x1 && rb.y1 === nb.y1 && rb.x2 === nb.x2 && rb.y2 === nb.y2;
  });
  if (existingIdx < 0) {
    return {
      rects: [...rects, normRect],
      status: 'added',
      selectedIndex: rects.length,
      movedToFront: false,
    };
  }
  const prevCid = rects[existingIdx].color_id ?? null;
  const nextCid = normRect.color_id ?? null;
  let occludedByLater = false;
  for (let i = existingIdx + 1; i < rects.length; i++) {
    if (rectsIntersect(nb, normalizeRectCoords(rects[i]))) {
      occludedByLater = true;
      break;
    }
  }
  if (occludedByLater) {
    const nextRects = [...rects.filter((_, i) => i !== existingIdx), normRect];
    return {
      rects: nextRects,
      status: 'updated',
      selectedIndex: nextRects.length - 1,
      movedToFront: true,
    };
  }
  if (prevCid === nextCid) {
    return {
      rects,
      status: 'unchanged',
      selectedIndex: existingIdx,
      movedToFront: false,
    };
  }
  return {
    rects: rects.map((r, i) => (i === existingIdx ? normRect : r)),
    status: 'updated',
    selectedIndex: existingIdx,
    movedToFront: false,
  };
}

/** Undo スタックへディープコピーしたスナップショットを追加し、最大件数に収める */
export function pushAutoPaintUndo(
  stack: AutoPaintTargets[],
  snapshot: AutoPaintTargets,
  maxLen: number = MAX_AUTO_PAINT_UNDO
): AutoPaintTargets[] {
  const cloned = cloneAutoPaintTargets(snapshot);
  const next = [...stack, cloned];
  if (next.length > maxLen) {
    return next.slice(next.length - maxLen);
  }
  return next;
}

/**
 * サーバー側 AutoPaintMode::Targeted と同じ優先順位（個別マス末尾→先頭、次に矩形末尾→先頭）で
 * 重複排除しつつターゲット内の陸地・海域・各アクション対象マス数を集計する。
 */
export function summarizeAutoPaintTargets(params: {
  targets: AutoPaintTargets;
  rawCells: Uint8Array | null;
  boardWidth: number;
  boardHeight: number;
  myFactionId: number;
  warFactionIds: ReadonlySet<number>;
  maxLayers: number;
  targetLayers: number;
  canRecolor: boolean;
}): AutoPaintTargetsSummary {
  const {
    targets,
    rawCells,
    myFactionId,
    warFactionIds,
    maxLayers,
    targetLayers,
    canRecolor,
  } = params;
  const boardWidth = params.boardWidth;
  const boardHeight = params.boardHeight;

  const rectAreaTotal = calcAutoPaintRectsArea(targets.rects);
  const effectiveLimit = targetLayers === 0 ? maxLayers : Math.min(targetLayers, maxLayers);

  let landCells = 0;
  let seaCells = 0;
  let actionableExpand = 0;
  let actionableReinforce = 0;
  let actionableRecolor = 0;
  let nonWarEnemyCells = 0;
  let alreadyDoneCells = 0;

  if (boardWidth <= 0 || boardHeight <= 0) {
    return {
      rectAreaTotal,
      uniqueCells: 0,
      landCells: 0,
      seaCells: 0,
      actionableExpand: 0,
      actionableReinforce: 0,
      actionableRecolor: 0,
      nonWarEnemyCells: 0,
      alreadyDoneCells: 0,
    };
  }

  const seen = new Set<number>();

  const classifyCell = (x: number, y: number, desiredColor: number | null) => {
    if (!rawCells) return;
    const off = (y * boardWidth + x) * CELL_BYTES;
    if (off + 5 >= rawCells.length) return;
    const terrain = rawCells[off] & 1;
    if (terrain !== 1) {
      seaCells += 1;
      return;
    }
    landCells += 1;
    const colorId = rawCells[off + 1] & 0xff;
    const layers = rawCells[off + 2];
    const factionId = rawCells[off + 4] | (rawCells[off + 5] << 8);

    if (myFactionId > 0 && factionId === myFactionId) {
      const needsReinforce = layers < effectiveLimit;
      const needsRecolor = canRecolor && desiredColor !== null && colorId !== desiredColor;
      if (needsReinforce) actionableReinforce += 1;
      if (needsRecolor) actionableRecolor += 1;
      if (!needsReinforce && !needsRecolor) alreadyDoneCells += 1;
    } else if (factionId === 0 || (myFactionId > 0 && warFactionIds.has(factionId))) {
      actionableExpand += 1;
    } else {
      nonWarEnemyCells += 1;
    }
  };

  for (let i = targets.cells.length - 1; i >= 0; i--) {
    const c = targets.cells[i];
    if (c.x < 0 || c.y < 0 || c.x >= boardWidth || c.y >= boardHeight) continue;
    const key = c.y * boardWidth + c.x;
    if (seen.has(key)) continue;
    seen.add(key);
    classifyCell(c.x, c.y, typeof c.color_id === 'number' ? c.color_id : null);
  }

  for (let i = targets.rects.length - 1; i >= 0; i--) {
    const r = targets.rects[i];
    const x1 = Math.max(0, Math.min(r.x1, r.x2));
    const x2 = Math.min(boardWidth - 1, Math.max(r.x1, r.x2));
    const y1 = Math.max(0, Math.min(r.y1, r.y2));
    const y2 = Math.min(boardHeight - 1, Math.max(r.y1, r.y2));
    if (x1 > x2 || y1 > y2) continue;
    const desired = typeof r.color_id === 'number' ? r.color_id : null;
    for (let y = y1; y <= y2; y++) {
      for (let x = x1; x <= x2; x++) {
        const key = y * boardWidth + x;
        if (seen.has(key)) continue;
        seen.add(key);
        classifyCell(x, y, desired);
      }
    }
  }

  return {
    rectAreaTotal,
    uniqueCells: seen.size,
    landCells,
    seaCells,
    actionableExpand,
    actionableReinforce,
    actionableRecolor,
    nonWarEnemyCells,
    alreadyDoneCells,
  };
}

export interface DirtyBoardRect {
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
}

/**
 * 盤面差分矩形群が自動塗りの対象範囲（矩形または個別セル）と交差し得るかを判定する。
 * 境界が不正・空の場合は安全側（再集計する）として `true` を返す。
 */
export function autoPaintTargetsIntersectDirtyRects(
  targets: AutoPaintTargets | null | undefined,
  dirtyRects: ReadonlyArray<DirtyBoardRect> | null | undefined
): boolean {
  if (!dirtyRects || dirtyRects.length === 0) return true;
  if (!targets) return true;
  if (targets.rects.length === 0 && targets.cells.length === 0) return false;
  for (let i = 0; i < dirtyRects.length; i++) {
    const d = dirtyRects[i];
    if (
      !Number.isFinite(d.minX) ||
      !Number.isFinite(d.minY) ||
      !Number.isFinite(d.maxX) ||
      !Number.isFinite(d.maxY) ||
      d.minX > d.maxX ||
      d.minY > d.maxY
    ) {
      return true;
    }
    for (let j = 0; j < targets.rects.length; j++) {
      const r = targets.rects[j];
      const rx1 = Math.min(r.x1, r.x2);
      const rx2 = Math.max(r.x1, r.x2);
      const ry1 = Math.min(r.y1, r.y2);
      const ry2 = Math.max(r.y1, r.y2);
      if (d.minX <= rx2 && d.maxX >= rx1 && d.minY <= ry2 && d.maxY >= ry1) {
        return true;
      }
    }
    for (let j = 0; j < targets.cells.length; j++) {
      const c = targets.cells[j];
      if (c.x >= d.minX && c.x <= d.maxX && c.y >= d.minY && c.y <= d.maxY) {
        return true;
      }
    }
  }
  return false;
}

/**
 * 指定矩形範囲内に含まれる自勢力・陸地マスの総数を返す
 */
export function countOwnedCellsInRect(
  rawCells: Uint8Array,
  boardWidth: number,
  myFactionId: number,
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  boardHeight: number = boardWidth
): number {
  if (
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    myFactionId <= 0 ||
    rawCells.length < boardWidth * boardHeight * CELL_BYTES
  ) {
    return 0;
  }
  const ix1 = Math.trunc(x1);
  const iy1 = Math.trunc(y1);
  const ix2 = Math.trunc(x2);
  const iy2 = Math.trunc(y2);
  const rx1 = Math.max(0, Math.min(ix1, ix2));
  const rx2 = Math.min(boardWidth - 1, Math.max(ix1, ix2));
  const ry1 = Math.max(0, Math.min(iy1, iy2));
  const ry2 = Math.min(boardHeight - 1, Math.max(iy1, iy2));
  if (rx1 > rx2 || ry1 > ry2) return 0;

  let count = 0;
  for (let y = ry1; y <= ry2; y++) {
    const rowBase = y * boardWidth;
    for (let x = rx1; x <= rx2; x++) {
      const off = (rowBase + x) * CELL_BYTES;
      if ((rawCells[off] & 1) !== 1) continue;
      const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
      if (fid === myFactionId) {
        count += 1;
      }
    }
  }
  return count;
}

interface NormalizedRectBounds {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
}

function normalizeRectCoords(r: { x1: number; y1: number; x2: number; y2: number }): NormalizedRectBounds {
  return {
    x1: Math.min(r.x1, r.x2),
    y1: Math.min(r.y1, r.y2),
    x2: Math.max(r.x1, r.x2),
    y2: Math.max(r.y1, r.y2),
  };
}

function rectsIntersect(a: NormalizedRectBounds, b: NormalizedRectBounds): boolean {
  return a.x1 <= b.x2 && a.x2 >= b.x1 && a.y1 <= b.y2 && a.y2 >= b.y1;
}

function rectCoordKey(x1: number, y1: number, x2: number, y2: number): string {
  return `${x1},${y1},${x2},${y2}`;
}

function makeCaptureRect(
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  color: number,
  colorMode: AutoPaintCaptureColorMode
): AutoPaintRect {
  return colorMode === 'faction'
    ? { x1, y1, x2, y2 }
    : { x1, y1, x2, y2, color_id: color };
}

function findExactAutoPaintRectIndex(
  rects: readonly NormalizedRectBounds[],
  x1: number,
  y1: number,
  x2: number,
  y2: number
): number {
  for (let i = 0; i < rects.length; i++) {
    const r = rects[i];
    if (r.x1 === x1 && r.y1 === y1 && r.x2 === x2 && r.y2 === y2) {
      return i;
    }
  }
  return -1;
}

/**
 * 選択矩形内の自勢力・陸地マスの色グリッドを生バッファのまま高速スキャンする。
 * SeqLock スナップショット読み取り内では最小限の読み取りだけを行い、トリミングはロック外へ逃がす。
 */
export function scanOwnedColorsInRect(
  rawCells: Uint8Array,
  boardWidth: number,
  myFactionId: number,
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  colorMode: AutoPaintCaptureColorMode = 'colors',
  boardHeight: number = boardWidth
): RawOwnedRectScan | null {
  if (
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    myFactionId <= 0 ||
    rawCells.length < boardWidth * boardHeight * CELL_BYTES
  ) {
    return null;
  }

  const ix1 = Math.trunc(x1);
  const iy1 = Math.trunc(y1);
  const ix2 = Math.trunc(x2);
  const iy2 = Math.trunc(y2);
  const rx1 = Math.max(0, Math.min(ix1, ix2));
  const rx2 = Math.min(boardWidth - 1, Math.max(ix1, ix2));
  const ry1 = Math.max(0, Math.min(iy1, iy2));
  const ry2 = Math.min(boardHeight - 1, Math.max(iy1, iy2));
  if (rx1 > rx2 || ry1 > ry2) return null;

  const rw = rx2 - rx1 + 1;
  const rh = ry2 - ry1 + 1;
  const rawBuf = new Int16Array(rw * rh);
  rawBuf.fill(-1);

  let capturedCells = 0;
  let minX = boardWidth;
  let minY = boardHeight;
  let maxX = -1;
  let maxY = -1;

  for (let y = ry1; y <= ry2; y++) {
    const rowBase = y * boardWidth;
    const localRow = (y - ry1) * rw;
    for (let x = rx1; x <= rx2; x++) {
      const off = (rowBase + x) * CELL_BYTES;
      if ((rawCells[off] & 1) !== 1) continue;
      const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
      if (fid !== myFactionId) continue;
      rawBuf[localRow + (x - rx1)] = colorMode === 'faction' ? 0 : (rawCells[off + 1] & 0xff);
      capturedCells += 1;
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
    }
  }

  if (capturedCells === 0) return null;
  return { rx1, ry1, rw, rh, capturedCells, minX, minY, maxX, maxY, rawBuf };
}

/**
 * scanOwnedColorsInRect の生スキャン結果を外接矩形サイズへトリミングする（SeqLock 外で実行）。
 */
export function trimOwnedColorGrid(scan: RawOwnedRectScan | null): OwnedColorGridSnapshot | null {
  if (!scan || scan.capturedCells === 0) return null;
  const { rx1, ry1, rw, rh, capturedCells, minX, minY, maxX, maxY, rawBuf } = scan;
  const width = maxX - minX + 1;
  const height = maxY - minY + 1;
  let colors: Int16Array;
  if (width === rw && height === rh) {
    colors = rawBuf;
  } else {
    colors = new Int16Array(width * height);
    const xOff = minX - rx1;
    for (let y = 0; y < height; y++) {
      const srcStart = (minY - ry1 + y) * rw + xOff;
      colors.set(rawBuf.subarray(srcStart, srcStart + width), y * width);
    }
  }
  return { minX, minY, width, height, capturedCells, colors };
}

/**
 * 開始座標から8近傍で陸続きの自勢力領土クラスタと色を収集する（SeqLock 内での軽量読み取り用）。
 */
export function scanOwnedClusterCells(
  rawCells: Uint8Array,
  boardWidth: number,
  myFactionId: number,
  startX: number,
  startY: number,
  colorMode: AutoPaintCaptureColorMode = 'colors',
  maxCells: number = MAX_AUTO_PAINT_CLUSTER_SCAN_CELLS,
  boardHeight: number = boardWidth
): RawOwnedClusterScan | null {
  if (
    myFactionId <= 0 ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    startX < 0 ||
    startY < 0 ||
    startX >= boardWidth ||
    startY >= boardHeight
  ) {
    return null;
  }
  const total = boardWidth * boardHeight;
  if (rawCells.length < total * CELL_BYTES) return null;

  const ix = Math.trunc(startX);
  const iy = Math.trunc(startY);
  const startKey = iy * boardWidth + ix;
  const startOff = startKey * CELL_BYTES;
  if ((rawCells[startOff] & 1) !== 1) return null;
  const startFid = rawCells[startOff + 4] | (rawCells[startOff + 5] << 8);
  if (startFid !== myFactionId) return null;

  const limit = Math.max(1, Math.trunc(maxCells));
  const visited = new Uint8Array(total);
  visited[startKey] = 1;
  const keys: number[] = [startKey];
  const colorList: number[] = [colorMode === 'faction' ? 0 : (rawCells[startOff + 1] & 0xff)];
  let minX = ix;
  let maxX = ix;
  let minY = iy;
  let maxY = iy;
  let head = 0;
  let truncated = false;

  bfs: while (head < keys.length) {
    const key = keys[head++];
    const y = Math.floor(key / boardWidth);
    const x = key - y * boardWidth;
    const bx1 = Math.max(0, x - 1);
    const bx2 = Math.min(boardWidth - 1, x + 1);
    const by1 = Math.max(0, y - 1);
    const by2 = Math.min(boardHeight - 1, y + 1);
    for (let ny = by1; ny <= by2; ny++) {
      const rowBase = ny * boardWidth;
      for (let nx = bx1; nx <= bx2; nx++) {
        const nKey = rowBase + nx;
        if (visited[nKey] !== 0) continue;
        const off = nKey * CELL_BYTES;
        if ((rawCells[off] & 1) !== 1) continue;
        const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
        if (fid === myFactionId) {
          if (keys.length >= limit) {
            truncated = true;
            break bfs;
          }
          visited[nKey] = 1;
          keys.push(nKey);
          colorList.push(colorMode === 'faction' ? 0 : (rawCells[off + 1] & 0xff));
          if (nx < minX) minX = nx;
          if (nx > maxX) maxX = nx;
          if (ny < minY) minY = ny;
          if (ny > maxY) maxY = ny;
        }
      }
    }
  }

  return {
    keys,
    colors: Uint8Array.from(colorList),
    boardWidth,
    boardHeight,
    minX,
    minY,
    maxX,
    maxY,
    truncated,
  };
}

/**
 * 塊スキャン結果から OwnedColorGridSnapshot を構築する（SeqLock 外で実行）。
 */
export function buildOwnedColorGridFromClusterScan(
  scan: RawOwnedClusterScan | null
): OwnedColorGridSnapshot | null {
  if (!scan || scan.keys.length === 0) return null;
  const { keys, colors: scannedColors, minX, minY, maxX, maxY } = scan;
  const stride = scan.boardWidth;
  const width = maxX - minX + 1;
  const height = maxY - minY + 1;
  const colors = new Int16Array(width * height);
  colors.fill(-1);
  for (let i = 0; i < keys.length; i++) {
    const k = keys[i];
    const y = Math.floor(k / stride);
    const x = k - y * stride;
    colors[(y - minY) * width + (x - minX)] = scannedColors[i];
  }
  return {
    minX,
    minY,
    width,
    height,
    capturedCells: keys.length,
    colors,
  };
}

/**
 * 抽出済みの自勢力色スナップショットから同色矩形圧縮＋個別マス展開を行い、
 * 既存ターゲットへ追加・上書きマージする（盤面参照・SeqLock 不要の純粋計算）。
 */
export function captureAutoPaintTargetsFromSnapshot(
  params: CaptureAutoPaintTargetsFromSnapshotParams
): CaptureAutoPaintTargetsResult {
  const {
    existingTargets,
    snapshot,
    colorMode = 'colors',
    mergeMode = 'merge',
    replaceBounds = null,
    maxRects = MAX_AUTO_PAINT_RECTS,
    maxTotalCells = MAX_AUTO_PAINT_TOTAL_CELLS,
    maxCells = MAX_AUTO_PAINT_CELLS,
  } = params;

  if (!snapshot || snapshot.capturedCells === 0) {
    return {
      targets: existingTargets,
      capturedCells: 0,
      truncatedCells: 0,
      generatedRects: 0,
      generatedCells: 0,
      limitReason: null,
      changed: false,
    };
  }

  const { minX, minY, width: w, height: h, capturedCells, colors: initialGrid } = snapshot;
  const maxX = minX + w - 1;
  const maxY = minY + h - 1;
  const normReplaceBounds = replaceBounds ? normalizeRectCoords(replaceBounds) : null;
  const isInReplaceBounds = (x: number, y: number): boolean =>
    normReplaceBounds !== null &&
    x >= normReplaceBounds.x1 &&
    x <= normReplaceBounds.x2 &&
    y >= normReplaceBounds.y1 &&
    y <= normReplaceBounds.y2;
  const isRectInsideReplaceBounds = (b: NormalizedRectBounds): boolean =>
    normReplaceBounds !== null &&
    b.x1 >= normReplaceBounds.x1 &&
    b.x2 <= normReplaceBounds.x2 &&
    b.y1 >= normReplaceBounds.y1 &&
    b.y2 <= normReplaceBounds.y2;

  const isCapturedCoord = (x: number, y: number): boolean =>
    x >= minX &&
    x <= maxX &&
    y >= minY &&
    y <= maxY &&
    initialGrid[(y - minY) * w + (x - minX)] >= 0;

  let outsideExistingCount = 0;
  for (const c of existingTargets.cells) {
    if (mergeMode === 'replace' && isInReplaceBounds(c.x, c.y)) continue;
    if (!isCapturedCoord(c.x, c.y)) {
      outsideExistingCount += 1;
    }
  }
  const cellBudget = Math.max(0, maxCells - outsideExistingCount);

  const canExpandSmallRectToNormalArea = (
    b: NormalizedRectBounds,
    expectedVal: number
  ): boolean => {
    const isUniformSpanRow = (yy: number, xStart: number, xEnd: number): boolean => {
      const lRow = (yy - minY) * w;
      for (let xx = xStart; xx <= xEnd; xx++) {
        if (initialGrid[lRow + (xx - minX)] !== expectedVal) return false;
      }
      return true;
    };
    const isUniformSpanCol = (xx: number, yStart: number, yEnd: number): boolean => {
      const lx = xx - minX;
      for (let yy = yStart; yy <= yEnd; yy++) {
        if (initialGrid[(yy - minY) * w + lx] !== expectedVal) return false;
      }
      return true;
    };

    // パターン1: 横に伸ばしてから縦に伸ばす
    let lx1 = b.x1;
    while (lx1 > minX && isUniformSpanCol(lx1 - 1, b.y1, b.y2)) lx1 -= 1;
    let lx2 = b.x2;
    while (lx2 < maxX && isUniformSpanCol(lx2 + 1, b.y1, b.y2)) lx2 += 1;
    let ly1 = b.y1;
    while (ly1 > minY && isUniformSpanRow(ly1 - 1, lx1, lx2)) ly1 -= 1;
    let ly2 = b.y2;
    while (ly2 < maxY && isUniformSpanRow(ly2 + 1, lx1, lx2)) ly2 += 1;
    if ((lx2 - lx1 + 1) * (ly2 - ly1 + 1) >= AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA) {
      return true;
    }

    // パターン2: 縦に伸ばしてから横に伸ばす
    let vy1 = b.y1;
    while (vy1 > minY && isUniformSpanRow(vy1 - 1, b.x1, b.x2)) vy1 -= 1;
    let vy2 = b.y2;
    while (vy2 < maxY && isUniformSpanRow(vy2 + 1, b.x1, b.x2)) vy2 += 1;
    let vx1 = b.x1;
    while (vx1 > minX && isUniformSpanCol(vx1 - 1, vy1, vy2)) vx1 -= 1;
    let vx2 = b.x2;
    while (vx2 < maxX && isUniformSpanCol(vx2 + 1, vy1, vy2)) vx2 += 1;
    return (vx2 - vx1 + 1) * (vy2 - vy1 + 1) >= AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA;
  };

  interface RectEntry {
    rect: AutoPaintRect;
    x1: number;
    y1: number;
    x2: number;
    y2: number;
    origIdx: number;
    fromThisCapture: boolean;
  }

  const runCapture = (
    allowLayeredBase: boolean,
    keepExistingRects = false
  ): { result: CaptureAutoPaintTargetsResult; usedLayeredBase: boolean; releasedRects: boolean } => {
  // 再圧縮でも矩形を探索できるよう、走査上限は各パスに適用する。
  let remainingScanCells = 12_000_000;
  const grid = new Int16Array(initialGrid.length);
  for (let i = 0; i < initialGrid.length; i++) {
    const v = initialGrid[i];
    grid[i] = v < 0 ? -1 : colorMode === 'faction' ? 0 : v;
  }

  const rectEntries: RectEntry[] = [];
  const releasedOrigIdxByCoord = new Map<string, number>();
  const keptCoveredBounds: NormalizedRectBounds[] = [];
  const existingNormBounds = existingTargets.rects.map(normalizeRectCoords);

  for (let i = 0; i < existingTargets.rects.length; i++) {
    const r = existingTargets.rects[i];
    const b = existingNormBounds[i];
    const key = rectCoordKey(b.x1, b.y1, b.x2, b.y2);
    if (mergeMode === 'replace' && isRectInsideReplaceBounds(b)) {
      releasedOrigIdxByCoord.set(key, i);
      continue;
    }
    if (!keepExistingRects && b.x1 >= minX && b.x2 <= maxX && b.y1 >= minY && b.y2 <= maxY) {
      let covered = true;
      let uniformColor = -1;
      let mixedColors = false;
      for (let yy = b.y1; yy <= b.y2 && covered; yy++) {
        const lRow = (yy - minY) * w;
        for (let xx = b.x1; xx <= b.x2; xx++) {
          const val = grid[lRow + (xx - minX)];
          if (val < 0) {
            covered = false;
            break;
          }
          if (uniformColor < 0) {
            uniformColor = val;
          } else if (val !== uniformColor) {
            mixedColors = true;
          }
        }
      }
      if (covered) {
        const area = (b.x2 - b.x1 + 1) * (b.y2 - b.y1 + 1);
        const origColor = typeof r.color_id === 'number' ? r.color_id : null;
        const expectedColor = colorMode === 'faction' ? null : mixedColors ? null : uniformColor;
        const colorMatches = !mixedColors && origColor === expectedColor;
        const expandableSmallRect =
          area < AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA &&
          colorMatches &&
          uniformColor >= 0 &&
          canExpandSmallRectToNormalArea(b, colorMode === 'faction' ? 0 : uniformColor);
        // 今回全域を覆える既存矩形は事前解放して上限枠・面積の圧迫や分割破壊を防ぐ（統合余地のない極小単色一致矩形のみ保持）
        if (
          area >= AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA ||
          !colorMatches ||
          expandableSmallRect
        ) {
          releasedOrigIdxByCoord.set(key, i);
          continue;
        }
        let occludedLater = false;
        for (let j = i + 1; j < existingNormBounds.length; j++) {
          if (rectsIntersect(b, existingNormBounds[j])) {
            occludedLater = true;
            break;
          }
        }
        if (!occludedLater) {
          keptCoveredBounds.push(b);
        }
      }
    }
    rectEntries.push({
      rect: { ...r },
      x1: b.x1,
      y1: b.y1,
      x2: b.x2,
      y2: b.y2,
      origIdx: i,
      fromThisCapture: false,
    });
  }

  let rectAreaUsed = rectEntries.reduce(
    (sum, e) => sum + (e.x2 - e.x1 + 1) * (e.y2 - e.y1 + 1),
    0
  );
  let remainingUncovered = capturedCells;
  for (const kb of keptCoveredBounds) {
    for (let yy = kb.y1 - minY; yy <= kb.y2 - minY; yy++) {
      const lRow = yy * w;
      for (let xx = kb.x1 - minX; xx <= kb.x2 - minX; xx++) {
        if (grid[lRow + xx] >= 0) {
          grid[lRow + xx] = -1;
          remainingUncovered -= 1;
        }
      }
    }
  }
  let generatedRects = 0;

  // 疎グリッド高速化のため、各行の未カバー列範囲と有効行範囲を追跡する
  const rowMinC = new Int32Array(h);
  const rowMaxC = new Int32Array(h);
  // 疎な行は空白列を飛ばす。矩形を取り除くたびに同じ配列を詰め直す。
  const columns = sparse ? Array.from({ length: h }, (): number[] => []) : null;
  let activeMinR = h;
  let activeMaxR = -1;
  for (let r = 0; r < h; r++) {
    const rowOff = r * w;
    let mn = w;
    let mx = -1;
    for (let c = 0; c < w; c++) {
      if (grid[rowOff + c] >= 0) {
        columns?.[r].push(c);
        if (c < mn) mn = c;
        mx = c;
      }
    }
    rowMinC[r] = mn;
    rowMaxC[r] = mx;
    if (mn <= mx) {
      if (r < activeMinR) activeMinR = r;
      activeMaxR = r;
    }
  }

  const updateRowBounds = (rStart: number, rEnd: number) => {
    for (let r = rStart; r <= rEnd; r++) {
      const rowOff = r * w;
      if (columns) {
        const row = columns[r];
        let size = 0;
        for (const c of row) {
          if (grid[rowOff + c] >= 0) row[size++] = c;
        }
        row.length = size;
        rowMinC[r] = row[0] ?? w;
        rowMaxC[r] = row[size - 1] ?? -1;
        continue;
      }
      const prevMin = rowMinC[r];
      const prevMax = rowMaxC[r];
      if (prevMin > prevMax) continue;
      let mn = w;
      let mx = -1;
      for (let c = prevMin; c <= prevMax; c++) {
        if (grid[rowOff + c] >= 0) {
          if (c < mn) mn = c;
          mx = c;
        }
      }
      rowMinC[r] = mn;
      rowMaxC[r] = mx;
    }
    while (activeMinR <= activeMaxR && rowMinC[activeMinR] > rowMaxC[activeMinR]) {
      activeMinR += 1;
    }
    while (activeMaxR >= activeMinR && rowMinC[activeMaxR] > rowMaxC[activeMaxR]) {
      activeMaxR -= 1;
    }
  };

  const heights = new Int32Array(w);
  const anyHeights = allowLayeredBase && colorMode === 'colors' ? new Int32Array(w) : null;
  const colorCounts = allowLayeredBase && colorMode === 'colors' ? new Int32Array(PALETTE_SIZE) : null;
  const stackIdx = new Int32Array(w + 1);
  const stackH = new Int32Array(w + 1);
  let usedLayeredBase = false;

  const hasIntersectingEntryAfter = (idx: number, bounds: NormalizedRectBounds): boolean => {
    for (let j = idx + 1; j < rectEntries.length; j++) {
      if (rectsIntersect(bounds, rectEntries[j])) {
        return true;
      }
    }
    return false;
  };

  const tryReplaceExactExistingRect = (minArea: number): boolean => {
    let bestIdx = -1;
    let bestArea = 0;
    let bestColor = -1;
    let bx1 = 0;
    let by1 = 0;
    let bx2 = 0;
    let by2 = 0;

    for (let i = 0; i < rectEntries.length; i++) {
      const r = rectEntries[i];
      if (r.x1 < minX || r.x2 > maxX || r.y1 < minY || r.y2 > maxY) continue;
      const area = (r.x2 - r.x1 + 1) * (r.y2 - r.y1 + 1);
      if (area < minArea || area <= bestArea) continue;

      let uniformColor = -1;
      let valid = true;
      for (let yy = r.y1; yy <= r.y2 && valid; yy++) {
        const lRow = (yy - minY) * w;
        for (let xx = r.x1; xx <= r.x2; xx++) {
          const val = grid[lRow + (xx - minX)];
          if (val < 0) {
            valid = false;
            break;
          }
          if (uniformColor < 0) {
            uniformColor = val;
          } else if (val !== uniformColor) {
            valid = false;
            break;
          }
        }
      }
      if (valid && uniformColor >= 0) {
        bestIdx = i;
        bestArea = area;
        bestColor = uniformColor;
        bx1 = r.x1;
        by1 = r.y1;
        bx2 = r.x2;
        by2 = r.y2;
      }
    }

    if (bestIdx < 0) return false;
    const newRect = makeCaptureRect(bx1, by1, bx2, by2, bestColor, colorMode);
    const targetBounds: NormalizedRectBounds = { x1: bx1, y1: by1, x2: bx2, y2: by2 };
    if (hasIntersectingEntryAfter(bestIdx, targetBounds)) {
      rectEntries.splice(bestIdx, 1);
      rectEntries.push({
        rect: newRect,
        ...targetBounds,
        origIdx: -1,
        fromThisCapture: true,
      });
    } else {
      rectEntries[bestIdx] = {
        rect: newRect,
        ...targetBounds,
        origIdx: rectEntries[bestIdx].origIdx,
        fromThisCapture: true,
      };
    }
    generatedRects += 1;
    for (let yy = by1 - minY; yy <= by2 - minY; yy++) {
      const lRow = yy * w;
      for (let xx = bx1 - minX; xx <= bx2 - minX; xx++) {
        grid[lRow + xx] = -1;
      }
    }
    updateRowBounds(by1 - minY, by2 - minY);
    remainingUncovered -= bestArea;
    return true;
  };

  let rectStopReason: AutoPaintCaptureLimitReason = null;

  while (remainingUncovered > 0) {
    const minArea =
      remainingUncovered > cellBudget ? 2 : AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA;
    const remainingRectSlots = maxRects - rectEntries.length;
    const remainingRectArea = maxTotalCells - rectAreaUsed;

    if (remainingRectSlots <= 0 || remainingRectArea < minArea) {
      if (!tryReplaceExactExistingRect(minArea)) {
        rectStopReason = remainingRectSlots <= 0 ? 'rects' : 'area';
        break;
      }
      continue;
    }

    let bestArea = 0;
    let bestX1 = 0;
    let bestY1 = 0;
    let bestX2 = 0;
    let bestY2 = 0;
    let bestColor = -1;

    let scanCells = 0;
    for (let r = activeMinR; r <= activeMaxR; r++) {
      scanCells += columns ? columns[r].length : Math.max(0, rowMaxC[r] - rowMinC[r] + 1);
    }
    if (scanCells > remainingScanCells) break;
    remainingScanCells -= scanCells;

    let anyBestArea = 0;
    let anyBestX1 = 0;
    let anyBestY1 = 0;
    let anyBestX2 = 0;
    let anyBestY2 = 0;

    for (let r = activeMinR; r <= activeMaxR; r++) {
      const cMin = rowMinC[r];
      const cMax = rowMaxC[r];
      if (cMin > cMax) continue;

      const rowOff = r * w;
      const row = columns?.[r];
      const count = row ? row.length : cMax - cMin + 1;
      for (let k = 0; k < count; k++) {
        const c = row ? row[k] : cMin + k;
        const val = grid[rowOff + c];
        if (val < 0) {
          heights[c] = 0;
          if (anyHeights) anyHeights[c] = 0;
        } else {
          if (r > 0 && grid[(r - 1) * w + c] === val) {
            heights[c] += 1;
          } else {
            heights[c] = 1;
          }
          if (anyHeights) {
            if (r > 0 && grid[(r - 1) * w + c] >= 0) {
              anyHeights[c] += 1;
            } else {
              anyHeights[c] = 1;
            }
          }
        }
      }

      // 1. 純単色矩形の最大面積探索
      let c = cMin;
      let cursor = 0;
      while (c <= cMax) {
        if (row) c = row[cursor];
        const color = grid[rowOff + c];
        if (color < 0) {
          c += 1;
          continue;
        }
        const segL = c;
        while (c + 1 <= cMax && grid[rowOff + c + 1] === color) {
          c += 1;
        }
        const segR = c;
        cursor += segR - segL + 1;
        c += 1;

        let sp = 0;
        for (let i = segL; i <= segR + 1; i++) {
          const curH = i <= segR ? heights[i] : 0;
          let startIdx = i;
          while (sp > 0 && stackH[sp - 1] > curH) {
            sp -= 1;
            const bh = stackH[sp];
            const left = stackIdx[sp];
            const bw = i - left;
            startIdx = left;

            let candW = bw;
            let candH = bh;
            let area = bw * bh;
            if (area > remainingRectArea) {
              const h1 = Math.floor(remainingRectArea / bw);
              const w2 = Math.floor(remainingRectArea / bh);
              const a1 = h1 >= 1 ? bw * h1 : 0;
              const a2 = w2 >= 1 ? w2 * bh : 0;
              if (a1 >= a2) {
                candH = h1;
                area = a1;
              } else {
                candW = w2;
                area = a2;
              }
            }
            if (area >= minArea && area > bestArea) {
              bestArea = area;
              bestX1 = minX + left;
              bestX2 = bestX1 + candW - 1;
              bestY2 = minY + r;
              bestY1 = bestY2 - candH + 1;
              bestColor = color;
            }
          }
          if (curH > 0) {
            stackIdx[sp] = startIdx;
            stackH[sp] = curH;
            sp += 1;
          }
        }
      }

      // 2. 重ね合わせベース候補（非自領土を含まない全未カバー自領土矩形）の探索
      if (anyHeights) {
        let ac = cMin;
        while (ac <= cMax) {
          if (grid[rowOff + ac] < 0) {
            ac += 1;
            continue;
          }
          const segL = ac;
          while (ac + 1 <= cMax && grid[rowOff + ac + 1] >= 0) {
            ac += 1;
          }
          const segR = ac;
          ac += 1;

          let sp = 0;
          for (let i = segL; i <= segR + 1; i++) {
            const curH = i <= segR ? anyHeights[i] : 0;
            let startIdx = i;
            while (sp > 0 && stackH[sp - 1] > curH) {
              sp -= 1;
              const bh = stackH[sp];
              const left = stackIdx[sp];
              const bw = i - left;
              startIdx = left;

              let candW = bw;
              let candH = bh;
              let area = bw * bh;
              if (area > remainingRectArea) {
                const h1 = Math.floor(remainingRectArea / bw);
                const w2 = Math.floor(remainingRectArea / bh);
                const a1 = h1 >= 1 ? bw * h1 : 0;
                const a2 = w2 >= 1 ? w2 * bh : 0;
                if (a1 >= a2) {
                  candH = h1;
                  area = a1;
                } else {
                  candW = w2;
                  area = a2;
                }
              }
              if (area >= minArea && area > anyBestArea) {
                anyBestArea = area;
                anyBestX1 = minX + left;
                anyBestX2 = anyBestX1 + candW - 1;
                anyBestY2 = minY + r;
                anyBestY1 = anyBestY2 - candH + 1;
              }
            }
            if (curH > 0) {
              stackIdx[sp] = startIdx;
              stackH[sp] = curH;
              sp += 1;
            }
          }
        }
      }
    }

    // 重ね合わせベース矩形の最頻色を調べ、純単色より有利かつ60%以上一致するなら採用する
    let useLayeredBase = false;
    let chosenX1 = bestX1;
    let chosenY1 = bestY1;
    let chosenX2 = bestX2;
    let chosenY2 = bestY2;
    let chosenColor = bestColor;
    let chosenRectArea = bestArea;
    let chosenCoveredCount = bestArea;

    if (colorCounts && anyBestArea >= minArea && anyBestArea > bestArea) {
      colorCounts.fill(0);
      for (let yy = anyBestY1 - minY; yy <= anyBestY2 - minY; yy++) {
        const lRow = yy * w;
        for (let xx = anyBestX1 - minX; xx <= anyBestX2 - minX; xx++) {
          const val = grid[lRow + xx];
          if (val >= 0 && val < PALETTE_SIZE) {
            colorCounts[val] += 1;
          }
        }
      }
      let domColor = -1;
      let domCount = 0;
      for (let cid = 0; cid < PALETTE_SIZE; cid++) {
        if (colorCounts[cid] > domCount) {
          domCount = colorCounts[cid];
          domColor = cid;
        }
      }
      if (
        domColor >= 0 &&
        domCount >= minArea &&
        domCount > bestArea &&
        domCount * 10 >= anyBestArea * 6
      ) {
        useLayeredBase = true;
        usedLayeredBase = true;
        chosenX1 = anyBestX1;
        chosenY1 = anyBestY1;
        chosenX2 = anyBestX2;
        chosenY2 = anyBestY2;
        chosenColor = domColor;
        chosenRectArea = anyBestArea;
        chosenCoveredCount = domCount;
      }
    }

    // 面積残量不足で新規候補が切り詰められた場合も含め、既存矩形と完全一致する同色塊は枠・面積消費なしで優先置換する
    if (tryReplaceExactExistingRect(Math.max(minArea, chosenCoveredCount))) {
      continue;
    }
    if (chosenCoveredCount < minArea || chosenColor < 0) {
      if (remainingUncovered > 0) {
        rectStopReason = remainingRectArea < 2 ? 'area' : 'cells';
      }
      break;
    }

    const dupIdx = findExactAutoPaintRectIndex(
      rectEntries,
      chosenX1,
      chosenY1,
      chosenX2,
      chosenY2
    );
    const newRect = makeCaptureRect(chosenX1, chosenY1, chosenX2, chosenY2, chosenColor, colorMode);
    const newBounds: NormalizedRectBounds = {
      x1: chosenX1,
      y1: chosenY1,
      x2: chosenX2,
      y2: chosenY2,
    };
    if (dupIdx >= 0) {
      if (hasIntersectingEntryAfter(dupIdx, newBounds)) {
        rectEntries.splice(dupIdx, 1);
        rectEntries.push({
          rect: newRect,
          ...newBounds,
          origIdx: -1,
          fromThisCapture: true,
        });
      } else {
        rectEntries[dupIdx] = {
          rect: newRect,
          ...newBounds,
          origIdx: rectEntries[dupIdx].origIdx,
          fromThisCapture: true,
        };
      }
    } else {
      rectEntries.push({
        rect: newRect,
        ...newBounds,
        origIdx: -1,
        fromThisCapture: true,
      });
      rectAreaUsed += chosenRectArea;
    }
    generatedRects += 1;

    for (let yy = chosenY1 - minY; yy <= chosenY2 - minY; yy++) {
      const lRow = yy * w;
      for (let xx = chosenX1 - minX; xx <= chosenX2 - minX; xx++) {
        if (!useLayeredBase || grid[lRow + xx] === chosenColor) {
          grid[lRow + xx] = -1;
        }
      }
    }
    updateRowBounds(chosenY1 - minY, chosenY2 - minY);
    remainingUncovered -= chosenCoveredCount;
  }

  // 事前解放後に同じ座標で再生成された矩形のうち、元の後続矩形と交差しないものは元の順序へ復元する
  if (releasedOrigIdxByCoord.size > 0) {
    for (let i = 0; i < rectEntries.length; i++) {
      const entry = rectEntries[i];
      if (!entry.fromThisCapture || entry.origIdx >= 0) continue;
      const origIdx = releasedOrigIdxByCoord.get(
        rectCoordKey(entry.x1, entry.y1, entry.x2, entry.y2)
      );
      if (origIdx === undefined) continue;
      let blockedByLater = false;
      for (let j = 0; j < rectEntries.length; j++) {
        if (i === j) continue;
        const other = rectEntries[j];
        if (!rectsIntersect(entry, other)) continue;
        // 元の後続矩形、または今回この矩形より先に（下層として）生成された新規矩形と交差するなら元位置へ戻さない
        if (other.origIdx > origIdx || (j < i && other.origIdx < 0)) {
          blockedByLater = true;
          break;
        }
      }
      if (!blockedByLater) {
        entry.origIdx = origIdx;
      }
    }
    const existingOrdered = rectEntries
      .filter((e) => e.origIdx >= 0)
      .sort((a, b) => a.origIdx - b.origIdx);
    const appendedNew = rectEntries.filter((e) => e.origIdx < 0);
    rectEntries.length = 0;
    rectEntries.push(...existingOrdered, ...appendedNew);
  }

  // 既存個別マスを元の順序で保持しつつ、新矩形へ吸収された座標・置換範囲内座標は除去し、残り座標は最新色で更新する
  const nextCells: AutoPaintTargets['cells'] = [];
  let generatedCells = 0;
  for (const c of existingTargets.cells) {
    if (!isCapturedCoord(c.x, c.y)) {
      if (mergeMode === 'replace' && isInReplaceBounds(c.x, c.y)) {
        continue;
      }
      nextCells.push(typeof c.color_id === 'number' ? { ...c } : { x: c.x, y: c.y });
      continue;
    }
    const idx = (c.y - minY) * w + (c.x - minX);
    const newColor = grid[idx];
    if (newColor < 0) {
      // 新しく追加された矩形（または同一座標の先行セル）に吸収済みのため除去する
      continue;
    }
    nextCells.push(
      colorMode === 'faction' ? { x: c.x, y: c.y } : { x: c.x, y: c.y, color_id: newColor }
    );
    grid[idx] = -1;
    generatedCells += 1;
  }

  let truncatedCells = 0;
  for (let r = activeMinR; r <= activeMaxR; r++) {
    const cMin = rowMinC[r];
    const cMax = rowMaxC[r];
    if (cMin > cMax) continue;
    const lRow = r * w;
    for (let x = cMin; x <= cMax; x++) {
      const color = grid[lRow + x];
      if (color < 0) continue;
      if (nextCells.length < maxCells) {
        nextCells.push(
          colorMode === 'faction'
            ? { x: minX + x, y: minY + r }
            : { x: minX + x, y: minY + r, color_id: color }
        );
        generatedCells += 1;
      } else {
        truncatedCells += 1;
      }
    }
  }

  // 今回の取り込みで切り詰めが発生しなかった場合、後続ターゲットに全域上書きされた古い残留矩形を剪定する
  if (truncatedCells === 0 && rectEntries.length > 1) {
    // 文字列キー `${x},${y}` の大量確保を避けるため整数キー (y * 2048 + x) を使用する
    const cellCoordSet = new Set<number>();
    for (const c of nextCells) {
      cellCoordSet.add(c.y * 2048 + c.x);
    }
    for (let i = rectEntries.length - 1; i >= 0; i--) {
      const entry = rectEntries[i];
      if (entry.fromThisCapture) continue;
      const laterEntries = rectEntries.slice(i + 1);
      // 単一の後続矩形に完全包含されるなら O(1) で除去
      const enclosedBySingle = laterEntries.some(
        (later) =>
          later.x1 <= entry.x1 &&
          later.x2 >= entry.x2 &&
          later.y1 <= entry.y1 &&
          later.y2 >= entry.y2
      );
      if (enclosedBySingle) {
        rectEntries.splice(i, 1);
        continue;
      }
      // 複数矩形＋個別マスの組み合わせで全マス被覆されているか判定
      let allCovered = true;
      for (let yy = entry.y1; yy <= entry.y2 && allCovered; yy++) {
        const rowBase = yy * 2048;
        for (let xx = entry.x1; xx <= entry.x2; xx++) {
          if (cellCoordSet.has(rowBase + xx)) continue;
          let coveredByRect = false;
          for (let j = 0; j < laterEntries.length; j++) {
            const later = laterEntries[j];
            if (xx >= later.x1 && xx <= later.x2 && yy >= later.y1 && yy <= later.y2) {
              coveredByRect = true;
              break;
            }
          }
          if (!coveredByRect) {
            allCovered = false;
            break;
          }
        }
      }
      if (allCovered) {
        rectEntries.splice(i, 1);
      }
    }
  }

  const nextRects = rectEntries.map((e) => e.rect);
  const nextTargets: AutoPaintTargets = {
    ...existingTargets,
    rects: nextRects,
    cells: nextCells,
  };
  const changed = !areAutoPaintTargetsEqual(existingTargets, nextTargets);
  const limitReason: AutoPaintCaptureLimitReason =
    truncatedCells > 0
      ? rectStopReason === 'rects' || rectStopReason === 'area'
        ? rectStopReason
        : 'cells'
      : null;

  return {
    usedLayeredBase,
    releasedRects: releasedOrigIdxByCoord.size > 0,
    result: {
      targets: changed ? nextTargets : existingTargets,
      capturedCells,
      truncatedCells,
      generatedRects,
      generatedCells,
      limitReason,
      changed,
    },
  };
  };

  const sparse = w * h > MAX_AUTO_PAINT_TOTAL_CELLS && capturedCells * 4 < w * h;
  let run = runCapture(colorMode === 'colors' && !sparse);
  // 重ね合わせベース採用時に後続の異色マスが上限で切り詰められるとベース色で誤塗り潰しされるため純単色圧縮へフォールバックする
  if (run.usedLayeredBase && run.result.truncatedCells > 0) {
    run = runCapture(false);
  }
  // 追加時は未収録の座標を消さないよう、既存矩形の枠と面積を確保して再計算する。
  if (mergeMode === 'merge' && run.releasedRects && run.result.truncatedCells > 0) {
    return runCapture(false, true).result;
  }
  return run.result;
}
