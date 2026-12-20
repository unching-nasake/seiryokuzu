import { clearIfUnauthorized } from './adminSession';
import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
import { api } from '../../shared/api';
import {
  copyTextToClipboard,
  downloadTextFile,
  formatAuditSeason,
  formatLogsAsCsv,
  formatLogsAsText,
} from '../../shared/logExport';
import {
  AdminLogEntry,
  AdminLogVisibility,
  FactionSummary,
  LOG_VISIBILITY_ADMIN_ONLY,
  MAX_FACTION_ID,
  PALETTE_HEX,
  PlayerLogCategory,
} from '../../shared/protocol';
import {
  ADMIN_LOG_BADGE_CLASS,
  ADMIN_LOG_CATEGORY_LABELS,
  ADMIN_LOG_TABS,
  formatAdminLogDateTime,
  getLogVisibilityMeta,
} from './adminConfig';

export interface AuditLogFilterState {
  category: PlayerLogCategory;
  visibility: AdminLogVisibility;
  factionId: number;
  auditSeasonId: number | null;
  currentSeasonId: number;
  searchQuery: string;
}

/** 画面条件と取得済み結果の条件・シーズンを厳密に比較するためのキーを生成する */
export function buildAuditFilterKey(filter: AuditLogFilterState): string {
  const resolvedSeason = filter.auditSeasonId === null ? filter.currentSeasonId : filter.auditSeasonId;
  return JSON.stringify([
    filter.category,
    filter.visibility,
    filter.factionId > 0 ? filter.factionId : 0,
    resolvedSeason,
    filter.searchQuery.trim(),
  ]);
}

/** 取得済みログが現在の画面条件・検索確定状態と一致し、出力・追加取得に安全に使えるかを判定する */
export function isAuditResultConsistent(params: {
  currentFilterKey: string;
  loadedFilterKey: string | null;
  searchInput: string;
  searchQuery: string;
  loading: boolean;
  error: string | null;
}): boolean {
  if (params.loading || params.error !== null) return false;
  if (params.searchInput.trim() !== params.searchQuery.trim()) return false;
  return params.loadedFilterKey !== null && params.loadedFilterKey === params.currentFilterKey;
}

export interface AdminAuditLogsTabProps {
  clearAdminSession: () => void;
  seasonId: number;
  factions: FactionSummary[];
  onRefreshFactions?: () => void;
  category: PlayerLogCategory;
  visibility: AdminLogVisibility;
  factionId: number;
  auditSeasonId: number | null;
  availableSeasons: number[];
  searchInput: string;
  searchQuery: string;
  onChangeCategory: (category: PlayerLogCategory) => void;
  onChangeVisibility: (visibility: AdminLogVisibility) => void;
  onChangeFactionId: (factionId: number) => void;
  onChangeAuditSeasonId: (seasonId: number | null) => void;
  onChangeAvailableSeasons: (seasons: number[]) => void;
  onChangeSearchInput: (value: string) => void;
  onChangeSearchQuery: (value: string) => void;
}

