import { computeProtectorateApImpact } from '../shared/diplomacy';
import {
  ActionMode,
  computeEffectiveApBounds,
  DEFAULT_GAME_TITLE,
  DEFAULT_PROTECTORATE_POINT_TRIBUTE_PCT,
  DiplomacyState,
  FactionSummary,
  formatJstDateTime,
  HoverInfo,
  MAX_LAYERS_LIMIT,
  OverlayMode,
  SeasonPhase,
  SeasonStatus,
  UserProfile,
  PALETTE_SIZE,
  WireActionMode,
} from '../shared/protocol';

export interface ToastItem {
  id: number;
  text: string;
  kind: 'info' | 'success' | 'error' | 'war';
  title?: string;
  clickable?: boolean;
  periodicCount?: number;
}

export interface PendingWarAction {
  expectedOwner?: number;
  x: number;
  y: number;
  mode: WireActionMode;
  colorId: number;
  targetFactionId: number;
  actorFactionId?: number;
  costAp: number;
  /** 確認時に提示した即時交戦先・不可侵満了待ち勢力集合の版（FNV-1a 64-bit） */
  warScopeVersion?: bigint;
  /** 確認生成時のライブ表示世代（タイムラプス切替で旧確認を失効させるため） */
  liveViewGen?: number;
}

export type BatchActionOutcome =
  | {
      kind: 'ok';
      ap: number;
      costAp?: number;
      boardVersion?: number;
      appliedOwner?: number;
      appliedLayers?: number;
    }
  | { kind: 'war_confirm'; ap: number; targetFaction: number; costAp?: number; message: string }
  | { kind: 'error'; ap: number; costAp?: number; message: string }
  | { kind: 'send_failed'; message: string }
  | { kind: 'disconnected'; message: string }
  | { kind: 'timeout'; message: string };

export const PHASE_LABELS: Record<SeasonPhase, string> = {
  preparation: '準備フェーズ',
  active: '開催中',
  frozen: '凍結・結果発表',
};

/** 残り分数（0以上）を24時間未満は HH:MM、24時間以上は「◯日 HH:MM」形式に整形する */
export function formatRemainingDuration(totalMinutes: number): string {
  const safeMinutes = Math.max(0, Math.floor(totalMinutes));
  const days = Math.floor(safeMinutes / (24 * 60));
  const remMinutes = safeMinutes % (24 * 60);
  const hhmm = `${String(Math.floor(remMinutes / 60)).padStart(2, '0')}:${String(remMinutes % 60).padStart(2, '0')}`;
  return days > 0 ? `${days}日 ${hhmm}` : hhmm;
}

/** 目標時刻（Unix 秒）までの残り時間を 1 分単位切り上げで整形する（未設定・無効時は null） */
function formatRemainingUntil(targetUnix: number | null | undefined, nowUnixSec?: number): string | null {
  if (typeof targetUnix !== 'number' || !Number.isFinite(targetUnix) || targetUnix <= 0) {
    return null;
  }
  const nowSec = nowUnixSec ?? Math.floor(Date.now() / 1000);
  const diffSec = Math.max(0, targetUnix - nowSec);
  // 00:00 と表示されて遷移済みと誤認されないよう 1 分単位へ切り上げる
  const totalMinutes = diffSec <= 0 ? 0 : Math.ceil(diffSec / 60);
  return formatRemainingDuration(totalMinutes);
}

