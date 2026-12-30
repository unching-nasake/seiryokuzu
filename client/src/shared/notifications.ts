import { incomingAllianceRequests, incomingProtectorateProposals, pendingDiplomacy } from './diplomacy';
import type { ServerNotificationItem } from './api';
import { isIncomingCessionForFaction } from './cession';
import {
  MAX_NOTIF_PER_CATEGORY,
  type DiplomacyState,
  type NotificationItem,
  type SeasonPhase,
  type UserProfile,
} from './protocol';

export { MAX_NOTIF_PER_CATEGORY };

export const NOTIF_STORAGE_KEY = 'seiryokuzu_notifications_v1';
export const LAST_FACTION_STORAGE_KEY = 'seiryokuzu_last_faction_v1';
export const BROWSER_NOTIF_DEDUP_KEY = 'seiryokuzu_browser_notif_dedup_v1';
export const BG_SOUND_DEDUP_KEY = 'seiryokuzu_bg_sound_dedup_v1';
export const VISIBLE_TABS_STORAGE_KEY = 'seiryokuzu_visible_tabs_v1';
export const AUTH_LOGOUT_SYNC_KEY = 'seiryokuzu_auth_logout_sync_v1';
const VISIBLE_TAB_TTL_MS = 25000;
export const VISIBLE_TAB_HEARTBEAT_MS = 10000;
const BROWSER_NOTIF_DEDUP_WINDOW_MS = 3000;
export const NOTIF_MERGE_WINDOW_MS = 60_000;
const MAX_NOTIF_HIGHLIGHT_CELLS = 500;

/** 履歴の取得・表示・重複抑止に使う。同一ユーザーでもログインと所属ごとに取得し直す。メモリ内限定。 */
export function notificationHistoryKey(
  user: Pick<UserProfile, 'id' | 'logout_id' | 'faction_id'>,
  seasonId: number,
): string {
  return JSON.stringify([user.id, user.logout_id, user.faction_id, seasonId]);
}

