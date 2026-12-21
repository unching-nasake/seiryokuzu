import {
  CELL_BYTES,
  DEFAULT_GAME_TITLE,
  GPU_SEA_FACTION_ID,
  OverlayMode,
  Alliance,
  TimelapseAllianceHistoryEntry,
  TimelapseAllianceSnapshotEntry,
  TimelapseDiplomacySnapshot,
  TimelapseDiplomacySnapshotEntry,
  TimelapseEvent,
  TimelapseFactionMeta,
  TimelapseFrameMeta,
} from './protocol';
import { MAX_BOARD_SIZE } from './sab';

export type StandaloneOverlayMode = 0 | 1 | 2 | 5 | 6;

/** 単体HTMLビューアが対応する表示モードへ丸める（未対応モードは標準 0 へフォールバック） */
export function resolveStandaloneOverlayMode(mode: number | undefined): StandaloneOverlayMode {
  return mode === 1 || mode === 2 || mode === 5 || mode === 6 ? mode : 0;
}
export type TimelapseFrameEncoding = 0 | 1;

export interface StandaloneTimelapseFrameMeta extends TimelapseFrameMeta {
  /** 0: フルスナップショット (gzip), 1: TLD1 変更セル差分 (gzip) */
  encoding: TimelapseFrameEncoding;
  /** encoding === 1 時の基準キーフレーム ID */
  keyframe_id?: number;
}

export interface TimelapseBundleFrameMeta extends StandaloneTimelapseFrameMeta {
  gz_len: number;
}

export interface TimelapseBundleHeader {
  version: number;
  season_id: number;
  season_number?: number;
  exported_at: string;
  max_layers: number;
  assimilation_required_ticks: number;
  factions: TimelapseFactionMeta[];
  alliance_history?: TimelapseAllianceHistoryEntry[];
  frames: TimelapseBundleFrameMeta[];
  diplomacy_snapshots?: TimelapseDiplomacySnapshotEntry[];
  events?: TimelapseEvent[];
}

export interface ParsedTimelapseBundle {
  header: TimelapseBundleHeader;
  frameGzList: Uint8Array[];
}

export interface StandaloneTimelapseInitialSettings {
  overlayMode: StandaloneOverlayMode;
  showFactionNames: boolean;
  showLeaderboard?: boolean;
  showWarLines?: boolean;
  showEventLog?: boolean;
  activeCompactPanel?: TimelapseCompactPanel;
  gameTitle?: string;
}

export type TimelapseCompactPanel = 'leaderboard' | 'eventLog' | null;

/** 永続化・書き出し設定からコンパクト表示時の選択パネルを復元する（旧データ・未設定は leaderboard） */
export function resolveInitialActiveCompactPanel(value: unknown): TimelapseCompactPanel {
  if (value === 'leaderboard' || value === 'eventLog' || value === null) {
    return value;
  }
  return 'leaderboard';
}

/** 画面幅に応じたタイムラプス2パネル（情勢・流れるログ）の同時表示／排他表示を解決する */
export function resolveTimelapsePanelVisibility(options: {
  isCompact: boolean;
  showLeaderboard: boolean;
  showEventLog: boolean;
  activeCompactPanel: TimelapseCompactPanel;
}): { leaderboardVisible: boolean; eventLogVisible: boolean } {
  const { isCompact, showLeaderboard, showEventLog, activeCompactPanel } = options;
  if (!isCompact) {
    return { leaderboardVisible: showLeaderboard, eventLogVisible: showEventLog };
  }
  if (showLeaderboard && showEventLog) {
    if (activeCompactPanel === 'eventLog') {
      return { leaderboardVisible: false, eventLogVisible: true };
    }
    if (activeCompactPanel === 'leaderboard') {
      return { leaderboardVisible: true, eventLogVisible: false };
    }
    return { leaderboardVisible: false, eventLogVisible: false };
  }
  return { leaderboardVisible: showLeaderboard, eventLogVisible: showEventLog };
}

export interface TimelapseFactionCountEntry {
  factionId: number;
  territoryCount: number;
}

export interface TimelapseLeaderboardSnapshot {
  totalLandCells: number;
  occupiedCells: number;
  entries: TimelapseFactionCountEntry[];
}

export interface TimelapseLeaderboardState {
  frameId: number;
  tickNumber: number;
  current: TimelapseLeaderboardSnapshot;
  prev: TimelapseLeaderboardSnapshot | null;
}

const MAX_TIMELAPSE_LEADERBOARD_CACHE = 500;

export type TimelapseLeaderboardScope = 'faction' | 'alliance';

export interface TimelapseLeaderboardRow {
  rank: number;
  factionId: number;
  name: string;
  colorId: number;
  territoryCount: number;
  sharePct: number;
  leaderRatioPct: number;
  /** 直前フレーム比の領土数増減（比較対象がない場合は null） */
  deltaCells: number | null;
  /** 直前フレーム比の順位変動（正=上昇、負=下降、比較対象なし/新登場は null） */
  rankDelta: number | null;
  /** 直前フレームに領土がなく今フレームで登場した勢力 */
  isNew: boolean;
}

export interface TimelapseAllianceLeaderboardRow {
  key: string;
  rank: number;
  isAlliance: boolean;
  /** 同盟行なら同盟 ID、単独勢力行なら勢力 ID */
  entityId: number;
  name: string;
  colorId: number;
  territoryCount: number;
  sharePct: number;
  leaderRatioPct: number;
  /** 同盟の加盟勢力数（単独勢力は 1） */
  memberCount: number;
  /** 同盟または単独勢力に属する勢力 ID 一覧 */
  memberIds: number[];
  /** 直前フレーム比の領土数増減（比較対象がない場合は null） */
  deltaCells: number | null;
  /** 直前フレーム比の順位変動（正=上昇、負=下降、比較対象なし/新登場は null） */
  rankDelta: number | null;
  /** 直前フレームに同一エンティティの領土がなかったか */
  isNew: boolean;
}

export interface StandaloneTimelapseMeta {
  version: number;
  season_id: number;
  season_number?: number;
  exported_at: string;
  max_layers: number;
  assimilation_required_ticks: number;
  factions: TimelapseFactionMeta[];
  alliance_history?: TimelapseAllianceHistoryEntry[];
  frames: StandaloneTimelapseFrameMeta[];
  diplomacy_snapshots?: TimelapseDiplomacySnapshotEntry[];
  events?: TimelapseEvent[];
  initial_settings: StandaloneTimelapseInitialSettings;
}

/** 盤面サイズに応じたタイムラプスフレームのメモリキャッシュ上限枚数を返す */
export function getTimelapseCacheLimit(boardWidth: number, boardHeight: number = boardWidth): number {
  const totalCells = boardWidth * boardHeight;
  if (totalCells >= 1_000_000) return 4;
  if (totalCells >= 250_000) return 8;
  return 12;
}
/** 参照したフレームを末尾へ移し、先頭を最も古い参照に保つ。 */
export function touchTimelapseCacheEntry<T>(cache: Map<number, T>, frameId: number): T | undefined {
  const entry = cache.get(frameId);
  if (entry !== undefined) {
    cache.delete(frameId);
    cache.set(frameId, entry);
  }
  return entry;
}

export function putTimelapseCacheEntry<T>(
  cache: Map<number, T>,
  frameId: number,
  entry: T,
  limit: number
): void {
  cache.delete(frameId);
  cache.set(frameId, entry);
  while (cache.size > Math.max(1, limit)) {
    const oldest = cache.keys().next().value;
    if (oldest === undefined) break;
    cache.delete(oldest);
  }
}

/** タイムラプス再生倍率の選択肢 */
export const TIMELAPSE_SPEEDS = [1, 2, 4, 8] as const;

/** Shift + 矢印キーによるフレームスキップ幅 */
export const TIMELAPSE_SKIP_STEP = 10;

export type TimelapseKeyAction =
  | { type: 'togglePlay' }
  | { type: 'stepFrame'; delta: number }
  | { type: 'jumpStart' }
  | { type: 'jumpEnd' }
  | { type: 'stepSpeed'; delta: -1 | 1 }
  | { type: 'toggleLeaderboard' }
  | { type: 'toggleEventLog' }
  | { type: 'toggleFactionNames' }
  | { type: 'toggleWarLines' }
  | { type: 'toggleShortcuts' }
  | { type: 'closeTimelapse' }
  | { type: 'fitBoard' }
  | { type: 'zoom'; factor: number }
  | { type: 'selectOverlayMode'; mode: OverlayMode };

export function createTimelapseControls(
  frameCount: number,
  index: number,
  playing: boolean,
  loadFailed: boolean,
  setIndex: (value: number | ((prev: number) => number)) => void,
  setPlaying: (value: boolean | ((prev: boolean) => boolean)) => void,
  onRetryFrame: () => void,
  onInvalidatePlayback?: () => void
) {
  const last = Math.max(0, frameCount - 1);
  function onTogglePlay() {
    onInvalidatePlayback?.();
    if (!playing && loadFailed) onRetryFrame();
    if (frameCount <= 1) return;
    // 末尾から別の位置へシーク中なら、読込先から再生を始める。
    if (!playing && !loadFailed && index >= last) setIndex(prev => prev === last ? 0 : prev);
    setPlaying((prev) => !prev);
  }
  function moveTo(target: number) {
    const clamped = Math.max(0, Math.min(last, target));
    if (loadFailed) {
      setIndex((prev) => {
        if (prev === clamped) onRetryFrame();
        return clamped;
      });
    } else {
      setIndex(clamped);
    }
  }
  function onSeekIndex(target: number) {
    onInvalidatePlayback?.();
    setPlaying(false);
    moveTo(target);
  }
  function step(delta: number) {
    onInvalidatePlayback?.();
    setPlaying(false);
    // 前後ボタンの有効判定と同じ基準インデックスから移動先を算出する
    moveTo(index + delta);
  }
  return {
    bar: { onTogglePlay, onSeekIndex, onRetryFrame, onPrev: () => step(-1), onNext: () => step(1) },
    handleKey(action: TimelapseKeyAction) {
      switch (action.type) {
        case 'togglePlay': onTogglePlay(); break;
        case 'stepFrame': step(action.delta); break;
        case 'jumpStart': onSeekIndex(0); break;
        case 'jumpEnd': onSeekIndex(last); break;
        default: return false;
      }
      return true;
    },
  };
}

export type TimelapseControls = ReturnType<typeof createTimelapseControls>;

export interface TimelapseShortcutGuideItem {
  keys: readonly string[];
  label: string;
}

