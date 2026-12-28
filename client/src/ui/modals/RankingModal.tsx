import { MetadataStatus, type MetadataState } from './MetadataStatus';
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'preact/hooks';
import { useModalFocusTrap } from '../useModalFocusTrap';
import { api } from '../../shared/api';
import { getProtectorateIds, getSuzerainId } from '../../shared/diplomacy';
import { formatPointsShort, formatPointsSigned } from '../../shared/pointFormat';
import {
  Alliance,
  DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS,
  DEFAULT_POINT_UNIT,
  DiplomacyState,
  FactionSummary,
  PALETTE_HEX,
  PlayerRankingEntry,
  SeasonPhase,
} from '../../shared/protocol';

const PLAYER_RANKINGS_POLL_MS = 5_000;

type RankingTab = 'factions' | 'alliances' | 'players';

interface RankedAllianceRow {
  alliance: Alliance;
  rank: number;
  territoryCount: number;
  memberCount: number;
  memberNames: string[];
  searchText: string;
}

interface AllianceSnapshot {
  rows: RankedAllianceRow[];
  totalTerritory: number;
}

function buildAllianceSnapshot(
  factionsList: Awaited<ReturnType<typeof api.getAllianceRankings>>['factions'],
  alliancesList: Alliance[]
): AllianceSnapshot | null {
  const factionById = new Map(factionsList.map((f) => [f.id, f]));
  // 領土数と同じ読取時点の所属を正とし、同時取得した名簿と双方向で照合する。
  const unmatched = new Set(factionsList.filter(f => f.ranking_alliance_id !== null).map(f => f.id));
  const aggregated: Omit<RankedAllianceRow, 'rank'>[] = [];
  for (const alliance of alliancesList) {
    let territoryCount = 0;
    let memberCount = 0;
    const memberNames: string[] = [];
    for (const fid of alliance.members) {
      const f = factionById.get(fid);
      if (!f || f.ranking_alliance_id !== alliance.id || !unmatched.delete(fid)) {
        // 加盟先勢力が勢力一覧に欠けている場合は部分合計を確定順位にしない
        return null;
      }
      territoryCount += f.territory_count;
      memberCount += f.member_count;
      memberNames.push(f.name);
    }
    aggregated.push({
      alliance,
      territoryCount,
      memberCount,
      memberNames,
      searchText: `${alliance.name}\n${memberNames.join('\n')}`.toLowerCase(),
    });
  }
  if (unmatched.size) return null;
  aggregated.sort((a, b) => {
    if (b.territoryCount !== a.territoryCount) return b.territoryCount - a.territoryCount;
    if (b.memberCount !== a.memberCount) return b.memberCount - a.memberCount;
    if (b.alliance.members.length !== a.alliance.members.length) {
      return b.alliance.members.length - a.alliance.members.length;
    }
    return a.alliance.id - b.alliance.id;
  });
  return {
    rows: aggregated.map((entry, idx) => ({ ...entry, rank: idx + 1 })),
    totalTerritory: factionsList.reduce((sum, f) => sum + f.territory_count, 0),
  };
}

export interface RankingModalProps {
  factionState?: MetadataState;
  onRetry?: () => void;
  onFactionSubscription?: (active: boolean) => void;
  factions: FactionSummary[];
  diplomacy?: DiplomacyState;
  phase: SeasonPhase;
  seasonId: number;
  apiSeasonId?: number;
  mapGeneration?: number;
  resetSignal?: number;
  pointUnit?: string;
  pointSettlementIntervalTicks?: number;
  onHighlightFaction?: (factionId: number) => void;
  onClose: () => void;
}

