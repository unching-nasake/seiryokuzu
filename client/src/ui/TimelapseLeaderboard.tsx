import { recordedCampaigns } from '../shared/timelapse/leaderboard';
import { memo } from 'preact/compat';
import { upperBoundEventId } from '../shared/timelapse/events';
import { useMemo, useState, useRef } from 'preact/hooks';
import {
  PALETTE_HEX,
  TimelapseAllianceSnapshotEntry,
  TimelapseDiplomacySnapshot,
  TimelapseEvent,
  TimelapseFactionMeta,
  TimelapseWarSnapshotEntry,
} from '../shared/protocol';
import {
  buildTimelapseAllianceLeaderboardRows,
  buildTimelapseLeaderboardRows,
  formatTimelapseEventSummary,
  resolveTimelapseFactionColorId,
  resolveTimelapseFactionName,
  TimelapseLeaderboardScope,
  TimelapseLeaderboardState,
} from '../shared/timelapse';

const DEFAULT_VISIBLE_LIMIT = 10;
const PAGE_SIZE = 40;

const EventRow = memo(function EventRow({ ev, factionMap, eventFrameId, isCurrent, seek }: {
  ev: TimelapseEvent;
  factionMap: ReadonlyMap<number, TimelapseFactionMeta>;
  eventFrameId: number;
  isCurrent: boolean;
  seek: { current: ((id: number) => void) | undefined };
}) {
  const formatted = useMemo(() => formatTimelapseEventSummary(ev, factionMap, eventFrameId),
    [ev, factionMap, eventFrameId]);
  return (
    <li key={ev.id} class={`tl-event-item ${isCurrent ? 'is-current' : ''}`}>
      <button
        type="button"
        class="tl-event-btn"
        title="クリックしてこの出来事のフレームへ移動"
        onClick={() => seek.current?.(ev.id)}
      >
        <span class={`tl-event-badge tone-${formatted.tone}`}>{formatted.badge}</span>
        <span class="tl-event-tick">T#{ev.tick_number}</span>
        <span class="tl-event-text">{formatted.text}</span>
      </button>
    </li>
  );
});

type LeaderboardTab = 'ranking' | 'diplomacy' | 'events';
type EventFilter = 'all' | 'war' | 'other';

export interface TimelapseLeaderboardProps {
  state: TimelapseLeaderboardState | null;
  displayedFrameId: number | null;
  factionMap: ReadonlyMap<number, TimelapseFactionMeta>;
  standaloneMode?: boolean;
  onClose?: () => void;
  diplomacySnapshot?: TimelapseDiplomacySnapshot | null;
  hasDiplomacyData?: boolean;
  alliances?: readonly TimelapseAllianceSnapshotEntry[] | null;
  prevAlliances?: readonly TimelapseAllianceSnapshotEntry[] | null;
  hasAllianceData?: boolean;
  frameEvents?: readonly TimelapseEvent[];
  cumulativeEvents?: readonly TimelapseEvent[];
  lastEventId?: number;
  eventFrameIdMap?: ReadonlyMap<number, number>;
  onSeekToEvent?: (eventId: number) => void;
}