/** 現在のシーズン設定と開始/終了予定時刻（未取得時は経過Tick）から、フェーズバッジに表示するラベルを組み立てる */
export function formatPhaseBadgeLabel(season: SeasonStatus, nowUnixSec?: number): string {
  if (season.phase === 'preparation') {
    const remaining = formatRemainingUntil(season.next_season_start_unix, nowUnixSec);
    return remaining ? `準備フェーズ (開始まで ${remaining})` : PHASE_LABELS.preparation;
  }
  if (season.phase !== 'active') {
    return PHASE_LABELS[season.phase];
  }
  const remaining = formatRemainingUntil(season.season_end_unix, nowUnixSec);
  if (remaining) {
    return `開催中 (残り ${remaining})`;
  }
  const remainingTicks = Math.max(0, season.max_ticks - season.tick_number);
  const tickMinutes = Math.max(1, season.game_rules?.tick_interval_minutes ?? 5);
  const totalMinutes = remainingTicks * tickMinutes;
  return `開催中 (残り ${formatRemainingDuration(Math.max(0, totalMinutes))})`;
}

/** 初期表示の仮時刻や補充のない最終Tickは使わない。 */
export function lowApRefillTime(season: SeasonStatus, ap: number, maxAp: number, now: number) {
  const next = season.next_tick_unix;
  const limit = season.effective_max_ap ?? maxAp;
  if (
    season.phase !== 'active' || !(limit > 0 && ap >= 0 && ap <= limit * 0.2) ||
    !season.ap_config || !(season.ap_config.refill_min > 0) ||
    !Number.isSafeInteger(next) || next <= now || season.max_ticks - season.tick_number <= 1 ||
    (season.season_end_unix && next >= season.season_end_unix)
  ) return null;
  return next;
}

/** APピル用の補充頻度ツールチップ文字列を生成する */
export function formatApRefillTooltip(
  season: SeasonStatus,
  maxAp: number,
  currentAp?: number,
  protectorateCtx?: {
    diplomacy?: DiplomacyState;
    factions?: readonly FactionSummary[];
    myFactionId?: number;
  }
): string {
  const cfg = season.ap_config;
  const effBounds = cfg ? computeEffectiveApBounds(cfg, Boolean(season.endgame_boost_active)) : null;
  const effMaxAp = season.effective_max_ap ?? effBounds?.maxAp ?? maxAp;
  const exactPrefix =
    typeof currentAp === 'number' && Number.isFinite(currentAp)
      ? `保有 ${currentAp.toLocaleString()} / 上限 ${effMaxAp.toLocaleString()} AP・`
      : '';
  if (!cfg || !effBounds) {
    return `${exactPrefix}定期補充（上限 ${effMaxAp}）`;
  }
  const tickMin = Math.max(1, season.game_rules?.tick_interval_minutes ?? 5);
  const freq = `毎Tick（${tickMin}分ごと）`;
  const myFaction =
    protectorateCtx?.factions && (protectorateCtx.myFactionId ?? 0) > 0
      ? protectorateCtx.factions.find((f) => f.id === protectorateCtx.myFactionId)
      : undefined;
  const isDeficit = Boolean(
    myFaction && (myFaction.ap_refill_halved || (myFaction.points ?? 0) < 0)
  );
  const shownMin = isDeficit ? Math.floor(effBounds.refillMin / 2) : effBounds.refillMin;
  const shownMax = isDeficit ? Math.floor(effBounds.refillMax / 2) : effBounds.refillMax;
  const gainStr =
    shownMin >= shownMax
      ? `${shownMin} AP`
      : `${shownMin}〜${shownMax} AP`;
  const deficitNote = isDeficit ? '・赤字のためAP補充半減中（端数切捨）' : '';
  const boostNote = effBounds.boostApplied
    ? `（終盤ブースト ×${cfg.endgame_ap_multiplier}倍適用中）`
    : '';
  let protNote = '';
  if (protectorateCtx?.diplomacy && protectorateCtx.factions && (protectorateCtx.myFactionId ?? 0) > 0) {
    const impact = computeProtectorateApImpact(
      protectorateCtx.diplomacy,
      protectorateCtx.factions,
      protectorateCtx.myFactionId!,
      effBounds.refillMin,
      effBounds.refillMax,
      season.game_rules?.protectorate_point_tribute_pct ?? DEFAULT_PROTECTORATE_POINT_TRIBUTE_PCT
    );
    if (impact.role === 'protectorate' && impact.suzerainId) {
      const suzName =
        protectorateCtx.factions.find((f) => f.id === impact.suzerainId)?.name ??
        `#${impact.suzerainId}`;
      protNote = `・決算時に純利益の${impact.tributePct}%を宗主国「${suzName}」へ移転（AP上納なし）`;
    } else if (impact.role === 'suzerain' && impact.protectorateIds?.length) {
      protNote = `・保護国${impact.protectorateIds.length}勢力から決算時に純利益の${impact.tributePct}%を受領`;
    }
  }
  return `${exactPrefix}${freq}に ${gainStr}付与（上限 ${effMaxAp}）${boostNote}${deficitNote}${protNote}`;
}

