import type { ActionHelpTopic } from '../shared/protocol';
import { InfoBadge } from './InfoBadge';
import { ComponentType } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import { api } from '../shared/api';
import { formatAp } from '../shared/apFormat';
import { formatPointsShort } from '../shared/pointFormat';
import {
  ActionMode,
  CellEncirclementInfo,
  CellMetaResponse,
  computeCellTickIncome,
  computeDevelopApCost,
  DEFAULT_INITIAL_CORE_QUOTA,
  DEFAULT_MAX_DEVELOPMENT,
  DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS,
  DEFAULT_POINT_UNIT,
  FactionSummary,
  HoverInfo,
  PALETTE_HEX,
  SeasonPhase,
  SeasonStatus,
  UserProfile,
} from '../shared/protocol';
import {
  classifyNeutralInstantCoreStatus,
  formatJstShortDateTime,
  formatPhaseBadgeLabel,
} from './appHelpers';
import { IconBrush, IconHelp } from './Icons';
import { useCompactViewport } from './useCompactViewport';

const MAX_CELL_META_CACHE = 500;
const CELL_META_CACHE_TTL_MS = 10_000;
interface CachedCellMetaEntry {
  data: CellMetaResponse;
  refreshAt: number;
  frozen: boolean;
}
const cellMetaCache = new Map<string, CachedCellMetaEntry>();
let cellMetaCacheEpoch = 0;
const cellMetaCacheListeners = new Set<() => void>();

export type EncirclementDisplay = {
  kind: 'encircled';
  capturerLabel: string;
  progressText: string;
  badgeText: string;
  rowTitle: string;
  strongTitle: string;
  badgeTitle: string;
};

export function buildEncirclementDisplay(
  encirclement: CellEncirclementInfo | null | undefined,
  capturerName: string | undefined,
  tickUnit: string,
  tickShortUnit: string
): EncirclementDisplay | null {
  if (!encirclement) return null;
  if (encirclement.is_encircled) {
    const capturerLabel = capturerName ?? `勢力 #${encirclement.capturing_faction_id}`;
    if (encirclement.required_ticks <= 0) {
      return {
        kind: 'encircled',
        capturerLabel,
        progressText: '(陥落なし)',
        badgeText: '包囲中 (陥落なし)',
        rowTitle: `中核を含まない孤立クラスタ（${encirclement.cluster_size}マス）が戦争中の敵勢力に包囲されています（包囲陥落は無効ですが、包囲攻撃ボーナスの対象です）`,
        strongTitle: `${capturerLabel} に包囲中（包囲陥落は無効）`,
        badgeTitle: `${capturerLabel} が中核のない領土（${encirclement.cluster_size}マス）を包囲中です。包囲が続いても陥落しません。`,
      };
    }
    const remaining = Math.max(0, encirclement.required_ticks - encirclement.ticks);
    const isNextTick = remaining <= 1;
    return {
      kind: 'encircled',
      capturerLabel,
      progressText: `${encirclement.ticks} / ${encirclement.required_ticks}`,
      badgeText: isNextTick
        ? '包囲中 (次Tick陥落)'
        : `包囲中 (残 ${remaining}${tickShortUnit})`,
      rowTitle: `中核を含まない孤立クラスタ（${encirclement.cluster_size}マス）が戦争中の敵勢力に包囲されています。連続 ${encirclement.required_ticks}${tickUnit} で ${capturerLabel} の領土へ陥落します`,
      strongTitle: `${capturerLabel} に包囲中 (${encirclement.ticks}/${encirclement.required_ticks}${tickUnit})`,
      badgeTitle: `${capturerLabel} が中核のない領土（${encirclement.cluster_size}マス）を包囲中です。包囲が連続 ${encirclement.required_ticks}${tickUnit} 続くと、この勢力の領土になります（現在 ${encirclement.ticks}/${encirclement.required_ticks}${tickUnit}）。`,
    };
  }
  return null;
}

/** マス情報取得の待機時間を算出する（一斉キャッシュ破棄時は集中・連続発火を避けるジッターを付与） */
export function computeCellMetaFetchDelayMs(
  isSelectedActive: boolean,
  isEpochRefresh: boolean,
  randomValue: number = Math.random()
): number {
  if (isEpochRefresh) {
    const clamped = Math.min(0.999999, Math.max(0, randomValue));
    return 200 + Math.floor(clamped * 1500);
  }
  return isSelectedActive ? 0 : 180;
}

export function clearCellMetaCache(): void {
  cellMetaCache.clear();
  cellMetaCacheEpoch += 1;
  cellMetaCacheListeners.forEach((fn) => fn());
}


function setCachedCellMeta(key: string, value: CellMetaResponse, frozen: boolean): void {
  if (cellMetaCache.has(key)) {
    cellMetaCache.delete(key);
  } else if (cellMetaCache.size >= MAX_CELL_META_CACHE) {
    const oldestKey = cellMetaCache.keys().next().value;
    if (oldestKey !== undefined) {
      cellMetaCache.delete(oldestKey);
    }
  }
  // 診断枠が埋まった場合は再試行を分散する。
  const ttl = value.encirclement_pending ? 2000 + Math.random() * 3000 : CELL_META_CACHE_TTL_MS;
  cellMetaCache.set(key, { data: value, frozen, refreshAt: Date.now() + ttl });
}

// ============================================================
// 動的インポート（コード分割）ラッパー
// ============================================================

let adminPageCache: ComponentType<{ onBackToMap: () => void }> | null = null;
export function LazyAdminPage({ onBackToMap }: { onBackToMap: () => void }) {
  const [Comp, setComp] = useState<ComponentType<{ onBackToMap: () => void }> | null>(
    () => adminPageCache
  );
  const [loadError, setLoadError] = useState<string | null>(null);
  const [retrySeq, setRetrySeq] = useState(0);

  useEffect(() => {
    if (Comp || loadError) return;
    let alive = true;
    void import('./AdminPage')
      .then((m) => {
        adminPageCache = m.AdminPage;
        if (alive) setComp(() => m.AdminPage);
      })
      .catch(() => {
        if (alive) setLoadError('管理画面の読み込みに失敗しました。通信状況を確認してください。');
      });
    return () => {
      alive = false;
    };
  }, [Comp, loadError, retrySeq]);

  if (loadError) {
    return (
      <div class="admin-shell">
        <div class="admin-login-card" style={{ textAlign: 'center' }}>
          <p style={{ marginBottom: '12px', color: '#fca5a5' }}>{loadError}</p>
          <div style={{ display: 'flex', gap: '8px', justifyContent: 'center' }}>
            <button type="button" class="btn btn-primary" onClick={() => window.location.reload()}>
              ページを再読み込み
            </button>
            <button
              type="button"
              class="btn"
              onClick={() => {
                setLoadError(null);
                setRetrySeq((n) => n + 1);
              }}
            >
              再試行
            </button>
            <button type="button" class="btn" onClick={onBackToMap}>
              マップへ戻る
            </button>
          </div>
        </div>
      </div>
    );
  }

  if (!Comp) {
    return (
      <div class="admin-shell">
        <div class="admin-login-card" style={{ textAlign: 'center' }}>
          <span>管理画面を読み込み中...</span>
        </div>
      </div>
    );
  }
  return <Comp onBackToMap={onBackToMap} />;
}