/** タイムラプス再生中に画面右上へ半透明表示する勢力・同盟ランキング・情勢・出来事オーバーレイ */
export function TimelapseLeaderboard({
  state,
  displayedFrameId,
  factionMap,
  standaloneMode = false,
  onClose,
  diplomacySnapshot = null,
  hasDiplomacyData = false,
  alliances: alliancesProp,
  prevAlliances = null,
  hasAllianceData = false,
  frameEvents = [],
  cumulativeEvents = [],
  lastEventId,
  eventFrameIdMap,
  onSeekToEvent,
}: TimelapseLeaderboardProps) {
  const [showAll, setShowAll] = useState(false);
  const [activeTab, setActiveTab] = useState<LeaderboardTab>('ranking');
  const [rankingScope, setRankingScope] = useState<TimelapseLeaderboardScope>('faction');
  const [eventFilter, setEventFilter] = useState<EventFilter>('all');

  // 初回の展開失敗時や再表示直後に、未集計の数値や別フレームの順位を出さない。
  const visible = state?.frameId === displayedFrameId ? state : null;

  const wars = diplomacySnapshot?.wars ?? [];
  const campaigns = diplomacySnapshot?.campaigns ?? [];
  const truces = diplomacySnapshot?.truces ?? [];
  const diplomacyAlliances = diplomacySnapshot?.alliances ?? [];
  const rankingAlliances =
    alliancesProp === undefined ? (diplomacySnapshot?.alliances ?? null) : alliancesProp;
  const showScopeToggle = hasAllianceData || (rankingAlliances?.length ?? 0) > 0;
  const effectiveScope: TimelapseLeaderboardScope = showScopeToggle ? rankingScope : 'faction';

  const factionRows = useMemo(
    () =>
      visible && effectiveScope === 'faction'
        ? buildTimelapseLeaderboardRows(
            visible.current,
            visible.prev,
            factionMap,
            visible.frameId,
            showAll ? undefined : DEFAULT_VISIBLE_LIMIT
          )
        : [],
    [visible, effectiveScope, factionMap, showAll]
  );

  const allianceLeaderboard = useMemo(
    () =>
      visible && effectiveScope === 'alliance'
        ? buildTimelapseAllianceLeaderboardRows(
            visible.current,
            visible.prev,
            factionMap,
            visible.frameId,
            rankingAlliances,
            prevAlliances,
            showAll ? undefined : DEFAULT_VISIBLE_LIMIT
          )
        : { rows: [], totalAllianceCount: 0, totalSoloFactionCount: 0, totalRowCount: 0 },
    [visible, effectiveScope, factionMap, rankingAlliances, prevAlliances, showAll]
  );

  const effectiveTab: LeaderboardTab = hasDiplomacyData ? activeTab : 'ranking';

  const protectorates = diplomacySnapshot?.protectorates ?? [];
  const atWarSet = useMemo(() => {
    const s = new Set<number>();
    for (const w of wars) {
      s.add(w.a);
      s.add(w.b);
    }
    return s;
  }, [wars]);

  const allianceByFaction = useMemo(() => {
    const m = new Map<number, { name: string; colorId: number }>();
    for (const al of rankingAlliances ?? []) {
      for (const fid of al.members) {
        m.set(fid, { name: al.name, colorId: al.color_id });
      }
    }
    return m;
  }, [rankingAlliances]);

  const frameEventIdSet = useMemo(() => new Set(frameEvents.map((e) => e.id)), [frameEvents]);

  const [page, setPage] = useState(0);
  const seek = useRef(onSeekToEvent);
  seek.current = onSeekToEvent;
  const open = effectiveTab === 'events' && !!visible;
  // メタデータは両版とも ID 昇順。再生位置を変えても分類結果を使い回す。
  const index = useMemo(() => {
    let classified: { war: TimelapseEvent[]; other: TimelapseEvent[] } | undefined;
    return (filter: EventFilter) => {
      if (filter === 'all') return cumulativeEvents;
      if (classified) return classified[filter];
      const war: TimelapseEvent[] = [];
      const other: TimelapseEvent[] = [];
      for (const ev of cumulativeEvents) {
        const kind = ev.kind;
        const isWar = kind === 'war_declared' || kind === 'war_joined' ||
          kind === 'war_pair_started' || kind === 'war_ended';
        (isWar ? war : other).push(ev);
      }
      classified = { war, other };
      return classified[filter];
    };
  }, [cumulativeEvents]);
  const filteredEvents = open ? index(eventFilter) : [];
  const end = lastEventId === undefined ? filteredEvents.length : upperBoundEventId(filteredEvents, lastEventId);
  const pages = Math.ceil(end / PAGE_SIZE);
  const currentPage = Math.max(0, Math.min(page, pages - 1));

  if (!visible) return null;
  const { current, tickNumber, frameId } = visible;
  const totalFactions = current.entries.length;
  const occupiedPct =
    current.totalLandCells > 0
      ? ((current.occupiedCells / current.totalLandCells) * 100).toFixed(1)
      : '0.0';

  const getFactionName = (fid: number) =>
    resolveTimelapseFactionName(factionMap.get(fid), frameId) ?? `勢力 #${fid}`;
  const getFactionColor = (fid: number) =>
    PALETTE_HEX[resolveTimelapseFactionColorId(factionMap.get(fid), frameId)] ?? '#94a3b8';

  const renderWarPair = (w: TimelapseWarSnapshotEntry, key: string) => {
    const aName = getFactionName(w.a);
    const bName = getFactionName(w.b);
    const aColor = getFactionColor(w.a);
    const bColor = getFactionColor(w.b);
    const total = w.a_captures + w.b_captures;
    const aPct = total > 0 ? (w.a_captures / total) * 100 : 50;
    return (
      <div key={key} class="tl-war-pair">
        <div class="tl-war-sides">
          <span class="tl-war-side" title={aName}>
            <span class="tl-lb-dot" style={{ background: aColor }} />
            <span class="tl-war-name">{aName}</span>
            {w.attacker === w.a && <span class="tl-war-role">攻</span>}
          </span>
          <span class="tl-war-score">
            {w.a_captures} - {w.b_captures}
          </span>
          <span class="tl-war-side is-right" title={bName}>
            {w.attacker === w.b && <span class="tl-war-role">攻</span>}
            <span class="tl-war-name">{bName}</span>
            <span class="tl-lb-dot" style={{ background: bColor }} />
          </span>
        </div>
        <div class="tl-war-bar" aria-label={`戦績 ${aName} ${w.a_captures} 対 ${bName} ${w.b_captures}`}>
          <div class="tl-war-bar-a" style={{ width: `${aPct}%`, background: aColor }} />
          <div class="tl-war-bar-b" style={{ width: `${100 - aPct}%`, background: bColor }} />
        </div>
      </div>
    );
  };

  // 同盟戦に属する戦争ペアと単独戦ペアを分ける
  const campaignIds = new Set(campaigns.map((c) => c.id));
  const warsByCampaign = new Map<number, TimelapseWarSnapshotEntry[]>();
  const soloWars: TimelapseWarSnapshotEntry[] = [];
  for (const w of wars) {
    if (w.war_id !== undefined && campaignIds.has(w.war_id)) {
      const arr = warsByCampaign.get(w.war_id);
      if (arr) arr.push(w);
      else warsByCampaign.set(w.war_id, [w]);
    } else {
      soloWars.push(w);
    }
  }

  return (
    <aside
      class={`timelapse-leaderboard ${standaloneMode ? 'is-standalone' : ''} ${hasDiplomacyData ? 'has-diplomacy' : ''}`}
      aria-label="タイムラプス勢力ランキング・情勢"
      onPointerDown={(e) => e.stopPropagation()}
      onWheel={(e) => e.stopPropagation()}
    >
      <div class="tl-lb-header">
        <div class="tl-lb-title-group">
          <span class="tl-lb-title">
            {effectiveTab === 'ranking'
              ? effectiveScope === 'alliance'
                ? '同盟ランキング'
                : '勢力ランキング'
              : effectiveTab === 'diplomacy'
                ? '戦争・情勢'
                : '出来事'}
          </span>
          <span class="tl-lb-tick">T#{tickNumber}</span>
        </div>
        {onClose && (
          <button
            type="button"
            class="tl-lb-close"
            title="リーダーボードを閉じる"
            aria-label="リーダーボードを閉じる"
            onClick={onClose}
          >
            ×
          </button>
        )}
      </div>

      {hasDiplomacyData && (
        <div class="tl-lb-tabs" role="tablist" aria-label="表示切替">
          <button
            type="button"
            role="tab"
            aria-selected={effectiveTab === 'ranking'}
            class={`tl-lb-tab ${effectiveTab === 'ranking' ? 'is-active' : ''}`}
            onClick={() => setActiveTab('ranking')}
          >
            ランキング
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={effectiveTab === 'diplomacy'}
            class={`tl-lb-tab ${effectiveTab === 'diplomacy' ? 'is-active' : ''}`}
            onClick={() => setActiveTab('diplomacy')}
          >
            情勢{wars.length > 0 ? ` (${wars.length})` : ''}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={effectiveTab === 'events'}
            class={`tl-lb-tab ${effectiveTab === 'events' ? 'is-active' : ''}`}
            onClick={() => setActiveTab('events')}
          >
            出来事{frameEvents.length > 0 ? ` (+${frameEvents.length})` : ''}
          </button>
        </div>
      )}

      {effectiveTab === 'ranking' && (
        <>
          {showScopeToggle && (
            <div class="tl-lb-scope" role="group" aria-label="ランキング集計単位">
              <button
                type="button"
                aria-pressed={effectiveScope === 'faction'}
                class={`tl-lb-scope-btn ${effectiveScope === 'faction' ? 'is-active' : ''}`}
                onClick={() => setRankingScope('faction')}
              >
                勢力
              </button>
              <button
                type="button"
                aria-pressed={effectiveScope === 'alliance'}
                class={`tl-lb-scope-btn ${effectiveScope === 'alliance' ? 'is-active' : ''}`}
                onClick={() => setRankingScope('alliance')}
              >
                同盟
              </button>
            </div>
          )}

          {effectiveScope === 'faction' ? (
            factionRows.length === 0 ? (
              <div class="tl-lb-empty">領土を持つ勢力がありません</div>
            ) : (
              <ol class="tl-lb-list">
                {factionRows.map((row) => {
                  const color = PALETTE_HEX[row.colorId] ?? '#94a3b8';
                  const inWar = hasDiplomacyData && atWarSet.has(row.factionId);
                  const ally = allianceByFaction.get(row.factionId);
                  return (
                    <li key={row.factionId} class="tl-lb-row">
                      <div
                        class="tl-lb-bar"
                        style={{ width: `${Math.max(2, row.leaderRatioPct)}%`, background: color }}
                      />
                      <span class="tl-lb-rank">{row.rank}</span>
                      <span class="tl-lb-rank-move" aria-hidden="true">
                        {row.isNew ? (
                          <span class="tl-lb-rank-new">NEW</span>
                        ) : row.rankDelta !== null && row.rankDelta > 0 ? (
                          <span class="tl-lb-rank-up">▲{row.rankDelta}</span>
                        ) : row.rankDelta !== null && row.rankDelta < 0 ? (
                          <span class="tl-lb-rank-down">▼{Math.abs(row.rankDelta)}</span>
                        ) : null}
                      </span>
                      <span class="tl-lb-dot" style={{ background: color }} />
                      <span
                        class="tl-lb-name"
                        title={`${row.name} (${row.sharePct.toFixed(1)}%)${ally ? ` · 同盟: ${ally.name}` : ''}${inWar ? ' · 交戦中' : ''}`}
                      >
                        {ally && (
                          <span
                            class="tl-lb-ally-dot"
                            style={{ background: PALETTE_HEX[ally.colorId] ?? '#38bdf8' }}
                            title={`同盟: ${ally.name}`}
                          />
                        )}
                        {row.name}
                        {inWar && (
                          <span class="tl-lb-war-badge" title="交戦中" aria-label="交戦中">
                            ⚔
                          </span>
                        )}
                      </span>
                      <span class="tl-lb-count">{row.territoryCount.toLocaleString()}</span>
                      <span class="tl-lb-delta">
                        {row.deltaCells !== null && row.deltaCells !== 0 ? (
                          <span class={row.deltaCells > 0 ? 'tl-lb-delta-up' : 'tl-lb-delta-down'}>
                            {row.deltaCells > 0 ? `+${row.deltaCells}` : `${row.deltaCells}`}
                          </span>
                        ) : null}
                      </span>
                    </li>
                  );
                })}
              </ol>
            )
          ) : allianceLeaderboard.rows.length === 0 ? (
            <div class="tl-lb-empty">領土を持つ同盟・勢力がありません</div>
          ) : (
            <ol class="tl-lb-list">
              {allianceLeaderboard.rows.map((row) => {
                const color = PALETTE_HEX[row.colorId] ?? '#94a3b8';
                const inWar =
                  hasDiplomacyData && row.memberIds.some((fid) => atWarSet.has(fid));
                const memberNames = row.isAlliance
                  ? row.memberIds.map((fid) => getFactionName(fid)).join('・')
                  : '';
                return (
                  <li key={row.key} class="tl-lb-row">
                    <div
                      class="tl-lb-bar"
                      style={{ width: `${Math.max(2, row.leaderRatioPct)}%`, background: color }}
                    />
                    <span class="tl-lb-rank">{row.rank}</span>
                    <span class="tl-lb-rank-move" aria-hidden="true">
                      {row.isNew ? (
                        <span class="tl-lb-rank-new">NEW</span>
                      ) : row.rankDelta !== null && row.rankDelta > 0 ? (
                        <span class="tl-lb-rank-up">▲{row.rankDelta}</span>
                      ) : row.rankDelta !== null && row.rankDelta < 0 ? (
                        <span class="tl-lb-rank-down">▼{Math.abs(row.rankDelta)}</span>
                      ) : null}
                    </span>
                    <span
                      class={`tl-lb-dot ${row.isAlliance ? 'is-alliance' : ''}`}
                      style={{ background: color }}
                    />
                    <span
                      class="tl-lb-name"
                      title={
                        row.isAlliance
                          ? `${row.name} (${row.sharePct.toFixed(1)}%) · ${row.memberCount}勢力: ${memberNames}${inWar ? ' · 交戦中' : ''}`
                          : `${row.name} (${row.sharePct.toFixed(1)}%)${inWar ? ' · 交戦中' : ''}`
                      }
                    >
                      {row.name}
                      {row.isAlliance && (
                        <span class="tl-lb-member-count" title={`加盟 ${row.memberCount}勢力`}>
                          {row.memberCount}
                        </span>
                      )}
                      {inWar && (
                        <span class="tl-lb-war-badge" title="交戦中" aria-label="交戦中">
                          ⚔
                        </span>
                      )}
                    </span>
                    <span class="tl-lb-count">{row.territoryCount.toLocaleString()}</span>
                    <span class="tl-lb-delta">
                      {row.deltaCells !== null && row.deltaCells !== 0 ? (
                        <span class={row.deltaCells > 0 ? 'tl-lb-delta-up' : 'tl-lb-delta-down'}>
                          {row.deltaCells > 0 ? `+${row.deltaCells}` : `${row.deltaCells}`}
                        </span>
                      ) : null}
                    </span>
                  </li>
                );
              })}
            </ol>
          )}

          {(() => {
            const totalRows =
              effectiveScope === 'alliance' ? allianceLeaderboard.totalRowCount : totalFactions;
            const summaryLabel =
              effectiveScope === 'alliance'
                ? allianceLeaderboard.totalAllianceCount > 0 &&
                  allianceLeaderboard.totalSoloFactionCount > 0
                  ? `${allianceLeaderboard.totalAllianceCount}同盟・${allianceLeaderboard.totalSoloFactionCount}単独`
                  : allianceLeaderboard.totalAllianceCount > 0
                    ? `${allianceLeaderboard.totalAllianceCount}同盟`
                    : `${allianceLeaderboard.totalSoloFactionCount}勢力`
                : `${totalFactions}勢力`;
            return (
              <div class="tl-lb-footer">
                <span class="tl-lb-summary">
                  {summaryLabel} · 支配 {occupiedPct}%
                </span>
                {totalRows > DEFAULT_VISIBLE_LIMIT && (
                  <button
                    type="button"
                    class="tl-lb-toggle-all"
                    onClick={() => setShowAll((v) => !v)}
                  >
                    {showAll ? `上位${DEFAULT_VISIBLE_LIMIT}件` : `全${totalRows}件`}
                  </button>
                )}
              </div>
            );
          })()}
        </>
      )}

      {effectiveTab === 'diplomacy' && (
        <div class="tl-dip-body">
          <section class="tl-dip-section">
            <div class="tl-dip-section-title">交戦中 ({warsByCampaign.size + soloWars.length})</div>
            {wars.length === 0 ? (
              <div class="tl-dip-empty">進行中の戦争はありません</div>
            ) : (
              <div class="tl-dip-list">
                {recordedCampaigns(campaigns, warsByCampaign).map(({ id, sources, scores }) => {
                  if (!sources.some(s => warsByCampaign.has(s.id))) return null;
                  const c = sources[0];
                  const name = (s: typeof c, id: number) => s.members?.find(m => m.fid === id)?.name ?? getFactionName(id);
                  const attack = c.parent_attack_name ?? c.attack_name ?? (c.origin ? name(c, c.origin) : '攻撃側');
                  const defense = c.parent_defense_name ?? c.defense_name ?? (c.target ? name(c, c.target) : '防衛側');
                  return (
                    <div key={id} class="tl-campaign-group">
                      <div class="tl-campaign-title">{attack} vs {defense}</div>
                      {sources.map(s => (
                        <div key={s.id}>
                          {sources.length > 1 && <strong>戦線 #{s.id} {s.origin && name(s, s.origin)} vs {s.target && name(s, s.target)}{s.archived ? '（終戦）' : ''}</strong>}
                          {warsByCampaign.get(s.id)?.map(w => renderWarPair(w, `c-${s.id}-${w.a}-${w.b}`))}
                        </div>
                      ))}
                      {Array.from(scores, ([fid, score]) => (
                        <div key={fid}>{getFactionName(fid)}　奪取 {score.captured.toLocaleString()} ／ 被奪取 {score.lost.toLocaleString()}</div>
                      ))}
                    </div>
                  );
                })}
                {soloWars.map((w) => renderWarPair(w, `s-${w.a}-${w.b}`))}
              </div>
            )}
          </section>

          <section class="tl-dip-section">
            <div class="tl-dip-section-title">同盟 ({diplomacyAlliances.length})</div>
            {diplomacyAlliances.length === 0 ? (
              <div class="tl-dip-empty">同盟はありません</div>
            ) : (
              <div class="tl-dip-list">
                {diplomacyAlliances.map((al) => (
                  <div key={al.id} class="tl-alliance-item">
                    <div class="tl-alliance-head">
                      <span
                        class="tl-lb-dot"
                        style={{ background: PALETTE_HEX[al.color_id] ?? '#38bdf8' }}
                      />
                      <span class="tl-alliance-name">{al.name}</span>
                      <span class="tl-alliance-count">{al.members.length}勢力</span>
                    </div>
                    <div class="tl-alliance-members">
                      {al.members.map((fid) => getFactionName(fid)).join('・')}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </section>

          <section class="tl-dip-section">
            <div class="tl-dip-section-title">保護国 ({protectorates.length})</div>
            {protectorates.length === 0 ? (
              <div class="tl-dip-empty">保護国関係はありません</div>
            ) : (
              <div class="tl-dip-list">
                {protectorates.map((pr) => (
                  <div key={`${pr.suzerain}-${pr.protectorate}`} class="tl-truce-item">
                    <span class="tl-truce-names">
                      宗主 {getFactionName(pr.suzerain)} → 保護 {getFactionName(pr.protectorate)}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </section>

          <section class="tl-dip-section">
            <div class="tl-dip-section-title">不可侵 ({truces.length})</div>
            {truces.length === 0 ? (
              <div class="tl-dip-empty">不可侵条約はありません</div>
            ) : (
              <div class="tl-dip-list">
                {truces.map((tr) => {
                  const rem = Math.max(0, tr.expires_tick - tickNumber);
                  return (
                    <div key={`${tr.a}-${tr.b}`} class="tl-truce-item">
                      <span class="tl-truce-names">
                        {getFactionName(tr.a)} ・ {getFactionName(tr.b)}
                      </span>
                      <span class="tl-truce-rem">残{rem}T</span>
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        </div>
      )}

      {effectiveTab === 'events' && (
        <div class="tl-events-body">
          <div class="tl-events-filter">
            {([
              ['all', 'すべて'],
              ['war', '戦争'],
              ['other', '外交・他'],
            ] as const).map(([key, label]) => (
              <button
                key={key}
                type="button"
                class={`tl-events-filter-btn ${eventFilter === key ? 'is-active' : ''}`}
                onClick={() => { setPage(0); setEventFilter(key); }}
              >
                {label}
              </button>
            ))}
          </div>
          {pages > 1 && (
            <div class="tl-events-filter">
              <button type="button" class="tl-events-filter-btn" disabled={!currentPage}
                onClick={() => setPage(currentPage - 1)}>新しい出来事</button>
              <span>{currentPage + 1} / {pages}</span>
              <button type="button" class="tl-events-filter-btn" disabled={currentPage + 1 >= pages}
                onClick={() => setPage(currentPage + 1)}>古い出来事</button>
            </div>
          )}
          {end === 0 ? (
            <div class="tl-lb-empty">この時点までの出来事はありません</div>
          ) : (
            <ul class="tl-events-list">
              {filteredEvents.slice(Math.max(0, end - (currentPage + 1) * PAGE_SIZE), end - currentPage * PAGE_SIZE).reverse().map(ev => (
                <EventRow key={ev.id} ev={ev} factionMap={factionMap}
                  eventFrameId={eventFrameIdMap?.get(ev.id) ?? frameId}
                  isCurrent={frameEventIdSet.has(ev.id)} seek={seek} />
              ))}
            </ul>
          )}
        </div>
      )}
    </aside>
  );
}