export const OVERLAY_LABELS: Array<{ mode: OverlayMode; label: string; desc: string }> = [
  { mode: 0, label: '標準', desc: 'ドット絵の塗装色をそのまま表示' },
  { mode: 1, label: '勢力色', desc: '各勢力の代表色で領土を統一表示' },
  { mode: 2, label: '重ね塗り層数', desc: '防御力（層数）をヒートマップ表示' },
  { mode: 7, label: '開発度', desc: 'マスの開発度（ポイント産出倍率）をヒートマップ表示' },
  { mode: 3, label: '中核/同化', desc: '中核(金)・同化中(水)・占領地(暗)・旧中核(紫)を表示' },
  { mode: 4, label: '同盟', desc: '同盟ごとに領土を統一色で表示。未加盟勢力は灰色' },
  { mode: 6, label: '保護国', desc: '宗主国(実色)と保護国(宗主色の斜線)の関係を接続線・ラベル付きで表示' },
  { mode: 5, label: '外交', desc: '自勢力(緑)・同盟(青)・宗主(紫)・保護(水)・停戦(黄)・交戦(赤)・他(灰)' },
];

/** タイムラプス再生時は外交モード(5)・開発度モード(7)を標準(0)へフォールバックした実効表示モードを返す */
export function resolveEffectiveOverlayMode(
  overlayMode: OverlayMode,
  timelapseMode: boolean
): OverlayMode {
  return timelapseMode && (overlayMode === 5 || overlayMode === 7) ? 0 : overlayMode;
}

/** 設定メニューやキー入力による表示モード切替の遷移先を返す */
export function resolveNextOverlayMode(
  prev: OverlayMode,
  next: OverlayMode,
  timelapseMode: boolean
): OverlayMode {
  if (!timelapseMode) return next;
  if (next === 5 || next === 7) return prev;
  // ライブ外交表示がタイムラプス中だけ標準に見えている場合、再生終了時に外交へ戻せるよう維持する
  if (prev === 5 && next === 0) return prev;
  return next;
}

/** 同盟・戦役・保護国の個別通知のうち、WebSocket から受け取った本文を表示するもの。 */
export const PRIVATE_DIPLOMACY_NOTICES = new Set([
  'conference_changed',
  'alliance_notice',
  'alliance_invited',
  'campaign_notice',
  'protectorate_proposed',
  'protectorate_notice',
]);

export const USER_DEPENDENT_EVENT_TYPES = new Set([
  ...PRIVATE_DIPLOMACY_NOTICES,
  'alliance_requests_changed',
  'alliance_request_notice',
  'war_declared',
  'ceasefire_scheduled',
  'ceasefire_rejected',
  'ceasefire_cancelled',
  'ceasefire_proposed',
  'cession_proposed',
  'cession_accepted',
  'cession_rejected',
  'cession_cancelled',
  'faction_seceded',
  'protection_expired',
  'truce_expired',
  'faction_join_request_created',
  'faction_join_request_resolved',
  'faction_join_request_invalidated',
  'faction_member_joined',
  'faction_member_left',
  'faction_member_kicked',
  'faction_leader_transferred',
  'faction_permissions_updated',
  'faction_extinct',
  'core_attacked',
  'encirclement_captured',
  'faction_settings_updated',
  'faction_created',
  'faction_deleted',
  'faction_updated',
  'ap_granted',
  'ap_synced',
  'auto_paint_updated',
  'batch_discount_debt_updated',
]);