export type LazyDebugPanelProps = import('./DebugPanel').DebugPanelProps;

let debugPanelCache: ComponentType<LazyDebugPanelProps> | null = null;
export function LazyDebugPanel(props: LazyDebugPanelProps) {
  const [Comp, setComp] = useState<ComponentType<LazyDebugPanelProps> | null>(
    () => debugPanelCache
  );
  const [loadError, setLoadError] = useState<string | null>(null);
  const [retrySeq, setRetrySeq] = useState(0);
  const onToastRef = useRef(props.onToast);
  onToastRef.current = props.onToast;

  useEffect(() => {
    if (Comp || loadError) return;
    let alive = true;
    void import('./DebugPanel')
      .then((m) => {
        debugPanelCache = m.DebugPanel;
        if (alive) setComp(() => m.DebugPanel);
      })
      .catch(() => {
        if (alive) {
          setLoadError('デバッグパネルの読み込みに失敗しました。通信状況を確認してください。');
          onToastRef.current('デバッグパネルの読み込みに失敗しました', 'error');
        }
      });
    return () => {
      alive = false;
    };
  }, [Comp, loadError, retrySeq]);

  if (loadError) {
    return (
      <aside class="debug-panel">
        <div class="debug-panel-header">
          <span class="debug-badge">管理者デバッグ</span>
        </div>
        <p style={{ margin: '8px 0 10px', fontSize: '12px', color: '#fca5a5' }}>{loadError}</p>
        <div style={{ display: 'flex', gap: '6px' }}>
          <button
            type="button"
            class="btn btn-primary btn-sm"
            onClick={() => window.location.reload()}
          >
            ページを再読み込み
          </button>
          <button
            type="button"
            class="btn btn-sm"
            onClick={() => {
              setLoadError(null);
              setRetrySeq((n) => n + 1);
            }}
          >
            再試行
          </button>
        </div>
      </aside>
    );
  }

  if (!Comp) return null;
  return <Comp {...props} />;
}

// ============================================================
// 高頻度更新を分離するサブコンポーネント
// ============================================================

// PC 用・モバイル用の複数 TickCountdown 間で 1 秒タイマーを共有する（非表示タブ時はスキップ）
const tickCountdownListeners = new Set<() => void>();
let tickCountdownIntervalId: number | null = null;
let tickCountdownVisibilityBound = false;

function notifyTickCountdownListeners(): void {
  if (typeof document !== 'undefined' && document.hidden) return;
  for (const fn of tickCountdownListeners) {
    fn();
  }
}

function handleTickCountdownVisibilityChange(): void {
  if (typeof document !== 'undefined' && !document.hidden) {
    notifyTickCountdownListeners();
  }
}

function subscribeTickCountdown(listener: () => void): () => void {
  tickCountdownListeners.add(listener);
  if (tickCountdownIntervalId === null) {
    tickCountdownIntervalId = window.setInterval(notifyTickCountdownListeners, 1000);
  }
  if (!tickCountdownVisibilityBound && typeof document !== 'undefined') {
    document.addEventListener('visibilitychange', handleTickCountdownVisibilityChange);
    tickCountdownVisibilityBound = true;
  }
  return () => {
    tickCountdownListeners.delete(listener);
    if (tickCountdownListeners.size === 0 && tickCountdownIntervalId !== null) {
      window.clearInterval(tickCountdownIntervalId);
      tickCountdownIntervalId = null;
    }
    if (
      tickCountdownListeners.size === 0 &&
      tickCountdownVisibilityBound &&
      typeof document !== 'undefined'
    ) {
      document.removeEventListener('visibilitychange', handleTickCountdownVisibilityChange);
      tickCountdownVisibilityBound = false;
    }
  };
}

/** 毎秒更新の AP 補充カウントダウンを単独で再レンダリングする */
export function TickCountdown({
  phase,
  nextTickUnix,
  prefix,
  compact,
  onResyncNeeded,
}: {
  phase: SeasonPhase;
  nextTickUnix: number;
  prefix: string;
  compact?: boolean;
  onResyncNeeded?: () => void;
}) {
  const [countdown, setCountdown] = useState('--:--');

  useEffect(() => {
    if (phase !== 'active' || nextTickUnix <= 0) {
      setCountdown('--:--');
      return;
    }
    let nextResyncAt: number | null = null;
    const update = () => {
      const nowSec = Math.floor(Date.now() / 1000);
      const diff = Math.max(0, nextTickUnix - nowSec);
      const h = Math.floor(diff / 3600);
      const m = Math.floor((diff % 3600) / 60);
      const s = diff % 60;
      setCountdown(
        h > 0
          ? `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
          : `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
      );
      if (diff === 0) {
        if (nextResyncAt === null) {
          nextResyncAt = nowSec + 5;
        } else if (onResyncNeeded && nowSec >= nextResyncAt) {
          nextResyncAt = nowSec + 15;
          onResyncNeeded();
        }
      } else {
        nextResyncAt = null;
      }
    };
    update();
    return subscribeTickCountdown(update);
  }, [phase, nextTickUnix, onResyncNeeded]);

  if (phase !== 'active' || nextTickUnix <= 0) return null;
  if (compact) {
    if (countdown === '--:--' || countdown === '00:00') return null;
    return <span class="ap-refill-time" aria-label={`次回AP補充まで ${countdown}`}>あと{countdown}</span>;
  }
  return (
    <>
      {prefix}
      {countdown}
    </>
  );
}

