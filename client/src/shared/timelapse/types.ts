import {
  TimelapseAllianceHistoryEntry,
  TimelapseDiplomacySnapshotEntry,
  TimelapseEvent,
  TimelapseFactionMeta,
  TimelapseFrameMeta,
} from '../protocol';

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

export const MAX_TIMELAPSE_LEADERBOARD_CACHE = 500;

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