/** ゲスト確定時にも公開勢力一覧の再取得が必要なイベント種別 */
export const PUBLIC_FACTION_REFRESH_EVENT_TYPES = new Set([
  'war_declared',
  'cession_accepted',
  'faction_created',
  'faction_deleted',
  'faction_updated',
  'faction_seceded',
  'faction_extinct',
  'protection_expired',
  'faction_member_joined',
  'faction_member_left',
  'faction_member_kicked',
  'faction_leader_transferred',
  'faction_settings_updated',
]);

/** ゲスト確定時にも公開外交一覧の再取得が必要なイベント種別 */
export const PUBLIC_DIPLOMACY_REFRESH_EVENT_TYPES = new Set([
  'war_declared',
  'cession_accepted',
  'ceasefire_scheduled',
  'truce_expired',
  'faction_seceded',
  'faction_extinct',
  'faction_deleted',
  'campaign_notice',
]);

export function isAdminPath(): boolean {
  const p = window.location.pathname;
  return p === '/admin' || p.startsWith('/admin/');
}

export function clearUserFactionMembership(prev: UserProfile): UserProfile {
  return {
    ...prev,
    faction_id: 0,
    faction_allow_auto_paint: false,
    faction_allow_member_declare_war: false,
    faction_allow_member_recolor: false,
    auto_paint_enabled: false,
    auto_paint_mode: 'all',
    auto_paint_targets: { rects: [], cells: [] },
    auto_paint_strategy: 'default',
    auto_paint_strategy_faction_id: 0,
    permissions: {
      is_leader: false,
      is_vice_leader: false,
      can_declare_war: false,
      can_ceasefire: false,
      can_manage_members: false,
      can_recolor: false,
    },
    incoming_join_requests: [],
  };
}

export function removeOutgoingJoinRequestFaction(prev: UserProfile, targetFid: number): UserProfile {
  if (!prev.outgoing_join_request_faction_ids?.includes(targetFid)) {
    return prev;
  }
  const requestIds = { ...prev.outgoing_join_request_ids };
  delete requestIds[targetFid];
  return {
    ...prev,
    outgoing_join_request_ids: requestIds,
    outgoing_join_request_faction_ids: prev.outgoing_join_request_faction_ids.filter(
      (id) => id !== targetFid
    ),
  };
}

/** 同一勢力への参加申請再送禁止期限（Unix秒）から残り分数を切り上げ計算する（期限切れ時は 0） */
export function getJoinRequestCooldownRemainingMinutes(
  expiresAtUnix: number | undefined,
  nowMs: number = Date.now()
): number {
  if (expiresAtUnix === undefined || !Number.isFinite(expiresAtUnix)) {
    return 0;
  }
  const remainMs = expiresAtUnix * 1000 - nowMs;
  if (remainMs <= 0) {
    return 0;
  }
  return Math.ceil(remainMs / 60_000);
}

/** 特定勢力の参加申請禁止表示用マップから対象勢力IDを取り除く */
export function removeJoinRequestCooldownFaction(prev: UserProfile, targetFid: number): UserProfile {
  const key = String(targetFid);
  const current = prev.join_request_cooldowns;
  if (!current || !(key in current)) {
    return prev;
  }
  const nextCooldowns: Record<string, number> = {};
  for (const [k, v] of Object.entries(current)) {
    if (k !== key) {
      nextCooldowns[k] = v;
    }
  }
  return {
    ...prev,
    join_request_cooldowns: nextCooldowns,
  };
}