/** 開催中・準備フェーズの残り時間（HH:MM・1分単位）を単独で更新するフェーズバッジ */
export function PhaseBadge({
  season,
  onResyncNeeded,
}: {
  season: SeasonStatus;
  onResyncNeeded?: () => void;
}) {
  const [label, setLabel] = useState(() => formatPhaseBadgeLabel(season));

  const targetUnix =
    season.phase === 'active'
      ? (season.season_end_unix ?? 0)
      : season.phase === 'preparation'
        ? (season.next_season_start_unix ?? 0)
        : 0;

  useEffect(() => {
    if (targetUnix <= 0) {
      setLabel(formatPhaseBadgeLabel(season));
      return;
    }
    let nextResyncAt: number | null = null;
    const update = () => {
      const nowSec = Math.floor(Date.now() / 1000);
      setLabel(formatPhaseBadgeLabel(season, nowSec));
      const diff = Math.max(0, targetUnix - nowSec);
      if (diff === 0) {
        if (nextResyncAt === null) {
          nextResyncAt = nowSec + 5;
        } else if (onResyncNeeded && nowSec >= nextResyncAt) {
          nextResyncAt = nowSec + 15;
          onResyncNeeded();
        }
      } else {
        nextResyncAt = null;
      }
    };
    update();
    return subscribeTickCountdown(update);
  }, [season, targetUnix, onResyncNeeded]);

  const prepStartLabel =
    season.phase === 'preparation' ? formatJstShortDateTime(season.next_season_start_unix) : '';
  const title =
    season.phase === 'active'
      ? '開催中: マスの塗り・外交・拡張が可能です（終了までの残り時間）'
      : season.phase === 'preparation'
        ? prepStartLabel
          ? `準備中: シーズン開始前の準備期間です（開始予定: ${prepStartLabel} / 開始後に勢力参加・領土の塗りが可能になります）`
          : '準備中: シーズン開始前の準備期間です（開始後に勢力参加・領土の塗りが可能になります）'
        : '凍結中: シーズン終了・閲覧専用です';

  return (
    <span class={`phase-badge phase-${season.phase}`} title={title}>
      {label}
    </span>
  );
}

/** ホバー/選択セル情報から「塗る/重ね塗り/奪う」ボタンのラベルとトーンを算出 */
function computePaintButtonInfo(
  actionMode: ActionMode,
  activeInfo: HoverInfo | null,
  availableAp: number,
  phase: SeasonPhase,
  user: UserProfile | null
): { label: string; tone: string } {
  if (actionMode !== 0) {
    return { label: '塗る', tone: '' };
  }
  if (!activeInfo || activeInfo.terrain !== 1 || phase !== 'active' || !user || user.faction_id <= 0) {
    return { label: '塗る', tone: 'active' };
  }
  const insufficientAp = activeInfo.costAp > availableAp;
  if (activeInfo.factionId === 0) {
    return { label: '塗る', tone: insufficientAp ? 'mode-btn-disabled' : 'active' };
  }
  if (activeInfo.factionId === user.faction_id) {
    if (!activeInfo.canExecute) {
      return { label: '上限', tone: 'mode-btn-disabled' };
    }
    return { label: '重ね塗り', tone: insufficientAp ? 'mode-btn-disabled' : 'mode-btn-reinforce' };
  }
  if (!activeInfo.canExecute) {
    return { label: '奪取不可', tone: 'mode-btn-disabled' };
  }
  if (activeInfo.needsWarConfirm) {
    return { label: '開戦して奪う', tone: insufficientAp ? 'mode-btn-disabled' : 'mode-btn-war' };
  }
  return {
    label: '奪う',
    tone: insufficientAp ? 'mode-btn-disabled' : 'mode-btn-attack',
  };
}

