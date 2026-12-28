import {
  useCallback,
  useEffect,
  useRef,
  useState,
} from 'preact/hooks';
import { useModalFocusTrap } from '../useModalFocusTrap';
import { formatDisconnectDateTime, formatRelativeDisconnectTime } from '../appHelpers';
import { api } from '../../shared/api';
import {
  FactionSummary,
  OfflineUserInfo,
  OnlineUserInfo,
  PALETTE_HEX,
} from '../../shared/protocol';

export interface OnlineUsersModalProps {
  boardKey?: string;
  currentUserId?: number | null;
  liveCount?: number | null;
  onlineCountWsGenRef?: { current: number };
  liveSignal?: number;
  subscribeLiveSignal?: (listener: () => void) => () => void;
  factionMap?: Map<number, FactionSummary>;
  onHighlightFaction?: (factionId: number) => void;
  onSyncedCount?: (count: number) => void;
  onClose: () => void;
}

export function OnlineUsersModal(props: OnlineUsersModalProps) {
  // 世代をまたぐと一覧・人数・取得中の要求を一緒に破棄する。同世代の再取得では前回値を残す。
  return <BoardOnlineUsers key={props.boardKey} {...props} />;
}

function BoardOnlineUsers({
  currentUserId,
  liveCount,
  onlineCountWsGenRef,
  liveSignal,
  subscribeLiveSignal,
  factionMap,
  onHighlightFaction,
  onSyncedCount,
  onClose,
}: OnlineUsersModalProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);
  const [users, setUsers] = useState<OnlineUserInfo[]>([]);
  const [offlineUsers, setOfflineUsers] = useState<OfflineUserInfo[]>([]);
  const [count, setCount] = useState<number | null>(liveCount ?? null);
  const [offlineCount, setOfflineCount] = useState<number>(0);
  const [nowUnix, setNowUnix] = useState<number>(() => Math.floor(Date.now() / 1000));
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [search, setSearch] = useState('');
  const [debouncedSearch, setDebouncedSearch] = useState('');
  const [onlineLimit, setOnlineLimit] = useState(100);
  const [offlineLimit, setOfflineLimit] = useState(100);
  const [loadedOnce, setLoadedOnce] = useState(false);

  const fetchGenRef = useRef(0);
  const abortRef = useRef<AbortController | null>(null);
  const inFlightRef = useRef(false);
  const pendingSilentRefreshRef = useRef(false);
  const liveCountGenRef = useRef(0);
  const scheduleLiveSilentRefreshRef = useRef<() => void>(() => {});
  const onSyncedCountRef = useRef(onSyncedCount);
  onSyncedCountRef.current = onSyncedCount;
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const fetchOnlineUsers = useCallback(async (opts?: { silent?: boolean }) => {
    const silent = Boolean(opts?.silent);
    if (silent && inFlightRef.current) {
      pendingSilentRefreshRef.current = true;
      return;
    }
    const gen = ++fetchGenRef.current;
    abortRef.current?.abort();
    const controller = new AbortController();
    abortRef.current = controller;
    inFlightRef.current = true;
    pendingSilentRefreshRef.current = false;
    const wsGenAtStart = onlineCountWsGenRef?.current ?? 0;
    const liveCountGenAtStart = liveCountGenRef.current;
    if (!silent) {
      setLoading(true);
      setError(null);
    }
    try {
      const res = await api.getOnlineUsers({ signal: controller.signal });
      if (gen !== fetchGenRef.current) return;
      const nextOfflineUsers = res.offline_users ?? [];
      setUsers(res.users);
      setOfflineUsers(nextOfflineUsers);
      setOfflineCount(res.offline_user_count ?? nextOfflineUsers.length);
      setNowUnix(Math.floor(Date.now() / 1000));
      setError(null);
      setLoadedOnce(true);
      const wsAdvanced =
        (onlineCountWsGenRef ? onlineCountWsGenRef.current !== wsGenAtStart : false) ||
        liveCountGenRef.current !== liveCountGenAtStart;
      if (!wsAdvanced) {
        setCount(res.online_user_count);
        onSyncedCountRef.current?.(res.online_user_count);
      } else {
        // HTTP 開始後に WS 人数が更新されていた場合は旧人数を親へ書き戻さず、再取得を合流させる
        pendingSilentRefreshRef.current = true;
      }
    } catch (err) {
      if (gen !== fetchGenRef.current) return;
      if (err instanceof Error && err.name === 'AbortError') return;
      setError(err instanceof Error ? err.message : 'オンライン一覧の取得に失敗しました');
    } finally {
      if (gen === fetchGenRef.current) {
        inFlightRef.current = false;
        setLoading(false);
        if (abortRef.current === controller) {
          abortRef.current = null;
        }
        if (pendingSilentRefreshRef.current) {
          pendingSilentRefreshRef.current = false;
          scheduleLiveSilentRefreshRef.current();
        }
      }
    }
  }, [onlineCountWsGenRef]);

  useEffect(() => {
    void fetchOnlineUsers();
    return () => {
      fetchGenRef.current += 1;
      abortRef.current?.abort();
      abortRef.current = null;
    };
  }, [fetchOnlineUsers]);

  // 相対切断時刻の表示鮮度を保つため 30 秒ごとに現在時刻を更新する
  useEffect(() => {
    const id = window.setInterval(() => {
      setNowUnix(Math.floor(Date.now() / 1000));
    }, 30_000);
    return () => window.clearInterval(id);
  }, []);

  // WS イベント経由のリアルタイム更新シグナルでジッター＋最小3秒間隔スロットル付きでサイレント再取得する
  const prevLiveSignalRef = useRef(liveSignal);
  const liveRefreshTimerRef = useRef<number | null>(null);
  const lastLiveRefreshAtRef = useRef<number>(0);
  const scheduleLiveSilentRefresh = useCallback(() => {
    if (inFlightRef.current) {
      pendingSilentRefreshRef.current = true;
      return;
    }
    if (liveRefreshTimerRef.current !== null) return;
    const elapsed = Date.now() - lastLiveRefreshAtRef.current;
    const minWait = Math.max(0, 3000 - elapsed);
    const jitterMs = 400 + Math.floor(Math.random() * 1000);
    const delay = Math.max(minWait, jitterMs);
    liveRefreshTimerRef.current = window.setTimeout(() => {
      liveRefreshTimerRef.current = null;
      lastLiveRefreshAtRef.current = Date.now();
      void fetchOnlineUsers({ silent: true });
    }, delay);
  }, [fetchOnlineUsers]);
  scheduleLiveSilentRefreshRef.current = scheduleLiveSilentRefresh;

  useEffect(() => {
    if (prevLiveSignalRef.current === liveSignal) return;
    prevLiveSignalRef.current = liveSignal;
    if (liveSignal === undefined) return;
    scheduleLiveSilentRefresh();
  }, [liveSignal, scheduleLiveSilentRefresh]);

  useEffect(() => {
    if (!subscribeLiveSignal) return;
    return subscribeLiveSignal(scheduleLiveSilentRefresh);
  }, [subscribeLiveSignal, scheduleLiveSilentRefresh]);

  useEffect(() => {
    return () => {
      if (liveRefreshTimerRef.current !== null) {
        window.clearTimeout(liveRefreshTimerRef.current);
        liveRefreshTimerRef.current = null;
      }
    };
  }, []);

  const hasLiveSignal = liveSignal !== undefined || subscribeLiveSignal !== undefined;

  // モーダル表示中に人数が変動した場合は表示人数を同期し、WS シグナル非連動時（管理画面など）は一覧を再取得する
  const prevLiveCountRef = useRef(liveCount);
  useEffect(() => {
    if (prevLiveCountRef.current === liveCount) return;
    prevLiveCountRef.current = liveCount;
    liveCountGenRef.current += 1;
    if (liveCount !== undefined && liveCount !== null) {
      setCount(liveCount);
      if (!hasLiveSignal) {
        void fetchOnlineUsers({ silent: true });
      }
    }
  }, [liveCount, hasLiveSignal, fetchOnlineUsers]);

  // バックグラウンド定期同期（WS連動あり: 30秒、WSなし: 5秒）とタブ可視復帰時の即時再取得
  useEffect(() => {
    const pollMs = hasLiveSignal ? 30_000 : 5_000;
    const pollId = window.setInterval(() => {
      if (!document.hidden) {
        void fetchOnlineUsers({ silent: true });
      }
    }, pollMs);
    const onVisibilityChange = () => {
      if (!document.hidden) {
        setNowUnix(Math.floor(Date.now() / 1000));
        void fetchOnlineUsers({ silent: true });
      }
    };
    document.addEventListener('visibilitychange', onVisibilityChange);
    return () => {
      window.clearInterval(pollId);
      document.removeEventListener('visibilitychange', onVisibilityChange);
    };
  }, [hasLiveSignal, fetchOnlineUsers]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229 || e.ctrlKey || e.metaKey || e.altKey) return;
      if (e.key === 'Escape') {
        onCloseRef.current();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);

  useEffect(() => {
    const timer = setTimeout(() => {
      setDebouncedSearch(search);
      setOnlineLimit(100);
      setOfflineLimit(100);
    }, 200);
    return () => clearTimeout(timer);
  }, [search]);

  const query = debouncedSearch.trim().toLowerCase();
  const matchesQuery = (u: OnlineUserInfo) => {
    if (!query) return true;
    const unameMatch = u.username.toLowerCase().includes(query);
    const liveFac = u.faction_id > 0 ? factionMap?.get(u.faction_id) : undefined;
    const fname = (liveFac?.name ?? u.faction_name ?? '無所属').toLowerCase();
    return unameMatch || fname.includes(query);
  };
  const filteredUsers = users.filter(matchesQuery);
  const filteredOfflineUsers = offlineUsers.filter(matchesQuery);

  const displayCount = count ?? liveCount ?? users.length;
  const noSearchMatch =
    Boolean(query) && filteredUsers.length === 0 && filteredOfflineUsers.length === 0;
  const showOfflineSection =
    !noSearchMatch && (offlineUsers.length > 0 || offlineCount > 0);

  const renderFactionCell = (u: OnlineUserInfo) => {
    const liveFac = u.faction_id > 0 ? factionMap?.get(u.faction_id) : undefined;
    const displayFactionName = liveFac?.name ?? u.faction_name;
    const resolvedColorId = liveFac?.color_id ?? u.faction_color_id;
    const colorHex =
      resolvedColorId !== null &&
      resolvedColorId >= 0 &&
      resolvedColorId < PALETTE_HEX.length
        ? PALETTE_HEX[resolvedColorId]
        : '#94a3b8';

    if (u.faction_id > 0 && displayFactionName) {
      if (onHighlightFaction) {
        return (
          <button
            type="button"
            class="faction-link-btn online-faction-btn"
            title={`${displayFactionName}（選ぶとマップ上の領土をハイライト）`}
            onClick={() => {
              onHighlightFaction(u.faction_id);
              onClose();
            }}
          >
            <span class="color-dot" style={{ background: colorHex }} />
            <span class="faction-link-btn-name">{displayFactionName}</span>
          </button>
        );
      }
      return (
        <span class="online-faction-label" title={displayFactionName}>
          <span class="color-dot" style={{ background: colorHex }} />
          <span class="faction-link-btn-name">{displayFactionName}</span>
        </span>
      );
    }
    return <span style={{ color: 'var(--text-muted)' }}>無所属</span>;
  };

  return (
    <div class="modal-backdrop" onClick={onClose}>
      <div ref={cardRef} class="modal-card" role="dialog" aria-modal="true" aria-labelledby="online-users-modal-title" tabIndex={-1} onClick={(e) => e.stopPropagation()}>
        <div class="modal-header">
          <h2 id="online-users-modal-title">プレイヤー接続状況</h2>
          <button type="button" class="btn btn-sm btn-exit" onClick={onClose}>
            閉じる
          </button>
        </div>

        <div class="ranking-search-row">
          <input
            class="input"
            type="search"
            placeholder="プレイヤー名・勢力名で検索..."
            value={search}
            onInput={(e) => setSearch((e.target as HTMLInputElement).value)}
          />
        </div>

        {error && !loadedOnce ? (
          <div style={{ textAlign: 'center', padding: '18px 8px' }}>
            <p style={{ color: '#fca5a5', marginBottom: '10px', fontSize: '13px' }}>{error}</p>
            <button type="button" class="btn btn-sm btn-primary" onClick={() => void fetchOnlineUsers()}>
              再試行
            </button>
          </div>
        ) : !loadedOnce && loading ? (
          <div style={{ textAlign: 'center', padding: '20px', color: 'var(--text-muted)', fontSize: '13px' }}>
            読み込み中...
          </div>
        ) : (
          <>
            {error && (
              <div style={{ color: '#fca5a5', fontSize: '12px', marginBottom: '8px' }}>
                更新に失敗しました: {error}
              </div>
            )}
            {noSearchMatch ? (
              <div style={{ textAlign: 'center', padding: '18px 8px', color: 'var(--text-muted)', fontSize: '13px' }}>
                一致するプレイヤーが見つかりません。
              </div>
            ) : (
              <>
                <div class="online-section-header">
                  <span>オンライン</span>
                  <span class="online-section-count">{displayCount}人</span>
                </div>
                <div class="table-scroll">
                  <table class="list-table">
                    <thead>
                      <tr>
                        <th>プレイヤー</th>
                        <th>所属勢力</th>
                      </tr>
                    </thead>
                    <tbody>
                      {filteredUsers.slice(0, onlineLimit).map((u) => {
                        const isSelf =
                          currentUserId !== undefined && currentUserId !== null && u.user_id === currentUserId;
                        return (
                          <tr key={u.user_id}>
                            <td>
                              <span class="online-player-cell">
                                <span class="online-users-dot online" />
                                <strong>{u.username}</strong>
                                {isSelf && <span class="online-self-tag">あなた</span>}
                              </span>
                            </td>
                            <td>{renderFactionCell(u)}</td>
                          </tr>
                        );
                      })}
                      {filteredUsers.length === 0 && (
                        <tr>
                          <td colSpan={2} style={{ color: 'var(--text-muted)' }}>
                            {users.length === 0
                              ? '現在ログイン中のプレイヤーはいません。'
                              : '一致するオンラインプレイヤーはいません。'}
                          </td>
                        </tr>
                      )}
                    </tbody>
                  </table>
                </div>
                {filteredUsers.length > onlineLimit && (
                  <div style={{ textAlign: 'center', marginTop: '8px' }}>
                    <button
                      type="button"
                      class="btn btn-sm"
                      onClick={() => setOnlineLimit((n) => n + 100)}
                    >
                      さらに表示（残り {filteredUsers.length - onlineLimit} 人）
                    </button>
                  </div>
                )}

                {showOfflineSection && (
                  <>
                    <div class="online-section-header online-section-header-offline">
                      <span>オフライン</span>
                      <span class="online-section-count">{offlineCount}人</span>
                    </div>
                    <div class="table-scroll">
                      <table class="list-table">
                        <thead>
                          <tr>
                            <th>プレイヤー</th>
                            <th>所属勢力</th>
                            <th class="online-disconnected-time">最終切断</th>
                          </tr>
                        </thead>
                        <tbody>
                          {filteredOfflineUsers.slice(0, offlineLimit).map((u) => {
                            const isSelf =
                              currentUserId !== undefined && currentUserId !== null && u.user_id === currentUserId;
                            return (
                              <tr key={u.user_id} class="online-row-offline">
                                <td>
                                  <span class="online-player-cell">
                                    <span class="online-users-dot offline-idle" />
                                    <strong>{u.username}</strong>
                                    {isSelf && <span class="online-self-tag">あなた</span>}
                                  </span>
                                </td>
                                <td>{renderFactionCell(u)}</td>
                                <td
                                  class="online-disconnected-time"
                                  title={formatDisconnectDateTime(u.last_disconnected_at)}
                                >
                                  {formatRelativeDisconnectTime(u.last_disconnected_at, nowUnix)}
                                </td>
                              </tr>
                            );
                          })}
                          {filteredOfflineUsers.length === 0 && (
                            <tr>
                              <td colSpan={3} style={{ color: 'var(--text-muted)' }}>
                                一致するオフラインプレイヤーはいません。
                              </td>
                            </tr>
                          )}
                        </tbody>
                      </table>
                    </div>
                    {filteredOfflineUsers.length > offlineLimit && (
                      <div style={{ textAlign: 'center', marginTop: '8px' }}>
                        <button
                          type="button"
                          class="btn btn-sm"
                          onClick={() => setOfflineLimit((n) => n + 100)}
                        >
                          さらに表示（残り {filteredOfflineUsers.length - offlineLimit} 人）
                        </button>
                      </div>
                    )}
                    {offlineCount > offlineUsers.length && (
                      <div class="online-offline-truncation-note">
                        直近 {offlineUsers.length} 人を表示中（全 {offlineCount} 人）
                      </div>
                    )}
                  </>
                )}
              </>
            )}
          </>
        )}
      </div>
    </div>
  );
}
