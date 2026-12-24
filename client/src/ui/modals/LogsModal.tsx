import { useEffect, useRef, useState } from 'preact/hooks';
import { useModalFocusTrap } from '../useModalFocusTrap';
import { tokenizeApText } from '../../shared/apFormat';
import { api } from '../../shared/api';
import {
  CessionSpan,
  FactionSummary,
  PALETTE_HEX,
  PlayerLogCategory,
  PlayerLogEntry,
  PlayerLogScope,
} from '../../shared/protocol';
import {
  countSpansCells,
  extractCoordTokens,
  formatLogDateTime,
  formatLogFullDateTime,
  getLogVisibilityMeta,
  LOG_CATEGORY_BADGE_CLASS,
  LOG_CATEGORY_LABELS,
  LOG_TABS,
  MAX_LIVE_LOGS,
  mergeLiveLogs,
  resolveLogHighlightMeta,
} from './logFormatters';

export interface ExpectedLogViewer {
  userId: number | undefined;
  factionId: number;
  canManageMembers?: boolean;
}

export function matchesLogViewerResponse(
  expected: ExpectedLogViewer,
  res: {
    viewer_user_id?: number | null;
    viewer_faction_id?: number;
    viewer_can_manage_members?: boolean;
  }
): boolean {
  if (expected.userId === undefined) {
    return res.viewer_user_id === undefined || res.viewer_user_id === null;
  }
  if (res.viewer_user_id !== undefined && res.viewer_user_id !== expected.userId) {
    return false;
  }
  if (res.viewer_faction_id !== undefined && res.viewer_faction_id !== expected.factionId) {
    return false;
  }
  if (
    expected.canManageMembers !== undefined &&
    res.viewer_can_manage_members !== undefined &&
    res.viewer_can_manage_members !== expected.canManageMembers
  ) {
    return false;
  }
  return true;
}

export interface LogsModalProps {
  factions: FactionSummary[];
  currentUserId?: number;
  currentFactionId?: number;
  currentCanManageMembers?: boolean;
  subscribeLiveSignal?: (listener: () => void) => () => void;
  resetSignal?: number;
  onJumpToCoord?: (x: number, y: number) => void;
  onHighlightCells?: (cells: Array<[number, number]>, label: string) => void;
  onHighlightSpans?: (spans: CessionSpan[], label: string) => void;
  onFocusFaction?: (factionId: number) => void;
  onClose: () => void;
}

/** ブラウザ上でテキストが選択中かどうかを返す */
function hasSelectedText(): boolean {
  return Boolean(window.getSelection()?.toString());
}

function renderApTokens(text: string, keyPrefix: string) {
  const apTokens = tokenizeApText(text);
  if (apTokens.length === 0) return text;
  if (apTokens.length === 1 && apTokens[0].kind === 'text') {
    return apTokens[0].text;
  }
  return apTokens.map((tok, i) =>
    tok.kind === 'ap' ? (
      <span key={`${keyPrefix}-ap-${i}`} title={tok.raw}>
        {tok.text}
      </span>
    ) : (
      tok.text
    )
  );
}

function renderCoordLinks(
  summary: string,
  onJumpToCoord?: (x: number, y: number) => void
) {
  if (!onJumpToCoord) return renderApTokens(summary, 'plain');
  const tokens = extractCoordTokens(summary);
  if (tokens.length === 0) return renderApTokens(summary, 'plain');
  return tokens.map((tok, i) => {
    if (tok.kind === 'text') return renderApTokens(tok.text, `txt-${i}`);
    return (
      <button
        key={`${tok.index}-${tok.x}-${tok.y}`}
        type="button"
        class="log-coord-link"
        title={`(${tok.x}, ${tok.y}) へマップ移動`}
        onClick={() => {
          if (hasSelectedText()) return;
          onJumpToCoord(tok.x, tok.y);
        }}
      >
        {tok.text}
      </button>
    );
  });
}