/** マス情報インスペクタ（ホバー更新を単独購読し GameView 全体の再レンダリングを防止） */
export function HoverInspectorPanel({
  subscribeInspect,
  getActiveInfo,
  selectedCell,
  factionMap,
  alliances,
  user,
  season,
  actionMode,
  paintColorId,
  availableAp,
  maxLayers,
  assimilationReq,
  assimilationMaxDist,
  overseasAssimilationMaxDist,
  tickUnit,
  tickShortUnit,
  enemyNormalMult,
  enemyCoreMult,
  onCopyCoordLink,
  onClearSelection,
  onTogglePinFaction,
  onOpenHelp,
  onExecuteSelected,
}: {
  subscribeInspect: (cb: () => void) => () => void;
  getActiveInfo: () => HoverInfo | null;
  selectedCell: { x: number; y: number } | null;
  factionMap: Map<number, FactionSummary>;
  alliances?: import('../shared/protocol').Alliance[];
  user: UserProfile | null;
  season: SeasonStatus;
  actionMode: ActionMode;
  paintColorId: number | null;
  availableAp: number;
  maxLayers: number;
  assimilationReq: number;
  assimilationMaxDist: number;
  overseasAssimilationMaxDist: number;
  tickUnit: string;
  tickShortUnit: string;
  enemyNormalMult: number;
  enemyCoreMult: number;
  onCopyCoordLink: (x: number, y: number) => void;
  onClearSelection: () => void;
  onTogglePinFaction: (fid: number) => void;
  onOpenHelp?: (topic: ActionHelpTopic) => void;
  onExecuteSelected: (x: number, y: number, info: HoverInfo | null) => void;
}) {
  const { isTouchUi } = useCompactViewport();
  const [, setTick] = useState(0);
  useEffect(() => {
    return subscribeInspect(() => setTick((t) => t + 1));
  }, [subscribeInspect]);

  const activeInfo = getActiveInfo();
  function helpButton(topic: ActionHelpTopic | undefined, label: string) {
    if (!topic || !onOpenHelp) return null;
    return (
      <button type="button" class="action-help" aria-label={label} title={label}
        aria-haspopup="dialog" onClick={() => onOpenHelp(topic)}>
        <IconHelp class="ui-icon-sm" />
      </button>
    );
  }
  const blockedMessage = activeInfo?.blockedReason && (
    <div style={{ color: '#fca5a5', fontSize: '11px', marginTop: '2px' }}>
      {activeInfo.blockedReason}
      {helpButton(activeInfo.blockedHelp, '操作できない理由と対処法を開く')}
    </div>
  );
  const activeKey =
    activeInfo && activeInfo.terrain === 1 && activeInfo.factionId > 0
      ? `${season.season_id}:${activeInfo.x}:${activeInfo.y}:${activeInfo.factionId}:${activeInfo.isCore ? 1 : 0}`
      : null;
  const activeX = activeInfo?.x ?? -1;
  const activeY = activeInfo?.y ?? -1;
  const activeFactionId = activeInfo?.factionId ?? 0;
  const activeIsCore = Boolean(activeInfo?.isCore);
  const isSelectedActive = Boolean(
    selectedCell && activeInfo && selectedCell.x === activeInfo.x && selectedCell.y === activeInfo.y
  );
  const cached = activeKey ? cellMetaCache.get(activeKey) : undefined;
  const [, setMetaVersion] = useState(0);
  // ホバー→明示選択への切替や別マスを経た再選択を新しい試行として扱う
  const attemptKey = activeKey ? `${activeKey}:${isSelectedActive ? 'sel' : 'hov'}` : null;
  const prevAttemptKeyRef = useRef<string | null>(attemptKey);
  const attemptSeqRef = useRef(0);
  if (prevAttemptKeyRef.current !== attemptKey) {
    prevAttemptKeyRef.current = attemptKey;
    attemptSeqRef.current += 1;
  }
  const currentAttemptSeq = attemptSeqRef.current;
  const [metaErrorSeq, setMetaErrorSeq] = useState<number | null>(null);
  const [retryState, setRetryState] = useState<{ seq: number; count: number } | null>(null);
  const [cacheEpoch, setCacheEpoch] = useState(() => cellMetaCacheEpoch);
  const lastCacheEpochRef = useRef(cacheEpoch);
  const frozen = season.phase === 'frozen';
  const [hidden, setHidden] = useState(() => typeof document !== 'undefined' && document.hidden);
  const CELL_META_MAX_RETRIES = 3;
  const hasMetaError = metaErrorSeq === currentAttemptSeq;
  const activeRetryCount = retryState?.seq === currentAttemptSeq ? retryState.count : 0;
  useEffect(() => {
    const sync = () => setHidden(document.hidden);
    document.addEventListener('visibilitychange', sync);
    sync();
    return () => document.removeEventListener('visibilitychange', sync);
  }, []);

  useEffect(() => {
    const onClear = () => {
      setCacheEpoch(cellMetaCacheEpoch);
      setRetryState(null);
    };
    cellMetaCacheListeners.add(onClear);
    return () => {
      cellMetaCacheListeners.delete(onClear);
    };
  }, []);

  useEffect(() => {
    const isEpochRefresh = lastCacheEpochRef.current !== cacheEpoch;
    lastCacheEpochRef.current = cacheEpoch;
    if (!activeKey || activeX < 0 || activeY < 0 || hidden) {
      return;
    }
    // 凍結直前のキャッシュは一度更新し、診断待ちの場合のみ再試行する。
    if (frozen && cached?.frozen && !cached.data.encirclement_pending) {
      return;
    }
    if (hasMetaError && activeRetryCount > CELL_META_MAX_RETRIES) {
      return;
    }
    const controller = new AbortController();
    // 更新完了まで表示を保ち、選択が変わったらタイマーと取得をまとめて取り消す。
    const delayMs =
      hasMetaError && activeRetryCount > 0
        ? 1500 * activeRetryCount
        : cached && cached.frozen === frozen
          ? Math.max(0, cached.refreshAt - Date.now())
          : computeCellMetaFetchDelayMs(isSelectedActive, isEpochRefresh);
    let alive = true;
    const scheduleFailureOrRetry = () => {
      setMetaErrorSeq(currentAttemptSeq);
      if (isSelectedActive && activeRetryCount < CELL_META_MAX_RETRIES) {
        setRetryState({ seq: currentAttemptSeq, count: activeRetryCount + 1 });
      } else {
        setRetryState({ seq: currentAttemptSeq, count: CELL_META_MAX_RETRIES + 1 });
      }
    };
    const timer = window.setTimeout(() => {
      void api
        .getCellMeta(activeX, activeY, controller.signal)
        .then((meta) => {
          if (!alive) return;
          const matchesCurrent =
            meta.x === activeX &&
            meta.y === activeY &&
            meta.faction_id === activeFactionId &&
            (meta.season_id === undefined || meta.season_id === season.season_id) &&
            (meta.is_core === undefined || meta.is_core === activeIsCore);
          if (!matchesCurrent) {
            // 盤面・勢力・中核状態が現行マスと一致しない応答はキャッシュに入れず再試行する
            scheduleFailureOrRetry();
            return;
          }
          setCachedCellMeta(activeKey, meta, frozen);
          setMetaErrorSeq((prev) => (prev === currentAttemptSeq ? null : prev));
          setRetryState((prev) => (prev?.seq === currentAttemptSeq ? null : prev));
          setMetaVersion((v) => v + 1);
        })
        .catch((err) => {
          if (!alive || controller.signal.aborted) return;
          if (err instanceof DOMException && err.name === 'AbortError') return;
          scheduleFailureOrRetry();
        });
    }, delayMs);

    return () => {
      alive = false;
      window.clearTimeout(timer);
      controller.abort();
    };
  }, [
    activeKey,
    activeX,
    activeY,
    activeFactionId,
    activeIsCore,
    season.season_id,
    isSelectedActive,
    cacheEpoch,
    cached,
    hidden,
    frozen,
    currentAttemptSeq,
    hasMetaError,
    activeRetryCount,
  ]);

  const cachedMeta = hasMetaError ? undefined : cached?.data;
  const encirclement = cachedMeta?.encirclement ?? null;
  const encirclementCapturer =
    encirclement?.capturing_faction_id
      ? factionMap.get(encirclement.capturing_faction_id)
      : undefined;
  const encirclementDisplay = buildEncirclementDisplay(
    encirclement,
    encirclementCapturer?.name,
    tickUnit,
    tickShortUnit
  );
  const painterText = !activeKey
    ? null
    : cachedMeta
      ? (cachedMeta.painter_username ?? '記録なし')
      : hasMetaError
        ? '取得失敗'
        : '読み込み中...';
  const painterColor =
    cachedMeta?.painter_username
      ? undefined
      : 'var(--text-muted)';

  const hoverFaction =
    activeInfo && activeInfo.factionId > 0 ? factionMap.get(activeInfo.factionId) : undefined;
  const alliance = hoverFaction && alliances?.find(a => a.members.includes(hoverFaction.id));
  const hasOldCoreHistory = activeInfo && activeInfo.oldCoreTtl > 0 && activeInfo.oldCoreFaction > 0;
  const hoverOldCoreFaction =
    activeInfo && activeInfo.oldCoreFaction > 0
      ? factionMap.get(activeInfo.oldCoreFaction)
      : undefined;
  const myFaction =
    user && user.faction_id > 0 ? factionMap.get(user.faction_id) : undefined;
  const initialCoreQuota = season.game_rules?.initial_core_quota ?? DEFAULT_INITIAL_CORE_QUOTA;
  const maxDevelopment = season.game_rules?.max_development ?? DEFAULT_MAX_DEVELOPMENT;
  const pointUnit = season.point_unit || DEFAULT_POINT_UNIT;
  const oldCoreTtlMax = season.game_rules?.old_core_ttl_ticks ?? 10;
  const myInitialCoreRemaining = myFaction
    ? Math.max(0, initialCoreQuota - (myFaction.initial_core_used ?? 0))
    : 0;
  const neutralInstantCoreStatus = classifyNeutralInstantCoreStatus({
    actionMode,
    phase: season.phase,
    myFactionId: user?.faction_id ?? 0,
    myCoreCount: myFaction?.core_count ?? 0,
    initialCoreRemaining: myInitialCoreRemaining,
    info: activeInfo,
  });
  const paintButtonInfo = computePaintButtonInfo(
    actionMode,
    activeInfo,
    availableAp,
    season.phase,
    user
  );

  return (
    <aside
      class={`hover-panel ${selectedCell ? 'has-selection' : ''}`}
    >
      <div class="hover-header">
        <span>
          {selectedCell ? '選択中マス' : 'マス情報'}{' '}
          {activeInfo ? (
            <button
              type="button"
              class="coord-copy-btn"
              title="座標リンクをコピー"
              onClick={() => onCopyCoordLink(activeInfo.x, activeInfo.y)}
            >
              ({activeInfo.x}, {activeInfo.y})
            </button>
          ) : (
            '(--, --)'
          )}
        </span>
        <span style={{ display: 'flex', alignItems: 'center', gap: '6px' }}>
          <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>
            {activeInfo ? (activeInfo.terrain === 1 ? '陸地' : '海域') : ''}
          </span>
          {selectedCell && (
            <button
              type="button"
              class="btn btn-sm btn-exit hover-close-btn"
              title="マス選択を解除"
              aria-label="マス選択を解除して操作パネルに戻る"
              onClick={onClearSelection}
            >
              ×
            </button>
          )}
        </span>
      </div>

      {activeInfo && activeInfo.terrain !== 1 && blockedMessage}
      {activeInfo && activeInfo.terrain === 1 && (
        <>
          <div class="hover-row">
            <span>所有勢力</span>
            <strong>
              {hoverFaction ? (
                <button
                  type="button"
                  class="faction-link-btn"
                  title={`${hoverFaction.name}${alliance ? ` · 同盟: ${alliance.name}` : ''}（選ぶとこの勢力の領土をハイライト固定）`}
                  onClick={() => onTogglePinFaction(hoverFaction.id)}
                >
                  <span
                    class="color-dot"
                    style={{ background: PALETTE_HEX[hoverFaction.color_id] }}
                  />
                  <span class="faction-link-btn-name">
                    {hoverFaction.name}
                    {isTouchUi && alliance ? ` ／ ${alliance.name}` : ''}
                  </span>
                </button>
              ) : activeInfo.factionId > 0 ? (
                `勢力 #${activeInfo.factionId}`
              ) : (
                '空き地（中立）'
              )}
            </strong>
          </div>

          {activeInfo.factionId > 0 && (
            <div
              class="hover-row"
              title="現在このマスを領有している勢力で最初に塗ったプレイヤー"
            >
              <span>塗りプレイヤー</span>
              <strong style={painterColor ? { color: painterColor } : undefined}>
                {painterText}
              </strong>
            </div>
          )}

          {activeInfo.factionId > 0 && (
            <div
              class="hover-row"
              title="重ね塗り層数が多いほど相手が奪うときの消費APが増えます"
            >
              <span>重ね塗り / 表示色</span>
              <strong>
                {activeInfo.layers} / {maxLayers} 層{' '}
                <span
                  class="color-dot"
                  style={{
                    background: PALETTE_HEX[activeInfo.colorId],
                    marginLeft: '4px',
                  }}
                />
              </strong>
            </div>
          )}

          {activeInfo.factionId > 0 && (() => {
            const dev = Math.max(1, activeInfo.development ?? cachedMeta?.development ?? 1);
            const settlementInterval =
              season.game_rules?.point_settlement_interval_ticks ??
              DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS;
            if (activeInfo.isCore) {
              // Worker の暫定産出は既定ルール計算になり得るため、HTTP 未着・失敗時は現行 season.game_rules で算出する
              const income =
                cachedMeta?.settlement_income ??
                cachedMeta?.income_per_tick ??
                computeCellTickIncome(true, dev, season.game_rules?.dev1_core_point_income);
              const nextDevCost =
                activeInfo.nextDevApCost !== undefined
                  ? activeInfo.nextDevApCost
                  : cachedMeta?.next_dev_ap_cost !== undefined
                    ? cachedMeta.next_dev_ap_cost
                    : maxDevelopment > 1 && dev < maxDevelopment
                      ? computeDevelopApCost(dev, season.cost_config)
                      : null;
              const devSuffix =
                maxDevelopment <= 1
                  ? ' (開発無効)'
                  : nextDevCost !== null
                    ? ` (次 ${nextDevCost}AP)`
                    : ' (上限)';
              return (
                <div
                  class="hover-row"
                  title={`APを消費して開発度を上げると、${settlementInterval}Tickごとの決算で産出される勢力ポイントが増えます（中核マスのみ）`}
                >
                  <span>開発度</span>
                  <strong title={`${dev} / ${maxDevelopment} · +${income.toLocaleString()} ${pointUnit}/${settlementInterval}T${devSuffix}`}>
                    {dev}
                  </strong>
                </div>
              );
            }
            const upkeepVal = cachedMeta?.settlement_upkeep;
            return (
              <div
                class="hover-row"
                title={`占領地は開発・産出できません。${settlementInterval}Tickごとの決算で中核距離に応じた維持費がかかります`}
              >
                <span>維持費</span>
                <strong
                  title={
                    upkeepVal !== undefined
                      ? `維持費 -${upkeepVal.toLocaleString()} ${pointUnit}/${settlementInterval}T`
                      : undefined
                  }
                >
                  {upkeepVal !== undefined
                    ? `-${formatPointsShort(upkeepVal)} ${pointUnit}/${settlementInterval}T`
                    : '計算中...'}
                </strong>
              </div>
            );
          })()}

          {activeInfo.factionId > 0 && !activeInfo.isCore && cachedMeta && (
            (cachedMeta.upkeep_no_own_port || cachedMeta.upkeep_enemy_old_core) ? (
              <div class="badge-list" style={{ marginTop: '2px' }}>
                {cachedMeta.upkeep_no_own_port && (
                  <InfoBadge
                    class="mini-badge"
                    title="自勢力の発進港が使えないため、最寄り自勢力中核からの直接距離の維持費が2倍になっています"
                  >
                    自国港なし ×2
                  </InfoBadge>
                )}
                {cachedMeta.upkeep_enemy_old_core && (
                  <InfoBadge
                    class="mini-badge"
                    title="戦争相手の有効な旧中核履歴が残っているため、維持費がさらに2倍になっています"
                  >
                    敵旧中核 ×2
                  </InfoBadge>
                )}
              </div>
            ) : null
          )}

          {hasOldCoreHistory ? (
            activeInfo.factionId > 0 && !activeInfo.isCore && (
              <div class="hover-row">自然中核化：旧中核履歴が消えるまで待機</div>
            )
          ) : activeInfo.assimilationTicks > 0 && !activeInfo.isCore && (
            <div
              class="hover-row"
              title={(() => {
                const landDesc =
                  assimilationMaxDist === 0
                    ? '自勢力の中核と陸続き（上下左右・斜め）の占領地'
                    : `自勢力の中核から陸続き（上下左右・斜め）で ${assimilationMaxDist} マス以内の占領地`;
                const overseasDesc =
                  overseasAssimilationMaxDist === 0
                    ? '中核と繋がる沿岸と同じ海を隔てた飛び地の沿岸'
                    : `中核と繋がる沿岸と同じ海を隔てた発進港側の中核から ${overseasAssimilationMaxDist} マス以内の飛び地の沿岸`;
                return `${landDesc}、または${overseasDesc}を ${assimilationReq}${tickUnit}維持すると自動で中核になります`;
              })()}
            >
              <span>自然中核化</span>
              <strong style={{ color: '#67e8f9' }}>
                {`${Math.min(activeInfo.assimilationTicks, assimilationReq)} / ${assimilationReq}`}
              </strong>
            </div>
          )}

          {hasOldCoreHistory && (
            <div
              class="hover-row"
              title="この残り時間内に元の勢力が奪還すると即座に中核として復活します"
            >
              <span>旧中核履歴</span>
              <strong
                class="hover-old-core-value"
                style={{ color: '#d8b4fe' }}
                title={`${hoverOldCoreFaction?.name ?? `勢力 #${activeInfo.oldCoreFaction}`} (残 ${activeInfo.oldCoreTtl}${tickShortUnit})`}
              >
                <span class="hover-old-core-name">
                  {hoverOldCoreFaction?.name ?? `勢力 #${activeInfo.oldCoreFaction}`}
                </span>
                <span class="hover-old-core-ttl">
                  {`${activeInfo.oldCoreTtl} / ${oldCoreTtlMax}`}
                </span>
              </strong>
            </div>
          )}

          {cachedMeta?.encirclement_pending && (
            <div class="hover-row"><span>包囲</span><strong>未判定（再確認中）</strong></div>
          )}
          {cachedMeta?.supply_status === 'supply_cut' && !activeInfo.isCore && (
            <div
              class="hover-row"
              title="中核や自勢力・参戦同盟国の港からの補給が途絶えています。戦争相手に完全包囲されていないため期限到達で空き地に戻ります"
            >
              <span>補給状態</span>
              <strong style={{ color: '#fcd34d' }}>
                {cachedMeta.supply_limit_ticks && cachedMeta.supply_limit_ticks > 0
                  ? `補給切れ（残 ${Math.max(0, cachedMeta.supply_limit_ticks - (cachedMeta.supply_elapsed_ticks ?? 0))} / ${cachedMeta.supply_limit_ticks}${tickShortUnit} で空き地化）`
                  : '補給切れ'}
              </strong>
            </div>
          )}
          {encirclementDisplay?.kind === 'encircled' ? (
            <div class="hover-row" title={encirclementDisplay.rowTitle}>
              <span>包囲状況</span>
              <strong
                class="hover-old-core-value"
                style={{ color: '#fca5a5' }}
                title={encirclementDisplay.strongTitle}
              >
                <span class="hover-old-core-name">{encirclementDisplay.capturerLabel}</span>
                <span class="hover-old-core-ttl">{encirclementDisplay.progressText}</span>
              </strong>
            </div>
          ) : cachedMeta?.supply_status === 'encircled' && !activeInfo.isCore && (
            <div class="hover-row" title="戦争相手に完全包囲されています">
              <span>包囲状況</span>
              <strong style={{ color: '#fca5a5' }}>
                {cachedMeta.supply_limit_ticks && cachedMeta.supply_limit_ticks > 0
                  ? `包囲中（${cachedMeta.supply_elapsed_ticks ?? 0} / ${cachedMeta.supply_limit_ticks}${tickShortUnit}）`
                  : '包囲中'}
              </strong>
            </div>
          )}

          <div class="badge-list" key={selectedCell ? `${activeInfo.x},${activeInfo.y}` : 'hover'}>
            {activeInfo.isCore && (
              <InfoBadge
                class="mini-badge badge-core"
                title={`相手がこのマスを奪う際に必要なAPが${enemyCoreMult}倍になります`}
              >
                中核マス (×{enemyCoreMult})
              </InfoBadge>
            )}
            {activeInfo.factionId > 0 && !activeInfo.isCore && (
              <InfoBadge
                class="mini-badge badge-occupied"
                title={
                  enemyNormalMult !== 1
                    ? `まだ中核化されていない占領地です（相手が奪う際の必要APは${enemyNormalMult}倍、条件を満たすと自動で中核化します）`
                    : 'まだ中核化されていない占領地です（条件を満たすと自動で中核化します）'
                }
              >
                {enemyNormalMult !== 1 ? `占領地 (×${enemyNormalMult})` : '占領地'}
              </InfoBadge>
            )}
            {activeInfo.isEnclave && (
              <InfoBadge
                class="mini-badge badge-enclave"
                title={
                  activeInfo.factionId > 0
                    ? '同じ海域の沿岸から海越えで奪取する飛び地です'
                    : neutralInstantCoreStatus.kind === 'instant_core'
                      ? '自勢力に隣接していない飛び地です'
                      : '自勢力に隣接していない飛び地です（初期中核の対象外）'
                }
              >
                飛び地
              </InfoBadge>
            )}
            {neutralInstantCoreStatus.kind === 'reclaim_old_core' && (() => {
              const reviveFaction =
                neutralInstantCoreStatus.ownerFactionId !== undefined
                  ? factionMap.get(neutralInstantCoreStatus.ownerFactionId)
                  : undefined;
              const isAllyRevive = neutralInstantCoreStatus.ownerFactionId !== undefined;
              const reviveName = isAllyRevive
                ? (reviveFaction?.name ?? `勢力 #${neutralInstantCoreStatus.ownerFactionId}`)
                : '';
              return (
                <InfoBadge
                  class="mini-badge badge-core"
                  title={
                    isAllyRevive
                      ? `同盟国（${reviveName}）の旧中核履歴が残っているため、獲得すると初期中核枠を消費せず${reviveName}の中核として即座に復活します`
                      : '自勢力の旧中核履歴が残っているため、獲得すると初期中核枠を消費せず即座に中核として復活します'
                  }
                >
                  {isAllyRevive ? `中核復活（${reviveName}）` : '中核復活'}
                </InfoBadge>
              );
            })()}
            {neutralInstantCoreStatus.kind === 'instant_core' && (
              <InfoBadge
                class="mini-badge badge-core"
                title={`初期中核枠を1消費して即座に中核マスになります（残り ${neutralInstantCoreStatus.remaining} マス）`}
              >
                即時中核化
              </InfoBadge>
            )}
            {neutralInstantCoreStatus.kind === 'blocked_other_old_core' && (
              <InfoBadge
                class="mini-badge badge-occupied"
                title="他勢力の旧中核履歴が残っているため初期中核の対象外となり、占領地として塗られます"
              >
                初期中核対象外
              </InfoBadge>
            )}
            {neutralInstantCoreStatus.kind === 'blocked_not_adjacent_core' && (
              <InfoBadge
                class="mini-badge badge-occupied"
                title="自勢力の中核マスに隣接していないため初期中核の対象外となり、占領地として塗られます（自然中核化で中核になります）"
              >
                初期中核対象外
              </InfoBadge>
            )}
            {activeInfo.coreDistanceAddedAp > 0 && (
              <InfoBadge
                class="mini-badge badge-core-dist"
                title={
                  activeInfo.isEnclave && activeInfo.factionId > 0
                    ? `最寄りの自領土沿岸とその最寄り中核を経由した距離が${activeInfo.coreDistance}マス離れているため、消費コストが+${formatAp(activeInfo.coreDistanceAddedAp)} APされます`
                    : `最寄りの中核マスから${activeInfo.coreDistance}マス離れているため、消費コストが+${formatAp(activeInfo.coreDistanceAddedAp)} APされます`
                }
              >
                遠征コスト (距離 {activeInfo.coreDistance}マス / +{formatAp(activeInfo.coreDistanceAddedAp)} AP)
              </InfoBadge>
            )}
            {hoverFaction && (hoverFaction.protection_remaining_ticks ?? 0) > 0 && (
              <InfoBadge
                class="mini-badge badge-protection"
                title="設立後の保護期間中の勢力です（他勢力から攻撃されません）"
              >
                保護期間中 (残 {hoverFaction.protection_remaining_ticks}
                {tickShortUnit})
              </InfoBadge>
            )}
            {activeInfo.needsWarConfirm && (
              <InfoBadge
                class="mini-badge badge-war"
                title="非戦争勢力の領土です。実行すると開戦確認が表示されます"
              >
                要開戦確認
              </InfoBadge>
            )}
            {encirclementDisplay?.kind === 'encircled' && (
              <InfoBadge
                class="mini-badge badge-encircled"
                title={encirclementDisplay.badgeTitle}
              >
                {encirclementDisplay.badgeText}
              </InfoBadge>
            )}
            {(activeInfo.encirclementBonusPct ?? 0) > 0 &&
              (() => {
                const encPct = activeInfo.encirclementBonusPct ?? 0;
                const before = activeInfo.costBeforeDiscount ?? activeInfo.costAp;
                const saved = Math.max(0, before - activeInfo.costAp);
                const detailText =
                  saved > 0
                    ? `（${formatAp(before)} AP → ${formatAp(activeInfo.costAp)} AP / -${formatAp(saved)} AP）`
                    : activeInfo.costAp <= 1
                      ? '（最小消費は 1 AP）'
                      : '（端数丸めにより変化なし）';
                return (
                  <InfoBadge
                    class="mini-badge badge-encirclement-bonus"
                    title={`包囲中の敵クラスタへの攻撃ボーナス：消費APが${encPct}%軽減されます${detailText}`}
                  >
                    包囲ボーナス (-{encPct}%)
                  </InfoBadge>
                );
              })()}
          </div>

          <div class="hover-action-box">
            {(() => {
              const needsLoginFromSelected = !user;
              const canCreateFromSelected =
                Boolean(user) &&
                user!.faction_id <= 0 &&
                activeInfo.factionId === 0 &&
                activeInfo.terrain === 1 &&
                season.phase === 'active' &&
                activeInfo.canExecute;
              const showCostWarning =
                (actionMode === 0 || actionMode === 2 || canCreateFromSelected) &&
                activeInfo.costAp > availableAp;
              const canJoinFromSelected =
                Boolean(user) &&
                user!.faction_id <= 0 &&
                activeInfo.factionId > 0 &&
                season.phase === 'active';
              return (
                <>
                  <div style={{ display: 'flex', justifyContent: 'space-between', fontWeight: 700 }}>
                    <span>{activeInfo.actionLabel}</span>
                    {activeInfo.canExecute && activeInfo.costAp > 0 && (
                      <span
                        style={{ color: showCostWarning ? '#fca5a5' : '#fde047' }}
                        title={activeInfo.costAp >= 1000 ? `${activeInfo.costAp.toLocaleString()} AP` : undefined}
                      >
                        {(activeInfo.costBeforeDiscount ?? 0) > activeInfo.costAp && (
                          <span class="cost-before-discount">
                            {formatAp(activeInfo.costBeforeDiscount!)} AP
                          </span>
                        )}
                        {showCostWarning
                          ? `不足 (${formatAp(activeInfo.costAp)} AP)`
                          : `消費 ${formatAp(activeInfo.costAp)} AP`}
                        {showCostWarning && helpButton('ap', 'AP不足の対処法を開く')}
                      </span>
                    )}
                  </div>
                  {blockedMessage}
                  {activeInfo.needsWarConfirm &&
                    user &&
                    user.faction_id > 0 &&
                    (factionMap.get(user.faction_id)?.protection_remaining_ticks ?? 0) > 0 && (
                      <div style={{ color: '#fde047', fontSize: '11px', marginTop: '2px' }}>
                        ※ 開戦すると自勢力の保護期間（残り{' '}
                        {factionMap.get(user.faction_id)?.protection_remaining_ticks} Tick）が解除されます
                      </div>
                    )}
                  {actionMode === 0 &&
                    user &&
                    user.faction_id > 0 &&
                    activeInfo.canExecute &&
                    typeof activeInfo.supportOwner === 'number' &&
                    activeInfo.supportOwner > 0 &&
                    activeInfo.supportOwner !== user.faction_id && (() => {
                      const allyFaction = factionMap.get(activeInfo.supportOwner);
                      const allyColorId = allyFaction?.color_id ?? null;
                      return (
                        <div
                          style={{
                            display: 'flex',
                            alignItems: 'center',
                            gap: '5px',
                            fontSize: '11px',
                            color: '#fde047',
                            marginTop: '4px',
                          }}
                        >
                          {allyColorId !== null && (
                            <span
                              class="color-dot"
                              style={{
                                background: PALETTE_HEX[allyColorId & 0xff],
                                marginRight: 0,
                              }}
                            />
                          )}
                          <span>
                            取得予定: {allyFaction?.name ?? `勢力 #${activeInfo.supportOwner}`}
                            {paintColorId !== null
                              ? `（指定色 #${paintColorId} は適用されず代表色になります）`
                              : '（代表色）'}
                          </span>
                        </div>
                      );
                    })()}
                  {actionMode === 0 &&
                    paintColorId !== null &&
                    user &&
                    user.faction_id > 0 &&
                    activeInfo.canExecute &&
                    !(
                      typeof activeInfo.supportOwner === 'number' &&
                      activeInfo.supportOwner > 0 &&
                      activeInfo.supportOwner !== user.faction_id
                    ) && (
                      <div
                        style={{
                          display: 'flex',
                          alignItems: 'center',
                          gap: '5px',
                          fontSize: '11px',
                          color: 'var(--text-muted)',
                          marginTop: '4px',
                        }}
                      >
                        <span
                          class="color-dot"
                          style={{
                            background: PALETTE_HEX[paintColorId & 0xff],
                            marginRight: 0,
                          }}
                        />
                        <span>
                          塗る色: #{paintColorId}
                          {activeInfo.factionId === user.faction_id ? '（重ね塗り時も色を変更）' : ''}
                        </span>
                      </div>
                    )}
                  {selectedCell && (
                    <button
                      type="button"
                      class={`btn execute-selected-btn ${
                        needsLoginFromSelected || canJoinFromSelected || canCreateFromSelected
                          ? 'btn-primary'
                          : actionMode === 1
                            ? 'btn-primary'
                            : paintButtonInfo.tone === 'mode-btn-attack'
                              ? 'btn-danger'
                              : paintButtonInfo.tone === 'mode-btn-war'
                                ? 'btn-gold'
                                : 'btn-primary'
                      }`}
                      disabled={
                        !needsLoginFromSelected &&
                        !canJoinFromSelected &&
                        (canCreateFromSelected
                          ? activeInfo.costAp > availableAp
                          : !activeInfo.canExecute ||
                            ((actionMode === 0 || actionMode === 2) && activeInfo.costAp > availableAp))
                      }
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' && e.repeat) {
                          e.preventDefault();
                        }
                      }}
                      onClick={() => onExecuteSelected(selectedCell.x, selectedCell.y, activeInfo)}
                    >
                      {needsLoginFromSelected
                        ? 'ログイン / 登録して参加'
                        : canJoinFromSelected
                          ? 'この勢力に参加する'
                          : canCreateFromSelected
                            ? `この空き地に勢力を設立 (${formatAp(activeInfo.costAp)} AP)`
                            : actionMode === 1
                              ? `色変更を実行 (${selectedCell.x}, ${selectedCell.y})`
                              : `${activeInfo.actionLabel} を実行${activeInfo.costAp > 0 ? ` (${formatAp(activeInfo.costAp)} AP)` : ''}`}
                    </button>
                  )}
                </>
              );
            })()}
          </div>
        </>
      )}
    </aside>
  );
}

