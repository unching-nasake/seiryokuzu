import { clearIfUnauthorized } from './adminSession';
import { useEffect, useRef, useState, type Dispatch, type StateUpdater } from 'preact/hooks';
import { api } from '../../shared/api';
import type { AdminDebugAccount, AdminStatus } from '../../shared/protocol';
import { applyOnlineUserIdsToAccounts, type AdminTab } from './adminConfig';

export interface AdminOnlineSnapshot {
  seq: number;
  onlineCount: number;
  onlineIds: Set<number>;
  receivedAtUnix: number;
  entityGeneration?: string;
}

export function createEmptyOnlineSnapshot(): AdminOnlineSnapshot {
  return { seq: 0, onlineCount: 0, onlineIds: new Set(), receivedAtUnix: 0 };
}

interface LiveStatusOptions {
  activeTab: AdminTab;
  isAuthed: boolean;
  sessionId?: string;
  onlineUsersOpen: boolean;
  debugAccounts: AdminDebugAccount[];
  mountedRef: { current: boolean };
  busyRef: { current: boolean };
  statusGenRef: { current: number };
  statusBoardRef?: { current: string | null };
  latestOnlineSnapshotRef?: { current: AdminOnlineSnapshot };
  matchesSession: (me: AdminStatus) => boolean;
  setStatus: Dispatch<StateUpdater<AdminStatus | null>>;
  setDebugAccounts: Dispatch<StateUpdater<AdminDebugAccount[]>>;
  setOnlineUsersLiveSignal: Dispatch<StateUpdater<number>>;
  setNowUnix: Dispatch<StateUpdater<number>>;
  loadDebugAccounts: () => Promise<void>;
  clearAdminSession: () => void;
}