function renderLogSummary(
  log: PlayerLogEntry,
  onJumpToCoord?: (x: number, y: number) => void,
  onHighlightCells?: (cells: Array<[number, number]>, label: string) => void,
  onHighlightSpans?: (spans: CessionSpan[], label: string) => void
) {
  let areaAction: { cellCount: number; onClick: (label: string) => void } | null = null;
  if (log.highlight_spans && log.highlight_spans.length > 0 && onHighlightSpans) {
    const spans = log.highlight_spans;
    areaAction = {
      cellCount: countSpansCells(spans),
      onClick: (label) => onHighlightSpans(spans, label),
    };
  } else if (log.highlight_cells && log.highlight_cells.length > 0 && onHighlightCells) {
    const cells = log.highlight_cells;
    areaAction = {
      cellCount: cells.length,
      onClick: (label) => onHighlightCells(cells, label),
    };
  }
  if (areaAction) {
    const meta = resolveLogHighlightMeta(log, areaAction.cellCount);
    return (
      <>
        <button
          type="button"
          class="log-coord-link log-area-link"
          title={meta.title}
          onClick={() => areaAction.onClick(meta.areaLabel)}
        >
          {meta.buttonLabel}
        </button>{' '}
        {renderCoordLinks(log.summary, onJumpToCoord)}
      </>
    );
  }
  return renderCoordLinks(log.summary, onJumpToCoord);
}

