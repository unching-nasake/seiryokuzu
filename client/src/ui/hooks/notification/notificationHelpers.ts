import type { Dispatch, StateUpdater } from 'preact/hooks';
import {
  clearBrowserNotifDedupStorage,
  clearStoredLastFaction,
  clearStoredNotifications,
  loadStoredLastFaction,
  loadStoredNotifications,
  trimNotificationsByCategory,
} from '../../../shared/notifications';
import type { NotificationItem, SeasonPhase } from '../../../shared/protocol';

export type RefBox<T> = { current: T };

export const PUSH_RECHECK_KEY = 'seiryokuzu_push_recheck';
export const BROWSER_NOTIF_PREF_KEY = 'seiryokuzu_browser_notif_enabled';
export const BROWSER_NOTIF_OFF_VER_KEY = 'seiryokuzu_browser_notif_off_ver';

// 旧形式の 0/1 のときだけ別キーの更新番号を参照する。
function readBrowserNotifPreference(fallback: boolean) {
  const raw = localStorage.getItem(BROWSER_NOTIF_PREF_KEY);
  if (raw === null || raw === '0' || raw === '1') {
    const version = Number(localStorage.getItem(BROWSER_NOTIF_OFF_VER_KEY));
    return {
      enabled: raw === null ? fallback : raw === '1',
      offVersion: Number.isSafeInteger(version) && version > 0 ? version : 0,
    };
  }
  let record;
  try {
    record = JSON.parse(raw);
  } catch {
    return { enabled: false, offVersion: 0 };
  }
  if (typeof record?.enabled !== 'boolean' || !Number.isSafeInteger(record.offVersion) || record.offVersion < 0) {
    return { enabled: false, offVersion: 0 };
  }
  return { enabled: record.enabled as boolean, offVersion: record.offVersion as number };
}

export function loadBrowserNotifPreference(fallback: boolean) {
  try {
    return readBrowserNotifPreference(fallback);
  } catch {
    return { enabled: fallback, offVersion: 0 };
  }
}

// OFF のときだけ更新番号を進め、別タブには必ず値と番号を一緒に公開する。
export function saveBrowserNotifPreference(enabled: boolean, expectedOffVersion?: number): boolean {
  try {
    const previous = readBrowserNotifPreference(false);
    if (expectedOffVersion !== undefined && previous.offVersion !== expectedOffVersion) return false;
    const offVersion = previous.offVersion + (enabled ? 0 : 1);
    if (!Number.isSafeInteger(offVersion)) return false;
    localStorage.setItem(BROWSER_NOTIF_PREF_KEY, JSON.stringify({ enabled, offVersion }));
    return true;
  } catch {
    return false;
  }
}

const SW_READY_TIMEOUT_MS = 10_000;

/** 端末が Notification コンストラクタに対応しないとき、登録済みの SW でタブの通知を表示する。 */
export async function showLocalWorkerNotice(
  title: string,
  options: NotificationOptions,
  deliveryId: string,
  current: () => boolean,
  registration?: ServiceWorkerRegistration,
): Promise<(() => void) | null> {
  const reg = registration ?? await waitForWorker(navigator.serviceWorker.getRegistration('/'));
  if (!reg?.active || !current()) return null;
  await reg.showNotification(title, {
    ...options, icon: '/icon-192.png', data: { url: '/', deliveryId },
  });
  const close = () => {
    // 同じタグの通知が別タブで置き換わっていたら閉じない。
    void reg.getNotifications?.({ tag: options.tag }).then(list => {
      for (const n of list) {
        if (n.data?.deliveryId === deliveryId) n.close();
      }
    }).catch(() => {});
  };
  if (current()) return close;
  close();
  return null;
}

/** 応答のない登録・照会で他のタブの購読操作まで無期限に待たせない。 */
export async function waitForWorker<T>(
  task: Promise<T>,
  timeoutMs = SW_READY_TIMEOUT_MS,
  message = 'Service Worker query timed out',
): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      task,
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error(message)), timeoutMs);
      }),
    ]);
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}

/** register と ready の合計待ち時間を制限する。 */
export function ensureActiveServiceWorkerRegistration(timeoutMs = SW_READY_TIMEOUT_MS) {
  const register = async () => {
    const reg = await navigator.serviceWorker.register('/sw.js', { scope: '/' });
    if (reg.active) return reg;
    const ready = await navigator.serviceWorker.ready;
    if (!ready.active) throw new Error('Service Worker is not active');
    return ready;
  };
  return waitForWorker(register(), timeoutMs, 'Service Worker activation timed out');
}