/** Tick進行イベント時にユーザーの勢力設立インターバル残数を楽観的に delta Tick 減算する */
export function decrementUserCooldowns(prev: UserProfile, delta = 1): UserProfile {
  const step = Math.max(0, Math.floor(delta));
  if (step === 0) return prev;
  const curCreate = Math.max(0, prev.faction_create_cooldown_ticks ?? 0);
  const nextCreate = Math.max(0, curCreate - step);

  if (nextCreate === curCreate) {
    return prev;
  }
  return {
    ...prev,
    faction_create_cooldown_ticks: nextCreate,
  };
}

/** ルール設定変更時にユーザーの勢力設立インターバル残数を新しい上限へ即時クランプ／削除する */
export function clampUserCooldowns(prev: UserProfile, maxCreateTicks: number): UserProfile {
  const safeMaxCreate = Math.max(0, Math.floor(maxCreateTicks));
  const curCreate = Math.max(0, prev.faction_create_cooldown_ticks ?? 0);
  const nextCreate = safeMaxCreate === 0 ? 0 : Math.min(curCreate, safeMaxCreate);

  if (nextCreate === curCreate) {
    return prev;
  }
  return {
    ...prev,
    faction_create_cooldown_ticks: nextCreate,
  };
}

export function loadBoolPref(key: string, fallback: boolean): boolean {
  try {
    const v = localStorage.getItem(key);
    if (v === '1') return true;
    if (v === '0') return false;
  } catch {
    // ストレージアクセス不可環境では初期値を使用
  }
  return fallback;
}

/** Promise 形式と旧コールバック形式の両方に対応してブラウザ通知の権限を要求する */
export function requestBrowserNotifPermission(): Promise<NotificationPermission> {
  return new Promise((resolve, reject) => {
    let settled = false;
    const done = (perm: NotificationPermission) => {
      if (settled) return;
      settled = true;
      resolve(perm);
    };
    try {
      const maybePromise = Notification.requestPermission((perm) => {
        done(perm);
      });
      if (maybePromise && typeof maybePromise.then === 'function') {
        maybePromise.then(done, (err) => {
          if (settled) return;
          settled = true;
          reject(err);
        });
      }
    } catch (err) {
      if (!settled) {
        settled = true;
        reject(err);
      }
    }
  });
}

export function saveBoolPref(key: string, value: boolean): boolean {
  try {
    localStorage.setItem(key, value ? '1' : '0');
    return true;
  } catch {
    return false;
  }
}

export function loadRecentColorsPref(): number[] {
  try {
    const raw = localStorage.getItem('seiryokuzu_recent_colors');
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((n): n is number => typeof n === 'number' && Number.isInteger(n) && n >= 0 && n < PALETTE_SIZE)
      .slice(0, 8);
  } catch {
    return [];
  }
}

export const MULTI_SELECT_TARGET_LAYERS_KEY = 'seiryokuzu_multi_select_target_layers';

/** 複数選択の目標層設定を localStorage から読み込む（未設定・不正値は null = +1層通常モード） */
export function loadMultiSelectTargetLayersPref(): number | null {
  try {
    const raw = localStorage.getItem(MULTI_SELECT_TARGET_LAYERS_KEY);
    if (!raw || !/^\d+$/.test(raw)) return null;
    const n = Number(raw);
    if (!Number.isInteger(n) || n < 1 || n > MAX_LAYERS_LIMIT) return null;
    return n;
  } catch {
    return null;
  }
}

/** 複数選択の目標層設定を localStorage へ保存する（null は通常モードとしてキー削除） */
export function saveMultiSelectTargetLayersPref(targetLayers: number | null): void {
  try {
    if (
      targetLayers === null ||
      !Number.isInteger(targetLayers) ||
      targetLayers < 1 ||
      targetLayers > MAX_LAYERS_LIMIT
    ) {
      localStorage.removeItem(MULTI_SELECT_TARGET_LAYERS_KEY);
      return;
    }
    localStorage.setItem(MULTI_SELECT_TARGET_LAYERS_KEY, String(targetLayers));
  } catch {
    // ストレージアクセス不可環境では無視
  }
}