export function LogsModal({
  factions,
  currentUserId,
  currentFactionId,
  currentCanManageMembers,
  subscribeLiveSignal,
  resetSignal = 0,
  onJumpToCoord,
  onHighlightCells,
  onHighlightSpans,
  onFocusFaction,
  onClose,
}: LogsModalProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);
  const [category, setCategory] = useState<Exclude<PlayerLogCategory, 'ap'>>('all');
  const [scope, setScope] = useState<PlayerLogScope>('all');
  const [filterFactionId, setFilterFactionId] = useState<number>(0);
  const [searchInput, setSearchInput] = useState('');
  const [searchQuery, setSearchQuery] = useState('');
  const [logs, setLogs] = useState<PlayerLogEntry[]>([]);
  const [hasMore, setHasMore] = useState(false);
  const [nextBeforeId, setNextBeforeId] = useState<number | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [loadMoreError, setLoadMoreError] = useState<string | null>(null);
  const [pendingUpdates, setPendingUpdates] = useState(false);
  const [newLogIds, setNewLogIds] = useState<number[]>([]);

  // フィルタ切替・追加読込・差分取得の競合を防ぐ世代番号と最新状態 Ref
  const fetchGenRef = useRef(0);
  // WS・定期同期の両方から、再描画前でも同一の陽性結果を参照する。
  const confirmedRef = useRef<{ gen: number; latestId: number | null } | null>(null);
  const logsRef = useRef<PlayerLogEntry[]>(logs);
  logsRef.current = logs;
  const latestLogIdRef = useRef<number | null>(null);
  latestLogIdRef.current = logs.length > 0 ? logs[0].id : null;
  const filterRef = useRef({ category, scope, filterFactionId, searchQuery });
  filterRef.current = { category, scope, filterFactionId, searchQuery };
  const viewerRef = useRef({ currentUserId, currentFactionId, currentCanManageMembers });
  viewerRef.current = { currentUserId, currentFactionId, currentCanManageMembers };
  const loadingRef = useRef(loading);
  loadingRef.current = loading;
  const loadingMoreRef = useRef(false);
  const loadingMoreGenRef = useRef(0);
  const incrementalInFlightRef = useRef(false);
  const deferredIncrementalCheckRef = useRef(false);
  const tableWrapRef = useRef<HTMLDivElement | null>(null);
  const backdropMouseDownRef = useRef(false);
  const liveDebounceRef = useRef<number | null>(null);
  const prevResetSignalRef = useRef(resetSignal);
  const flashTimersRef = useRef<Set<number>>(new Set());

  const factionMap = new Map(factions.map((f) => [f.id, f]));
  const hasFaction = (currentFactionId ?? 0) > 0;
  const isLoggedIn = currentUserId !== undefined;
  const newLogIdSet = new Set(newLogIds);
  const hasActiveFilter =
    category !== 'all' || scope !== 'all' || filterFactionId > 0 || searchQuery.length > 0;

  useEffect(() => {
    const timer = window.setTimeout(() => {
      setSearchQuery(searchInput.trim());
    }, 250);
    return () => window.clearTimeout(timer);
  }, [searchInput]);

  useEffect(() => {
    if (scope === 'mine' && !isLoggedIn) setScope('all');
    if (scope === 'faction' && !hasFaction) setScope('all');
  }, [scope, isLoggedIn, hasFaction]);

  // 選択中の勢力が管理者削除等で消えた場合は「すべての勢力」へ戻す
  useEffect(() => {
    if (filterFactionId > 0 && !factions.some((f) => f.id === filterFactionId)) {
      setFilterFactionId(0);
    }
  }, [factions, filterFactionId]);

  const snapshotExpectedViewer = (): ExpectedLogViewer => {
    const {
      currentUserId: uid,
      currentFactionId: fid,
      currentCanManageMembers: canManage,
    } = viewerRef.current;
    return {
      userId: uid,
      factionId: uid !== undefined ? (fid ?? 0) : 0,
      ...(uid !== undefined && canManage !== undefined ? { canManageMembers: canManage } : {}),
    };
  };

  const isViewerUnchanged = (expected: ExpectedLogViewer): boolean => {
    const cur = snapshotExpectedViewer();
    return (
      cur.userId === expected.userId &&
      cur.factionId === expected.factionId &&
      cur.canManageMembers === expected.canManageMembers
    );
  };

  const fetchLogs = async (
    beforeId: number | null = null,
    silent = false,
    retryDepth = 0,
    retryOnViewerMismatch = true
  ) => {
    if (beforeId !== null && retryDepth === 0 && loadingMoreRef.current) return;
    const gen = beforeId === null ? ++fetchGenRef.current : fetchGenRef.current;
    const loadMoreGen = ++loadingMoreGenRef.current;
    const expectedTailId =
      beforeId !== null ? (logsRef.current[logsRef.current.length - 1]?.id ?? beforeId) : null;
    const { category: cat, scope: sc, filterFactionId: ffid, searchQuery: sq } = filterRef.current;
    const expectedViewer = snapshotExpectedViewer();
    const omitCredentials = expectedViewer.userId === undefined;
    if (beforeId === null) {
      loadingMoreRef.current = false;
      deferredIncrementalCheckRef.current = false;
      setLoadingMore(false);
      if (!silent) {
        setLoading(true);
        setError(null);
        setLoadMoreError(null);
      }
      setPendingUpdates(false);
    } else {
      loadingMoreRef.current = true;
      setLoadingMore(true);
      setLoadMoreError(null);
    }
    let retried = false;
    try {
      const res = await api.getPlayerLogs(cat, 100, {
        before_id: beforeId,
        scope: sc,
        faction_id: sc === 'all' && ffid > 0 ? ffid : null,
        q: sq || undefined,
        omitCredentials,
      });
      if (gen !== fetchGenRef.current || !isViewerUnchanged(expectedViewer)) return;
      if (!matchesLogViewerResponse(expectedViewer, res)) {
        logsRef.current = [];
        latestLogIdRef.current = null;
        setLogs([]);
        setHasMore(false);
        setNextBeforeId(null);
        if (retryOnViewerMismatch) {
          retried = true;
          await fetchLogs(null, false, 0, false);
        } else if (!silent) {
          setError('閲覧セッションが一致しないため行動ログを再同期できませんでした');
        }
        return;
      }
      if (beforeId === null) {
        logsRef.current = res.logs;
        latestLogIdRef.current = res.logs[0]?.id ?? null;
        setLogs(res.logs);
        setHasMore(Boolean(res.has_more));
        setNextBeforeId(res.next_before_id ?? null);
      } else {
        if (loadMoreGen !== loadingMoreGenRef.current) return;
        const currentTailId = logsRef.current[logsRef.current.length - 1]?.id ?? null;
        if (currentTailId !== null && currentTailId !== expectedTailId) {
          // 並行する新着反映で末尾が切り詰められたため古いカーソル応答を破棄し、新しい末尾から取得し直す
          if (retryDepth < 2) {
            retried = true;
            await fetchLogs(currentTailId, silent, retryDepth + 1, retryOnViewerMismatch);
            return;
          }
          setHasMore(true);
          setNextBeforeId(currentTailId);
          return;
        }
        const prev = logsRef.current;
        const seen = new Set(prev.map((item) => item.id));
        const appended = res.logs.filter((item) => !seen.has(item.id));
        const next = [...prev, ...appended];
        logsRef.current = next;
        latestLogIdRef.current = next[0]?.id ?? null;
        setLogs(next);
        setHasMore(Boolean(res.has_more));
        setNextBeforeId(res.next_before_id ?? null);
      }
    } catch (err) {
      if (gen !== fetchGenRef.current) return;
      if (beforeId !== null && loadMoreGen !== loadingMoreGenRef.current) return;
      const msg = err instanceof Error ? err.message : '行動ログの取得に失敗しました';
      if (beforeId === null) {
        if (!silent) {
          logsRef.current = [];
          latestLogIdRef.current = null;
          setLogs([]);
          setHasMore(false);
          setNextBeforeId(null);
          setError(msg);
        }
      } else {
        setLoadMoreError(msg);
      }
    } finally {
      if (!retried && gen === fetchGenRef.current) {
        if (beforeId === null) {
          if (!silent) {
            setLoading(false);
          }
        } else if (loadMoreGen === loadingMoreGenRef.current) {
          loadingMoreRef.current = false;
          setLoadingMore(false);
          if (deferredIncrementalCheckRef.current) {
            deferredIncrementalCheckRef.current = false;
            void fetchIncremental(false);
          }
        }
      }
    }
  };

  const isReadingPaused = () => {
    const sel = window.getSelection?.();
    const hasSelectionInTable = Boolean(
      sel &&
        !sel.isCollapsed &&
        sel.toString().length > 0 &&
        tableWrapRef.current &&
        ((sel.anchorNode && tableWrapRef.current.contains(sel.anchorNode)) ||
          (sel.focusNode && tableWrapRef.current.contains(sel.focusNode)))
    );
    return Boolean((tableWrapRef.current && tableWrapRef.current.scrollTop > 24) || hasSelectionInTable);
  };

  const fetchIncremental = async (force = false) => {
    if (incrementalInFlightRef.current) return;
    if (!force && loadingMoreRef.current) {
      // 過去ログ追加取得中は新着ありと決めつけず、完了後に現行の閲覧者・絞り込み・最新IDで確認する
      deferredIncrementalCheckRef.current = true;
      return;
    }
    // 下へスクロールして過去ログを閲覧中、またはログ内テキストを選択中の場合は、
    // 新着の存在だけを軽量に確認し、一覧への反映とスクロール位置の変更は保留する
    const paused = !force && isReadingPaused();
    const latestId = latestLogIdRef.current;
    const gen = fetchGenRef.current;
    const { category: cat, scope: sc, filterFactionId: ffid, searchQuery: sq } = filterRef.current;
    const expectedViewer = snapshotExpectedViewer();
    const omitCredentials = expectedViewer.userId === undefined;
    if (paused) {
      const confirmed = confirmedRef.current;
      if (confirmed?.gen === gen && confirmed.latestId === latestId) return;
      incrementalInFlightRef.current = true;
      try {
        const res = await api.getPlayerLogs(cat, 1, {
          ...(latestId !== null ? { after_id: latestId } : {}),
          scope: sc,
          faction_id: sc === 'all' && ffid > 0 ? ffid : null,
          q: sq || undefined,
          omitCredentials,
        });
        if (gen !== fetchGenRef.current || !isViewerUnchanged(expectedViewer)) return;
        if (!matchesLogViewerResponse(expectedViewer, res)) {
          logsRef.current = [];
          latestLogIdRef.current = null;
          setLogs([]);
          setHasMore(false);
          setNextBeforeId(null);
          await fetchLogs(null, false, 0, false);
          return;
        }
        if (res.logs.length > 0 || res.has_more) {
          confirmedRef.current = { gen, latestId };
          setPendingUpdates(true);
        }
      } catch {
        // 一時失敗時は既存表示を維持し、誤って新着バナーを出さない
      } finally {
        incrementalInFlightRef.current = false;
      }
      return;
    }
    const resuming = confirmedRef.current?.gen === gen && confirmedRef.current.latestId === latestId;
    if (latestId === null && !resuming) {
      incrementalInFlightRef.current = true;
      try {
        await fetchLogs(null, true);
      } finally {
        incrementalInFlightRef.current = false;
      }
      return;
    }
    incrementalInFlightRef.current = true;
    try {
      const incoming: PlayerLogEntry[] = [];
      let before: number | undefined;
      for (;;) {
        const res = await api.getPlayerLogs(cat, 100, {
          ...(latestId !== null ? { after_id: latestId } : {}),
          ...(before !== undefined ? { before_id: before } : {}),
          scope: sc,
          faction_id: sc === 'all' && ffid > 0 ? ffid : null,
          q: sq || undefined,
          omitCredentials,
        });
        if (gen !== fetchGenRef.current || !isViewerUnchanged(expectedViewer)) return;
        if (!matchesLogViewerResponse(expectedViewer, res)) {
          logsRef.current = [];
          latestLogIdRef.current = null;
          setLogs([]);
          setHasMore(false);
          setNextBeforeId(null);
          await fetchLogs(null, false, 0, false);
          return;
        }
        incoming.push(...res.logs);
        if (!force && isReadingPaused()) {
          if (incoming.length > 0 || res.has_more) {
            confirmedRef.current = { gen, latestId };
            setPendingUpdates(true);
          }
          return;
        }
        if (!res.has_more) break;
        // 再開時だけ、先頭取得の重複を避けて表示上限まで降順で埋める。
        const cursor = res.next_before_id;
        if (!resuming || !cursor || (before !== undefined && cursor >= before)) {
          await fetchLogs(null, true);
          return;
        }
        if (incoming.length >= MAX_LIVE_LOGS) {
          setHasMore(true);
          setNextBeforeId(incoming[MAX_LIVE_LOGS - 1].id);
          break;
        }
        before = cursor;
      }
      confirmedRef.current = null;
      setPendingUpdates(false);
      if (incoming.length === 0) return;

      const incomingIds = incoming.map((item) => item.id);
      const { nextLogs, prependedCount, trimmedTailId } = mergeLiveLogs(logsRef.current, incoming);
      if (prependedCount > 0) {
        logsRef.current = nextLogs;
        latestLogIdRef.current = nextLogs[0]?.id ?? null;
        setLogs(nextLogs);
      }
      if (trimmedTailId !== null) {
        setHasMore(true);
        setNextBeforeId(trimmedTailId);
      }
      setNewLogIds((prev) => Array.from(new Set([...prev, ...incomingIds])));
      const timerId = window.setTimeout(() => {
        flashTimersRef.current.delete(timerId);
        const dropSet = new Set(incomingIds);
        setNewLogIds((prev) => prev.filter((id) => !dropSet.has(id)));
      }, 2500);
      flashTimersRef.current.add(timerId);
    } catch {
      // 差分更新の一時失敗は既存一覧を保持し、次回シグナルまたは定期同期で再同期する
    } finally {
      incrementalInFlightRef.current = false;
    }
  };

  useEffect(() => {
    if (liveDebounceRef.current !== null) {
      window.clearTimeout(liveDebounceRef.current);
      liveDebounceRef.current = null;
    }
    setPendingUpdates(false);
    setNewLogIds([]);
    void fetchLogs(null);
  }, [category, scope, filterFactionId, searchQuery, currentUserId, currentFactionId, currentCanManageMembers]);

  const scheduleLiveIncrementalRef = useRef<() => void>(() => {});
  scheduleLiveIncrementalRef.current = () => {
    if (liveDebounceRef.current !== null) {
      window.clearTimeout(liveDebounceRef.current);
    }
    liveDebounceRef.current = window.setTimeout(() => {
      liveDebounceRef.current = null;
      if (!loadingRef.current) {
        void fetchIncremental(false);
      }
    }, 400);
  };

  // WebSocket からの更新シグナルに応じたリアルタイム差分取得（Ref 購読経路）
  useEffect(() => {
    if (!subscribeLiveSignal) return;
    return subscribeLiveSignal(() => {
      scheduleLiveIncrementalRef.current();
    });
  }, [subscribeLiveSignal]);

  // マップ再生成・シーズンリセット時は先頭から再取得
  useEffect(() => {
    if (resetSignal === prevResetSignalRef.current) return;
    prevResetSignalRef.current = resetSignal;
    setNewLogIds([]);
    void fetchLogs(null);
  }, [resetSignal]);

  // 常時 LIVE モードの定期フォールバック同期間隔（15秒）
  useEffect(() => {
    const id = window.setInterval(() => {
      if (!document.hidden && !loadingRef.current) {
        void fetchIncremental(false);
      }
    }, 15000);
    return () => window.clearInterval(id);
  }, []);

  useEffect(() => {
    return () => {
      fetchGenRef.current++;
      if (liveDebounceRef.current !== null) {
        window.clearTimeout(liveDebounceRef.current);
      }
      for (const t of flashTimersRef.current) {
        window.clearTimeout(t);
      }
      flashTimersRef.current.clear();
    };
  }, []);

  const handleResetFilters = () => {
    setCategory('all');
    setScope('all');
    setFilterFactionId(0);
    setSearchInput('');
    setSearchQuery('');
  };

  return (
    <div
      class="modal-backdrop"
      onMouseDown={(e) => {
        backdropMouseDownRef.current = e.target === e.currentTarget;
      }}
      onClick={(e) => {
        if (backdropMouseDownRef.current && e.target === e.currentTarget) {
          onClose();
        }
        backdropMouseDownRef.current = false;
      }}
    >
      <div
        ref={cardRef}
        class="modal-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="logs-modal-title"
        tabIndex={-1}
        style={{ maxWidth: '880px' }}
        onClick={(e) => e.stopPropagation()}
      >
        <div class="modal-header">
          <h2 id="logs-modal-title">ログ</h2>
          <button class="btn btn-sm btn-exit" onClick={onClose}>
            閉じる
          </button>
        </div>

        <div style={{ display: 'flex', flexWrap: 'wrap', gap: '6px', marginBottom: '10px' }}>
          {LOG_TABS.map((tab) => (
            <button
              key={tab.key}
              class={`btn btn-sm ${category === tab.key ? 'btn-primary' : ''}`}
              onClick={() => setCategory(tab.key)}
            >
              {tab.label}
            </button>
          ))}
        </div>

        <div class="logs-filter-bar">
          <div class="logs-scope-group">
            <button
              type="button"
              class={`btn btn-sm ${scope === 'all' ? 'btn-primary' : ''}`}
              onClick={() => setScope('all')}
            >
              全体
            </button>
            <button
              type="button"
              class={`btn btn-sm ${scope === 'faction' ? 'btn-primary' : ''}`}
              disabled={!hasFaction}
              title={hasFaction ? '自勢力が関わる行動ログのみ表示' : '勢力未所属のため利用できません'}
              onClick={() => setScope('faction')}
            >
              自勢力のみ
            </button>
            <button
              type="button"
              class={`btn btn-sm ${scope === 'mine' ? 'btn-primary' : ''}`}
              disabled={!isLoggedIn}
              title={isLoggedIn ? '自分の行動ログのみ表示' : 'ログインすると利用できます'}
              onClick={() => setScope('mine')}
            >
              自分のみ
            </button>
          </div>

          {scope === 'all' && (
            <select
              class="input logs-faction-select"
              aria-label="勢力で絞り込み"
              value={String(filterFactionId)}
              onChange={(e) => setFilterFactionId(Number((e.target as HTMLSelectElement).value) || 0)}
            >
              <option value="0">すべての勢力</option>
              {factions.map((f) => (
                <option key={f.id} value={String(f.id)}>
                  {f.name}
                </option>
              ))}
            </select>
          )}

          <div class="logs-search-wrap">
            <input
              type="search"
              class="input logs-search-input"
              maxLength={64}
              placeholder="プレイヤー名・内容で検索..."
              value={searchInput}
              onInput={(e) => setSearchInput((e.target as HTMLInputElement).value)}
            />
            {searchInput && (
              <button
                type="button"
                class="btn btn-sm"
                onClick={() => {
                  setSearchInput('');
                  setSearchQuery('');
                }}
              >
                クリア
              </button>
            )}
          </div>
        </div>

        <div class="logs-status-bar">
          <span>
            {loading
              ? '読み込み中...'
              : `${logs.length}件表示中${hasMore ? '（さらに過去のログあり）' : ''}`}
          </span>
          {hasActiveFilter && (
            <div class="logs-status-actions">
              <button type="button" class="btn btn-sm" onClick={handleResetFilters}>
                条件リセット
              </button>
            </div>
          )}
        </div>

        {pendingUpdates && (
          <div class="logs-pending-banner">
            <span>新しい行動ログがあります</span>
            <button
              type="button"
              class="btn btn-sm btn-primary"
              onClick={() => {
                tableWrapRef.current?.scrollTo?.({ top: 0, behavior: 'smooth' });
                void fetchIncremental(true);
              }}
            >
              最新を読み込む
            </button>
          </div>
        )}

        <div
          ref={tableWrapRef}
          class="logs-table-wrap"
          onScroll={() => {
            if (
              tableWrapRef.current &&
              tableWrapRef.current.scrollTop <= 24 &&
              pendingUpdates
            ) {
              void fetchIncremental(true);
            }
          }}
        >
          {loading ? (
            <div style={{ padding: '16px', fontSize: '12px', color: 'var(--text-muted)' }}>
              読み込み中...
            </div>
          ) : error && logs.length === 0 ? (
            <div style={{ padding: '16px', fontSize: '12px', color: '#fca5a5', display: 'flex', alignItems: 'center', gap: '10px', flexWrap: 'wrap' }}>
              <span>行動ログの取得に失敗しました: {error}</span>
              <button class="btn btn-sm" onClick={() => void fetchLogs(null)}>
                再試行
              </button>
            </div>
          ) : logs.length === 0 ? (
            <div style={{ padding: '16px', fontSize: '12px', color: 'var(--text-muted)' }}>
              該当する行動ログはまだありません。
            </div>
          ) : (
            <div class="table-scroll">
            <table class="list-table">
              <thead>
                <tr>
                  <th>日時</th>
                  <th>種別</th>
                  <th>勢力</th>
                  <th>プレイヤー</th>
                  <th>行動内容</th>
                </tr>
              </thead>
              <tbody>
                {logs.map((log) => {
                  const liveFac = log.faction_id > 0 ? factionMap.get(log.faction_id) : undefined;
                  const factionName =
                    liveFac?.name ??
                    log.faction_name ??
                    (log.faction_id > 0 ? `勢力#${log.faction_id}` : undefined);
                  const factionColorId = liveFac?.color_id ?? log.faction_color_id;
                  const factionDotBg =
                    factionColorId !== undefined
                      ? (PALETTE_HEX[factionColorId] ?? '#94a3b8')
                      : '#94a3b8';
                  const timeStr = formatLogDateTime(log.created_at);
                  const fullTimeStr = formatLogFullDateTime(log.created_at);
                  const isMe = currentUserId !== undefined && log.user_id === currentUserId;
                  const isNew = newLogIdSet.has(log.id);
                  const badgeCls = LOG_CATEGORY_BADGE_CLASS[log.category] ?? 'badge-art';
                  const visibilityMeta = getLogVisibilityMeta(log.visibility);
                  return (
                    <tr
                      key={log.id}
                      class={isNew ? 'log-row-new' : undefined}
                      style={isMe ? { background: 'rgba(16, 185, 129, 0.08)' } : undefined}
                    >
                      <td
                        title={fullTimeStr}
                        style={{ fontSize: '11px', color: 'var(--text-muted)', whiteSpace: 'nowrap' }}
                      >
                        {timeStr}
                      </td>
                      <td style={{ whiteSpace: 'nowrap' }}>
                        <span class={`mini-badge ${badgeCls}`}>
                          {LOG_CATEGORY_LABELS[log.category] ?? log.category}
                        </span>
                        {visibilityMeta && (
                          <span
                            class="mini-badge badge-log-private"
                            title={visibilityMeta.title}
                          >
                            {visibilityMeta.label}
                          </span>
                        )}
                      </td>
                      <td style={{ whiteSpace: 'nowrap' }}>
                        {factionName ? (
                          liveFac && onFocusFaction ? (
                            <button
                              type="button"
                              class="log-faction-btn"
                              title={`「${factionName}」の領土へマップ移動`}
                              onClick={() => {
                                if (hasSelectedText()) return;
                                onFocusFaction(liveFac.id);
                              }}
                            >
                              <span
                                class="color-dot"
                                style={{ background: factionDotBg }}
                              />
                              <span class="log-faction-name">{factionName}</span>
                            </button>
                          ) : (
                            <span
                              class={`log-faction-label${!liveFac ? ' is-inactive' : ''}`}
                              title={!liveFac ? `${factionName}（滅亡・解散済み）` : factionName}
                            >
                              <span
                                class="color-dot"
                                style={{ background: factionDotBg }}
                              />
                              <span class="log-faction-name">{factionName}</span>
                            </span>
                          )
                        ) : (
                          <span class="log-faction-none">—</span>
                        )}
                      </td>
                      <td style={{ whiteSpace: 'nowrap' }}>
                        <strong>{log.username}</strong>
                      </td>
                      <td style={{ fontSize: '12px' }}>
                        {renderLogSummary(log, onJumpToCoord, onHighlightCells, onHighlightSpans)}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
            {loadMoreError && (
              <div class="logs-load-more-error">
                <span>追加読込に失敗しました: {loadMoreError}</span>
                {nextBeforeId !== null && (
                  <button
                    type="button"
                    class="btn btn-sm"
                    disabled={loadingMore}
                    onClick={() => void fetchLogs(nextBeforeId)}
                  >
                    再試行
                  </button>
                )}
              </div>
            )}
            {hasMore && nextBeforeId !== null && (
              <div class="logs-load-more-row">
                <button
                  type="button"
                  class="btn btn-sm"
                  disabled={loadingMore}
                  onClick={() => void fetchLogs(nextBeforeId)}
                >
                  {loadingMore ? '読み込み中...' : 'さらに読み込む'}
                </button>
              </div>
            )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