export function RankingModal({
  factionState = 'ready', onRetry,
  factions,
  onFactionSubscription,
  diplomacy,
  phase,
  seasonId,
  apiSeasonId,
  mapGeneration,
  resetSignal = 0,
  pointUnit = DEFAULT_POINT_UNIT,
  pointSettlementIntervalTicks = DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS,
  onHighlightFaction,
  onClose,
}: RankingModalProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);
  const expectedApiSeasonId = apiSeasonId ?? seasonId;
  const [activeTab, setActiveTab] = useState<RankingTab>('factions');
  useLayoutEffect(() => {
    if (activeTab !== 'factions') return;
    onFactionSubscription?.(true);
    return () => onFactionSubscription?.(false);
  }, [activeTab, onFactionSubscription]);
  const [search, setSearch] = useState('');
  const [debouncedSearch, setDebouncedSearch] = useState('');
  const [visibleCount, setVisibleCount] = useState(100);
  const [players, setPlayers] = useState<PlayerRankingEntry[]>([]);
  const [playersLoaded, setPlayersLoaded] = useState(false);
  const [playersLoading, setPlayersLoading] = useState(false);
  const [playersError, setPlayersError] = useState<string | null>(null);
  const [allianceSnapshot, setAllianceSnapshot] = useState<AllianceSnapshot | null>(null);
  const [allianceLoading, setAllianceLoading] = useState(false);
  const [allianceError, setAllianceError] = useState<string | null>(null);
  const [expandedAllianceIds, setExpandedAllianceIds] = useState<Set<number>>(() => new Set());
  const mountedRef = useRef(true);
  const playersFetchGenRef = useRef(0);
  const playersLoadedRef = useRef(false);
  const playersInFlightRef = useRef(false);
  const allianceFetchGenRef = useRef(0);
  const allianceLoadedRef = useRef(false);
  const allianceInFlightRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      playersFetchGenRef.current += 1;
      playersInFlightRef.current = false;
      allianceFetchGenRef.current += 1;
      allianceInFlightRef.current = false;
    };
  }, []);

  useEffect(() => {
    playersFetchGenRef.current += 1;
    playersLoadedRef.current = false;
    playersInFlightRef.current = false;
    setPlayers([]);
    setPlayersLoaded(false);
    setPlayersLoading(false);
    setPlayersError(null);
    allianceFetchGenRef.current += 1;
    allianceLoadedRef.current = false;
    allianceInFlightRef.current = false;
    setAllianceSnapshot(null);
    setAllianceLoading(false);
    setAllianceError(null);
    setExpandedAllianceIds(new Set());
  }, [seasonId, expectedApiSeasonId, mapGeneration, resetSignal]);

  const toggleAllianceExpanded = useCallback((allianceId: number) => {
    setExpandedAllianceIds((prev) => {
      const next = new Set(prev);
      if (next.has(allianceId)) {
        next.delete(allianceId);
      } else {
        next.add(allianceId);
      }
      return next;
    });
  }, []);

  const loadPlayers = useCallback(async (options?: { silent?: boolean; skipIfInFlight?: boolean }) => {
    const silent = options?.silent ?? false;
    const skipIfInFlight = options?.skipIfInFlight ?? false;
    if (skipIfInFlight && playersInFlightRef.current) return;
    const gen = ++playersFetchGenRef.current;
    playersInFlightRef.current = true;
    if (!silent) {
      setPlayersLoading(true);
      setPlayersError(null);
    }
    try {
      const list = await api.getPlayerRankings();
      if (!mountedRef.current || gen !== playersFetchGenRef.current) return;
      if (mapGeneration != null && list.boardGeneration !== `${expectedApiSeasonId}:${mapGeneration}`) {
        throw new Error('盤面が異なるためプレイヤーランキングを更新できませんでした');
      }
      playersLoadedRef.current = true;
      setPlayers(list);
      setPlayersLoaded(true);
      setPlayersError(null);
    } catch (err) {
      if (!mountedRef.current || gen !== playersFetchGenRef.current) return;
      setPlayersError(
        err instanceof Error ? err.message : 'プレイヤーランキングの取得に失敗しました'
      );
    } finally {
      if (mountedRef.current && gen === playersFetchGenRef.current) {
        playersInFlightRef.current = false;
        setPlayersLoading(false);
      }
    }
  }, [expectedApiSeasonId, mapGeneration]);

  const loadAlliances = useCallback(async (options?: { silent?: boolean; skipIfInFlight?: boolean }) => {
    const silent = options?.silent ?? false;
    const skipIfInFlight = options?.skipIfInFlight ?? false;
    if (skipIfInFlight && allianceInFlightRef.current) return;
    const gen = ++allianceFetchGenRef.current;
    allianceInFlightRef.current = true;
    if (!silent) {
      setAllianceLoading(true);
      setAllianceError(null);
    }
    try {
      const result = await api.getAllianceRankings();
      if (!mountedRef.current || gen !== allianceFetchGenRef.current) return;
      if (result.season_id !== expectedApiSeasonId ||
          (mapGeneration != null && result.map_generation !== mapGeneration)) {
        setAllianceError(
          allianceLoadedRef.current
            ? '別シーズンのデータが返されたため更新できませんでした'
            : '別シーズンのデータが返されたため同盟ランキングを取得できませんでした'
        );
        return;
      }
      const snapshot = buildAllianceSnapshot(result.factions, result.alliances);
      if (!snapshot) {
        setAllianceError(
          allianceLoadedRef.current
            ? '加盟勢力情報が揃っていないため更新できませんでした'
            : '加盟勢力情報が揃っていないため同盟ランキングを取得できませんでした'
        );
        return;
      }
      allianceLoadedRef.current = true;
      setAllianceSnapshot(snapshot);
      setAllianceError(null);
    } catch (err) {
      if (!mountedRef.current || gen !== allianceFetchGenRef.current) return;
      const detail =
        err instanceof Error && err.message
          ? err.message
          : '同盟ランキングの取得に失敗しました';
      setAllianceError(
        allianceLoadedRef.current
          ? `更新できませんでした: ${detail}`
          : detail
      );
    } finally {
      if (mountedRef.current && gen === allianceFetchGenRef.current) {
        allianceInFlightRef.current = false;
        setAllianceLoading(false);
      }
    }
  }, [expectedApiSeasonId, mapGeneration]);

  useEffect(() => {
    if (activeTab !== 'players') return;
    void loadPlayers({ silent: playersLoadedRef.current });
    if (phase === 'frozen') return;

    const pollId = window.setInterval(() => {
      if (!document.hidden) {
        void loadPlayers({ silent: true, skipIfInFlight: true });
      }
    }, PLAYER_RANKINGS_POLL_MS);
    const onVisibilityChange = () => {
      if (!document.hidden) {
        void loadPlayers({ silent: true, skipIfInFlight: true });
      }
    };
    document.addEventListener('visibilitychange', onVisibilityChange);
    return () => {
      window.clearInterval(pollId);
      document.removeEventListener('visibilitychange', onVisibilityChange);
    };
  }, [activeTab, phase, seasonId, expectedApiSeasonId, mapGeneration, resetSignal, loadPlayers]);

  useEffect(() => {
    if (activeTab !== 'alliances') return;
    void loadAlliances({ silent: allianceLoadedRef.current });
    if (phase === 'frozen') return;

    const pollId = window.setInterval(() => {
      if (!document.hidden) {
        void loadAlliances({ silent: true, skipIfInFlight: true });
      }
    }, PLAYER_RANKINGS_POLL_MS);
    const onVisibilityChange = () => {
      if (!document.hidden) {
        void loadAlliances({ silent: true, skipIfInFlight: true });
      }
    };
    document.addEventListener('visibilitychange', onVisibilityChange);
    return () => {
      window.clearInterval(pollId);
      document.removeEventListener('visibilitychange', onVisibilityChange);
    };
  }, [activeTab, phase, seasonId, expectedApiSeasonId, mapGeneration, resetSignal, loadAlliances]);

  // 全勢力の領土合計と上位10勢力＋その他の占有率を算出する
  const totalTerritory = factions.reduce((sum, f) => sum + f.territory_count, 0);
  const topFactions = factions.slice(0, 10).filter((f) => f.territory_count > 0);
  const otherTerritory = factions.slice(10).reduce((sum, f) => sum + f.territory_count, 0);

  const allianceRows = allianceSnapshot?.rows ?? [];
  const allianceTotalTerritory = allianceSnapshot?.totalTerritory ?? 0;
  const topAlliances = allianceRows.slice(0, 10).filter((row) => row.territoryCount > 0);
  const topAllianceTerritory = topAlliances.reduce((sum, row) => sum + row.territoryCount, 0);
  const otherAllianceTerritory = Math.max(0, allianceTotalTerritory - topAllianceTerritory);

  useEffect(() => {
    const timer = setTimeout(() => {
      setDebouncedSearch(search);
    }, 200);
    return () => clearTimeout(timer);
  }, [search]);

  useEffect(() => {
    setVisibleCount(100);
  }, [activeTab, debouncedSearch, seasonId]);

  // 検索フィルタ適用時も元の全体順位を保持する
  const query = debouncedSearch.trim().toLowerCase();
  const rankedFactions = factions
    .map((faction, idx) => ({ faction, rank: idx + 1 }))
    .filter(({ faction }) => !query || faction.name.toLowerCase().includes(query));
  const rankedAlliances = useMemo(
    () => (!query ? allianceRows : allianceRows.filter((row) => row.searchText.includes(query))),
    [allianceRows, query]
  );
  const rankedPlayers = players
    .map((player, idx) => ({ player, rank: idx + 1 }))
    .filter(
      ({ player }) =>
        !query ||
        player.username.toLowerCase().includes(query) ||
        (player.faction_name?.toLowerCase().includes(query) ?? false)
    );

  return (
    <div class="modal-backdrop" onClick={onClose}>
      <div ref={cardRef} class="modal-card" role="dialog" aria-modal="true" aria-labelledby="ranking-modal-title" tabIndex={-1} onClick={(e) => e.stopPropagation()}>
        <div class="modal-header">
          <h2 id="ranking-modal-title">
            {phase === 'frozen'
              ? `シーズン #${seasonId} 最終結果発表`
              : `シーズン #${seasonId} ランキング`}
          </h2>
          <button class="btn btn-sm btn-exit" onClick={onClose}>
            閉じる
          </button>
        </div>

        <div class="help-tabs" role="tablist" aria-label="ランキング表示切替">
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === 'factions'}
            class={`btn btn-sm ${activeTab === 'factions' ? 'btn-primary' : ''}`}
            onClick={() => setActiveTab('factions')}
          >
            勢力
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === 'alliances'}
            class={`btn btn-sm ${activeTab === 'alliances' ? 'btn-primary' : ''}`}
            onClick={() => setActiveTab('alliances')}
          >
            同盟
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === 'players'}
            class={`btn btn-sm ${activeTab === 'players' ? 'btn-primary' : ''}`}
            onClick={() => setActiveTab('players')}
          >
            プレイヤー
          </button>
        </div>

        {activeTab === 'factions' && totalTerritory > 0 && (
          <div class="ranking-share-bar" aria-label="勢力別領土占有率">
            {topFactions.map((f) => {
              const pct = (f.territory_count / totalTerritory) * 100;
              return (
                <div
                  key={f.id}
                  class="ranking-share-seg"
                  style={{ width: `${pct}%`, background: PALETTE_HEX[f.color_id] }}
                  title={`${f.name}: ${pct.toFixed(1)}%`}
                />
              );
            })}
            {otherTerritory > 0 && (
              <div
                class="ranking-share-seg"
                style={{
                  width: `${(otherTerritory / totalTerritory) * 100}%`,
                  background: '#64748b',
                }}
                title={`その他: ${((otherTerritory / totalTerritory) * 100).toFixed(1)}%`}
              />
            )}
          </div>
        )}

        {activeTab === 'alliances' && allianceTotalTerritory > 0 && topAlliances.length > 0 && (
          <div class="ranking-share-bar" aria-label="同盟別領土占有率">
            {topAlliances.map(({ alliance: a, territoryCount }) => {
              const pct = (territoryCount / allianceTotalTerritory) * 100;
              return (
                <div
                  key={a.id}
                  class="ranking-share-seg"
                  style={{ width: `${pct}%`, background: PALETTE_HEX[a.color_id] ?? '#94a3b8' }}
                  title={`${a.name}: ${pct.toFixed(1)}%`}
                />
              );
            })}
            {otherAllianceTerritory > 0 && (
              <div
                class="ranking-share-seg"
                style={{
                  width: `${(otherAllianceTerritory / allianceTotalTerritory) * 100}%`,
                  background: '#64748b',
                }}
                title={`その他・無所属勢力: ${((otherAllianceTerritory / allianceTotalTerritory) * 100).toFixed(1)}%`}
              />
            )}
          </div>
        )}

        <div class="ranking-search-row">
          <input
            class="input"
            type="search"
            placeholder={
              activeTab === 'factions'
                ? '勢力名で検索...'
                : activeTab === 'alliances'
                  ? '同盟名・加盟勢力で検索...'
                  : 'プレイヤー名・所属勢力で検索...'
            }
            value={search}
            onInput={(e) => setSearch((e.target as HTMLInputElement).value)}
          />
        </div>

        {activeTab === 'factions' && <MetadataStatus name="勢力ランキング" state={factionState} retry={onRetry} />}
        {activeTab === 'factions' ? (
          <>
          <div class="table-scroll">
          <table class="list-table">
            <thead>
              <tr>
                <th>順位</th>
                <th>勢力名</th>
                <th>領土数</th>
                <th aria-label={`ポイント（${pointUnit}）`} title={`ポイント（${pointUnit}）`}>
                  {pointUnit}
                </th>
                <th>メンバー</th>
              </tr>
            </thead>
            <tbody>
              {rankedFactions.slice(0, visibleCount).map(({ faction: f, rank }) => (
                <tr
                  key={f.id}
                  tabIndex={onHighlightFaction ? 0 : undefined}
                  style={onHighlightFaction ? { cursor: 'pointer' } : undefined}
                  title={onHighlightFaction ? '選ぶとマップ上の領土をハイライト' : undefined}
                  onClick={() => {
                    if (onHighlightFaction) {
                      onHighlightFaction(f.id);
                      onClose();
                    }
                  }}
                  onKeyDown={(e) => {
                    if (!onHighlightFaction) return;
                    if (e.key === 'Enter' || e.key === ' ') {
                      e.preventDefault();
                      onHighlightFaction(f.id);
                      onClose();
                    }
                  }}
                >
                  <td style={{ fontWeight: 700, color: rank <= 3 ? '#fde047' : undefined }}>
                    #{rank}
                  </td>
                  <td>
                    <span
                      class="color-dot"
                      style={{ background: PALETTE_HEX[f.color_id] }}
                    />
                    {f.name}
                    {(f.protection_remaining_ticks ?? 0) > 0 && (
                      <span
                        class="mini-badge badge-protection"
                        style={{ marginLeft: '6px' }}
                        title="設立後保護期間中（他勢力から攻撃されません）"
                      >
                        保護 残{f.protection_remaining_ticks}
                      </span>
                    )}
                    {diplomacy && (() => {
                      const suzId = getSuzerainId(diplomacy, f.id);
                      if (suzId !== null) {
                        const suzName = factions.find((x) => x.id === suzId)?.name ?? `#${suzId}`;
                        return (
                          <span
                            class="mini-badge"
                            style={{ marginLeft: '6px', background: 'rgba(31, 209, 224, 0.18)', color: '#67e8f9' }}
                            title={`宗主国「${suzName}」の保護国`}
                          >
                            保護({suzName})
                          </span>
                        );
                      }
                      const subs = getProtectorateIds(diplomacy, f.id);
                      if (subs.length > 0) {
                        return (
                          <span
                            class="mini-badge"
                            style={{ marginLeft: '6px', background: 'rgba(168, 85, 247, 0.2)', color: '#d8b4fe' }}
                            title={`保護国を ${subs.length} 勢力保有`}
                          >
                            宗主({subs.length})
                          </span>
                        );
                      }
                      return null;
                    })()}
                  </td>
                  <td style={{ fontWeight: 700 }}>{f.territory_count.toLocaleString()}</td>
                  <td>
                    {(() => {
                      const pts = f.points ?? 0;
                      const net = f.settlement_net ?? 0;
                      const interval = pointSettlementIntervalTicks;
                      const isDeficit = Boolean(f.ap_refill_halved) || pts < 0;
                      return (
                        <div
                          title={`残高 ${pts.toLocaleString()}${pointUnit} / 決算純増減 ${net > 0 ? '+' : ''}${net.toLocaleString()}${pointUnit}（${interval}Tごと）`}
                        >
                          <span style={isDeficit ? { color: '#fca5a5', fontWeight: 700 } : undefined}>
                            {pointUnit} {formatPointsShort(pts)}
                          </span>
                          {isDeficit && (
                            <span
                              class="mini-badge"
                              style={{
                                marginLeft: '4px',
                                background: 'rgba(220, 38, 38, 0.25)',
                                color: '#fca5a5',
                              }}
                            >
                              AP半減
                            </span>
                          )}
                          <div style={{ fontSize: '11px', color: 'var(--text-muted)' }}>
                            {formatPointsSigned(net)}
                          </div>
                        </div>
                      );
                    })()}
                  </td>
                  <td>{f.member_count}</td>
                </tr>
              ))}
              {(factionState === 'ready' || factionState === 'stale') && rankedFactions.length === 0 && (
                <tr>
                  <td colSpan={5} style={{ color: 'var(--text-muted)' }}>
                    {factions.length === 0
                      ? 'まだ勢力が登録されていません。'
                      : '一致する勢力が見つかりません。'}
                  </td>
                </tr>
              )}
            </tbody>
          </table>
          </div>
          {rankedFactions.length > visibleCount && (
            <div style={{ textAlign: 'center', marginTop: '8px' }}>
              <button
                type="button"
                class="btn btn-sm"
                onClick={() => setVisibleCount((n) => n + 100)}
              >
                さらに表示（残り {rankedFactions.length - visibleCount} 件）
              </button>
            </div>
          )}
          </>
        ) : activeTab === 'alliances' ? (
          <>
          {allianceError && (
            <div style={{ marginBottom: '10px', fontSize: '12px', color: '#fca5a5', display: 'flex', alignItems: 'center', gap: '8px' }}>
              <span>{allianceError}</span>
              <button
                type="button"
                class="btn btn-sm"
                disabled={allianceLoading}
                onClick={() => void loadAlliances()}
              >
                再試行
              </button>
            </div>
          )}
          <div class="table-scroll">
          <table class="list-table">
            <thead>
              <tr>
                <th>順位</th>
                <th>同盟名</th>
                <th>領土数</th>
                <th>勢力数</th>
                <th>メンバー</th>
              </tr>
            </thead>
            <tbody>
              {allianceLoading && !allianceSnapshot ? (
                <tr>
                  <td colSpan={5} style={{ color: 'var(--text-muted)' }}>
                    読み込み中...
                  </td>
                </tr>
              ) : !allianceSnapshot ? (
                <tr>
                  <td colSpan={5} style={{ color: 'var(--text-muted)' }}>
                    同盟ランキングを取得できませんでした。
                  </td>
                </tr>
              ) : rankedAlliances.length > 0 ? (
                rankedAlliances.slice(0, visibleCount).map(({ alliance: a, rank, territoryCount, memberCount, memberNames }) => {
                  const isExpanded = expandedAllianceIds.has(a.id);
                  const panelId = `ranking-alliance-members-${a.id}`;
                  return (
                    <tr key={a.id}>
                      <td style={{ fontWeight: 700, color: rank <= 3 ? '#fde047' : undefined }}>
                        #{rank}
                      </td>
                      <td class="ranking-alliance-name-cell">
                        <div>
                          <span
                            class="color-dot"
                            style={{ background: PALETTE_HEX[a.color_id] ?? '#94a3b8' }}
                          />
                          {a.name}
                        </div>
                        {memberNames.length > 0 && (
                          <>
                            <button
                              type="button"
                              class="ranking-alliance-toggle"
                              aria-expanded={isExpanded}
                              aria-controls={panelId}
                              onClick={() => toggleAllianceExpanded(a.id)}
                              onKeyDown={(e) => {
                                if (e.key === 'Enter' || e.key === ' ') {
                                  e.preventDefault();
                                  toggleAllianceExpanded(a.id);
                                }
                              }}
                            >
                              {isExpanded
                                ? '加盟勢力を隠す'
                                : `加盟勢力 (${memberNames.length})`}
                            </button>
                            {isExpanded && (
                              <div id={panelId} class="ranking-alliance-members">
                                {memberNames.map((name, idx) => (
                                  <span key={`${a.id}-${idx}`}>{name}</span>
                                ))}
                              </div>
                            )}
                          </>
                        )}
                      </td>
                      <td style={{ fontWeight: 700 }}>{territoryCount.toLocaleString()}</td>
                      <td>{a.members.length}</td>
                      <td>{memberCount}</td>
                    </tr>
                  );
                })
              ) : (
                <tr>
                  <td colSpan={5} style={{ color: 'var(--text-muted)' }}>
                    {allianceRows.length === 0
                      ? '現在、結成されている同盟はありません。'
                      : '一致する同盟が見つかりません。'}
                  </td>
                </tr>
              )}
            </tbody>
          </table>
          </div>
          {allianceSnapshot && rankedAlliances.length > visibleCount && (
            <div style={{ textAlign: 'center', marginTop: '8px' }}>
              <button
                type="button"
                class="btn btn-sm"
                onClick={() => setVisibleCount((n) => n + 100)}
              >
                さらに表示（残り {rankedAlliances.length - visibleCount} 件）
              </button>
            </div>
          )}
          </>
        ) : (
          <>
            {playersError && (
              <div style={{ marginBottom: '10px', fontSize: '12px', color: '#fca5a5', display: 'flex', alignItems: 'center', gap: '8px' }}>
                <span>{playersError}</span>
                <button
                  type="button"
                  class="btn btn-sm"
                  disabled={playersLoading}
                  onClick={() => void loadPlayers()}
                >
                  再試行
                </button>
              </div>
            )}
            <div class="table-scroll">
            <table class="list-table">
              <thead>
                <tr>
                  <th>順位</th>
                  <th>プレイヤー</th>
                  <th>所属勢力</th>
                  <th>保有マス数</th>
                </tr>
              </thead>
              <tbody>
                {playersLoading && !playersLoaded ? (
                  <tr>
                    <td colSpan={4} style={{ color: 'var(--text-muted)' }}>
                      読み込み中...
                    </td>
                  </tr>
                ) : rankedPlayers.length > 0 ? (
                  rankedPlayers.slice(0, visibleCount).map(({ player: p, rank }) => {
                    const canHighlight = Boolean(onHighlightFaction && p.faction_id > 0);
                    return (
                      <tr
                        key={p.user_id}
                        tabIndex={canHighlight ? 0 : undefined}
                        style={canHighlight ? { cursor: 'pointer' } : undefined}
                        title={canHighlight ? '選ぶと所属勢力の領土をハイライト' : undefined}
                        onClick={() => {
                          if (canHighlight && onHighlightFaction) {
                            onHighlightFaction(p.faction_id);
                            onClose();
                          }
                        }}
                        onKeyDown={(e) => {
                          if (!canHighlight || !onHighlightFaction) return;
                          if (e.key === 'Enter' || e.key === ' ') {
                            e.preventDefault();
                            onHighlightFaction(p.faction_id);
                            onClose();
                          }
                        }}
                      >
                        <td style={{ fontWeight: 700, color: rank <= 3 ? '#fde047' : undefined }}>
                          #{rank}
                        </td>
                        <td>{p.username}</td>
                        <td>
                          {p.faction_id > 0 && p.faction_name ? (
                            <>
                              {p.faction_color_id !== null && (
                                <span
                                  class="color-dot"
                                  style={{ background: PALETTE_HEX[p.faction_color_id] ?? '#94a3b8' }}
                                />
                              )}
                              {p.faction_name}
                            </>
                          ) : (
                            <span style={{ color: 'var(--text-muted)' }}>無所属</span>
                          )}
                        </td>
                        <td style={{ fontWeight: 700 }}>{p.painted_count.toLocaleString()}</td>
                      </tr>
                    );
                  })
                ) : (
                  <tr>
                    <td colSpan={4} style={{ color: 'var(--text-muted)' }}>
                      {players.length === 0
                        ? '記録されているプレイヤーマスはまだありません。'
                        : '一致するプレイヤーが見つかりません。'}
                    </td>
                  </tr>
                )}
              </tbody>
            </table>
            </div>
            {rankedPlayers.length > visibleCount && (
              <div style={{ textAlign: 'center', marginTop: '8px' }}>
                <button
                  type="button"
                  class="btn btn-sm"
                  onClick={() => setVisibleCount((n) => n + 100)}
                >
                  さらに表示（残り {rankedPlayers.length - visibleCount} 件）
                </button>
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
}