export function useAdminLiveStatus({
  activeTab,
  isAuthed,
  sessionId,
  onlineUsersOpen,
  debugAccounts,
  mountedRef,
  busyRef,
  statusGenRef,
  statusBoardRef,
  latestOnlineSnapshotRef,
  matchesSession,
  setStatus,
  setDebugAccounts,
  setOnlineUsersLiveSignal,
  setNowUnix,
  loadDebugAccounts,
  clearAdminSession,
}: LiveStatusOptions) {
  const internalOnlineSnapshotRef = useRef<AdminOnlineSnapshot>(createEmptyOnlineSnapshot());
  const onlineSnapshotRef = latestOnlineSnapshotRef ?? internalOnlineSnapshotRef;
  const streamRef = useRef<EventSource | null>(null);
  const [streamGeneration, setStreamGeneration] = useState(0);
  const activeTabRef = useRef<AdminTab>(activeTab);
  activeTabRef.current = activeTab;
  const onlineUsersOpenRef = useRef(onlineUsersOpen);
  onlineUsersOpenRef.current = onlineUsersOpen;
  const lastSseRefreshAtRef = useRef(0);
  const debugAccountsRef = useRef<AdminDebugAccount[]>([]);
  debugAccountsRef.current = debugAccounts;

  // ログイン中は管理者専用 SSE でオンライン人数・各プレイヤーのオンライン状態をリアルタイム同期する
  useEffect(() => {
    if (!isAuthed || typeof EventSource === 'undefined') return;
    let closed = false;
    const es = new EventSource('/api/admin/online/stream');
    streamRef.current = es;

    const handleOnlineUsers = (ev: Event) => {
      if (closed || !mountedRef.current) return;
      try {
        const raw = (ev as MessageEvent<string>).data;
        const parsed = JSON.parse(raw) as {
          logout_id?: string;
          entity_generation?: unknown;
          online_user_count?: unknown;
          online_user_ids?: unknown;
        };
        // EventSource は再接続時に別タブで切り替わった Cookie を使用することがある。
        if (sessionId && parsed.logout_id && sessionId !== parsed.logout_id) {
          handleAuthExpired();
          return;
        }
        const ids = Array.isArray(parsed.online_user_ids)
          ? parsed.online_user_ids.filter((id): id is number => typeof id === 'number')
          : [];
        const count =
          typeof parsed.online_user_count === 'number' ? parsed.online_user_count : ids.length;
        const entityGeneration =
          typeof parsed.entity_generation === 'string' && parsed.entity_generation.length > 0
            ? parsed.entity_generation
            : undefined;
        const onlineSet = new Set<number>(ids);
        const nowSec = Math.floor(Date.now() / 1000);
        onlineSnapshotRef.current = {
          seq: onlineSnapshotRef.current.seq + 1,
          onlineCount: count,
          onlineIds: onlineSet,
          receivedAtUnix: nowSec,
          entityGeneration,
        };

        // 通知の盤面世代が管理一覧と合わない場合は、行単位のオンライン表示・最終接続時刻を更新せず一覧を再同期する
        const currentListGen = statusBoardRef?.current ?? null;
        const generationMismatch =
          entityGeneration !== undefined &&
          currentListGen !== null &&
          entityGeneration !== currentListGen;
        if (generationMismatch) {
          if (!busyRef.current && Date.now() - lastSseRefreshAtRef.current >= 2000) {
            lastSseRefreshAtRef.current = Date.now();
            void loadDebugAccounts();
          }
          return;
        }

        setStatus((prev) =>
          prev && prev.online_user_count !== count ? { ...prev, online_user_count: count } : prev
        );
        if (onlineUsersOpenRef.current) {
          setOnlineUsersLiveSignal((n) => n + 1);
        }
        if (activeTabRef.current === 'players') {
          setNowUnix(nowSec);
        }

        // アカウント一覧のオンライン状態反映と未取得ユーザー検知を1回の走査で完結させる
        const applied = applyOnlineUserIdsToAccounts(debugAccountsRef.current, onlineSet, nowSec);
        if (applied.accounts !== debugAccountsRef.current) {
          debugAccountsRef.current = applied.accounts;
          setDebugAccounts(applied.accounts);
        }
        if (
          applied.hasUnknownOnlineUser &&
          !busyRef.current &&
          Date.now() - lastSseRefreshAtRef.current >= 2000
        ) {
          lastSseRefreshAtRef.current = Date.now();
          void loadDebugAccounts();
        }
      } catch {
        // 不正イベントは無視
      }
    };

    const handleAuthExpired = () => {
      if (closed || !mountedRef.current) return;
      closed = true;
      streamRef.current = null;
      es.close();
      clearAdminSession();
    };

    es.addEventListener('online_users', handleOnlineUsers);
    es.addEventListener('auth_expired', handleAuthExpired);

    return () => {
      if (!closed) es.close();
      closed = true;
      streamRef.current = null;
      es.removeEventListener('online_users', handleOnlineUsers);
      es.removeEventListener('auth_expired', handleAuthExpired);
    };
  }, [isAuthed, sessionId, loadDebugAccounts, clearAdminSession, streamGeneration]);

  // ログイン中は編集中フォームを壊さずに現在フェーズ・Tick などの状態表示のみ 15 秒ごとに軽量同期する
  useEffect(() => {
    if (!isAuthed) return;
    let cancelled = false;
    let pollSeq = 0;
    const timer = window.setInterval(async () => {
      if (cancelled || document.hidden || busyRef.current) return;
      const seq = ++pollSeq;
      const gen = statusGenRef.current;
      const board = statusBoardRef?.current;
      const current = () => !cancelled && seq === pollSeq && gen === statusGenRef.current &&
        board === statusBoardRef?.current;
      const sseSeqBefore = onlineSnapshotRef.current.seq;
      try {
        const me = await api.adminMe();
        if (!current() || busyRef.current || !matchesSession(me)) return;
        const latestSnap = onlineSnapshotRef.current;
        const mergedStatus =
          latestSnap.seq > sseSeqBefore
            ? { ...me, online_user_count: latestSnap.onlineCount }
            : me;
        setStatus(mergedStatus);
        // 503 で停止した接続だけ再作成する。再接続中はブラウザに任せる。
        if (streamRef.current && streamRef.current.readyState === EventSource.CLOSED) {
          setStreamGeneration(value => value + 1);
        }
        // 盤面切替時は親が旧一覧を失効させてから再取得する。
        const boardChanged = statusBoardRef?.current && me.entity_generation &&
          statusBoardRef.current !== me.entity_generation;
        if (activeTabRef.current === 'players' && !boardChanged) {
          void loadDebugAccounts();
        }
      } catch (err) {
        if (current()) clearIfUnauthorized(err, clearAdminSession);
      }
    }, 15_000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [isAuthed, sessionId, loadDebugAccounts, clearAdminSession, matchesSession]);
}