export type ToastKind = 'info' | 'success' | 'error' | 'war';

export type AddToastFn = (
  text: string,
  kind?: ToastKind,
  opts?: { title?: string; clickable?: boolean; sound?: boolean; periodic?: boolean }
) => void;

export interface PushNotificationOptions {
  /** サーバー永続化通知と共通のDB通知ID（判明している場合に指定） */
  serverId?: number;
  /** サーバーに永続化されないローカル専用通知のとき true */
  localOnly?: boolean;
  actionKind?: NotificationItem['actionKind'];
  actionTargetId?: number;
  ceasefireProposalId?: number;
  highlightCells?: Array<[number, number]>;
  read?: boolean;
  sound?: boolean;
  seqOverride?: number;
  skipToast?: boolean;
  periodic?: boolean;
  // このイベントで本人がサーバーの Push 配信対象に含まれるときだけ指定する。
  pushTarget?: boolean;
}

export type PushNotificationFn = (
  kind: NotificationItem['kind'],
  title: string,
  message: string,
  toastKind?: ToastKind,
  opts?: PushNotificationOptions
) => string | null;

export interface SelfAcceptedCeasefireEntry {
  token: number;
  fromFactionId: number;
  toFactionId: number;
  at: number;
  fallbackTimerId?: number;
  fallbackShown?: boolean;
  fallbackNotifId?: string | null;
}

export interface PhaseTransitionNotice {
  title: string;
  message: string;
  toastKind: ToastKind;
}

export const SELF_ACCEPT_CEASEFIRE_TTL_MS = 15_000;

/**
 * ユーザー起点の通知状態変更APIを実行し、失敗時はエラー通知と最新状態への再同期を行う
 */
export async function runNotificationMutationWithResync(opts: {
  request: () => Promise<unknown>;
  unmountedRef: RefBox<boolean>;
  addToast: AddToastFn;
  resync: () => Promise<void>;
}): Promise<boolean> {
  try {
    await opts.request();
    return true;
  } catch {
    if (!opts.unmountedRef.current) {
      opts.addToast('通知状態の同期に失敗しました。最新状態を再取得します', 'error');
      await opts.resync().catch(() => {});
    }
    return false;
  }
}

/**
 * フェーズ遷移時の通知内容を解決する（初回ロードおよびシーズン切替時は通知を出さない）
 */
export function resolvePhaseTransitionNotice(
  knownPhase: SeasonPhase | null,
  knownSeasonId: number | null,
  nextPhase: SeasonPhase,
  nextSeasonId: number
): {
  nextKnownPhase: SeasonPhase;
  nextKnownSeasonId: number;
  notice: PhaseTransitionNotice | null;
} {
  if (knownPhase === null || knownSeasonId !== nextSeasonId) {
    return {
      nextKnownPhase: nextPhase,
      nextKnownSeasonId: nextSeasonId,
      notice: null,
    };
  }
  if (knownPhase === nextPhase) {
    return {
      nextKnownPhase: knownPhase,
      nextKnownSeasonId: knownSeasonId,
      notice: null,
    };
  }
  let notice: PhaseTransitionNotice | null = null;
  if (nextPhase === 'preparation') {
    notice = {
      title: '準備フェーズ',
      message: '準備フェーズに移行しました（開始まで閲覧・設定確認ができます）',
      toastKind: 'info',
    };
  } else if (nextPhase === 'active') {
    notice = {
      title: '開催フェーズ開始',
      message: '開催フェーズに移行しました！領土の塗りと開戦が可能です',
      toastKind: 'success',
    };
  } else if (nextPhase === 'frozen') {
    notice = {
      title: '凍結フェーズ移行',
      message: '凍結（結果発表）フェーズに移行しました。盤面操作・外交は終了です',
      toastKind: 'war',
    };
  }
  return {
    nextKnownPhase: nextPhase,
    nextKnownSeasonId: nextSeasonId,
    notice,
  };
}

/**
 * 終盤ブースト突入を検知し、有効化遷移の初回のみ通知内容を返す
 */