/** タイムラプス画面のショートカット一覧表示用データを返す */
export function getTimelapseShortcutGuide(standaloneMode: boolean): TimelapseShortcutGuideItem[] {
  return [
    { keys: ['Space'], label: '再生 / 一時停止' },
    { keys: ['←', '→'], label: '1フレーム戻る / 進む' },
    { keys: ['Shift+←', 'Shift+→'], label: `${TIMELAPSE_SKIP_STEP}フレーム戻る / 進む` },
    { keys: ['Home', 'End'], label: '先頭 / 末尾へ移動' },
    { keys: ['[', ']'], label: '再生速度ダウン / アップ（< / > も可）' },
    { keys: ['L'], label: 'リーダーボード・情勢表示切替' },
    { keys: ['E'], label: '流れるログ表示切替' },
    { keys: ['N'], label: '勢力名表示切替' },
    { keys: ['W'], label: '交戦線表示切替' },
    {
      keys: standaloneMode ? ['1〜3', '6'] : ['1〜4', '6'],
      label: standaloneMode
        ? '表示モード切替（標準 / 勢力色 / 重ね塗り層数 / 同盟）'
        : '表示モード切替（同盟は 6）',
    },
    { keys: ['F', '0'], label: '盤面全体を表示' },
    { keys: ['+', '-'], label: '拡大 / 縮小' },
    { keys: ['?'], label: 'このショートカット一覧を開閉' },
    ...(standaloneMode ? [] : [{ keys: ['T'], label: 'タイムラプス終了' }]),
    {
      keys: ['Esc'],
      label: standaloneMode ? '一覧・設定メニューを閉じる' : '一覧を閉じる / タイムラプス終了',
    },
  ];
}

/** 再生倍率を TIMELAPSE_SPEEDS 内で1段階増減する（範囲外は最小/最大にクランプ） */
export function stepTimelapseSpeed(currentSpeed: number, delta: -1 | 1): number {
  let idx = TIMELAPSE_SPEEDS.indexOf(currentSpeed as (typeof TIMELAPSE_SPEEDS)[number]);
  if (idx < 0) {
    idx = 0;
    for (let i = 1; i < TIMELAPSE_SPEEDS.length; i++) {
      if (Math.abs(TIMELAPSE_SPEEDS[i] - currentSpeed) < Math.abs(TIMELAPSE_SPEEDS[idx] - currentSpeed)) {
        idx = i;
      }
    }
  }
  const nextIdx = Math.max(0, Math.min(TIMELAPSE_SPEEDS.length - 1, idx + delta));
  return TIMELAPSE_SPEEDS[nextIdx];
}

/** タイムラプス再生中のキーボードイベントを共通アクションへ解決する */
export function resolveTimelapseKeyAction(
  e: Pick<KeyboardEvent, 'key' | 'shiftKey' | 'ctrlKey' | 'metaKey' | 'altKey'>,
  options: { standaloneMode: boolean }
): TimelapseKeyAction | null {
  if (e.ctrlKey || e.metaKey || e.altKey) return null;

  if (e.key === ' ') {
    return { type: 'togglePlay' };
  }
  if (e.key === 'ArrowLeft') {
    return { type: 'stepFrame', delta: e.shiftKey ? -TIMELAPSE_SKIP_STEP : -1 };
  }
  if (e.key === 'ArrowRight') {
    return { type: 'stepFrame', delta: e.shiftKey ? TIMELAPSE_SKIP_STEP : 1 };
  }
  if (e.key === 'Home') {
    return { type: 'jumpStart' };
  }
  if (e.key === 'End') {
    return { type: 'jumpEnd' };
  }
  if (e.key === '[' || e.key === '<') {
    return { type: 'stepSpeed', delta: -1 };
  }
  if (e.key === ']' || e.key === '>') {
    return { type: 'stepSpeed', delta: 1 };
  }
  if (e.key === '?') {
    return { type: 'toggleShortcuts' };
  }

  const lower = e.key.toLowerCase();
  if (lower === 'l') {
    return { type: 'toggleLeaderboard' };
  }
  if (lower === 'e') {
    return { type: 'toggleEventLog' };
  }
  if (lower === 'n') {
    return { type: 'toggleFactionNames' };
  }
  if (lower === 'w') {
    return { type: 'toggleWarLines' };
  }
  if (!options.standaloneMode && !e.shiftKey && lower === 't') {
    return { type: 'closeTimelapse' };
  }
  if (lower === 'f' || (!e.shiftKey && e.key === '0')) {
    return { type: 'fitBoard' };
  }
  if (e.key === '+' || e.key === '=' || e.key === ';') {
    return { type: 'zoom', factor: 1.25 };
  }
  if (e.key === '-') {
    return { type: 'zoom', factor: 1 / 1.25 };
  }
  if (e.key >= '1' && e.key <= '4') {
    const mode = (Number(e.key) - 1) as OverlayMode;
    if (options.standaloneMode && mode > 2) return null;
    return { type: 'selectOverlayMode', mode };
  }
  if (e.key === '6') {
    return { type: 'selectOverlayMode', mode: 5 };
  }

  return null;
}

/** 指定位置より後ろにある次の全量フレーム (encoding === 0) のインデックスを返す（なければ null） */
export function findNextKeyframeIndex(
  frames: readonly { encoding?: number }[],
  fromIndex: number
): number | null {
  for (let i = Math.max(0, fromIndex + 1); i < frames.length; i++) {
    if (frames[i]?.encoding === 0) {
      return i;
    }
  }
  return null;
}

/** 再生倍率に応じたタイムラプスコマ送り間隔 (ms) を返す */
export function getTimelapseIntervalMs(speed: number): number {
  const safeSpeed = Number.isFinite(speed) && speed > 0 ? speed : 1;
  return Math.max(120, Math.round(900 / safeSpeed));
}

/** 指定フレーム時点の勢力名を解決する（履歴がない場合は最新名へフォールバック） */
export function resolveTimelapseFactionName(
  faction: TimelapseFactionMeta | undefined,
  frameId: number | null | undefined
): string | undefined {
  if (!faction) return undefined;
  const history = faction.name_history;
  if (!history || history.length === 0 || frameId == null) {
    return faction.name;
  }
  let resolved: string | undefined;
  for (let i = 0; i < history.length; i++) {
    if (history[i].from_frame_id <= frameId) {
      resolved = history[i].name;
    } else {
      break;
    }
  }
  return resolved ?? history[0].name;
}

/** 指定フレーム時点の勢力代表色IDを解決する（履歴がない場合は最新色へフォールバック） */
export function resolveTimelapseFactionColorId(
  faction: TimelapseFactionMeta | undefined,
  frameId: number | null | undefined
): number {
  if (!faction) return 0;
  const history = faction.color_history;
  if (!history || history.length === 0 || frameId == null) {
    return faction.color_id;
  }
  let resolved: number | undefined;
  for (let i = 0; i < history.length; i++) {
    if (history[i].from_frame_id <= frameId) {
      resolved = history[i].color_id;
    } else {
      break;
    }
  }
  return resolved ?? history[0].color_id;
}

/** 指定フレーム時点の勢力代表色を反映した描画用勢力配列を返す */
export function resolveTimelapseFactionsForFrame(
  factions: readonly TimelapseFactionMeta[],
  frameId: number | null | undefined
): Array<{ id: number; color_id: number }> {
  return factions.map((f) => ({
    id: f.id,
    color_id: resolveTimelapseFactionColorId(f, frameId),
  }));
}

/** 指定フレーム時点の同盟一覧スナップショットを解決する（履歴がない場合は空配列） */
export function resolveTimelapseAlliancesForFrame(
  history: readonly TimelapseAllianceHistoryEntry[] | undefined,
  frameId: number | null | undefined
): Alliance[] {
  if (!history || history.length === 0 || frameId == null) {
    return [];
  }
  let resolved: Alliance[] | undefined;
  for (let i = 0; i < history.length; i++) {
    if (history[i].from_frame_id <= frameId) {
      resolved = history[i].alliances;
    } else {
      break;
    }
  }
  return resolved ?? [];
}

/** ランキング集計用に指定フレームの同盟一覧を解決する。
 * 対象フレームに適用できる alliance_history を優先し、まだ適用できる履歴がなければ
 * そのフレームの外交スナップショットの alliances へフォールバックする。
 * 明示的な空配列（同盟なし・解散済み）と未記録（null）を区別する。
 */
export function resolveTimelapseRankingAlliances(
  allianceHistory: readonly TimelapseAllianceHistoryEntry[] | undefined,
  diplomacySnapshots: readonly TimelapseDiplomacySnapshotEntry[] | undefined,
  frameId: number | null | undefined
): readonly TimelapseAllianceSnapshotEntry[] | null {
  if (frameId == null) {
    return null;
  }
  if (allianceHistory && allianceHistory.length > 0) {
    let resolved: Alliance[] | undefined;
    for (let i = 0; i < allianceHistory.length; i++) {
      if (allianceHistory[i].from_frame_id <= frameId) {
        resolved = allianceHistory[i].alliances;
      } else {
        break;
      }
    }
    if (resolved !== undefined) {
      return resolved;
    }
  }
  const dipAlliances = resolveTimelapseDiplomacyState(diplomacySnapshots, frameId)?.alliances;
  return Array.isArray(dipAlliances) ? dipAlliances : null;
}

/** 指定フレーム時点の描画ルール（最大層数・同化必要Tick数）を解決する（旧録画はシーズン値へフォールバック） */
export function resolveTimelapseFrameRenderRules(
  frame: { max_layers?: number; assimilation_required_ticks?: number } | undefined,
  fallback: { max_layers: number; assimilation_required_ticks: number }
): { maxLayers: number; assimilationRequiredTicks: number } {
  const maxLayers =
    typeof frame?.max_layers === 'number' && Number.isFinite(frame.max_layers) && frame.max_layers > 0
      ? frame.max_layers
      : fallback.max_layers;
  const assimilationRequiredTicks =
    typeof frame?.assimilation_required_ticks === 'number' &&
    Number.isFinite(frame.assimilation_required_ticks) &&
    frame.assimilation_required_ticks > 0
      ? frame.assimilation_required_ticks
      : fallback.assimilation_required_ticks;
  return { maxLayers, assimilationRequiredTicks };
}