/** 通知に紐づくハイライト座標配列を検証・重複除去・上限トリムして正規化する */
export function sanitizeHighlightCells(raw: unknown): Array<[number, number]> | undefined {
  if (!Array.isArray(raw)) return undefined;
  const seen = new Set<string>();
  const out: Array<[number, number]> = [];
  for (const el of raw) {
    if (!Array.isArray(el) || el.length < 2) continue;
    const x = el[0];
    const y = el[1];
    if (
      typeof x !== 'number' ||
      typeof y !== 'number' ||
      !Number.isInteger(x) ||
      !Number.isInteger(y) ||
      x < 0 ||
      y < 0
    ) {
      continue;
    }
    const key = `${x},${y}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push([x, y]);
    if (out.length >= MAX_NOTIF_HIGHLIGHT_CELLS) break;
  }
  return out.length > 0 ? out : undefined;
}

function highlightCellsEqual(
  a?: ReadonlyArray<[number, number]>,
  b?: ReadonlyArray<[number, number]>
): boolean {
  const lenA = a?.length ?? 0;
  const lenB = b?.length ?? 0;
  if (lenA !== lenB) return false;
  if (lenA === 0) return true;
  for (let i = 0; i < lenA; i++) {
    if (a![i][0] !== b![i][0] || a![i][1] !== b![i][1]) return false;
  }
  return true;
}

/** 通知アイテムから表示用メッセージとハイライト対象座標・ラベルを解決する */
export function resolveNotificationHighlight(
  item: Pick<NotificationItem, 'kind' | 'title' | 'message' | 'highlightCells'>
): {
  displayMessage: string;
  cells: Array<[number, number]> | null;
  label: string | null;
} {
  if (item.highlightCells && item.highlightCells.length > 0) {
    const label =
      item.kind === 'war' && item.title === '侵略された！'
        ? `奪われたマス（${item.highlightCells.length}マス）`
        : `${item.title}（${item.highlightCells.length}マス）`;
    return {
      displayMessage: item.message,
      cells: item.highlightCells,
      label,
    };
  }
  return {
    displayMessage: item.message,
    cells: null,
    label: null,
  };
}

const VALID_NOTIF_KINDS = new Set<NotificationItem['kind']>([
  'war',
  'ceasefire',
  'cession',
  'diplomacy',
  'join_request',
  'faction',
  'info',
]);

export interface StoredNotificationsPayload {
  userId: number | null;
  seasonId: number;
  items: NotificationItem[];
}

export function pruneAndParseVisibleTabs(raw: string | null, now: number): Record<string, number> {
  const active: Record<string, number> = {};
  if (!raw) return active;
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
        if (
          typeof v === 'number' &&
          Number.isFinite(v) &&
          now - v >= -5000 &&
          now - v < VISIBLE_TAB_TTL_MS
        ) {
          active[k] = v;
        }
      }
    }
  } catch {
    // ignore
  }
  return active;
}

const pendingPresence = new Map<string, () => void>();

/** 複数タブ間で現在の可視状態を localStorage に記録・削除する */
export function setTabVisiblePresence(tabId: string, visible: boolean): void {
  // 終了時の同期削除を、それ以前にロックを待ち始めた更新で上書きしない。
  pendingPresence.delete(tabId);
  try {
    const now = Date.now();
    const active = pruneAndParseVisibleTabs(
      localStorage.getItem(VISIBLE_TABS_STORAGE_KEY),
      now
    );
    if (visible) {
      active[tabId] = now;
    } else {
      delete active[tabId];
    }
    if (Object.keys(active).length === 0) {
      localStorage.removeItem(VISIBLE_TABS_STORAGE_KEY);
    } else {
      localStorage.setItem(VISIBLE_TABS_STORAGE_KEY, JSON.stringify(active));
    }
  } catch {
    // ストレージアクセス不可環境では無視
  }
}

/** Web Locks API が利用可能な場合はタブ間ロック配下で可視状態を排他更新する */
export function setTabVisiblePresenceAsync(tabId: string, visible: boolean): void {
  if (
    typeof navigator !== 'undefined' &&
    navigator.locks &&
    typeof navigator.locks.request === 'function'
  ) {
    const update = () => {
      if (pendingPresence.get(tabId) === update) setTabVisiblePresence(tabId, visible);
    };
    pendingPresence.set(tabId, update);
    void navigator.locks.request('seiryokuzu-visible-tabs-lock', update).catch(update);
    return;
  }
  setTabVisiblePresence(tabId, visible);
}

/** 自タブ以外に現在表示中（フォアグラウンド）のタブが存在するか判定する */
export function hasAnyVisibleTab(excludeTabId?: string): boolean {
  try {
    const now = Date.now();
    const active = pruneAndParseVisibleTabs(
      localStorage.getItem(VISIBLE_TABS_STORAGE_KEY),
      now
    );
    for (const key of Object.keys(active)) {
      if (key !== excludeTabId) return true;
    }
    return false;
  } catch {
    return false;
  }
}

/** Base64URL 文字列を PushManager 用の Uint8Array に変換する */
export function urlBase64ToUint8Array(base64String: string): Uint8Array {
  const padding = '='.repeat((4 - (base64String.length % 4)) % 4);
  const base64 = (base64String + padding).replace(/-/g, '+').replace(/_/g, '/');
  const rawData = atob(base64);
  const outputArray = new Uint8Array(rawData.length);
  for (let i = 0; i < rawData.length; i++) {
    outputArray[i] = rawData.charCodeAt(i);
  }
  return outputArray;
}

/** ArrayBuffer を Base64URL（パディングなし）に変換する */
export function arrayBufferToBase64Url(buf: ArrayBuffer | null): string {
  if (!buf) return '';
  const bytes = new Uint8Array(buf);
  let binary = '';
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

export function hasPushLock() {
  return typeof navigator !== 'undefined' && typeof navigator.locks?.request === 'function';
}

/** ブラウザが Service Worker + PushManager によるバックグラウンド Push 通知に対応しているか判定する */
export function isWebPushSupported(): boolean {
  return (
    typeof window !== 'undefined' &&
    'serviceWorker' in navigator &&
    'PushManager' in window &&
    'Notification' in window &&
    typeof Notification === 'function'
  );
}

/** iOS Safari 等でホーム画面追加(PWA)前のため Web Push が非公開状態か判定する */
export function isIosNonStandaloneBrowser(): boolean {
  if (typeof window === 'undefined' || typeof navigator === 'undefined') return false;
  const ua = navigator.userAgent || '';
  const isIos =
    /iPad|iPhone|iPod/.test(ua) ||
    (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);
  if (!isIos) return false;
  const standalone =
    (navigator as unknown as { standalone?: boolean }).standalone === true ||
    window.matchMedia?.('(display-mode: standalone)').matches === true;
  return !standalone && !('PushManager' in window);
}

/** PushSubscription からサーバー登録用の鍵情報を抽出する */
export function extractPushSubscriptionKeys(
  sub: PushSubscription
): { endpoint: string; p256dh: string; auth: string } | null {
  const p256dh = arrayBufferToBase64Url(sub.getKey('p256dh'));
  const auth = arrayBufferToBase64Url(sub.getKey('auth'));
  if (!sub.endpoint || !p256dh || !auth) return null;
  return { endpoint: sub.endpoint, p256dh, auth };
}

/** 共有端末での平文残留を防ぐため、通知重複抑止用の指紋を64bit非可逆ハッシュ化する */
export function hashNotifFingerprint(fingerprint: string): string {
  let h1 = 0x811c9dc5;
  let h2 = 0x050c5d1f;
  for (let i = 0; i < fingerprint.length; i++) {
    const code = fingerprint.charCodeAt(i);
    h1 ^= code;
    h1 = Math.imul(h1, 0x01000193) >>> 0;
    h2 ^= (code + i) & 0xffff;
    h2 = Math.imul(h2, 0x01000193) >>> 0;
  }
  return `${h1.toString(16).padStart(8, '0')}${h2.toString(16).padStart(8, '0')}`;
}

/** 通知重複抑止用の localStorage キャッシュを削除する */
export function clearBrowserNotifDedupStorage(): void {
  try {
    localStorage.removeItem(BROWSER_NOTIF_DEDUP_KEY);
    localStorage.removeItem(BG_SOUND_DEDUP_KEY);
  } catch {
    // ストレージアクセス不可環境では無視
  }
}

/** 同一イベントの重複デスクトップ通知を抑止するため、決定論的な通知タグを生成する */
export function computeNotifTag(fingerprint: string): string {
  let hash = 0x811c9dc5;
  for (let i = 0; i < fingerprint.length; i++) {
    hash ^= fingerprint.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return `seiryokuzu-notif-${hash.toString(16)}`;
}

/** 複数タブ間で直近同一イベントの発火権を排他取得する（直近最大30件を保持） */
export function claimBrowserNotifSlot(
  fingerprint: string,
  opts?: { storageKey?: string; requireNoVisibleTab?: boolean; excludeTabId?: string }
): boolean {
  try {
    if (opts?.requireNoVisibleTab && hasAnyVisibleTab(opts.excludeTabId)) {
      return false;
    }
    const hashedFp = hashNotifFingerprint(fingerprint);
    const key = opts?.storageKey ?? BROWSER_NOTIF_DEDUP_KEY;
    const now = Date.now();
    const raw = localStorage.getItem(key);
    const activeEntries: Array<{ fp: string; at: number }> = [];
    if (raw) {
      let parsed: unknown;
      try {
        parsed = JSON.parse(raw);
      } catch {
        // 破損時も今回の発火権は保存し、後続タブでの重複を防ぐ。
      }
      if (parsed && typeof parsed === 'object') {
        const rec = parsed as { fp?: unknown; at?: unknown; entries?: unknown };
        const rawList = Array.isArray(rec.entries)
          ? rec.entries
          : typeof rec.fp === 'string' && typeof rec.at === 'number'
            ? [{ fp: rec.fp, at: rec.at }]
            : [];
        for (const item of rawList) {
          if (!item || typeof item !== 'object') continue;
          const entry = item as { fp?: unknown; at?: unknown };
          if (
            typeof entry.fp === 'string' &&
            typeof entry.at === 'number' &&
            Number.isFinite(entry.at) &&
            now - entry.at >= 0 &&
            now - entry.at < BROWSER_NOTIF_DEDUP_WINDOW_MS
          ) {
            activeEntries.push({ fp: entry.fp, at: entry.at });
          }
        }
      }
    }
    if (activeEntries.some((entry) => entry.fp === hashedFp)) {
      return false;
    }
    activeEntries.push({ fp: hashedFp, at: now });
    const trimmed = activeEntries.slice(-30);
    localStorage.setItem(key, JSON.stringify({ entries: trimmed }));
    return true;
  } catch {
    return true;
  }
}

/** Web Locks API が利用可能な場合はタブ間ロック配下で発火権を取得する */
export function claimBrowserNotifSlotAsync(
  fingerprint: string,
  opts?: { storageKey?: string; requireNoVisibleTab?: boolean; excludeTabId?: string }
): Promise<boolean> {
  if (
    typeof navigator !== 'undefined' &&
    navigator.locks &&
    typeof navigator.locks.request === 'function'
  ) {
    return navigator.locks
      .request('seiryokuzu-browser-notif-dedup', () => claimBrowserNotifSlot(fingerprint, opts))
      .catch(() => claimBrowserNotifSlot(fingerprint, opts));
  }
  return Promise.resolve(claimBrowserNotifSlot(fingerprint, opts));
}

// 同じシーズンのマップ再生成でもユーザー番号は再利用される。ログイン識別子の原文は保存しない。
function notificationOwner(logoutId?: string): string | undefined {
  return logoutId ? hashNotifFingerprint(logoutId) : undefined;
}

function parseActionKind(kind: unknown): NotificationItem['actionKind'] {
  return kind === 'join_request' || kind === 'ceasefire_offer' ||
    kind === 'cession_offer' || kind === 'point_request' ? kind : undefined;
}

export function loadStoredNotifications(logoutId?: string): StoredNotificationsPayload | null {
  try {
    const raw = sessionStorage.getItem(NOTIF_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== 'object') return null;
    const rec = parsed as Record<string, unknown>;
    if (rec.owner !== notificationOwner(logoutId)) return null;
    const userId =
      rec.userId === null
        ? null
        : typeof rec.userId === 'number' && Number.isInteger(rec.userId) && rec.userId > 0
          ? rec.userId
          : undefined;
    const seasonId =
      typeof rec.seasonId === 'number' && Number.isInteger(rec.seasonId) && rec.seasonId > 0
        ? rec.seasonId
        : undefined;
    if (userId === undefined || seasonId === undefined || !Array.isArray(rec.items)) {
      return null;
    }
    const items: NotificationItem[] = [];
    for (const el of rec.items) {
      if (!el || typeof el !== 'object') continue;
      const item = el as Record<string, unknown>;
      if (
        typeof item.id !== 'string' ||
        typeof item.kind !== 'string' ||
        !VALID_NOTIF_KINDS.has(item.kind as NotificationItem['kind']) ||
        typeof item.title !== 'string' ||
        typeof item.message !== 'string' ||
        typeof item.createdAt !== 'string' ||
        typeof item.read !== 'boolean'
      ) {
        continue;
      }
      const actionKind = parseActionKind(item.actionKind);
      const actionTargetId =
        typeof item.actionTargetId === 'number' && Number.isFinite(item.actionTargetId)
          ? item.actionTargetId
          : undefined;
      const serverId =
        typeof item.serverId === 'number' && Number.isInteger(item.serverId) && item.serverId > 0
          ? item.serverId
          : undefined;
      const localOnly = item.localOnly === true ? true : undefined;
      const highlightCells = sanitizeHighlightCells(item.highlightCells);
      items.push({
        id: item.id,
        ...(serverId !== undefined ? { serverId } : {}),
        ...(localOnly ? { localOnly } : {}),
        kind: item.kind as NotificationItem['kind'],
        title: item.title,
        message: item.message,
        createdAt: item.createdAt,
        read: item.read,
        ...(actionKind ? { actionKind } : {}),
        ...(actionTargetId !== undefined ? { actionTargetId } : {}),
        ...(typeof item.pointProposalId === 'number' && Number.isSafeInteger(item.pointProposalId) &&
          item.pointProposalId > 0 ? { pointProposalId: item.pointProposalId } : {}),
        ...(typeof item.ceasefireProposalId === 'number' && Number.isSafeInteger(item.ceasefireProposalId) &&
          item.ceasefireProposalId > 0 ? { ceasefireProposalId: item.ceasefireProposalId } : {}),
        ...(highlightCells ? { highlightCells } : {}),
      });
    }
    return { userId, seasonId, items: trimNotificationsByCategory(items).kept };
  } catch {
    return null;
  }
}

export function saveStoredNotifications(payload: StoredNotificationsPayload, logoutId?: string): void {
  try {
    if (payload.items.length === 0) {
      sessionStorage.removeItem(NOTIF_STORAGE_KEY);
      return;
    }
    sessionStorage.setItem(
      NOTIF_STORAGE_KEY,
      JSON.stringify({
        userId: payload.userId,
        owner: notificationOwner(logoutId),
        seasonId: payload.seasonId,
        items: trimNotificationsByCategory(payload.items).kept,
      })
    );
  } catch {
    // ストレージアクセス不可または容量超過時は無視
  }
}

export function clearStoredNotifications(): void {
  try {
    sessionStorage.removeItem(NOTIF_STORAGE_KEY);
  } catch {
    // ignore
  }
}

export function loadStoredLastFaction(userId: number | null, seasonId: number, logoutId?: string): number {
  if (userId === null) return 0;
  try {
    const raw = sessionStorage.getItem(LAST_FACTION_STORAGE_KEY);
    if (!raw) return 0;
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== 'object') return 0;
    const rec = parsed as Record<string, unknown>;
    if (
      rec.userId === userId &&
      rec.owner === notificationOwner(logoutId) &&
      rec.seasonId === seasonId &&
      typeof rec.factionId === 'number' &&
      Number.isInteger(rec.factionId) &&
      rec.factionId >= 0
    ) {
      return rec.factionId;
    }
    return 0;
  } catch {
    return 0;
  }
}

export function saveStoredLastFaction(userId: number | null, seasonId: number, factionId: number, logoutId?: string): void {
  try {
    if (userId === null || factionId <= 0) {
      sessionStorage.removeItem(LAST_FACTION_STORAGE_KEY);
      return;
    }
    sessionStorage.setItem(
      LAST_FACTION_STORAGE_KEY,
      JSON.stringify({ userId, seasonId, factionId, owner: notificationOwner(logoutId) })
    );
  } catch {
    // ignore
  }
}

export function clearStoredLastFaction(): void {
  try {
    sessionStorage.removeItem(LAST_FACTION_STORAGE_KEY);
  } catch {
    // ignore
  }
}

/** サーバー側通知一覧とローカル通知配列を重複排除しつつマージし、既読同期・シーケンス掃除対象も返す */
function isActionableNotification(
  item: Pick<NotificationItem, 'actionKind' | 'actionTargetId'>
): boolean {
  return item.actionKind !== undefined || item.actionTargetId !== undefined;
}

function actionIdentityMatchesForMerge(
  loc: Pick<NotificationItem, 'actionKind' | 'actionTargetId'>,
  srv: Pick<NotificationItem, 'actionKind' | 'actionTargetId'>
): boolean {
  const locActionable = isActionableNotification(loc);
  const srvActionable = isActionableNotification(srv);
  if (!locActionable && !srvActionable) return true;
  if (!locActionable || !srvActionable) return false;
  // 要対応通知は actionKind と actionTargetId の一致を必須とし、対象不明なら同文・近い時刻だけで照合しない
  if (loc.actionKind !== srv.actionKind) return false;
  if (loc.actionTargetId === undefined || srv.actionTargetId === undefined) return false;
  return loc.actionTargetId === srv.actionTargetId;
}

/** WS と履歴のどちらが先着しても、同じ本文・操作対象・範囲と時刻で照合する。 */
export function sameNotificationEvent(loc: NotificationItem, srv: NotificationItem): boolean {
  if (loc.actionKind === 'point_request' || srv.actionKind === 'point_request') {
    return loc.pointProposalId !== undefined && loc.pointProposalId === srv.pointProposalId &&
      actionIdentityMatchesForMerge(loc, srv);
  }
  if (loc.actionKind === 'ceasefire_offer' || srv.actionKind === 'ceasefire_offer' ||
      loc.ceasefireProposalId !== undefined || srv.ceasefireProposalId !== undefined) {
    return loc.kind === srv.kind && loc.ceasefireProposalId !== undefined &&
      loc.ceasefireProposalId === srv.ceasefireProposalId && actionIdentityMatchesForMerge(loc, srv);
  }
  if (loc.serverId !== undefined && srv.serverId !== undefined && loc.serverId !== srv.serverId) return false;
  if (loc.title === '参戦要請' || srv.title === '参戦要請' ||
      loc.title === '防衛参戦要請' || srv.title === '防衛参戦要請' ||
      loc.title === '講和会議' || srv.title === '講和会議') {
    return loc.serverId !== undefined && loc.serverId === srv.serverId;
  }
  // 同盟加盟通知はサーバー発行IDが揃っている場合のみ同一イベントとみなし、本文・近い時刻で別イベントに既読を引き継がない
  if ((loc.kind === 'faction' && loc.title === '同盟加盟') ||
      (srv.kind === 'faction' && srv.title === '同盟加盟')) {
    if (loc.serverId !== undefined || srv.serverId !== undefined) {
      return loc.serverId !== undefined && loc.serverId === srv.serverId;
    }
  }
  if (srv.kind !== loc.kind || srv.title !== loc.title || srv.message !== loc.message ||
      !highlightCellsEqual(srv.highlightCells, loc.highlightCells) || !actionIdentityMatchesForMerge(loc, srv)) {
    return false;
  }
  const locMs = Date.parse(loc.createdAt);
  const srvMs = Date.parse(srv.createdAt);
  return !Number.isFinite(locMs) || !Number.isFinite(srvMs) || Math.abs(srvMs - locMs) <= NOTIF_MERGE_WINDOW_MS;
}

export interface MergeServerNotificationsOptions {
  /** サーバー履歴に存在しない未紐付けの永続化対象ローカル通知を削除済みとして除外するか */
  pruneMissingPersisted?: boolean;
  /** 除外対象から保護するローカル通知ID（フェッチ開始後に到着した新着など） */
  preserveUnmatchedIds?: ReadonlySet<string>;
}

export function mergeServerNotifications(
  prev: NotificationItem[],
  serverItems: ServerNotificationItem[],
  options?: MergeServerNotificationsOptions
): {
  merged: NotificationItem[];
  removedIds: string[];
  addedServerIds: string[];
  syncReadIds: number[];
  matchedPairs: Array<{ localId: string; serverId: string }>;
} {
  const srvItems: NotificationItem[] = serverItems.map((item) => {
    const kind = VALID_NOTIF_KINDS.has(item.kind as NotificationItem['kind'])
      ? (item.kind as NotificationItem['kind'])
      : 'info';
    const actionKind = parseActionKind(item.action_kind);
    const highlightCells = sanitizeHighlightCells(item.highlight_cells);
    return {
      id: `srv:${item.id}`,
      serverId: item.id,
      kind,
      title: item.title,
      message: item.message,
      createdAt: item.created_at,
      read: item.read,
      ...(actionKind ? { actionKind } : {}),
      ...(actionKind === 'point_request' && item.proposal_id != null && item.proposal_id > 0
        ? { pointProposalId: item.proposal_id } : {}),
      ...(kind === 'ceasefire' && item.proposal_id != null && item.proposal_id > 0
        ? { ceasefireProposalId: item.proposal_id } : {}),
      ...(item.action_target_id !== null ? { actionTargetId: item.action_target_id } : {}),
      ...(highlightCells ? { highlightCells } : {}),
    };
  });

  const srvIndexByServerId = new Map<number, number>();
  for (let i = 0; i < srvItems.length; i += 1) {
    const sid = srvItems[i].serverId;
    if (sid !== undefined) {
      srvIndexByServerId.set(sid, i);
    }
  }

  const matchedServerIndexes = new Set<number>();
  const matchedPairs: Array<{ localId: string; serverId: string }> = [];
  const syncReadIds: number[] = [];
  const unmatchedLocal: NotificationItem[] = [];
  const removedIds: string[] = [];

  // 1) 共通の serverId を持つ既存通知を先に照合し、別タブ削除済みの旧通知を落とす
  const unlinkedLocals: NotificationItem[] = [];
  for (const loc of prev) {
    if (loc.serverId !== undefined) {
      const idx = srvIndexByServerId.get(loc.serverId);
      if (idx !== undefined) {
        matchedServerIndexes.add(idx);
        const srv = srvItems[idx];
        if (loc.id !== srv.id) {
          matchedPairs.push({ localId: loc.id, serverId: srv.id });
          removedIds.push(loc.id);
        }
      } else if (options?.preserveUnmatchedIds?.has(loc.id)) {
        unmatchedLocal.push(loc);
      } else {
        removedIds.push(loc.id);
      }
      continue;
    }
    unlinkedLocals.push(loc);
  }

  // 2) serverId 未紐付けのローカル通知を照合（ローカル専用・フェッチ後新着は維持）
  const pruneMissingPersisted = options?.pruneMissingPersisted === true;
  const preserveUnmatchedIds = options?.preserveUnmatchedIds;
  for (const loc of unlinkedLocals) {
    if (loc.localOnly === true) {
      unmatchedLocal.push(loc);
      continue;
    }
    let matchedIdx = -1;
    for (let i = 0; i < srvItems.length; i += 1) {
      if (matchedServerIndexes.has(i)) continue;
      if (sameNotificationEvent(loc, srvItems[i])) {
        matchedIdx = i;
        break;
      }
    }
    if (matchedIdx !== -1) {
      matchedServerIndexes.add(matchedIdx);
      const srv = srvItems[matchedIdx];
      matchedPairs.push({ localId: loc.id, serverId: srv.id });
      if (loc.read && !srv.read && srv.serverId !== undefined) {
        srv.read = true;
        syncReadIds.push(srv.serverId);
      }
      removedIds.push(loc.id);
    } else if (pruneMissingPersisted && !preserveUnmatchedIds?.has(loc.id)) {
      // フェッチ開始前から存在する未紐付けの永続化対象通知が履歴にない場合は別タブ削除済みとして除外
      removedIds.push(loc.id);
    } else {
      unmatchedLocal.push(loc);
    }
  }

  const combined = [...srvItems, ...unmatchedLocal];
  combined.sort((a, b) => {
    const ta = Date.parse(a.createdAt);
    const tb = Date.parse(b.createdAt);
    const diff = (Number.isFinite(tb) ? tb : 0) - (Number.isFinite(ta) ? ta : 0);
    if (diff !== 0) return diff;
    return (b.serverId ?? 0) - (a.serverId ?? 0);
  });
  const { kept: merged, dropped } = trimNotificationsByCategory(combined);
  for (const item of dropped) {
    removedIds.push(item.id);
  }
  const addedServerIds: string[] = [];
  for (const item of merged) {
    if (item.serverId !== undefined) {
      addedServerIds.push(item.id);
    }
  }
  return { merged, removedIds, addedServerIds, syncReadIds, matchedPairs };
}

/** 権限喪失・解決済みの未読参加申請通知を自動既読化する */
export function reconcileJoinRequestItems(
  prev: NotificationItem[],
  seqMap: ReadonlyMap<string, number>,
  me: UserProfile,
  seqAtStart: number
): NotificationItem[] {
  if (seqAtStart < 0) return prev;
  const canManage = Boolean(me.faction_id > 0 && me.permissions.can_manage_members);
  const activeUserIds = canManage
    ? new Set((me.incoming_join_requests ?? []).map((r) => r.user_id))
    : null;
  let changed = false;
  const next = prev.map((n) => {
    if (
      !n.read &&
      n.actionKind === 'join_request' &&
      (seqMap.get(n.id) ?? 0) <= seqAtStart &&
      (!canManage || (n.actionTargetId !== undefined && !activeUserIds!.has(n.actionTargetId)))
    ) {
      changed = true;
      return { ...n, read: true };
    }
    return n;
  });
  return changed ? next : prev;
}

/** 無所属化・停戦権限喪失・解決済みの未読停戦提案通知を自動既読化する */
export function reconcileCeasefireItems(
  prev: NotificationItem[],
  seqMap: ReadonlyMap<string, number>,
  diplomacy: DiplomacyState,
  myFactionId: number,
  canCeasefire: boolean,
  diplomacySeqAtStart: number,
  permSeqAtStart: number = diplomacySeqAtStart
): NotificationItem[] {
  const canAct = myFactionId > 0 && canCeasefire;
  const activeFromIds = new Set<number>();
  const activeIds = new Set<number>();
  if (canAct) {
    for (const p of diplomacy.ceasefire_proposals) {
      if (p.to_faction_id !== myFactionId) continue;
      activeFromIds.add(p.from_faction_id);
      activeIds.add(p.id);
    }
  }
  let changed = false;
  const next = prev.map((n) => {
    if (n.read || n.actionKind !== 'ceasefire_offer') return n;
    const nSeq = seqMap.get(n.id) ?? 0;
    if (!canAct) {
      if (permSeqAtStart >= 0 && nSeq <= permSeqAtStart) {
        changed = true;
        return { ...n, read: true };
      }
    } else if (
      diplomacySeqAtStart >= 0 &&
      nSeq <= diplomacySeqAtStart &&
      n.actionTargetId !== undefined &&
      (n.ceasefireProposalId === undefined
        ? !activeFromIds.has(n.actionTargetId)
        : !activeIds.has(n.ceasefireProposalId))
    ) {
      changed = true;
      return { ...n, read: true };
    }
    return n;
  });
  return changed ? next : prev;
}

/** 無所属化・割譲管理権限喪失・解決済みの未読割譲提案通知を自動既読化する */
export function reconcileCessionItems(
  prev: NotificationItem[],
  seqMap: ReadonlyMap<string, number>,
  diplomacy: DiplomacyState,
  myFactionId: number,
  canManageCession: boolean,
  diplomacySeqAtStart: number,
  permSeqAtStart: number = diplomacySeqAtStart
): NotificationItem[] {
  const canAct = myFactionId > 0 && canManageCession;
  const activeProposalIds = canAct
    ? new Set(
        (diplomacy.cession_proposals ?? [])
          .filter((p) => isIncomingCessionForFaction(p, myFactionId))
          .map((p) => p.id)
      )
    : null;
  let changed = false;
  const next = prev.map((n) => {
    if (n.read || n.actionKind !== 'cession_offer') return n;
    const nSeq = seqMap.get(n.id) ?? 0;
    if (!canAct) {
      if (permSeqAtStart >= 0 && nSeq <= permSeqAtStart) {
        changed = true;
        return { ...n, read: true };
      }
    } else if (
      diplomacySeqAtStart >= 0 &&
      nSeq <= diplomacySeqAtStart &&
      n.actionTargetId !== undefined &&
      !activeProposalIds!.has(n.actionTargetId)
    ) {
      changed = true;
      return { ...n, read: true };
    }
    return n;
  });
  return changed ? next : prev;
}

/** 指定通知ID集合を既読化する際の次状態とサーバー同期計画を計算する */
export function computeReadSyncPlan(
  prev: NotificationItem[],
  idsToRead: ReadonlySet<string>
): {
  next: NotificationItem[];
  changed: boolean;
  syncIds: number[];
  needsRefetch: boolean;
} {
  if (idsToRead.size === 0) {
    return { next: prev, changed: false, syncIds: [], needsRefetch: false };
  }
  let changed = false;
  let needsRefetch = false;
  const syncIds: number[] = [];
  const next = prev.map((n) => {
    if (n.read) return n;
    if (idsToRead.has(n.id)) {
      changed = true;
      if (n.serverId !== undefined) {
        syncIds.push(n.serverId);
      } else if (!n.localOnly) {
        needsRefetch = true;
      }
      return { ...n, read: true };
    }
    return n;
  });
  if (!changed) {
    return { next: prev, changed: false, syncIds: [], needsRefetch: false };
  }
  return {
    next,
    changed: true,
    syncIds,
    needsRefetch,
  };
}

/** WS 経由の `notifications_read` イベントを既存通知配列へ適用する */
export function applyNotificationsReadEvent(
  prev: NotificationItem[],
  ev: { all?: unknown; ids?: unknown; up_to_id?: unknown }
): {
  next: NotificationItem[];
  changed: boolean;
  remainingUnread: number;
  /** 共通IDで照合できず、未紐付けの未読永続化通知が残るため履歴再取得が必要か */
  needsRefetch: boolean;
} {
  if (ev.all === true) {
    const rawUpTo = ev.up_to_id;
    const hasBoundary =
      typeof rawUpTo === 'number' && Number.isInteger(rawUpTo) && rawUpTo >= 0;
    const upToId = hasBoundary ? rawUpTo : null;
    let changed = false;
    let remainingUnread = 0;
    let needsRefetch = false;
    const next = prev.map((n) => {
      if (n.localOnly === true) {
        if (!n.read) remainingUnread += 1;
        return n;
      }
      if (upToId !== null) {
        if (typeof n.serverId === 'number' && n.serverId > 0) {
          if (n.serverId <= upToId) {
            if (!n.read) {
              changed = true;
              return { ...n, read: true };
            }
            return n;
          }
          // 境界より大きい ID は確定後の新着なので未読のまま維持する
          if (!n.read) remainingUnread += 1;
          return n;
        }
        // 共通IDを持たない未紐付け通知は境界を判断できないため残して履歴照合する
        if (!n.read) {
          remainingUnread += 1;
          needsRefetch = true;
        }
        return n;
      }
      if (!n.read) {
        changed = true;
        return { ...n, read: true };
      }
      return n;
    });
    return {
      next: changed ? next : prev,
      changed,
      remainingUnread,
      needsRefetch,
    };
  }
  if (!Array.isArray(ev.ids)) {
    const remainingUnread = prev.reduce((acc, n) => acc + (n.read ? 0 : 1), 0);
    return { next: prev, changed: false, remainingUnread, needsRefetch: false };
  }
  const readIdSet = new Set(
    ev.ids.map((v) => Number(v)).filter((v) => Number.isInteger(v) && v > 0)
  );
  if (readIdSet.size === 0) {
    const remainingUnread = prev.reduce((acc, n) => acc + (n.read ? 0 : 1), 0);
    return { next: prev, changed: false, remainingUnread, needsRefetch: false };
  }
  let changed = false;
  let remainingUnread = 0;
  let hasUnlinkedUnreadPersisted = false;
  const matchedServerIds = new Set<number>();
  const next = prev.map((n) => {
    if (n.serverId !== undefined && readIdSet.has(n.serverId)) {
      matchedServerIds.add(n.serverId);
      if (!n.read) {
        changed = true;
        return { ...n, read: true };
      }
      return n;
    }
    if (!n.read) {
      remainingUnread += 1;
      if (n.localOnly !== true && n.serverId === undefined) {
        hasUnlinkedUnreadPersisted = true;
      }
    }
    return n;
  });
  const hasUnmatchedReadId = matchedServerIds.size < readIdSet.size;
  return {
    next: changed ? next : prev,
    changed,
    remainingUnread,
    needsRefetch: hasUnmatchedReadId && hasUnlinkedUnreadPersisted,
  };
}

/** フェーズ・権限・未処理要対応・通知履歴からヘッダー通知バッジ件数を集計する */
/** 自勢力宛ての未処理ポイント支払い要求を抽出する */
export function incomingPointProposals(
  diplomacy: DiplomacyState,
  factionId: number
): NonNullable<DiplomacyState['point_proposals']> {
  if (factionId <= 0) return [];
  return (diplomacy.point_proposals ?? []).filter((p) => p.from_faction_id === factionId);
}

export function computeNotificationBadgeCount(params: {
  phase: SeasonPhase;
  user: UserProfile | null;
  diplomacy: DiplomacyState;
  notifications: NotificationItem[];
}): {
  canManageJoin: boolean;
  canManageCeasefire: boolean;
  canManageCession: boolean;
  incomingJoinRequestCount: number;
  ceasefireOfferCount: number;
  allianceActionCount: number;
  cessionOfferCount: number;
  unreadJoinAction: number;
  unreadCeasefireAction: number;
  unreadCessionAction: number;
  unreadOther: number;
  badgeCount: number;
} {
  const { phase, user, diplomacy, notifications } = params;
  const isPhaseLocked = phase === 'frozen' || phase === 'preparation';
  const canManageJoin =
    !isPhaseLocked && Boolean(user && user.faction_id > 0 && user.permissions.can_manage_members);
  const canManageCeasefire =
    !isPhaseLocked && Boolean(user && user.faction_id > 0 && user.permissions.can_ceasefire);
  const canManageCession =
    !isPhaseLocked &&
    Boolean(
      user &&
        user.faction_id > 0 &&
        (user.permissions.is_leader || user.permissions.is_vice_leader)
    );
  const incomingJoinRequestCount = canManageJoin
    ? (user?.incoming_join_requests?.length ?? 0)
    : 0;
  const ceasefireOfferCount =
    canManageCeasefire && user
      ? diplomacy.ceasefire_proposals.filter((p) => p.to_faction_id === user.faction_id).length
      : 0;
  const cessionOfferCount =
    canManageCession && user
      ? (diplomacy.cession_proposals ?? []).filter((p) =>
          isIncomingCessionForFaction(p, user.faction_id)
        ).length
      : 0;
  const pointRequestOfferCount =
    canManageCession && user
      ? incomingPointProposals(diplomacy, user.faction_id).length
      : 0;

  const pending = canManageCeasefire && user ? pendingDiplomacy(diplomacy, user.faction_id) : undefined;
  const requests = !isPhaseLocked && user && (user.permissions.is_leader || user.permissions.is_vice_leader)
    ? incomingAllianceRequests(diplomacy, user.faction_id).length : 0;
  const protProposals = !isPhaseLocked && user && (user.permissions.is_leader || user.permissions.is_vice_leader)
    ? incomingProtectorateProposals(diplomacy, user.faction_id).length : 0;
  const allianceActionCount = requests + protProposals + (pending ? pending.invites + pending.campaigns.length : 0);
  let unreadInvites = 0;
  let unreadCampaigns = 0;
  let unreadJoinAction = 0;
  let unreadCeasefireAction = 0;
  let unreadCessionAction = 0;
  let unreadPointRequestAction = 0;
  let unreadOther = 0;
  for (const n of notifications) {
    if (n.read) continue;
    if (n.actionKind === 'join_request') unreadJoinAction++;
    else if (n.actionKind === 'ceasefire_offer') unreadCeasefireAction++;
    else if (n.actionKind === 'cession_offer') unreadCessionAction++;
    else if (n.actionKind === 'point_request') unreadPointRequestAction++;
    // 加盟申請の到着履歴は、未処理一覧と重複して数えない。
    else if (n.kind === 'faction' && n.title === '同盟加盟申請') continue;
    else if (pending && n.kind === 'faction' && n.title === '同盟招待') unreadInvites++;
    // 参戦要請は履歴に残るため、現在実行できる戦役だけを pending から数える。
    else if (pending && n.kind === 'war' && (n.title === '参戦要請' || n.title === '防衛参戦要請')) continue;
    else if (protProposals > 0 && n.kind === 'faction' && (n.title === '保護国化の提案' || n.title === '保護の要請')) continue;
    else if (pending && n.kind === 'ceasefire' && n.title === '一括停戦提案') unreadCampaigns++;
    else unreadOther++;
  }
  const badgeCount =
    (canManageJoin ? Math.max(incomingJoinRequestCount, unreadJoinAction) : 0) +
    (canManageCeasefire ? Math.max(ceasefireOfferCount, unreadCeasefireAction) : 0) +
    (canManageCession ? Math.max(cessionOfferCount, unreadCessionAction) : 0) +
    (canManageCession ? Math.max(pointRequestOfferCount, unreadPointRequestAction) : 0) +
    requests + protProposals + Math.max(pending?.invites ?? 0, unreadInvites) +
    Math.max(pending?.campaigns.length ?? 0, unreadCampaigns) +
    unreadOther;

  return {
    canManageJoin,
    canManageCeasefire,
    canManageCession,
    incomingJoinRequestCount,
    ceasefireOfferCount,
    allianceActionCount,
    cessionOfferCount,
    unreadJoinAction,
    unreadCeasefireAction,
    unreadCessionAction,
    unreadOther,
    badgeCount,
  };
}

export type NotificationCategory = 'all' | 'war' | 'diplomacy' | 'faction' | 'system';

export interface NotificationCategoryTab {
  key: NotificationCategory;
  label: string;
}

export const NOTIFICATION_CATEGORY_TABS: ReadonlyArray<NotificationCategoryTab> = [
  { key: 'all', label: 'すべて' },
  { key: 'war', label: '戦争・侵略' },
  { key: 'diplomacy', label: '外交' },
  { key: 'faction', label: '勢力' },
  { key: 'system', label: 'システム' },
];

// 保存済みの同盟通知も分類できるよう、サーバーの notif_category_case_sql と揃える。
const allianceFactionTitles = new Set([
  '同盟招待', '同盟加盟', '同盟脱退', '同盟除名', '同盟解散', '盟主交代',
  '同盟加盟申請', '同盟加盟申請の結果', '同盟加盟申請の取り下げ',
  '保護国化の提案', '保護の要請', '保護国提案の却下', '保護国提案の取り下げ',
  '保護国関係の成立', '保護国関係の解除',
]);
const allianceWarTitles = new Set(['参戦要請', '防衛参戦要請', '同盟国の防衛', '同盟防衛', '保護国の防衛']);

export function getNotificationCategory(
  { kind, title }: Pick<NotificationItem, 'kind' | 'title'>
): Exclude<NotificationCategory, 'all'> {
  switch (kind) {
    case 'war':
      return allianceWarTitles.has(title) ? 'diplomacy' : 'war';
    case 'ceasefire':
    case 'cession':
    case 'diplomacy':
      return 'diplomacy';
    case 'faction':
      return allianceFactionTitles.has(title) ? 'diplomacy' : 'faction';
    case 'join_request':
      return 'faction';
    case 'info':
    default:
      return 'system';
  }
}

/** 通知配列の並び順を維持したまま、各カテゴリ上限（既定 MAX_NOTIF_PER_CATEGORY）を超える古い通知を除外する */
export function trimNotificationsByCategory(
  items: readonly NotificationItem[],
  maxPerCategory = MAX_NOTIF_PER_CATEGORY
): { kept: NotificationItem[]; dropped: NotificationItem[] } {
  const limit = Math.max(1, Math.floor(maxPerCategory));
  const counts: Record<Exclude<NotificationCategory, 'all'>, number> = {
    war: 0,
    diplomacy: 0,
    faction: 0,
    system: 0,
  };
  const kept: NotificationItem[] = [];
  const dropped: NotificationItem[] = [];
  for (const item of items) {
    const cat = getNotificationCategory(item);
    if (counts[cat] < limit) {
      counts[cat] += 1;
      kept.push(item);
    } else {
      dropped.push(item);
    }
  }
  return { kept, dropped };
}

/** 選択中カテゴリに一致する通知一覧を返す */
export function filterNotificationsByCategory(
  items: readonly NotificationItem[],
  category: NotificationCategory
): NotificationItem[] {
  if (category === 'all') return items.slice();
  return items.filter((item) => getNotificationCategory(item) === category);
}

export interface NotificationCategoryStats {
  total: number;
  unread: number;
}

/** 各カテゴリの通知総数および未読件数を集計する */
export function summarizeNotificationCategories(
  items: readonly NotificationItem[]
): Record<NotificationCategory, NotificationCategoryStats> {
  const summary: Record<NotificationCategory, NotificationCategoryStats> = {
    all: { total: 0, unread: 0 },
    war: { total: 0, unread: 0 },
    diplomacy: { total: 0, unread: 0 },
    faction: { total: 0, unread: 0 },
    system: { total: 0, unread: 0 },
  };
  for (const item of items) {
    const cat = getNotificationCategory(item);
    summary.all.total += 1;
    summary[cat].total += 1;
    if (!item.read) {
      summary.all.unread += 1;
      summary[cat].unread += 1;
    }
  }
  return summary;
}
