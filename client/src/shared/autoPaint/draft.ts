import { formatAp } from '../apFormat';
import {
  AutoPaintApMode,
  AutoPaintDraft,
  AutoPaintDraftValues,
  AutoPaintMode,
  AutoPaintPctStep,
  AutoPaintRect,
  AutoPaintStrategy,
  AutoPaintTargets,
  MAX_LAYERS_LIMIT,
  normalizeAutoPaintTargets,
  UserProfile,
} from '../protocol';

/** 自動塗りの矩形範囲最大件数 */
export const MAX_AUTO_PAINT_RECTS = 32;
/** 自動塗りの個別マス最大件数 */
export const MAX_AUTO_PAINT_CELLS = 2000;
/** 自動塗りの矩形範囲合計面積上限 */
export const MAX_AUTO_PAINT_TOTAL_CELLS = 50_000;
/** 塊クリックキャプチャ時の最大走査セル数（自動塗り保存上限と同等） */
export const MAX_AUTO_PAINT_CLUSTER_SCAN_CELLS =
  MAX_AUTO_PAINT_TOTAL_CELLS + MAX_AUTO_PAINT_CELLS;
/** 自動塗り範囲エディタの Undo 履歴最大件数 */
export const MAX_AUTO_PAINT_UNDO = 40;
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

/** 単一版で表せる場合は従来形式。混在時は旧サーバーでも安全な最古の版を既定にする。 */
export function autoPaintPatchVersions(
  patch: Partial<AutoPaintDraftValues>, draft: AutoPaintDraft
): { base_version?: number; field_versions?: Record<string, number> } {
  const versions: Record<string, number> = {};
  for (const key of Object.keys(patch) as (keyof AutoPaintDraftValues)[]) {
    if (!(key in draft)) continue;
    const v = draft.fieldVersions?.[key] ?? draft.baseVersion;
    if (v !== undefined && Number.isFinite(v)) versions[key] = v;
  }
  const values = Object.values(versions);
  if (!values.length) return { base_version: draft.baseVersion };
  const base_version = Math.min(...values);
  return values.every(v => v === base_version) ? { base_version } : { base_version, field_versions: versions };
}

/** 編集済みの項目だけ元の比較値を維持し、未編集項目は比較元ごと更新する。 */
export function resumeAutoPaintDraft(draft: AutoPaintDraft, latest: AutoPaintDraft, version?: number): AutoPaintDraft {
  const baseValues = draft.editBase;
  if (!baseValues) return draft;
  const next = { ...draft };
  const fieldVersions = { ...draft.fieldVersions };
  const editingStrategy = draft.strategy !== baseValues.strategy ||
    draft.strategy_faction_id !== baseValues.strategy_faction_id;
  const editBase = { ...baseValues };
  function follow<K extends keyof typeof editBase>(key: K) {
    if (editingStrategy && (key === 'mode' || key === 'strategy' || key === 'strategy_faction_id')) return;
    const untouched = key === 'targets'
      ? areAutoPaintTargetsEqual(draft.targets, editBase.targets)
      : draft[key] === editBase[key];
    if (untouched) {
      if (version !== undefined) fieldVersions[key] = version;
      next[key] = latest[key];
      editBase[key] = latest[key];
    }
  }
  for (const key of Object.keys(baseValues) as (keyof typeof editBase)[]) follow(key);
  return { ...next, editBase, fieldVersions };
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

export interface NormalizedRectBounds {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
}

export function normalizeRectCoords(r: { x1: number; y1: number; x2: number; y2: number }): NormalizedRectBounds {
  return {
    x1: Math.min(r.x1, r.x2),
    y1: Math.min(r.y1, r.y2),
    x2: Math.max(r.x1, r.x2),
    y2: Math.max(r.y1, r.y2),
  };
}

export function rectsIntersect(a: NormalizedRectBounds, b: NormalizedRectBounds): boolean {
  return a.x1 <= b.x2 && a.x2 >= b.x1 && a.y1 <= b.y2 && a.y2 >= b.y1;
}