export function AdminAuditLogsTab({
  clearAdminSession,
  seasonId,
  factions,
  onRefreshFactions,
  category: auditCategory,
  visibility: auditVisibility,
  factionId: auditFactionId,
  auditSeasonId,
  availableSeasons: auditAvailableSeasons,
  searchInput: auditSearchInput,
  searchQuery: auditSearchQuery,
  onChangeCategory: setAuditCategory,
  onChangeVisibility: setAuditVisibility,
  onChangeFactionId: setAuditFactionId,
  onChangeAuditSeasonId: setAuditSeasonId,
  onChangeAvailableSeasons,
  onChangeSearchInput: setAuditSearchInput,
  onChangeSearchQuery: setAuditSearchQuery,
}: AdminAuditLogsTabProps) {
  const [seasonNumbers, setSeasonNumbers] = useState<Record<number, number>>({});
  const [auditLogs, setAuditLogs] = useState<AdminLogEntry[]>([]);
  const [loadedFilterKey, setLoadedFilterKey] = useState<string | null>(null);
  const [auditHasMore, setAuditHasMore] = useState(false);
  const [auditNextBeforeId, setAuditNextBeforeId] = useState<number | null>(null);
  const [auditLoading, setAuditLoading] = useState(false);
  const [auditLoadingMore, setAuditLoadingMore] = useState(false);
  const [auditError, setAuditError] = useState<string | null>(null);
  const [auditLoadMoreError, setAuditLoadMoreError] = useState<string | null>(null);
  const [auditCopied, setAuditCopied] = useState(false);
  const auditGenRef = useRef(0);
  const loadingRef = useRef(false);
  const mountedRef = useRef(true);
  const copiedTimerRef = useRef<number | null>(null);
  const onChangeAvailableSeasonsRef = useRef(onChangeAvailableSeasons);
  onChangeAvailableSeasonsRef.current = onChangeAvailableSeasons;
  const onRefreshFactionsRef = useRef(onRefreshFactions);
  onRefreshFactionsRef.current = onRefreshFactions;
  const factionsRef = useRef(factions);
  factionsRef.current = factions;
  // 現シーズンで未知の勢力IDに対する一覧再取得を1度ずつに制限する（解散済み勢力での無限再取得を防ぐ）
  const refreshedMissingFactionIdsRef = useRef<{ seasonId: number; ids: Set<number> }>({
    seasonId,
    ids: new Set(),
  });
  if (refreshedMissingFactionIdsRef.current.seasonId !== seasonId) {
    refreshedMissingFactionIdsRef.current = { seasonId, ids: new Set() };
  }
  const auditFilterRef = useRef({
    auditCategory,
    auditVisibility,
    auditFactionId,
    auditSeasonId,
    currentSeasonId: seasonId,
    auditSearchInput,
    auditSearchQuery,
  });
  auditFilterRef.current = {
    auditCategory,
    auditVisibility,
    auditFactionId,
    auditSeasonId,
    currentSeasonId: seasonId,
    auditSearchInput,
    auditSearchQuery,
  };
  const loadedFilterKeyRef = useRef<string | null>(null);
  loadedFilterKeyRef.current = loadedFilterKey;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (copiedTimerRef.current !== null) {
        window.clearTimeout(copiedTimerRef.current);
        copiedTimerRef.current = null;
      }
    };
  }, []);

  const searchTooLong = Array.from(auditSearchInput.trim()).length > 64;
  useEffect(() => {
    const trimmed = auditSearchInput.trim();
    if (searchTooLong || trimmed === auditSearchQuery) return;
    const t = window.setTimeout(() => {
      setAuditSearchQuery(trimmed);
    }, 250);
    return () => window.clearTimeout(t);
  }, [auditSearchInput, auditSearchQuery, setAuditSearchQuery, searchTooLong]);

  const fetchAuditLogs = useCallback(async (beforeId: number | null = null) => {
    const f = auditFilterRef.current;
    const requestFilterKey = buildAuditFilterKey({
      category: f.auditCategory,
      visibility: f.auditVisibility,
      factionId: f.auditFactionId,
      auditSeasonId: f.auditSeasonId,
      currentSeasonId: f.currentSeasonId,
      searchQuery: f.auditSearchQuery,
    });
    if (beforeId !== null) {
      if (loadingRef.current) return;
      if (
        f.auditSearchInput.trim() !== f.auditSearchQuery.trim() ||
        loadedFilterKeyRef.current !== requestFilterKey
      ) {
        return;
      }
    }
    loadingRef.current = true;
    const gen = beforeId === null ? ++auditGenRef.current : auditGenRef.current;
    if (beforeId === null) {
      setAuditError(null);
      setAuditLoadMoreError(null);
      setLoadedFilterKey(null);
      setAuditLoading(true);
      setAuditLoadingMore(false);
    } else {
      setAuditLoadMoreError(null);
      setAuditLoadingMore(true);
    }
    try {
      const res = await api.adminGetLogs(f.auditCategory, 100, {
        before_id: beforeId,
        faction_id: f.auditFactionId > 0 ? f.auditFactionId : null,
        visibility: f.auditVisibility,
        season_id: f.auditSeasonId === null ? f.currentSeasonId : f.auditSeasonId,
        q: f.auditSearchQuery || undefined,
      });
      if (!mountedRef.current || gen !== auditGenRef.current) return;
      const latest = auditFilterRef.current;
      const latestKey = buildAuditFilterKey({
        category: latest.auditCategory,
        visibility: latest.auditVisibility,
        factionId: latest.auditFactionId,
        auditSeasonId: latest.auditSeasonId,
        currentSeasonId: latest.currentSeasonId,
        searchQuery: latest.auditSearchQuery,
      });
      if (latestKey !== requestFilterKey) return;
      setSeasonNumbers(res.season_numbers);
      const logs = res.logs.map(log => ({ ...log, season_number: res.season_numbers[log.season_id] }));
      if (beforeId === null) {
        setAuditLogs(logs);
      } else {
        setAuditLogs((prev) => {
          const seen = new Set(prev.map((item) => item.id));
          return [...prev, ...logs.filter((item) => !seen.has(item.id))];
        });
      }
      setLoadedFilterKey(requestFilterKey);
      setAuditHasMore(Boolean(res.has_more));
      setAuditNextBeforeId(res.next_before_id ?? null);
      onChangeAvailableSeasonsRef.current(res.available_seasons ?? []);
      // 現シーズンのログに一覧未収録の新勢力が含まれていれば勢力一覧を再同期する
      const knownFactionIds = new Set(factionsRef.current.map((fac) => fac.id));
      const seenMissing = refreshedMissingFactionIdsRef.current.ids;
      let shouldRefreshFactions = false;
      for (const entry of logs) {
        if (entry.season_id !== latest.currentSeasonId) continue;
        for (const fid of [entry.faction_id, entry.target_faction_id]) {
          if (typeof fid === 'number' && fid > 0 && !knownFactionIds.has(fid) && !seenMissing.has(fid)) {
            seenMissing.add(fid);
            shouldRefreshFactions = true;
          }
        }
      }
      if (shouldRefreshFactions) {
        onRefreshFactionsRef.current?.();
      }
    } catch (err) {
      if (!mountedRef.current || gen !== auditGenRef.current) return;
      if (clearIfUnauthorized(err, clearAdminSession)) return;
      const msg = err instanceof Error ? err.message : '監査ログの取得に失敗しました';
      if (beforeId === null) {
        setAuditLogs([]);
        setLoadedFilterKey(null);
        setAuditHasMore(false);
        setAuditNextBeforeId(null);
        setAuditError(msg);
      } else {
        // 同条件での追加取得失敗では取得済み行・出力可否・次ページ位置を保持する
        setAuditLoadMoreError(msg);
      }
    } finally {
      if (mountedRef.current && gen === auditGenRef.current) {
        loadingRef.current = false;
        if (beforeId === null) {
          setAuditLoading(false);
        } else {
          setAuditLoadingMore(false);
        }
      }
    }
  }, [clearAdminSession]);

  useEffect(() => {
    void fetchAuditLogs(null);
  }, [
    auditCategory,
    auditVisibility,
    auditFactionId,
    auditSeasonId,
    seasonId,
    auditSearchQuery,
    fetchAuditLogs,
  ]);

  const currentFilterKey = buildAuditFilterKey({
    category: auditCategory,
    visibility: auditVisibility,
    factionId: auditFactionId,
    auditSeasonId,
    currentSeasonId: seasonId,
    searchQuery: auditSearchQuery,
  });
  const resultConsistent = isAuditResultConsistent({
    currentFilterKey,
    loadedFilterKey,
    searchInput: auditSearchInput,
    searchQuery: auditSearchQuery,
    loading: auditLoading,
    error: auditError,
  });
  const canExport = resultConsistent && auditLogs.length > 0;
  const canLoadMore =
    resultConsistent && !auditLoadingMore && auditHasMore && auditNextBeforeId !== null;

  const adminFactionMap = new Map(factions.map((f) => [f.id, f]));
  const currentSeasonOnly = auditSeasonId === null || auditSeasonId === seasonId;
  // 現シーズンのログに現れたが一覧未収録の勢力IDを選択肢に補完する（別シーズンのIDは混入させない）
  const extraCurrentSeasonFactions = new Map<number, string>();
  if (currentSeasonOnly) {
    for (const entry of auditLogs) {
      if (entry.season_id !== seasonId) continue;
      if (entry.faction_id > 0 && !adminFactionMap.has(entry.faction_id) && !extraCurrentSeasonFactions.has(entry.faction_id)) {
        extraCurrentSeasonFactions.set(entry.faction_id, entry.faction_name ?? `勢力#${entry.faction_id}`);
      }
      if (
        typeof entry.target_faction_id === 'number' &&
        entry.target_faction_id > 0 &&
        !adminFactionMap.has(entry.target_faction_id) &&
        !extraCurrentSeasonFactions.has(entry.target_faction_id)
      ) {
        extraCurrentSeasonFactions.set(entry.target_faction_id, `勢力#${entry.target_faction_id}`);
      }
    }
  }

  return (
    <section class="admin-card">
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          marginBottom: '12px',
          flexWrap: 'wrap',
          gap: '8px',
        }}
      >
        <div>
          <h2>行動ログ（管理者監査ビュー）</h2>
          <div class="admin-sub" role="status">
            {resultConsistent && (
              <>
                CSV保存・テキストコピーの対象は読み込み済みの{auditLogs.length}件です。
                {auditHasMore && '続きがあります。必要な範囲まで読み込んでから保存してください。'}
              </>
            )}
          </div>
        </div>
        <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap' }}>
          <button
            type="button"
            class="btn btn-sm"
            disabled={!canExport}
            onClick={async () => {
              if (!canExport) return;
              const ok = await copyTextToClipboard(formatLogsAsText(auditLogs, adminFactionMap, true, seasonId));
              if (!mountedRef.current) return;
              if (ok) {
                setAuditCopied(true);
                if (copiedTimerRef.current !== null) {
                  window.clearTimeout(copiedTimerRef.current);
                }
                copiedTimerRef.current = window.setTimeout(() => {
                  copiedTimerRef.current = null;
                  if (mountedRef.current) {
                    setAuditCopied(false);
                  }
                }, 1800);
              }
            }}
          >
            {auditCopied ? 'コピー済み' : 'テキストコピー'}
          </button>
          <button
            type="button"
            class="btn btn-sm"
            disabled={!canExport}
            onClick={() => {
              if (!canExport) return;
              const csv = formatLogsAsCsv(auditLogs, adminFactionMap, true, seasonId);
              const stamp = new Date().toISOString().slice(0, 19).replace(/[:T]/g, '-');
              downloadTextFile(`seiryokuzu-audit-logs-${stamp}.csv`, csv, 'text/csv;charset=utf-8');
            }}
          >
            CSV保存
          </button>
          <button
            type="button"
            class="btn btn-sm btn-primary"
            disabled={auditLoading || auditLoadingMore || searchTooLong}
            onClick={() => void fetchAuditLogs(null)}
          >
            更新
          </button>
        </div>
      </div>

      <div style={{ display: 'flex', flexWrap: 'wrap', gap: '6px', marginBottom: '10px' }}>
        {ADMIN_LOG_TABS.map((tab) => (
          <button
            key={tab.key}
            type="button"
            class={`btn btn-sm ${auditCategory === tab.key ? 'btn-primary' : ''}`}
            onClick={() => setAuditCategory(tab.key)}
          >
            {tab.label}
          </button>
        ))}
      </div>

      <div class="logs-filter-bar">
        <select
          class="input logs-faction-select"
          aria-label="公開範囲"
          value={auditVisibility}
          onChange={(e) => setAuditVisibility((e.target as HTMLSelectElement).value as AdminLogVisibility)}
        >
          <option value="all">公開範囲: すべて（勢力限定・管理者限定含む）</option>
          <option value="public">全体公開のみ</option>
          <option value="faction">勢力限定のみ</option>
          <option value="admin">管理者限定のみ</option>
        </select>

        {currentSeasonOnly ? (
          <select
            class="input logs-faction-select"
            aria-label="勢力で絞り込み"
            value={String(auditFactionId)}
            onChange={(e) => setAuditFactionId(Number(e.currentTarget.value) || 0)}
          >
            <option value="0">すべての勢力</option>
            {auditFactionId > 0 &&
              !adminFactionMap.has(auditFactionId) &&
              !extraCurrentSeasonFactions.has(auditFactionId) && (
              <option value={String(auditFactionId)}>勢力#{auditFactionId}</option>
            )}
            {factions.map((f) => (
              <option key={f.id} value={String(f.id)}>{f.name}</option>
            ))}
            {Array.from(extraCurrentSeasonFactions.entries()).map(([id, label]) => (
              <option key={`log-${id}`} value={String(id)}>{label}</option>
            ))}
          </select>
        ) : (
          <input
            class="input logs-faction-select"
            aria-label="勢力IDで絞り込み"
            placeholder="勢力ID（空欄ですべて）"
            title="シーズンごとに同じIDの勢力は異なります"
            inputMode="numeric"
            value={auditFactionId || ''}
            onInput={(e) => {
              const input = e.currentTarget;
              if (!/^\d{0,5}$/.test(input.value) || Number(input.value) > MAX_FACTION_ID) {
                input.value = String(auditFactionId || '');
                return;
              }
              const id = Number(input.value);
              input.value = String(id || '');
              setAuditFactionId(id);
            }}
          />
        )}

        <select
          class="input logs-faction-select"
          aria-label="シーズン選択"
          value={auditSeasonId === null ? 'current' : String(auditSeasonId)}
          onChange={(e) => {
            const v = (e.target as HTMLSelectElement).value;
            setAuditFactionId(0);
            setAuditSeasonId(v === 'current' ? null : Number(v));
          }}
        >
          <option value="current">現在シーズン #{formatAuditSeason(seasonId, seasonNumbers[seasonId])}</option>
          <option value="0">全シーズン</option>
          {auditAvailableSeasons
            .filter((s) => s !== seasonId)
            .map((s) => (
              <option key={s} value={String(s)}>
                シーズン #{formatAuditSeason(s, seasonNumbers[s])}
              </option>
            ))}
        </select>

        <div class="logs-search-wrap">
          <input
            type="search"
            class="input logs-search-input"
            aria-invalid={searchTooLong}
            placeholder="プレイヤー名・内容で検索..."
            value={auditSearchInput}
            onInput={(e) => setAuditSearchInput((e.target as HTMLInputElement).value)}
          />
          {auditSearchInput && (
            <button
              type="button"
              class="btn btn-sm"
              onClick={() => {
                setAuditSearchInput('');
                setAuditSearchQuery('');
              }}
            >
              クリア
            </button>
          )}
        </div>
      </div>

      {searchTooLong && <div class="logs-load-more-error" role="alert">検索キーワードは64文字以内で入力してください。</div>}
      <div class="logs-status-bar">
        <span>
          {auditLoading
            ? '読み込み中...'
            : `${auditLogs.length}件表示中${auditHasMore ? '（さらに過去のログあり）' : ''}`}
        </span>
      </div>

      {auditError && (
        <div class="logs-load-more-error" style={{ marginBottom: '8px' }}>
          <span>{auditError}</span>
          <button type="button" class="btn btn-sm" onClick={() => void fetchAuditLogs(null)}>
            再試行
          </button>
        </div>
      )}

      <div class="logs-table-wrap" style={{ maxHeight: '520px' }}>
        {auditLoading ? (
          <div style={{ padding: '16px', fontSize: '12px', color: 'var(--text-muted)' }}>
            読み込み中...
          </div>
        ) : auditLogs.length === 0 ? (
          <div style={{ padding: '16px', fontSize: '12px', color: 'var(--text-muted)' }}>
            該当する行動ログはありません。
          </div>
        ) : (
          <div class="table-scroll">
            <table class="list-table">
              <thead>
                <tr>
                  <th>S</th>
                  <th>日時</th>
                  <th>種別</th>
                  <th>勢力</th>
                  <th>プレイヤー</th>
                  <th>行動内容</th>
                </tr>
              </thead>
              <tbody>
                {auditLogs.map((log) => {
                  const isCurrentSeason = log.season_id === seasonId;
                  const liveFac =
                    isCurrentSeason && log.faction_id > 0
                      ? adminFactionMap.get(log.faction_id)
                      : undefined;
                  const factionName =
                    log.faction_name ??
                    liveFac?.name ??
                    (log.faction_id > 0 ? `勢力#${log.faction_id}` : undefined);
                  const factionColorId = log.faction_color_id ?? liveFac?.color_id;
                  const factionDotBg =
                    factionColorId !== undefined
                      ? (PALETTE_HEX[factionColorId] ?? '#94a3b8')
                      : '#94a3b8';
                  const badgeCls = ADMIN_LOG_BADGE_CLASS[log.category] ?? 'badge-art';
                  return (
                    <tr key={log.id}>
                      <td style={{ fontSize: '11px', color: 'var(--text-muted)', whiteSpace: 'nowrap' }}>
                        #{formatAuditSeason(log.season_id, log.season_number)}
                      </td>
                      <td style={{ fontSize: '11px', color: 'var(--text-muted)', whiteSpace: 'nowrap' }}>
                        {formatAdminLogDateTime(log.created_at)}
                      </td>
                      <td style={{ whiteSpace: 'nowrap' }}>
                        <span class={`mini-badge ${badgeCls}`}>
                          {ADMIN_LOG_CATEGORY_LABELS[log.category] ?? log.category}
                        </span>
                        {(() => {
                          const visMeta = getLogVisibilityMeta(
                            log.category === 'ap' ? LOG_VISIBILITY_ADMIN_ONLY : log.visibility
                          );
                          return visMeta ? (
                            <span class="mini-badge badge-log-private" title={visMeta.title}>
                              {visMeta.label}
                            </span>
                          ) : null;
                        })()}
                      </td>
                      <td style={{ whiteSpace: 'nowrap' }}>
                        {factionName ? (
                          <span
                            class={`log-faction-label${isCurrentSeason && !liveFac ? ' is-inactive' : ''}`}
                            title={factionName}
                          >
                            <span
                              class="color-dot"
                              style={{ background: factionDotBg }}
                            />
                            <span class="log-faction-name">
                              {factionName}{!currentSeasonOnly && (liveFac || log.faction_name) && ` (#${log.faction_id})`}
                            </span>
                          </span>
                        ) : (
                          <span class="log-faction-none">—</span>
                        )}
                      </td>
                      <td style={{ whiteSpace: 'nowrap' }}>
                        <strong>{log.username}</strong>
                      </td>
                      <td style={{ fontSize: '12px' }}>{log.summary}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
            {auditHasMore && auditNextBeforeId !== null && (
              <div class="logs-load-more-row" style={{ flexDirection: 'column', gap: '6px' }}>
                {auditLoadMoreError && resultConsistent && (
                  <div class="logs-load-more-error" style={{ width: '100%' }}>
                    <span>{auditLoadMoreError}</span>
                    <button
                      type="button"
                      class="btn btn-sm"
                      disabled={!canLoadMore}
                      onClick={() => {
                        if (!canLoadMore) return;
                        void fetchAuditLogs(auditNextBeforeId);
                      }}
                    >
                      再試行
                    </button>
                  </div>
                )}
                <button
                  type="button"
                  class="btn btn-sm"
                  disabled={!canLoadMore}
                  onClick={() => {
                    if (!canLoadMore) return;
                    void fetchAuditLogs(auditNextBeforeId);
                  }}
                >
                  {auditLoadingMore ? '読み込み中...' : 'さらに読み込む'}
                </button>
              </div>
            )}
          </div>
        )}
      </div>
    </section>
  );
}