/** 塗抹モード切替ボタン（ホバー更新を単独購読） */
export function PaintActionButton({
  subscribeInspect,
  getActiveInfo,
  actionMode,
  availableAp,
  phase,
  user,
  onSelectPaintMode,
}: {
  subscribeInspect: (cb: () => void) => () => void;
  getActiveInfo: () => HoverInfo | null;
  actionMode: ActionMode;
  availableAp: number;
  phase: SeasonPhase;
  user: UserProfile | null;
  onSelectPaintMode: () => void;
}) {
  const [, setTick] = useState(0);
  useEffect(() => {
    return subscribeInspect(() => setTick((t) => t + 1));
  }, [subscribeInspect]);

  const paintButtonInfo = computePaintButtonInfo(
    actionMode,
    getActiveInfo(),
    availableAp,
    phase,
    user
  );

  const showIcon = paintButtonInfo.label.length <= 4;

  return (
    <button
      class={`mode-btn ${actionMode === 0 ? paintButtonInfo.tone : ''}`}
      title="空き地を塗る・自勢力マスの重ね塗り・相手領土の奪取を行います"
      onClick={onSelectPaintMode}
    >
      {showIcon && <IconBrush class="ui-icon-sm" />}
      <span>{paintButtonInfo.label}</span>
    </button>
  );
}