/** 入力文字数カウンター用の CSS クラス名を返す */
export function getCharCounterClass(len: number, maxLen: number): string {
  if (len > maxLen) return 'char-counter is-over-limit';
  if (len >= maxLen) return 'char-counter is-at-limit';
  return 'char-counter';
}

/** 最終切断時刻（UNIX秒）を現在時刻との差分で相対表示文字列に整形する */
export function formatRelativeDisconnectTime(
  unixSec: number | null | undefined,
  nowUnixSec: number
): string {
  if (unixSec === null || unixSec === undefined || !Number.isFinite(unixSec)) {
    return '—';
  }
  const diffSec = Math.max(0, Math.floor(nowUnixSec - unixSec));
  if (diffSec < 60) {
    return 'たった今';
  }
  if (diffSec < 3600) {
    return `${Math.floor(diffSec / 60)}分前`;
  }
  if (diffSec < 86400) {
    return `${Math.floor(diffSec / 3600)}時間前`;
  }
  if (diffSec < 86400 * 30) {
    return `${Math.floor(diffSec / 86400)}日前`;
  }
  const d = new Date(unixSec * 1000);
  const nowDate = new Date(nowUnixSec * 1000);
  if (d.getFullYear() === nowDate.getFullYear()) {
    return `${d.getMonth() + 1}/${d.getDate()}`;
  }
  return `${d.getFullYear()}/${d.getMonth() + 1}/${d.getDate()}`;
}

/** 最終切断時刻（UNIX秒）をツールチップ用の詳細日時文字列に整形する */
export function formatDisconnectDateTime(unixSec: number | null | undefined): string {
  if (unixSec === null || unixSec === undefined || !Number.isFinite(unixSec)) {
    return '切断履歴なし';
  }
  return new Date(unixSec * 1000).toLocaleString('ja-JP', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  });
}

export type NeutralInstantCoreStatus =
  | { kind: 'none' }
  | { kind: 'reclaim_old_core'; ownerFactionId?: number }
  | { kind: 'instant_core'; remaining: number }
  | { kind: 'blocked_other_old_core' }
  | { kind: 'blocked_not_adjacent_core' };

/** 空き地・敵地選択・ホバー時の即時中核化／中核復活の可否をサーバー判定と一致する規則で分類する */
export function classifyNeutralInstantCoreStatus(params: {
  actionMode: ActionMode;
  phase: SeasonPhase;
  myFactionId: number;
  myCoreCount: number;
  initialCoreRemaining: number;
  info: Pick<
    HoverInfo,
    'terrain' | 'factionId' | 'isEnclave' | 'adjacentCore' | 'oldCoreFaction' | 'oldCoreTtl'
  > & { isCore?: boolean; supportOwner?: number } | null;
}): NeutralInstantCoreStatus {
  const { actionMode, phase, myFactionId, myCoreCount, initialCoreRemaining, info } = params;
  if (
    actionMode !== 0 ||
    phase !== 'active' ||
    myFactionId <= 0 ||
    !info ||
    info.terrain !== 1
  ) {
    return { kind: 'none' };
  }
  const ownerFactionId =
    info.supportOwner !== undefined && info.supportOwner > 0
      ? info.supportOwner
      : myFactionId;
  if (
    info.factionId !== ownerFactionId &&
    !info.isCore &&
    info.oldCoreTtl > 0 &&
    info.oldCoreFaction === ownerFactionId
  ) {
    return ownerFactionId !== myFactionId
      ? { kind: 'reclaim_old_core', ownerFactionId }
      : { kind: 'reclaim_old_core' };
  }
  if (info.factionId !== 0) {
    return { kind: 'none' };
  }
  if (initialCoreRemaining <= 0) {
    return { kind: 'none' };
  }
  if (info.oldCoreTtl > 0 && info.oldCoreFaction > 0 && info.oldCoreFaction !== myFactionId) {
    return { kind: 'blocked_other_old_core' };
  }
  if (Boolean(info.adjacentCore) || myCoreCount <= 0) {
    return { kind: 'instant_core', remaining: initialCoreRemaining };
  }
  if (!info.isEnclave) {
    return { kind: 'blocked_not_adjacent_core' };
  }
  return { kind: 'none' };
}