/** 指定フレーム時点の公開外交スナップショットを二分探索で解決する */
export function resolveTimelapseDiplomacyState(
  snapshots: readonly TimelapseDiplomacySnapshotEntry[] | undefined,
  frameId: number | null | undefined
): TimelapseDiplomacySnapshot | null {
  if (!snapshots || snapshots.length === 0 || frameId == null) {
    return null;
  }
  let lo = 0;
  let hi = snapshots.length - 1;
  let ans = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    if (snapshots[mid].from_frame_id <= frameId) {
      ans = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return ans >= 0 ? snapshots[ans].state : null;
}

/** 指定フレーム区間に起きた出来事と、そのフレーム時点までの累積出来事を解決する */
export function resolveTimelapseFrameEvents(
  events: readonly TimelapseEvent[] | undefined,
  frames: readonly Pick<TimelapseFrameMeta, 'id' | 'last_event_id'>[],
  index: number
): { frameEvents: TimelapseEvent[]; cumulativeEvents: TimelapseEvent[] } {
  if (!events || events.length === 0 || index < 0 || index >= frames.length) {
    return { frameEvents: [], cumulativeEvents: [] };
  }
  const currLast = frames[index]?.last_event_id;
  if (typeof currLast !== 'number' || currLast <= 0) {
    return { frameEvents: [], cumulativeEvents: [] };
  }
  let prevLast = 0;
  for (let i = index - 1; i >= 0; i--) {
    const candidate = frames[i]?.last_event_id;
    if (typeof candidate === 'number') {
      prevLast = candidate;
      break;
    }
  }
  const frameEvents: TimelapseEvent[] = [];
  const cumulativeEvents: TimelapseEvent[] = [];
  for (let i = 0; i < events.length; i++) {
    const ev = events[i];
    if (ev.id > currLast) break;
    cumulativeEvents.push(ev);
    if (ev.id > prevLast) {
      frameEvents.push(ev);
    }
  }
  return { frameEvents, cumulativeEvents };
}

/** 指定イベント ID が含まれる最初のフレームインデックスを返す（見つからない場合は null） */
export function findFrameIndexForEvent(
  frames: readonly Pick<TimelapseFrameMeta, 'last_event_id'>[],
  eventId: number
): number | null {
  for (let i = 0; i < frames.length; i++) {
    const lastId = frames[i]?.last_event_id;
    if (typeof lastId === 'number' && lastId >= eventId) {
      return i;
    }
  }
  return null;
}

/** 各イベント ID が最初に含まれた確定フレームの ID を単一走査 O(E + F) で構築する */
export function buildTimelapseEventFrameIdMap(
  events: readonly Pick<TimelapseEvent, 'id'>[] | undefined,
  frames: readonly Pick<TimelapseFrameMeta, 'id' | 'last_event_id'>[] | undefined
): Map<number, number> {
  const map = new Map<number, number>();
  if (!events || events.length === 0 || !frames || frames.length === 0) return map;
  let frameCursor = 0;
  for (let i = 0; i < events.length; i++) {
    const ev = events[i];
    while (frameCursor < frames.length) {
      const lastId = frames[frameCursor]?.last_event_id;
      if (typeof lastId === 'number' && lastId >= ev.id) break;
      frameCursor++;
    }
    if (frameCursor >= frames.length) break;
    map.set(ev.id, frames[frameCursor].id);
  }
  return map;
}

export interface TimelapseSeekbarEventMarker {
  index: number;
  kind: 'war' | 'extinct' | 'other';
}

/** シークバー背面表示用のイベントマーカー（フレーム単位に集約・優先度: extinct > war > other）を構築する */
export function buildTimelapseSeekbarEventMarkers(
  events: readonly TimelapseEvent[] | undefined,
  frames: readonly Pick<TimelapseFrameMeta, 'last_event_id'>[]
): TimelapseSeekbarEventMarker[] {
  if (!events || events.length === 0 || frames.length <= 1) return [];
  const byIndex = new Map<number, 'war' | 'extinct' | 'other'>();
  const priority = (k: 'war' | 'extinct' | 'other') => (k === 'extinct' ? 3 : k === 'war' ? 2 : 1);
  let frameCursor = 0;
  for (let i = 0; i < events.length; i++) {
    const ev = events[i];
    while (frameCursor < frames.length) {
      const lastId = frames[frameCursor]?.last_event_id;
      if (typeof lastId === 'number' && lastId >= ev.id) break;
      frameCursor++;
    }
    if (frameCursor >= frames.length) break;
    const markerKind: 'war' | 'extinct' | 'other' =
      ev.kind === 'faction_extinct' || ev.kind === 'faction_dissolved'
        ? 'extinct'
        : ev.kind === 'war_declared' || ev.kind === 'war_ended' || ev.kind === 'war_joined'
          ? 'war'
          : 'other';
    const existing = byIndex.get(frameCursor);
    if (!existing || priority(markerKind) > priority(existing)) {
      byIndex.set(frameCursor, markerKind);
    }
  }
  return Array.from(byIndex.entries(), ([index, kind]) => ({ index, kind }));
}

export interface FormattedTimelapseEvent {
  badge: string;
  tone: 'war' | 'peace' | 'alliance' | 'extinct' | 'cession' | 'faction';
  text: string;
}

/** タイムラプス出来事イベントを表示用バッジと日本語要約へ整形する */
export function formatTimelapseEventSummary(
  event: TimelapseEvent,
  factionMap: ReadonlyMap<number, TimelapseFactionMeta>,
  frameId: number | null | undefined
): FormattedTimelapseEvent {
  const fname = (fid: unknown, fallbackName?: unknown): string => {
    const id = typeof fid === 'number' ? fid : null;
    if (id != null && id > 0) {
      const resolved = resolveTimelapseFactionName(factionMap.get(id), frameId);
      if (resolved) return resolved;
      if (typeof fallbackName === 'string' && fallbackName) return fallbackName;
      return `勢力 #${id}`;
    }
    if (typeof fallbackName === 'string' && fallbackName) return fallbackName;
    return '不明勢力';
  };
  const savedOrFname = (fid: unknown, savedName: unknown): string => {
    if (typeof savedName === 'string' && savedName.trim().length > 0) {
      return savedName;
    }
    return fname(fid);
  };
  const p = event.payload ?? {};
  switch (event.kind) {
    case 'faction_created': {
      const actor = savedOrFname(p.faction_id ?? event.faction_a, p.name);
      return { badge: '建国', tone: 'faction', text: `${actor} が建国` };
    }
    case 'faction_seceded': {
      const actor = savedOrFname(p.faction_id ?? event.faction_a, p.name);
      const origin = savedOrFname(p.origin_faction_id ?? event.faction_b, p.origin_name);
      const cells = typeof p.seceded_cells === 'number' && p.seceded_cells > 0 ? p.seceded_cells : 0;
      const suffix = cells > 0 ? `（${cells.toLocaleString()}マス）` : '';
      return { badge: '独立', tone: 'faction', text: `${actor} が ${origin} から独立${suffix}` };
    }
    case 'faction_dissolved': {
      const actor = savedOrFname(p.faction_id ?? event.faction_a, p.name);
      if (p.reason === 'empty_faction') {
        return { badge: '解散', tone: 'extinct', text: `${actor} が無人・無領土のため解散` };
      }
      if (p.reason === 'admin_deleted') {
        return { badge: '解散', tone: 'extinct', text: `${actor} が管理者により削除` };
      }
      if (p.reason === 'leader_deleted') {
        return { badge: '解散', tone: 'extinct', text: `${actor} が勢力主削除により解散` };
      }
      return { badge: '解散', tone: 'extinct', text: `${actor} が解散` };
    }
    case 'war_declared': {
      const att = fname(p.attacker ?? event.faction_a);
      const def = fname(p.defender ?? event.faction_b);
      const defAllies = Array.isArray(p.auto_defenders) ? p.auto_defenders.length : 0;
      const suffix = defAllies > 0 ? `（防衛同盟 +${defAllies}）` : '';
      return { badge: '開戦', tone: 'war', text: `${att} が ${def} へ宣戦布告${suffix}` };
    }
    case 'war_joined': {
      const actor = fname(p.faction_id ?? event.faction_a);
      const reason = p.reason === 'truce_expired' ? '不可侵満了で自動参戦' : '同盟戦に参戦';
      return { badge: '参戦', tone: 'war', text: `${actor} が${reason}` };
    }
    case 'war_ended': {
      const aId = typeof p.a === 'number' ? p.a : event.faction_a;
      const bId = typeof p.b === 'number' ? p.b : event.faction_b;
      const aName = fname(aId);
      const bName = fname(bId);
      const aCap = typeof p.a_captures === 'number' ? p.a_captures : 0;
      const bCap = typeof p.b_captures === 'number' ? p.b_captures : 0;
      const reasonLabel =
        p.reason === 'extinct'
          ? '滅亡により終戦'
          : p.reason === 'joint_ceasefire'
            ? '一括停戦'
            : '停戦';
      return {
        badge: p.reason === 'extinct' ? '終戦' : '停戦',
        tone: p.reason === 'extinct' ? 'extinct' : 'peace',
        text: `${aName} vs ${bName} ${reasonLabel}（戦績 ${aCap}-${bCap}）`,
      };
    }
    case 'truce_expired': {
      const aName = fname(p.a ?? event.faction_a);
      const bName = fname(p.b ?? event.faction_b);
      const suffix = p.resumed_war ? '（自動参戦）' : '';
      return { badge: '不可侵満了', tone: 'peace', text: `${aName}・${bName} の不可侵期間が終了${suffix}` };
    }
    case 'alliance_formed': {
      const founder = fname(p.founder_id ?? event.faction_a);
      const name = typeof p.name === 'string' && p.name ? `「${p.name}」` : '';
      return { badge: '同盟設立', tone: 'alliance', text: `${founder} が同盟${name}を設立` };
    }
    case 'alliance_joined': {
      const actor = fname(p.faction_id ?? event.faction_a);
      const name = typeof p.name === 'string' && p.name ? `「${p.name}」` : '同盟';
      return { badge: '同盟加盟', tone: 'alliance', text: `${actor} が${name}に加盟` };
    }
    case 'alliance_left': {
      const actor = fname(p.faction_id ?? event.faction_a);
      const name = typeof p.name === 'string' && p.name ? `「${p.name}」` : '同盟';
      const verb = p.reason === 'kick' ? 'から除名' : 'を脱退';
      return { badge: '同盟離脱', tone: 'alliance', text: `${actor} が${name}${verb}` };
    }
    case 'alliance_dissolved': {
      const name = typeof p.name === 'string' && p.name ? `「${p.name}」` : '同盟';
      return { badge: '同盟解散', tone: 'alliance', text: `同盟${name}が解散` };
    }
    case 'alliance_renamed': {
      const oldName = typeof p.old_name === 'string' ? p.old_name : '';
      const newName = typeof p.new_name === 'string' ? p.new_name : '';
      return { badge: '同盟改名', tone: 'alliance', text: `同盟「${oldName}」→「${newName}」` };
    }
    case 'protectorate_formed': {
      const suz = fname(p.suzerain_faction_id ?? event.faction_a);
      const sub = fname(p.protectorate_faction_id ?? event.faction_b);
      return { badge: '保護国成立', tone: 'alliance', text: `${sub} が ${suz} の保護国となった` };
    }
    case 'protectorate_ended': {
      const suz = fname(p.suzerain_faction_id ?? event.faction_a);
      const sub = fname(p.protectorate_faction_id ?? event.faction_b);
      const reason =
        p.reason === 'independence'
          ? '独立戦争を宣言'
          : p.reason === 'extinct'
            ? '滅亡により終了'
            : '保護解除';
      return { badge: '保護国終了', tone: 'alliance', text: `${suz}・${sub} の保護国関係が${reason}` };
    }
    case 'cession': {
      const fromName = fname(p.from_faction_id ?? event.faction_a);
      const toName = fname(p.to_faction_id ?? event.faction_b);
      const cells = typeof p.cell_count === 'number' ? p.cell_count : 0;
      const isAnnex = Boolean(p.is_annexation);
      return {
        badge: isAnnex ? '併合' : '割譲',
        tone: 'cession',
        text: isAnnex
          ? `${toName} が ${fromName} を併合（${cells.toLocaleString()}マス）`
          : `${fromName} → ${toName} へ ${cells.toLocaleString()}マス割譲`,
      };
    }
    case 'faction_extinct': {
      const actor = fname(p.faction_id ?? event.faction_a);
      const attackerId =
        typeof p.attacker_id === 'number' && p.attacker_id > 0
          ? p.attacker_id
          : typeof event.faction_b === 'number' && event.faction_b > 0
            ? event.faction_b
            : null;
      if (attackerId !== null) {
        return { badge: '滅亡', tone: 'extinct', text: `${actor} が ${fname(attackerId)} に滅ぼされた` };
      }
      return { badge: '滅亡', tone: 'extinct', text: `${actor} が滅亡` };
    }
    default:
      return { badge: '出来事', tone: 'alliance', text: event.kind };
  }
}

/** GPU 盤面テクスチャ (RGBA8UI, 4B/cell) から勢力別の領土数スナップショットを集計する */
export function computeTimelapseLeaderboardFromGpu(
  gpu: Uint8Array,
  boardWidth: number,
  boardHeight: number = boardWidth
): TimelapseLeaderboardSnapshot {
  if (
    !Number.isInteger(boardWidth) ||
    boardWidth <= 0 ||
    !Number.isInteger(boardHeight) ||
    boardHeight <= 0
  ) {
    return { totalLandCells: 0, occupiedCells: 0, entries: [] };
  }
  const totalCells = boardWidth * boardHeight;
  if (gpu.byteLength < totalCells * 4) {
    return { totalLandCells: 0, occupiedCells: 0, entries: [] };
  }

  let totalLandCells = 0;
  let occupiedCells = 0;
  const counts = new Map<number, number>();
  let lastFid = -1;
  let run = 0;

  for (let i = 0, len = totalCells * 4; i < len; i += 4) {
    const fid = gpu[i + 2] | (gpu[i + 3] << 8);
    if (fid === GPU_SEA_FACTION_ID) continue;
    totalLandCells++;
    if (fid === 0) continue;
    occupiedCells++;
    if (fid === lastFid) {
      run++;
      continue;
    }
    if (run > 0) {
      counts.set(lastFid, (counts.get(lastFid) ?? 0) + run);
    }
    lastFid = fid;
    run = 1;
  }
  if (run > 0) {
    counts.set(lastFid, (counts.get(lastFid) ?? 0) + run);
  }

  const entries: TimelapseFactionCountEntry[] = Array.from(counts.entries(), ([factionId, territoryCount]) => ({
    factionId,
    territoryCount,
  }));
  entries.sort((a, b) => b.territoryCount - a.territoryCount || a.factionId - b.factionId);

  return { totalLandCells, occupiedCells, entries };
}

/** フレームID単位のLRUキャッシュを使って現在・直前フレームのリーダーボード状態を解決する */
export function resolveTimelapseLeaderboardState(
  cache: Map<number, TimelapseLeaderboardSnapshot>,
  frames: readonly { id: number; tick_number: number }[],
  index: number,
  gpu: Uint8Array,
  boardWidth: number,
  boardHeight: number = boardWidth,
  maxEntries: number = MAX_TIMELAPSE_LEADERBOARD_CACHE
): TimelapseLeaderboardState | null {
  const meta = frames[index];
  if (!meta) return null;

  let current = touchTimelapseCacheEntry(cache, meta.id);
  if (!current) {
    current = computeTimelapseLeaderboardFromGpu(gpu, boardWidth, boardHeight);
    putTimelapseCacheEntry(cache, meta.id, current, maxEntries);
  }

  const prevMeta = index > 0 ? frames[index - 1] : undefined;
  const prev = prevMeta ? (cache.get(prevMeta.id) ?? null) : null;
  return {
    frameId: meta.id,
    tickNumber: meta.tick_number,
    current,
    prev,
  };
}

/** 現在・直前フレームの集計結果からリーダーボード表示用の行データを構築する */
export function buildTimelapseLeaderboardRows(
  current: TimelapseLeaderboardSnapshot | null,
  prev: TimelapseLeaderboardSnapshot | null,
  factionMap: ReadonlyMap<number, TimelapseFactionMeta>,
  frameId: number | null | undefined,
  limit?: number
): TimelapseLeaderboardRow[] {
  if (!current || current.entries.length === 0) {
    return [];
  }

  let prevRankMap: Map<number, number> | null = null;
  let prevCountMap: Map<number, number> | null = null;
  if (prev) {
    prevRankMap = new Map();
    prevCountMap = new Map();
    for (let i = 0; i < prev.entries.length; i++) {
      const e = prev.entries[i];
      prevRankMap.set(e.factionId, i + 1);
      prevCountMap.set(e.factionId, e.territoryCount);
    }
  }

  const maxRows =
    limit !== undefined && limit > 0
      ? Math.min(limit, current.entries.length)
      : current.entries.length;
  const topCount = current.entries[0]?.territoryCount ?? 0;
  const rows: TimelapseLeaderboardRow[] = [];

  for (let i = 0; i < maxRows; i++) {
    const entry = current.entries[i];
    const rank = i + 1;
    const meta = factionMap.get(entry.factionId);
    const name = resolveTimelapseFactionName(meta, frameId) ?? `勢力 #${entry.factionId}`;
    const colorId = resolveTimelapseFactionColorId(meta, frameId);
    const sharePct =
      current.totalLandCells > 0 ? (entry.territoryCount / current.totalLandCells) * 100 : 0;
    const leaderRatioPct = topCount > 0 ? (entry.territoryCount / topCount) * 100 : 0;

    let deltaCells: number | null = null;
    let rankDelta: number | null = null;
    let isNew = false;
    if (prevRankMap && prevCountMap) {
      const prevCount = prevCountMap.get(entry.factionId);
      const prevRank = prevRankMap.get(entry.factionId);
      if (prevCount === undefined || prevRank === undefined) {
        deltaCells = entry.territoryCount;
        rankDelta = null;
        isNew = true;
      } else {
        deltaCells = entry.territoryCount - prevCount;
        rankDelta = prevRank - rank;
      }
    }

    rows.push({
      rank,
      factionId: entry.factionId,
      name,
      colorId,
      territoryCount: entry.territoryCount,
      sharePct,
      leaderRatioPct,
      deltaCells,
      rankDelta,
      isNew,
    });
  }

  return rows;
}

interface AggregatedAllianceLeaderboardEntry {
  key: string;
  isAlliance: boolean;
  entityId: number;
  name: string;
  colorId: number;
  territoryCount: number;
  memberIds: number[];
}

function aggregateTimelapseLeaderboardByAlliance(
  snapshot: TimelapseLeaderboardSnapshot,
  alliances: readonly TimelapseAllianceSnapshotEntry[]
): AggregatedAllianceLeaderboardEntry[] {
  const allianceByFaction = new Map<number, TimelapseAllianceSnapshotEntry>();
  const rosterByAllianceId = new Map<number, number[]>();
  for (let i = 0; i < alliances.length; i++) {
    const al = alliances[i];
    let roster = rosterByAllianceId.get(al.id);
    if (!roster) {
      roster = [];
      rosterByAllianceId.set(al.id, roster);
    }
    for (let j = 0; j < al.members.length; j++) {
      const fid = al.members[j];
      // 同一勢力が複数同盟に重複していた場合は先頭の同盟だけを採用し、名簿と領土帰属を一致させて二重計上を防ぐ
      if (!allianceByFaction.has(fid)) {
        allianceByFaction.set(fid, al);
        roster.push(fid);
      }
    }
  }

  const grouped = new Map<number, AggregatedAllianceLeaderboardEntry>();
  const result: AggregatedAllianceLeaderboardEntry[] = [];

  for (let i = 0; i < snapshot.entries.length; i++) {
    const entry = snapshot.entries[i];
    const al = allianceByFaction.get(entry.factionId);
    if (!al) {
      result.push({
        key: `faction:${entry.factionId}`,
        isAlliance: false,
        entityId: entry.factionId,
        name: '',
        colorId: 0,
        territoryCount: entry.territoryCount,
        memberIds: [entry.factionId],
      });
      continue;
    }
    const existing = grouped.get(al.id);
    if (existing) {
      existing.territoryCount += entry.territoryCount;
    } else {
      const agg: AggregatedAllianceLeaderboardEntry = {
        key: `alliance:${al.id}`,
        isAlliance: true,
        entityId: al.id,
        name: al.name,
        colorId: al.color_id,
        territoryCount: entry.territoryCount,
        memberIds: rosterByAllianceId.get(al.id) ?? [],
      };
      grouped.set(al.id, agg);
      result.push(agg);
    }
  }

  result.sort(
    (a, b) =>
      b.territoryCount - a.territoryCount ||
      (a.isAlliance === b.isAlliance ? a.entityId - b.entityId : a.isAlliance ? -1 : 1)
  );
  return result;
}

/**
 * 同盟単位（未加盟勢力は単独行）で集計したリーダーボード行データを構築する。
 * alliances と prevAlliances は null/undefined（未記録）と空配列（同盟なし）を区別する。
 * 現在・直前フレームの両方で同盟データが記録されている場合のみ増減・順位変動・NEW を算出する。
 */
export function buildTimelapseAllianceLeaderboardRows(
  current: TimelapseLeaderboardSnapshot | null,
  prev: TimelapseLeaderboardSnapshot | null,
  factionMap: ReadonlyMap<number, TimelapseFactionMeta>,
  frameId: number | null | undefined,
  alliances: readonly TimelapseAllianceSnapshotEntry[] | null | undefined,
  prevAlliances: readonly TimelapseAllianceSnapshotEntry[] | null | undefined,
  limit?: number
): {
  rows: TimelapseAllianceLeaderboardRow[];
  totalAllianceCount: number;
  totalSoloFactionCount: number;
  totalRowCount: number;
} {
  if (!current || current.entries.length === 0) {
    return { rows: [], totalAllianceCount: 0, totalSoloFactionCount: 0, totalRowCount: 0 };
  }

  const hasCurrentAlliances = alliances !== undefined && alliances !== null;
  const hasPrevAlliances = prevAlliances !== undefined && prevAlliances !== null;
  const aggregated = aggregateTimelapseLeaderboardByAlliance(
    current,
    hasCurrentAlliances ? alliances : []
  );
  let totalAllianceCount = 0;
  let totalSoloFactionCount = 0;
  for (let i = 0; i < aggregated.length; i++) {
    if (aggregated[i].isAlliance) totalAllianceCount++;
    else totalSoloFactionCount++;
  }

  let prevRankMap: Map<string, number> | null = null;
  let prevCountMap: Map<string, number> | null = null;
  if (hasCurrentAlliances && prev && hasPrevAlliances) {
    const prevAgg = aggregateTimelapseLeaderboardByAlliance(prev, prevAlliances);
    prevRankMap = new Map();
    prevCountMap = new Map();
    for (let i = 0; i < prevAgg.length; i++) {
      prevRankMap.set(prevAgg[i].key, i + 1);
      prevCountMap.set(prevAgg[i].key, prevAgg[i].territoryCount);
    }
  }

  const maxRows =
    limit !== undefined && limit > 0 ? Math.min(limit, aggregated.length) : aggregated.length;
  const topCount = aggregated[0]?.territoryCount ?? 0;
  const rows: TimelapseAllianceLeaderboardRow[] = [];

  for (let i = 0; i < maxRows; i++) {
    const entry = aggregated[i];
    const rank = i + 1;
    let name = entry.name;
    let colorId = entry.colorId;
    if (!entry.isAlliance) {
      const meta = factionMap.get(entry.entityId);
      name = resolveTimelapseFactionName(meta, frameId) ?? `勢力 #${entry.entityId}`;
      colorId = resolveTimelapseFactionColorId(meta, frameId);
    }

    const sharePct =
      current.totalLandCells > 0 ? (entry.territoryCount / current.totalLandCells) * 100 : 0;
    const leaderRatioPct = topCount > 0 ? (entry.territoryCount / topCount) * 100 : 0;

    let deltaCells: number | null = null;
    let rankDelta: number | null = null;
    let isNew = false;
    if (prevRankMap && prevCountMap) {
      const prevCount = prevCountMap.get(entry.key);
      const prevRank = prevRankMap.get(entry.key);
      if (prevCount === undefined || prevRank === undefined) {
        deltaCells = entry.territoryCount;
        rankDelta = null;
        isNew = true;
      } else {
        deltaCells = entry.territoryCount - prevCount;
        rankDelta = prevRank - rank;
      }
    }

    rows.push({
      key: entry.key,
      rank,
      isAlliance: entry.isAlliance,
      entityId: entry.entityId,
      name,
      colorId,
      territoryCount: entry.territoryCount,
      sharePct,
      leaderRatioPct,
      memberCount: entry.memberIds.length,
      memberIds: entry.memberIds,
      deltaCells,
      rankDelta,
      isNew,
    });
  }

  return {
    rows,
    totalAllianceCount,
    totalSoloFactionCount,
    totalRowCount: aggregated.length,
  };
}

function resolveFrameDimensions(frame: Pick<TimelapseFrameMeta, 'board_width' | 'board_height'>): {
  boardWidth: number;
  boardHeight: number;
} {
  const boardWidth = frame.board_width;
  const boardHeight = frame.board_height;
  return { boardWidth, boardHeight };
}

// サーバーの通常再生・HTML 書き出しと共通の上限。
const MAX_TIMELAPSE_DELTA_CHAIN_LEN = 128;
const MAX_TIMELAPSE_BUNDLE_GZ_BYTES = 512 * 1024 * 1024;

function validateFrameEncodingMeta(
  frames: readonly StandaloneTimelapseFrameMeta[],
  index: number,
  lastKeyframeIndex: number
): number {
  const frame = frames[index];
  const { boardWidth, boardHeight } = frame
    ? resolveFrameDimensions(frame)
    : { boardWidth: 0, boardHeight: 0 };
  if (
    !frame ||
    !Number.isSafeInteger(frame.id) ||
    frame.id <= (index > 0 ? frames[index - 1].id : 0) ||
    !Number.isInteger(boardWidth) ||
    boardWidth <= 0 ||
    boardWidth > MAX_BOARD_SIZE ||
    !Number.isInteger(boardHeight) ||
    boardHeight <= 0 ||
    boardHeight > MAX_BOARD_SIZE
  ) {
    throw new Error(`タイムラプスフレーム #${index + 1} のメタデータが不正です`);
  }
  const enc = frame.encoding;
  if (enc !== 0 && enc !== 1) {
    throw new Error(`タイムラプスフレーム #${index + 1} のエンコード形式が不正です`);
  }
  if (enc === 0) {
    return index;
  }
  const lastKeyframe = frames[lastKeyframeIndex];
  if (
    !lastKeyframe ||
    frame.keyframe_id !== lastKeyframe.id ||
    boardWidth !== lastKeyframe.board_width ||
    boardHeight !== lastKeyframe.board_height
  ) {
    throw new Error(`タイムラプス差分フレーム #${index + 1} のキーフレーム参照が不正です`);
  }
  if (index - lastKeyframeIndex > MAX_TIMELAPSE_DELTA_CHAIN_LEN) {
    throw new Error(`タイムラプス差分フレーム #${index + 1} の連続数が上限を超えています`);
  }
  return lastKeyframeIndex;
}

/** サーバー側 TLD1 / TLD2 変更セル差分ペイロードを盤面生バイト列へインプレース適用する */
export function applyTimelapseDelta(
  raw: Uint8Array,
  deltaBytes: Uint8Array,
  boardWidth: number,
  boardHeight: number = boardWidth,
  expectedDeltaSeq?: number
): void {
  const totalCells = boardWidth * boardHeight;
  const expectedRawLen = totalCells * CELL_BYTES;
  if (
    !Number.isInteger(boardWidth) ||
    boardWidth <= 0 ||
    boardWidth > MAX_BOARD_SIZE ||
    !Number.isInteger(boardHeight) ||
    boardHeight <= 0 ||
    boardHeight > MAX_BOARD_SIZE ||
    raw.byteLength !== expectedRawLen
  ) {
    throw new Error('タイムラプス盤面バッファのサイズが不正です');
  }
  if (deltaBytes.byteLength < 8) {
    throw new Error('タイムラプス差分ヘッダが不足しています');
  }
  const isTld1 =
    deltaBytes[0] === 0x54 && // T
    deltaBytes[1] === 0x4c && // L
    deltaBytes[2] === 0x44 && // D
    deltaBytes[3] === 0x31; // 1
  const isTld2 =
    deltaBytes[0] === 0x54 && // T
    deltaBytes[1] === 0x4c && // L
    deltaBytes[2] === 0x44 && // D
    deltaBytes[3] === 0x32; // 2
  if (!isTld1 && !isTld2) {
    throw new Error('タイムラプス差分の形式ヘッダが不正です');
  }

  const view = new DataView(deltaBytes.buffer, deltaBytes.byteOffset, deltaBytes.byteLength);
  let headerBytes = 8;
  let count: number;
  if (isTld2) {
    if (deltaBytes.byteLength < 12) {
      throw new Error('タイムラプス差分ヘッダが不足しています');
    }
    const deltaSeq = view.getUint32(4, true);
    if (deltaSeq === 0) {
      throw new Error('タイムラプス差分の連番が不正です');
    }
    if (expectedDeltaSeq !== undefined && deltaSeq !== expectedDeltaSeq) {
      throw new Error(
        `タイムラプス差分フレームの欠損を検出しました (期待連番: ${expectedDeltaSeq}, 実際: ${deltaSeq})`
      );
    }
    headerBytes = 12;
    count = view.getUint32(8, true);
  } else {
    count = view.getUint32(4, true);
  }
  if (count > totalCells) {
    throw new Error('タイムラプス差分の変更セル数が盤面サイズを超えています');
  }
  const expectedDeltaLen = headerBytes + count * (4 + CELL_BYTES);
  if (deltaBytes.byteLength !== expectedDeltaLen) {
    throw new Error('タイムラプス差分のデータ長が一致しません');
  }

  const indicesOff = headerBytes;
  const cellsOff = headerBytes + count * 4;
  let cellIdx = 0;

  for (let i = 0; i < count; i++) {
    const step = view.getUint32(indicesOff + i * 4, true);
    if (i === 0) {
      cellIdx = step;
    } else {
      if (step === 0) {
        throw new Error('タイムラプス差分のインデックス順序が不正です');
      }
      cellIdx += step;
    }
    if (cellIdx >= totalCells) {
      throw new Error('タイムラプス差分のセルインデックスが盤面範囲外です');
    }
    const dstOff = cellIdx * CELL_BYTES;
    const srcOff = cellsOff + i * CELL_BYTES;
    raw.set(deltaBytes.subarray(srcOff, srcOff + CELL_BYTES), dstOff);
  }
}

/** TLB1 ヘッダ JSON バイト列を検証付きでパースする */
function parseTimelapseBundleHeader(headerBytes: Uint8Array, expectedSeasonId?: number): TimelapseBundleHeader {
  const headerText = new TextDecoder('utf-8', { fatal: true }).decode(headerBytes);
  let parsedHeader: unknown;
  try {
    parsedHeader = JSON.parse(headerText);
  } catch {
    throw new Error('タイムラプスバンドルのメタデータ解析に失敗しました');
  }

  const version = (parsedHeader as TimelapseBundleHeader | null)?.version;
  if (
    !parsedHeader ||
    typeof parsedHeader !== 'object' ||
    version !== 2 ||
    !Array.isArray((parsedHeader as TimelapseBundleHeader).frames) ||
    !Array.isArray((parsedHeader as TimelapseBundleHeader).factions)
  ) {
    throw new Error('対応していないタイムラプスバンドル形式です');
  }

  const header = parsedHeader as TimelapseBundleHeader;
  if (expectedSeasonId !== undefined && header.season_id !== expectedSeasonId) {
    throw new Error('タイムラプスの保存データが選択したシーズンと一致しません');
  }
  if (header.frames.length === 0) {
    throw new Error('タイムラプスフレームが含まれていません');
  }
  let lastKeyframeIndex = -1;
  let totalBytes = 0;
  for (let i = 0; i < header.frames.length; i++) {
    const f = header.frames[i];
    if (!f || !Number.isSafeInteger(f.gz_len) || f.gz_len <= 0) {
      throw new Error(`タイムラプスフレーム #${i + 1} のデータが破損または不完全です`);
    }
    totalBytes += f.gz_len;
    if (totalBytes > MAX_TIMELAPSE_BUNDLE_GZ_BYTES) {
      throw new Error('タイムラプスバンドルの圧縮データが上限（512 MiB）を超えています');
    }
    lastKeyframeIndex = validateFrameEncodingMeta(header.frames, i, lastKeyframeIndex);
  }
  return header;
}

/** TLB1 バイナリバンドル (v2) を検証付きでパースする */
export function parseTimelapseBundle(buf: ArrayBuffer, expectedSeasonId?: number): ParsedTimelapseBundle {
  const bytes = new Uint8Array(buf);
  if (bytes.byteLength < 8) {
    throw new Error('タイムラプスバンドルのサイズが不正です');
  }
  if (
    bytes[0] !== 0x54 || // T
    bytes[1] !== 0x4c || // L
    bytes[2] !== 0x42 || // B
    bytes[3] !== 0x31 // 1
  ) {
    throw new Error('タイムラプスバンドルの形式ヘッダが不正です');
  }

  const view = new DataView(buf);
  const headerLen = view.getUint32(4, true);
  if (headerLen === 0 || headerLen > MAX_TIMELAPSE_BUNDLE_HEADER_BYTES || 8 + headerLen > bytes.byteLength) {
    throw new Error('タイムラプスバンドルのヘッダ長が不正です');
  }

  const header = parseTimelapseBundleHeader(bytes.subarray(8, 8 + headerLen), expectedSeasonId);

  let offset = 8 + headerLen;
  const frameGzList: Uint8Array[] = [];
  for (let i = 0; i < header.frames.length; i++) {
    const f = header.frames[i];
    if (offset + f.gz_len > bytes.byteLength) {
      throw new Error(`タイムラプスフレーム #${i + 1} のデータが破損または不完全です`);
    }
    frameGzList.push(bytes.subarray(offset, offset + f.gz_len));
    offset += f.gz_len;
  }

  if (offset !== bytes.byteLength) {
    throw new Error('タイムラプスバンドルの総データ長が一致しません');
  }

  return { header, frameGzList };
}

/** Uint8Array をスタック上限に配慮しつつ Base64 文字列へ変換する */
export function uint8ArrayToBase64(bytes: Uint8Array): string {
  const CHUNK_SIZE = 0x4000;
  const chunks: string[] = [];
  for (let i = 0; i < bytes.length; i += CHUNK_SIZE) {
    const slice = bytes.subarray(i, Math.min(i + CHUNK_SIZE, bytes.length));
    chunks.push(String.fromCharCode(...slice));
  }
  return btoa(chunks.join(''));
}

/** Base64 文字列を Uint8Array へデコードする */
export function base64ToUint8Array(b64: string): Uint8Array<ArrayBuffer> {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

/** タイムラプス gzip 展開時の安全上限バイト数（最大盤面 2048×2048×8B=32MiB に余裕を持たせた 64 MiB） */
const MAX_TIMELAPSE_DECOMPRESSED_BYTES = 64 * 1024 * 1024;
/** タイムラプスバンドルのヘッダ JSON サイズ上限（64 MiB） */
const MAX_TIMELAPSE_BUNDLE_HEADER_BYTES = 64 * 1024 * 1024;
const TIMELAPSE_HASH_HEADER_BYTES = 12;

/** gzip 圧縮されたバイト列を DecompressionStream で上限付き展開する */
export async function decompressGzipBytes(
  gzBytes: Uint8Array<ArrayBuffer>,
  maxOutputBytes = MAX_TIMELAPSE_DECOMPRESSED_BYTES,
  reserveHashHeader = false
): Promise<Uint8Array> {
  if (typeof DecompressionStream === 'undefined') {
    throw new Error('お使いのブラウザは DecompressionStream (gzip) に対応していません');
  }
  const ds = new DecompressionStream('gzip');
  const stream = new Blob([gzBytes]).stream().pipeThrough(ds);
  const reader = stream.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value || value.byteLength === 0) continue;
      total += value.byteLength;
      if (total > maxOutputBytes) {
        await reader.cancel();
        throw new Error('タイムラプスデータの展開サイズが上限を超えています');
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }
  // 差分の適用後も同じ領域でハッシュ計算できるよう、全量の展開時にだけヘッダ分を確保する。
  const prefix = reserveHashHeader ? TIMELAPSE_HASH_HEADER_BYTES : 0;
  const out = new Uint8Array(total + prefix).subarray(prefix);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

export const STANDALONE_TIMELAPSE_META_ID = 'seiryokuzu-timelapse-meta';
export const STANDALONE_TIMELAPSE_LEGACY_FRAMES_ID = 'seiryokuzu-timelapse-frames';
export const STANDALONE_TIMELAPSE_FRAME_CLASS = 'seiryokuzu-timelapse-frame';

/** スタンドアロン HTML に埋め込まれたメタデータ JSON と Base64 フレーム一覧を検証・解析する (v2 対応) */
export function parseStandaloneTimelapseEmbedded(
  metaText: string,
  framesSource: string | Iterable<string>
): { meta: StandaloneTimelapseMeta; frameBase64List: string[] } {
  const meta = JSON.parse(metaText || '{}') as StandaloneTimelapseMeta;
  if (
    !meta ||
    meta.version !== 2 ||
    !Array.isArray(meta.factions) ||
    !Array.isArray(meta.frames) ||
    meta.frames.length === 0
  ) {
    throw new Error('タイムラプスのメタデータが不正です');
  }
  let lastKeyframeIndex = -1;
  for (let i = 0; i < meta.frames.length; i++) {
    lastKeyframeIndex = validateFrameEncodingMeta(meta.frames, i, lastKeyframeIndex);
  }
  const frameBase64List: string[] = [];
  if (typeof framesSource === 'string') {
    // 旧形式: split().map().filter() による中間配列生成を避け、単一パスで行を切り出す
    let pos = 0;
    const len = framesSource.length;
    while (pos < len) {
      const nl = framesSource.indexOf('\n', pos);
      const end = nl === -1 ? len : nl;
      const trimmed = framesSource.slice(pos, end).trim();
      if (trimmed.length > 0) {
        frameBase64List.push(trimmed);
      }
      pos = nl === -1 ? len : nl + 1;
    }
  } else {
    // 新形式: フレーム単位に分割された要素を連結せず個別に読み取る
    for (const rawFrame of framesSource) {
      const trimmed = rawFrame.trim();
      if (trimmed.length === 0) {
        throw new Error(
          `タイムラプスフレーム #${frameBase64List.length + 1} のデータが破損または不完全です`
        );
      }
      frameBase64List.push(trimmed);
    }
  }
  if (frameBase64List.length !== meta.frames.length) {
    const missingPos = Math.min(frameBase64List.length, meta.frames.length) + 1;
    throw new Error(
      `タイムラプスフレーム数とデータの整合性が一致しません（#${missingPos} 付近で破損または欠落: 期待 ${meta.frames.length} 件 / 実際 ${frameBase64List.length} 件）`
    );
  }
  return { meta, frameBase64List };
}

export interface EmbeddedTimelapseTextElement {
  textContent: string | null;
}

export interface EmbeddedTimelapseDocumentLike {
  getElementById(id: string): EmbeddedTimelapseTextElement | null;
  querySelectorAll(selector: string): ArrayLike<EmbeddedTimelapseTextElement>;
}

/** DOM からスタンドアロン HTML 埋め込みデータ（新形式のフレーム分割要素・旧形式の単一要素両対応）を読み込み、DOM テキストを解放する */
export function loadStandaloneTimelapseFromDocument(
  doc: EmbeddedTimelapseDocumentLike
): { meta: StandaloneTimelapseMeta; frameBase64List: string[] } {
  const metaEl = doc.getElementById(STANDALONE_TIMELAPSE_META_ID);
  if (!metaEl) {
    throw new Error('埋め込みタイムラプスデータが見つかりません');
  }
  const metaText = metaEl.textContent ?? '';
  const frameEls = doc.querySelectorAll(`script.${STANDALONE_TIMELAPSE_FRAME_CLASS}`);
  if (frameEls.length > 0) {
    const rawFrames: string[] = new Array(frameEls.length);
    for (let i = 0; i < frameEls.length; i++) {
      const el = frameEls[i];
      rawFrames[i] = el.textContent ?? '';
      // 巨大な Base64 テキストノードを DOM から解放して再生中の常駐メモリを削減する
      el.textContent = '';
    }
    return parseStandaloneTimelapseEmbedded(metaText, rawFrames);
  }
  const legacyFramesEl = doc.getElementById(STANDALONE_TIMELAPSE_LEGACY_FRAMES_ID);
  if (!legacyFramesEl) {
    throw new Error('埋め込みタイムラプスデータが見つかりません');
  }
  const parsed = parseStandaloneTimelapseEmbedded(metaText, legacyFramesEl.textContent ?? '');
  legacyFramesEl.textContent = '';
  return parsed;
}

export interface ReconstructedTimelapseRaw {
  frameIndex: number;
  frameId: number;
  keyframeId: number;
  boardWidth: number;
  boardHeight: number;
  raw: Uint8Array;
}

export type DecompressGzipFn = (
  gzBytes: Uint8Array<ArrayBuffer>, maxOutputBytes: number, reserveHashHeader?: boolean
) => Promise<Uint8Array>;

/** キーフレームと TLD1 差分チェインからフレームの生盤面バイト列をインクリメンタルに復元する */
export class TimelapseFrameReconstructor {
  private readonly frames: readonly StandaloneTimelapseFrameMeta[];
  private readonly frameBase64List: readonly string[];
  private readonly decompress: DecompressGzipFn;
  private readonly frameIdToIndex: Map<number, number>;
  private current: ReconstructedTimelapseRaw | null = null;

  constructor(
    frames: readonly StandaloneTimelapseFrameMeta[],
    frameBase64List: readonly string[],
    decompress: DecompressGzipFn = decompressGzipBytes
  ) {
    this.frames = frames;
    this.frameBase64List = frameBase64List;
    this.decompress = decompress;
    this.frameIdToIndex = new Map();
    let lastKeyframeIndex = -1;
    for (let i = 0; i < frames.length; i++) {
      lastKeyframeIndex = validateFrameEncodingMeta(frames, i, lastKeyframeIndex);
      if (lastKeyframeIndex === i) this.frameIdToIndex.set(frames[i].id, i);
    }
  }

  getCurrent(): ReconstructedTimelapseRaw | null {
    return this.current;
  }

  async reconstructAt(
    targetIdx: number,
    isCancelled?: () => boolean
  ): Promise<Uint8Array | null> {
    const raw = await this.decodeAt(targetIdx, isCancelled);
    if (!raw || isCancelled?.()) return null;
    const frame = this.frames[targetIdx];
    const expected = frame.content_hash;
    // 旧録画と Web Crypto を使えない環境では従来の形式・長さ検証で再生する。
    if (!expected?.startsWith('r1:') || !globalThis.crypto?.subtle) return raw;

    // シークの途中は検証せず、表示する盤面だけをサーバーと同じ TLF1 形式で照合する。
    const decoded = this.current;
    const bytes = this.decompress === decompressGzipBytes && raw.byteOffset === TIMELAPSE_HASH_HEADER_BYTES && raw.buffer instanceof ArrayBuffer
      ? new Uint8Array(raw.buffer)
      : new Uint8Array(raw.length + TIMELAPSE_HASH_HEADER_BYTES);
    if (bytes.buffer !== raw.buffer) bytes.set(raw, TIMELAPSE_HASH_HEADER_BYTES);
    bytes.set([0x54, 0x4c, 0x46, 0x31]);
    const fields = new DataView(bytes.buffer);
    fields.setUint32(4, frame.board_width, true);
    fields.setUint32(8, frame.board_height, true);
    const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
    if (isCancelled?.() || this.current !== decoded) return null;
    const actual = 'r1:' + Array.from(digest.subarray(0, 16), b => b.toString(16).padStart(2, '0')).join('');
    if (actual !== expected) {
      this.current = null;
      throw new Error(`タイムラプスフレーム #${targetIdx + 1} の復元内容が保存時と一致しません`);
    }
    return raw;
  }

  private async decodeAt(
    targetIdx: number,
    isCancelled?: () => boolean
  ): Promise<Uint8Array | null> {
    if (isCancelled?.()) return null;
    const targetMeta = this.frames[targetIdx];
    const targetB64 = this.frameBase64List[targetIdx];
    if (!targetMeta || !targetB64) {
      throw new Error('対象フレームのデータが見つかりません');
    }
    const { boardWidth: bw, boardHeight: bh } = resolveFrameDimensions(targetMeta);
    const expectedLen = bw * bh * CELL_BYTES;
    const enc = targetMeta.encoding;

    if (enc === 0) {
      const cur = this.current;
      if (cur && cur.frameIndex === targetIdx && cur.frameId === targetMeta.id) {
        return cur.raw;
      }
      const gzBytes = base64ToUint8Array(targetB64);
      const raw = await this.decompress(gzBytes, expectedLen, true);
      if (isCancelled?.()) return null;
      if (raw.byteLength !== expectedLen) {
        throw new Error('フレームのデータサイズが盤面サイズと一致しません');
      }
      this.current = {
        frameIndex: targetIdx,
        frameId: targetMeta.id,
        keyframeId: targetMeta.id,
        boardWidth: bw,
        boardHeight: bh,
        raw,
      };
      return raw;
    }

    const kfId = targetMeta.keyframe_id;
    if (!kfId) {
      throw new Error('差分フレームの基準キーフレームIDが不足しています');
    }
    const kfIdx = this.frameIdToIndex.get(kfId);
    if (kfIdx === undefined || kfIdx >= targetIdx) {
      throw new Error('差分フレームの基準キーフレームが見つかりません');
    }
    const kfMeta = this.frames[kfIdx];
    const kfDims = kfMeta ? resolveFrameDimensions(kfMeta) : null;
    if (
      !kfMeta ||
      kfMeta.encoding !== 0 ||
      !kfDims ||
      kfDims.boardWidth !== bw ||
      kfDims.boardHeight !== bh
    ) {
      throw new Error('差分フレームの基準キーフレーム形式が不正です');
    }

    let workRaw: Uint8Array;
    let startIdx: number;
    const cur = this.current;
    if (
      cur &&
      cur.keyframeId === kfId &&
      cur.boardWidth === bw &&
      cur.boardHeight === bh &&
      cur.frameIndex >= kfIdx &&
      cur.frameIndex <= targetIdx
    ) {
      if (cur.frameIndex === targetIdx && cur.frameId === targetMeta.id) {
        return cur.raw;
      }
      workRaw = cur.raw;
      startIdx = cur.frameIndex + 1;
    } else {
      const kfB64 = this.frameBase64List[kfIdx];
      if (!kfB64) {
        throw new Error('基準キーフレームのデータが見つかりません');
      }
      const kfRaw = await this.decompress(base64ToUint8Array(kfB64), expectedLen, true);
      if (isCancelled?.()) return null;
      if (kfRaw.byteLength !== expectedLen) {
        throw new Error('基準キーフレームのデータサイズが盤面サイズと一致しません');
      }
      this.current = {
        frameIndex: kfIdx,
        frameId: kfMeta.id,
        keyframeId: kfId,
        boardWidth: bw,
        boardHeight: bh,
        raw: kfRaw,
      };
      workRaw = kfRaw;
      startIdx = kfIdx + 1;
    }

    for (let i = startIdx; i <= targetIdx; i++) {
      const stepMeta = this.frames[i];
      const stepB64 = this.frameBase64List[i];
      const stepDims = stepMeta ? resolveFrameDimensions(stepMeta) : null;
      if (
        !stepMeta ||
        !stepB64 ||
        stepMeta.encoding !== 1 ||
        stepMeta.keyframe_id !== kfId ||
        !stepDims ||
        stepDims.boardWidth !== bw ||
        stepDims.boardHeight !== bh
      ) {
        throw new Error('差分フレームチェインの整合性が一致しません');
      }
      // TLD2 の 12 バイトヘッダと全セル分の位置・内容が最大。
      const deltaBytes = await this.decompress(base64ToUint8Array(stepB64), 12 + bw * bh * (4 + CELL_BYTES));
      if (isCancelled?.()) return null;
      // 適用途中の失敗で部分更新済みバッファが正常フレームとして再利用されないよう先に無効化する
      this.current = null;
      applyTimelapseDelta(workRaw, deltaBytes, bw, bh, i - kfIdx);
      this.current = {
        frameIndex: i,
        frameId: stepMeta.id,
        keyframeId: kfId,
        boardWidth: bw,
        boardHeight: bh,
        raw: workRaw,
      };
    }

    return workRaw;
  }
}

/** JSON 文字列をインライン <script> タグへ安全に埋め込むためエスケープする */
export function escapeJsonForInlineScript(json: string): string {
  return json
    .replace(/</g, '\\u003c')
    .replace(/>/g, '\\u003e')
    .replace(/&/g, '\\u0026')
    .replace(/\u2028/g, '\\u2028')
    .replace(/\u2029/g, '\\u2029');
}

/** バンドル済み JS をインライン <script> タグへ安全に埋め込むためエスケープする */
export function escapeJsForInlineScript(js: string): string {
  return js.replace(/<\/(script)/gi, '<\\/$1').replace(/<!--/g, '<\\!--');
}

/** HTML テキストノードへ安全に埋め込むためエスケープする */
function escapeHtmlText(text: string): string {
  return text
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

/** ダウンロード時の保存ファイル名を生成する */
export function formatTimelapseExportFilename(
  seasonId: number,
  frames: readonly TimelapseFrameMeta[]
): string {
  const sid = Number.isFinite(seasonId) && seasonId > 0 ? Math.floor(seasonId) : 0;
  if (frames.length === 0) {
    return `seiryokuzu-timelapse-s${sid}.html`;
  }
  const firstTick = frames[0].tick_number;
  const lastTick = frames[frames.length - 1].tick_number;
  const tickPart = firstTick === lastTick ? `t${firstTick}` : `t${firstTick}-${lastTick}`;
  return `seiryokuzu-timelapse-s${sid}-${tickPart}.html`;
}

function buildStandaloneTimelapseHtmlPrefix(
  header: TimelapseBundleHeader,
  initialSettings: StandaloneTimelapseInitialSettings
): string {
  const meta: StandaloneTimelapseMeta = {
    version: header.version,
    season_id: header.season_id,
    season_number: header.season_number,
    exported_at: header.exported_at,
    max_layers: header.max_layers,
    assimilation_required_ticks: header.assimilation_required_ticks,
    factions: header.factions,
    ...(header.alliance_history && header.alliance_history.length > 0
      ? { alliance_history: header.alliance_history }
      : {}),
    frames: header.frames.map(
      ({
        id,
        tick_number,
        board_width,
        board_height,
        created_at,
        encoding,
        keyframe_id,
        content_hash,
        max_layers,
        assimilation_required_ticks,
        last_event_id,
      }) => ({
        id,
        tick_number,
        board_width,
        board_height,
        created_at,
        encoding,
        keyframe_id,
        ...(content_hash !== undefined ? { content_hash } : {}),
        ...(max_layers !== undefined ? { max_layers } : {}),
        ...(assimilation_required_ticks !== undefined ? { assimilation_required_ticks } : {}),
        ...(last_event_id !== undefined ? { last_event_id } : {}),
      })
    ),
    ...(header.diplomacy_snapshots && header.diplomacy_snapshots.length > 0
      ? { diplomacy_snapshots: header.diplomacy_snapshots }
      : {}),
    ...(header.events && header.events.length > 0 ? { events: header.events } : {}),
    initial_settings: {
      overlayMode: initialSettings.overlayMode,
      showFactionNames: Boolean(initialSettings.showFactionNames),
      ...(initialSettings.showLeaderboard !== undefined
        ? { showLeaderboard: Boolean(initialSettings.showLeaderboard) }
        : {}),
      ...(initialSettings.showWarLines !== undefined
        ? { showWarLines: Boolean(initialSettings.showWarLines) }
        : {}),
      ...(initialSettings.showEventLog !== undefined
        ? { showEventLog: Boolean(initialSettings.showEventLog) }
        : {}),
      ...(initialSettings.activeCompactPanel !== undefined
        ? { activeCompactPanel: resolveInitialActiveCompactPanel(initialSettings.activeCompactPanel) }
        : {}),
    },
  };

  const safeMetaJson = escapeJsonForInlineScript(JSON.stringify(meta));
  const seasonNumber = header.season_number ?? header.season_id;
  const seasonLabel = Number.isFinite(seasonNumber) ? `Season #${seasonNumber}` : 'Timelapse';
  const gameTitle = escapeHtmlText(initialSettings.gameTitle?.trim() || DEFAULT_GAME_TITLE);

  return (
    '<!doctype html>\n<html lang="ja">\n<head>\n<meta charset="UTF-8" />\n' +
    '<meta name="viewport" content="width=device-width, initial-scale=1.0, viewport-fit=cover" />\n' +
    `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; worker-src blob:; style-src 'unsafe-inline'; img-src data: blob:; connect-src 'none'; form-action 'none'; base-uri 'none'" />\n` +
    `<title>${gameTitle} タイムラプス (${seasonLabel})</title>\n` +
    '</head>\n<body>\n<div id="app"></div>\n' +
    `<script id="${STANDALONE_TIMELAPSE_META_ID}" type="application/json">` +
    safeMetaJson +
    '</script>\n'
  );
}

/** 分割フレーム要素形式に対応したスタンドアロンビューアの識別マーカー */
export const STANDALONE_TIMELAPSE_VIEWER_SPLIT_FORMAT_MARKER = 'seiryokuzu-timelapse-split-v2';

/** 旧単一スクリプト要素形式で安全に開けるBase64文字数の上限（V8単一文字列上限より十分に低い値） */
export const MAX_LEGACY_STANDALONE_FRAMES_CHARS = 256 * 1024 * 1024;

/** 取得したスタンドアロンビューアが分割フレーム要素形式に対応しているか判定する */
export function viewerSupportsSplitTimelapseFormat(viewerScriptJs: string): boolean {
  return viewerScriptJs.includes(STANDALONE_TIMELAPSE_VIEWER_SPLIT_FORMAT_MARKER);
}

const STANDALONE_FRAME_TAG_OPEN = `<script class="${STANDALONE_TIMELAPSE_FRAME_CLASS}" type="text/plain">`;
const STANDALONE_FRAME_TAG_CLOSE = '</script>\n';
const LEGACY_STANDALONE_FRAMES_TAG_OPEN = `<script id="${STANDALONE_TIMELAPSE_LEGACY_FRAMES_ID}" type="text/plain">`;
const LEGACY_STANDALONE_FRAMES_TAG_CLOSE = '</script>\n';

export type StandaloneTimelapseHtmlFormat = 'split' | 'legacy';

export interface BuildStandaloneTimelapseHtmlOptions {
  format?: StandaloneTimelapseHtmlFormat;
  maxLegacyFramesChars?: number;
}

function buildStandaloneTimelapseHtmlSuffix(viewerScriptJs: string): string {
  return `<script>${escapeJsForInlineScript(viewerScriptJs)}</script>\n</body>\n</html>\n`;
}

/** 単一のオフライン自己完結タイムラプス HTML の Blob を構築する */
export function buildStandaloneTimelapseHtml(
  bundle: ParsedTimelapseBundle,
  viewerScriptJs: string,
  initialSettings: StandaloneTimelapseInitialSettings,
  options: BuildStandaloneTimelapseHtmlOptions = {}
): Blob {
  const { header, frameGzList } = bundle;
  const format = options.format ?? 'split';
  const maxLegacyChars = options.maxLegacyFramesChars ?? MAX_LEGACY_STANDALONE_FRAMES_CHARS;
  const parts: BlobPart[] = [buildStandaloneTimelapseHtmlPrefix(header, initialSettings)];

  if (format === 'legacy') {
    parts.push(LEGACY_STANDALONE_FRAMES_TAG_OPEN);
    let legacyChars = 0;
    for (let i = 0; i < frameGzList.length; i++) {
      if (!frameGzList[i] || frameGzList[i].byteLength === 0) {
        throw new Error(`タイムラプスフレーム #${i + 1} のデータが破損または不完全です`);
      }
      const b64 = uint8ArrayToBase64(frameGzList[i]);
      legacyChars += b64.length + (i > 0 ? 1 : 0);
      if (legacyChars > maxLegacyChars) {
        throw new Error(
          'ローカル再生ビューアが旧版のため大容量タイムラプスを保存できません。ページを再読み込みしてからやり直してください'
        );
      }
      if (i > 0) parts.push('\n');
      parts.push(b64);
    }
    parts.push(LEGACY_STANDALONE_FRAMES_TAG_CLOSE);
  } else {
    for (let i = 0; i < frameGzList.length; i++) {
      if (!frameGzList[i] || frameGzList[i].byteLength === 0) {
        throw new Error(`タイムラプスフレーム #${i + 1} のデータが破損または不完全です`);
      }
      parts.push(STANDALONE_FRAME_TAG_OPEN);
      parts.push(uint8ArrayToBase64(frameGzList[i]));
      parts.push(STANDALONE_FRAME_TAG_CLOSE);
    }
  }

  parts.push(buildStandaloneTimelapseHtmlSuffix(viewerScriptJs));

  return new Blob(parts, { type: 'text/html;charset=utf-8' });
}

export interface StreamTimelapseHtmlOptions extends BuildStandaloneTimelapseHtmlOptions {
  expectedSeasonId?: number;
  totalBytes?: number;
  onProgress?: (pct: number | null) => void;
  signal?: AbortSignal;
}

class StreamByteQueue {
  private chunks: Uint8Array[] = [];
  private headOffset = 0;
  bufferedBytes = 0;

  push(chunk: Uint8Array): void {
    if (chunk.byteLength === 0) return;
    this.chunks.push(chunk);
    this.bufferedBytes += chunk.byteLength;
  }

  consume(n: number): Uint8Array {
    if (n === 0) return new Uint8Array(0);
    const first = this.chunks[0];
    const firstAvail = first.byteLength - this.headOffset;
    if (firstAvail >= n) {
      const view = first.subarray(this.headOffset, this.headOffset + n);
      this.headOffset += n;
      this.bufferedBytes -= n;
      if (this.headOffset >= first.byteLength) {
        this.chunks.shift();
        this.headOffset = 0;
      }
      return view;
    }

    const out = new Uint8Array(n);
    let written = 0;
    while (written < n) {
      const cur = this.chunks[0];
      const avail = cur.byteLength - this.headOffset;
      const take = Math.min(avail, n - written);
      out.set(cur.subarray(this.headOffset, this.headOffset + take), written);
      written += take;
      this.headOffset += take;
      this.bufferedBytes -= take;
      if (this.headOffset >= cur.byteLength) {
        this.chunks.shift();
        this.headOffset = 0;
      }
    }
    return out;
  }
}

function createAbortError(): DOMException {
  return new DOMException('Aborted', 'AbortError');
}

function yieldToEventLoop(): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, 0);
  });
}