export function resolveEndgameBoostNotice(
  knownBoost: boolean | null,
  knownSeasonId: number | null,
  nextBoost: boolean | undefined,
  nextSeasonId: number,
  multiplier: number
): {
  nextKnownBoost: boolean | null;
  nextKnownSeasonId: number | null;
  notice: PhaseTransitionNotice | null;
} {
  if (typeof nextBoost !== 'boolean') {
    return {
      nextKnownBoost: knownBoost,
      nextKnownSeasonId: knownSeasonId,
      notice: null,
    };
  }
  if (knownBoost === null || knownSeasonId !== nextSeasonId) {
    return {
      nextKnownBoost: nextBoost,
      nextKnownSeasonId: nextSeasonId,
      notice: null,
    };
  }
  if (!knownBoost && nextBoost) {
    return {
      nextKnownBoost: true,
      nextKnownSeasonId: nextSeasonId,
      notice: {
        title: '終盤ブースト開始！',
        message: `シーズン終盤に突入しました！AP補充量が ${multiplier} 倍になります`,
        toastKind: 'war',
      },
    };
  }
  if (!nextBoost) {
    return {
      nextKnownBoost: false,
      nextKnownSeasonId: nextSeasonId,
      notice: null,
    };
  }
  return {
    nextKnownBoost: knownBoost,
    nextKnownSeasonId: nextSeasonId,
    notice: null,
  };
}

/**
 * 期限切れの停戦自己承諾エントリを分離する
 */
export function pruneSelfAcceptedCeasefireEntries(
  entries: ReadonlyArray<SelfAcceptedCeasefireEntry>,
  nowMs: number,
  ttlMs = SELF_ACCEPT_CEASEFIRE_TTL_MS
): {
  kept: SelfAcceptedCeasefireEntry[];
  expired: SelfAcceptedCeasefireEntry[];
} {
  const kept: SelfAcceptedCeasefireEntry[] = [];
  const expired: SelfAcceptedCeasefireEntry[] = [];
  for (const item of entries) {
    if (nowMs - item.at < ttlMs) {
      kept.push(item);
    } else {
      expired.push(item);
    }
  }
  return { kept, expired };
}

/**
 * 通知履歴とリロード前所属勢力 ID の永続化状態を初期化する
 */
export function clearNotificationStorageState(params: {
  notifSeqMapRef: RefBox<Map<string, number>>;
  setNotifications: Dispatch<StateUpdater<NotificationItem[]>>;
  preReloadFactionIdRef: RefBox<number>;
}): void {
  params.notifSeqMapRef.current.clear();
  params.setNotifications([]);
  clearStoredNotifications();
  clearStoredLastFaction();
  // 再ログイン・シーズンリセット時は同一通知再掲用の重複防止キーもクリアする
  clearBrowserNotifDedupStorage();
  params.preReloadFactionIdRef.current = 0;
}

/**
 * ストレージ上の通知履歴およびリロード前所属勢力 ID を1度だけ復元する
 */
export function restoreHydratedNotificationsState(params: {
  notifHydratedRef: RefBox<boolean>;
  preReloadFactionIdRef: RefBox<number>;
  notifSeqMapRef: RefBox<Map<string, number>>;
  setNotifications: Dispatch<StateUpdater<NotificationItem[]>>;
  userId: number | null;
  logoutId: string | undefined;
  seasonId: number;
}): void {
  if (params.notifHydratedRef.current) return;
  params.notifHydratedRef.current = true;
  if (params.userId !== null && !params.logoutId) {
    params.preReloadFactionIdRef.current = 0;
    return;
  }
  params.preReloadFactionIdRef.current = loadStoredLastFaction(params.userId, params.seasonId, params.logoutId);
  const saved = loadStoredNotifications(params.logoutId);
  if (!saved) return;
  if (saved.seasonId !== params.seasonId || saved.userId !== params.userId) {
    clearStoredNotifications();
    return;
  }
  if (saved.items.length === 0) return;
  for (const item of saved.items) {
    if (!params.notifSeqMapRef.current.has(item.id)) {
      params.notifSeqMapRef.current.set(item.id, 0);
    }
  }
  params.setNotifications((prev) => {
    const seen = new Set(prev.map((n) => n.id));
    const merged = [...prev, ...saved.items.filter((n) => !seen.has(n.id))];
    const { kept, dropped } = trimNotificationsByCategory(merged);
    for (const item of dropped) {
      params.notifSeqMapRef.current.delete(item.id);
    }
    return kept;
  });
}