/** 盤面差分に対して初期中核使用数同期のための勢力一覧再取得が必要かを判定する */
export function shouldRefreshFactionsForCoreSync(
  myFactionId: number,
  initialCoreRemaining: number,
  changedFactionIds?: readonly number[] | null,
  trackedFactionIds?: readonly number[] | null
): boolean {
  if (myFactionId <= 0) {
    return false;
  }
  const hasTracked = Array.isArray(trackedFactionIds) && trackedFactionIds.length > 0;
  if (initialCoreRemaining <= 0 && !hasTracked) {
    return false;
  }
  if (!Array.isArray(changedFactionIds)) {
    return true;
  }
  if (initialCoreRemaining > 0 && changedFactionIds.includes(myFactionId)) {
    return true;
  }
  return hasTracked && trackedFactionIds.some((id) => id > 0 && changedFactionIds.includes(id));
}

/** UNIX 秒を JST (+09:00) の `M/D HH:MM JST` 表記へ整形する */
export function formatJstShortDateTime(unixSec: number | null | undefined): string {
  if (unixSec === null || unixSec === undefined || !Number.isFinite(unixSec) || unixSec <= 0) {
    return '';
  }
  return formatJstDateTime(unixSec, false);
}

export interface SabDirtyPatchMessage {
  type: 'patchSabDirty';
  boardWidth: number;
  boardHeight: number;
  dirtyCells: ArrayBuffer;
  writtenSeq: number | undefined;
  boardVersion?: number;
  preserveEncirclementTicks?: boolean;
}

/**
 * network.worker からの dirtyRect 通知に応じて logic.worker へ送る patchSabDirty メッセージを構築する。
 * SAB モードで 1,024 マス超の更新により dirtyCells が省略された場合も、空バッファを送ってキャッシュを無効化させる。
 */
export function buildSabDirtyPatchMessage(
  sabEnabled: boolean,
  boardWidth: number,
  dirtyCells?: ArrayBuffer,
  writtenSeq?: number,
  boardHeight = boardWidth
): SabDirtyPatchMessage | null {
  if (dirtyCells) {
    return {
      type: 'patchSabDirty',
      boardWidth,
      boardHeight,
      dirtyCells,
      writtenSeq,
    };
  }
  if (!sabEnabled) {
    return null;
  }
  return {
    type: 'patchSabDirty',
    boardWidth,
    boardHeight,
    dirtyCells: new ArrayBuffer(0),
    writtenSeq: undefined,
  };
}

/** ドキュメントのタイトルおよび関連メタタグをゲームタイトルに合わせて同期する */
export function syncDocumentTitle(gameTitle: string, pageSuffix?: string): void {
  if (typeof document === 'undefined') return;
  const normalized = gameTitle.trim() || DEFAULT_GAME_TITLE;
  document.title = pageSuffix ? `${normalized} — ${pageSuffix}` : normalized;
  const appleMeta = document.querySelector<HTMLMetaElement>(
    'meta[name="apple-mobile-web-app-title"]'
  );
  if (appleMeta) {
    appleMeta.content = normalized;
  }
  const ogTitleMeta = document.querySelector<HTMLMetaElement>('meta[property="og:title"]');
  if (ogTitleMeta) {
    ogTitleMeta.content = normalized;
  }
}