/** TLB1 バイナリストリームを逐次パース・非同期 Base64 変換しながらオフライン HTML の Blob を構築する */
export async function buildStandaloneTimelapseHtmlFromStream(
  stream: ReadableStream<Uint8Array>,
  viewerScriptJs: string,
  initialSettings: StandaloneTimelapseInitialSettings,
  options: StreamTimelapseHtmlOptions = {}
): Promise<{ header: TimelapseBundleHeader; blob: Blob }> {
  const {
    totalBytes = 0,
    onProgress,
    signal,
    format = 'split',
    maxLegacyFramesChars = MAX_LEGACY_STANDALONE_FRAMES_CHARS,
  } = options;
  const reader = stream.getReader();
  const queue = new StreamByteQueue();
  // 読み取り中にも中断可能にし、転送元の後始末が止まっても保存操作を解除する。
  const cancelRead = () => { void reader.cancel().catch(() => {}); };
  signal?.addEventListener('abort', cancelRead, { once: true });
  let receivedBytes = 0;
  let streamDone = false;

  const throwIfAborted = () => {
    if (signal?.aborted) {
      throw createAbortError();
    }
  };

  const readExact = async (n: number): Promise<Uint8Array | null> => {
    while (queue.bufferedBytes < n) {
      throwIfAborted();
      if (streamDone) return null;
      const { done, value } = await reader.read();
      throwIfAborted();
      if (done) {
        streamDone = true;
        break;
      }
      if (value && value.byteLength > 0) {
        queue.push(value);
        receivedBytes += value.byteLength;
        if (totalBytes > 0 && onProgress) {
          onProgress(Math.min(100, Math.round((receivedBytes / totalBytes) * 100)));
        }
      }
    }
    if (queue.bufferedBytes < n) return null;
    return queue.consume(n);
  };

  try {
    const prefix = await readExact(8);
    if (!prefix) {
      throw new Error('タイムラプスバンドルのサイズが不正です');
    }
    if (
      prefix[0] !== 0x54 || // T
      prefix[1] !== 0x4c || // L
      prefix[2] !== 0x42 || // B
      prefix[3] !== 0x31 // 1
    ) {
      throw new Error('タイムラプスバンドルの形式ヘッダが不正です');
    }

    const headerLen = new DataView(prefix.buffer, prefix.byteOffset, 8).getUint32(4, true);
    if (headerLen === 0 || headerLen > MAX_TIMELAPSE_BUNDLE_HEADER_BYTES) {
      throw new Error('タイムラプスバンドルのヘッダ長が不正です');
    }

    const headerBytes = await readExact(headerLen);
    if (!headerBytes) {
      throw new Error('タイムラプスバンドルのヘッダ長が不正です');
    }
    const header = parseTimelapseBundleHeader(headerBytes, options.expectedSeasonId);

    const blobParts: BlobPart[] = [buildStandaloneTimelapseHtmlPrefix(header, initialSettings)];
    if (format === 'legacy') {
      blobParts.push(LEGACY_STANDALONE_FRAMES_TAG_OPEN);
    }
    let pendingStrings: string[] = [];
    let pendingChars = 0;
    let legacyTotalChars = 0;
    const BLOB_FLUSH_CHARS = 4 * 1024 * 1024;
    const YIELD_INTERVAL_MS = 12;
    let lastYieldAt = Date.now();

    for (let i = 0; i < header.frames.length; i++) {
      throwIfAborted();
      const frameBytes = await readExact(header.frames[i].gz_len);
      if (!frameBytes) {
        throw new Error(`タイムラプスフレーム #${i + 1} のデータが破損または不完全です`);
      }
      const b64 = uint8ArrayToBase64(frameBytes);
      if (format === 'legacy') {
        const sep = i > 0 ? '\n' : '';
        legacyTotalChars += sep.length + b64.length;
        if (legacyTotalChars > maxLegacyFramesChars) {
          throw new Error(
            'ローカル再生ビューアが旧版のため大容量タイムラプスを保存できません。ページを再読み込みしてからやり直してください'
          );
        }
        if (sep) pendingStrings.push(sep);
        pendingStrings.push(b64);
        pendingChars += sep.length + b64.length;
      } else {
        pendingStrings.push(STANDALONE_FRAME_TAG_OPEN, b64, STANDALONE_FRAME_TAG_CLOSE);
        pendingChars +=
          STANDALONE_FRAME_TAG_OPEN.length + b64.length + STANDALONE_FRAME_TAG_CLOSE.length;
      }

      if (pendingChars >= BLOB_FLUSH_CHARS) {
        blobParts.push(new Blob(pendingStrings));
        pendingStrings = [];
        pendingChars = 0;
      }

      const now = Date.now();
      if (now - lastYieldAt >= YIELD_INTERVAL_MS) {
        await yieldToEventLoop();
        lastYieldAt = Date.now();
      }
    }

    if (queue.bufferedBytes > 0) {
      throw new Error('タイムラプスバンドルの総データ長が一致しません');
    }
    while (!streamDone) {
      throwIfAborted();
      const { done, value } = await reader.read();
      throwIfAborted();
      if (done) {
        streamDone = true;
        break;
      }
      if (value && value.byteLength > 0) {
        throw new Error('タイムラプスバンドルの総データ長が一致しません');
      }
    }

    if (pendingStrings.length > 0) {
      blobParts.push(new Blob(pendingStrings));
    }
    if (format === 'legacy') {
      blobParts.push(LEGACY_STANDALONE_FRAMES_TAG_CLOSE);
    }
    blobParts.push(buildStandaloneTimelapseHtmlSuffix(viewerScriptJs));

    return { header, blob: new Blob(blobParts, { type: 'text/html;charset=utf-8' }) };
  } catch (err) {
    cancelRead();
    throwIfAborted();
    throw err;
  } finally {
    signal?.removeEventListener('abort', cancelRead);
    reader.releaseLock();
  }
}
