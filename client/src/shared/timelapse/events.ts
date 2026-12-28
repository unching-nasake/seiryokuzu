import {
  Alliance,
  TimelapseAllianceHistoryEntry,
  TimelapseAllianceSnapshotEntry,
  TimelapseDiplomacySnapshot,
  TimelapseDiplomacySnapshotEntry,
  TimelapseEvent,
  TimelapseFactionMeta,
  TimelapseFrameMeta,
} from '../protocol';
/** 指定フレーム時点の勢力名を解決する（履歴がない場合は最新名へフォールバック） */
export function resolveTimelapseFactionName(
  faction: TimelapseFactionMeta | undefined,
  frameId: number | null | undefined
): string | undefined {
  if (!faction) return undefined;
  const history = faction.name_history;
  if (!history || history.length === 0 || frameId == null) {
    return faction.name;
  }
  let resolved: string | undefined;
  for (let i = 0; i < history.length; i++) {
    if (history[i].from_frame_id <= frameId) {
      resolved = history[i].name;
    } else {
      break;
    }
  }
  return resolved ?? history[0].name;
}

/** 指定フレーム時点の勢力代表色IDを解決する（履歴がない場合は最新色へフォールバック） */
export function resolveTimelapseFactionColorId(
  faction: TimelapseFactionMeta | undefined,
  frameId: number | null | undefined
): number {
  if (!faction) return 0;
  const history = faction.color_history;
  if (!history || history.length === 0 || frameId == null) {
    return faction.color_id;
  }
  let resolved: number | undefined;
  for (let i = 0; i < history.length; i++) {
    if (history[i].from_frame_id <= frameId) {
      resolved = history[i].color_id;
    } else {
      break;
    }
  }
  return resolved ?? history[0].color_id;
}

/** 指定フレーム時点の勢力代表色を反映した描画用勢力配列を返す */
export function resolveTimelapseFactionsForFrame(
  factions: readonly TimelapseFactionMeta[],
  frameId: number | null | undefined
): Array<{ id: number; color_id: number }> {
  return factions.map((f) => ({
    id: f.id,
    color_id: resolveTimelapseFactionColorId(f, frameId),
  }));
}

/** 指定フレーム時点の同盟一覧スナップショットを解決する（適用可能な履歴がない場合は外交スナップショットへフォールバック） */
export function resolveTimelapseAlliancesForFrame(
  history: readonly TimelapseAllianceHistoryEntry[] | undefined,
  frameId: number | null | undefined,
  diplomacySnapshots?: readonly TimelapseDiplomacySnapshotEntry[]
): Alliance[] {
  const resolved = resolveTimelapseRankingAlliances(history, diplomacySnapshots, frameId);
  return resolved ? (resolved as Alliance[]) : [];
}

/** ランキング集計用に指定フレームの同盟一覧を解決する。
 * 対象フレームに適用できる alliance_history を優先し、まだ適用できる履歴がなければ
 * そのフレームの外交スナップショットの alliances へフォールバックする。
 * 明示的な空配列（同盟なし・解散済み）と未記録（null）を区別する。
 */
export function resolveTimelapseRankingAlliances(
  allianceHistory: readonly TimelapseAllianceHistoryEntry[] | undefined,
  diplomacySnapshots: readonly TimelapseDiplomacySnapshotEntry[] | undefined,
  frameId: number | null | undefined
): readonly TimelapseAllianceSnapshotEntry[] | null {
  if (frameId == null) {
    return null;
  }
  if (allianceHistory && allianceHistory.length > 0) {
    let resolved: Alliance[] | undefined;
    for (let i = 0; i < allianceHistory.length; i++) {
      if (allianceHistory[i].from_frame_id <= frameId) {
        resolved = allianceHistory[i].alliances;
      } else {
        break;
      }
    }
    if (resolved !== undefined) {
      return resolved;
    }
  }
  const dipAlliances = resolveTimelapseDiplomacyState(diplomacySnapshots, frameId)?.alliances;
  return Array.isArray(dipAlliances) ? dipAlliances : null;
}

/** 指定フレーム時点の描画ルール（最大層数・同化必要Tick数）を解決する（旧録画はシーズン値へフォールバック） */
export function resolveTimelapseFrameRenderRules(
  frame: { max_layers?: number; assimilation_required_ticks?: number } | undefined,
  fallback: { max_layers: number; assimilation_required_ticks: number }
): { maxLayers: number; assimilationRequiredTicks: number } {
  const maxLayers =
    typeof frame?.max_layers === 'number' && Number.isFinite(frame.max_layers) && frame.max_layers > 0
      ? frame.max_layers
      : fallback.max_layers;
  const assimilationRequiredTicks =
    typeof frame?.assimilation_required_ticks === 'number' &&
    Number.isFinite(frame.assimilation_required_ticks) &&
    frame.assimilation_required_ticks > 0
      ? frame.assimilation_required_ticks
      : fallback.assimilation_required_ticks;
  return { maxLayers, assimilationRequiredTicks };
}

/** 指定フレーム時点の公開外交スナップショットを二分探索で解決する */
export function resolveTimelapseDiplomacyState(
  snapshots: readonly TimelapseDiplomacySnapshotEntry[] | undefined,
  frameId: number | null | undefined
): TimelapseDiplomacySnapshot | null {
  if (!snapshots || snapshots.length === 0 || frameId == null) {
    return null;
  }
  let lo = 0;
  let hi = snapshots.length - 1;
  let ans = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    if (snapshots[mid].from_frame_id <= frameId) {
      ans = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return ans >= 0 ? snapshots[ans].state : null;
}

/** 指定フレーム区間に起きた出来事と、そのフレーム時点までの累積出来事を解決する */
const EMPTY_TIMELAPSE_EVENTS: TimelapseEvent[] = [];
const cumulativeEventsCache = new WeakMap<
  readonly TimelapseEvent[],
  { lastEventId: number; result: TimelapseEvent[] }
>();

/** events (id 昇順) のうち id <= maxId を満たす要素数（upper bound）を二分探索で返す */
export function upperBoundEventId(events: readonly TimelapseEvent[], maxId: number): number {
  let lo = 0;
  let hi = events.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (events[mid].id <= maxId) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  return lo;
}

export function resolveTimelapseFrameEvents(
  events: readonly TimelapseEvent[] | undefined,
  frames: readonly Pick<TimelapseFrameMeta, 'id' | 'last_event_id'>[],
  index: number,
  options?: { includeCumulative?: boolean }
): { frameEvents: TimelapseEvent[]; cumulativeEvents: TimelapseEvent[] } {
  if (!events || events.length === 0 || index < 0 || index >= frames.length) {
    return { frameEvents: EMPTY_TIMELAPSE_EVENTS, cumulativeEvents: EMPTY_TIMELAPSE_EVENTS };
  }
  const currLast = frames[index]?.last_event_id;
  if (typeof currLast !== 'number' || currLast <= 0) {
    return { frameEvents: EMPTY_TIMELAPSE_EVENTS, cumulativeEvents: EMPTY_TIMELAPSE_EVENTS };
  }
  let prevLast = 0;
  for (let i = index - 1; i >= 0; i--) {
    const candidate = frames[i]?.last_event_id;
    if (typeof candidate === 'number') {
      prevLast = candidate;
      break;
    }
  }
  const endIdx = upperBoundEventId(events, currLast);
  const startIdx = prevLast > 0 ? upperBoundEventId(events, prevLast) : 0;
  const frameEvents =
    endIdx > startIdx ? events.slice(startIdx, endIdx) : EMPTY_TIMELAPSE_EVENTS;

  const includeCumulative = options?.includeCumulative !== false;
  if (!includeCumulative) {
    return { frameEvents, cumulativeEvents: EMPTY_TIMELAPSE_EVENTS };
  }
  if (endIdx === 0) {
    return { frameEvents, cumulativeEvents: EMPTY_TIMELAPSE_EVENTS };
  }
  const cached = cumulativeEventsCache.get(events);
  if (cached && cached.lastEventId === currLast) {
    return { frameEvents, cumulativeEvents: cached.result };
  }
  const cumulativeEvents = events.slice(0, endIdx);
  cumulativeEventsCache.set(events, { lastEventId: currLast, result: cumulativeEvents });
  return { frameEvents, cumulativeEvents };
}

/** 指定イベント ID が含まれる最初のフレームインデックスを返す（見つからない場合は null） */
export function findFrameIndexForEvent(
  frames: readonly Pick<TimelapseFrameMeta, 'last_event_id'>[],
  eventId: number
): number | null {
  for (let i = 0; i < frames.length; i++) {
    const lastId = frames[i]?.last_event_id;
    if (typeof lastId === 'number' && lastId >= eventId) {
      return i;
    }
  }
  return null;
}

/** 各イベント ID が最初に含まれた確定フレームの ID を単一走査 O(E + F) で構築する */
export function buildTimelapseEventFrameIdMap(
  events: readonly Pick<TimelapseEvent, 'id'>[] | undefined,
  frames: readonly Pick<TimelapseFrameMeta, 'id' | 'last_event_id'>[] | undefined
): Map<number, number> {
  const map = new Map<number, number>();
  if (!events || events.length === 0 || !frames || frames.length === 0) return map;
  let frameCursor = 0;
  for (let i = 0; i < events.length; i++) {
    const ev = events[i];
    while (frameCursor < frames.length) {
      const lastId = frames[frameCursor]?.last_event_id;
      if (typeof lastId === 'number' && lastId >= ev.id) break;
      frameCursor++;
    }
    if (frameCursor >= frames.length) break;
    map.set(ev.id, frames[frameCursor].id);
  }
  return map;
}

export interface TimelapseSeekbarEventMarker {
  index: number;
  kind: 'war' | 'extinct' | 'other';
}

/** シークバー背面表示用のイベントマーカー（フレーム単位に集約・優先度: extinct > war > other）を構築する */
export function buildTimelapseSeekbarEventMarkers(
  events: readonly TimelapseEvent[] | undefined,
  frames: readonly Pick<TimelapseFrameMeta, 'last_event_id'>[]
): TimelapseSeekbarEventMarker[] {
  if (!events || events.length === 0 || frames.length <= 1) return [];
  const byIndex = new Map<number, 'war' | 'extinct' | 'other'>();
  const priority = (k: 'war' | 'extinct' | 'other') => (k === 'extinct' ? 3 : k === 'war' ? 2 : 1);
  let frameCursor = 0;
  for (let i = 0; i < events.length; i++) {
    const ev = events[i];
    while (frameCursor < frames.length) {
      const lastId = frames[frameCursor]?.last_event_id;
      if (typeof lastId === 'number' && lastId >= ev.id) break;
      frameCursor++;
    }
    if (frameCursor >= frames.length) break;
    const markerKind: 'war' | 'extinct' | 'other' =
      ev.kind === 'faction_extinct' || ev.kind === 'faction_dissolved'
        ? 'extinct'
        : ev.kind === 'war_declared' || ev.kind === 'war_ended' || ev.kind === 'war_joined' || ev.kind === 'war_pair_started'
          ? 'war'
          : 'other';
    const existing = byIndex.get(frameCursor);
    if (!existing || priority(markerKind) > priority(existing)) {
      byIndex.set(frameCursor, markerKind);
    }
  }
  return Array.from(byIndex.entries(), ([index, kind]) => ({ index, kind }));
}

export interface FormattedTimelapseEvent {
  badge: string;
  tone: 'war' | 'peace' | 'alliance' | 'extinct' | 'cession' | 'faction';
  text: string;
}

/** タイムラプス出来事イベントを表示用バッジと日本語要約へ整形する */
export function formatTimelapseEventSummary(
  event: TimelapseEvent,
  factionMap: ReadonlyMap<number, TimelapseFactionMeta>,
  frameId: number | null | undefined
): FormattedTimelapseEvent {
  const fname = (fid: unknown, fallbackName?: unknown): string => {
    const id = typeof fid === 'number' ? fid : null;
    if (id != null && id > 0) {
      const resolved = resolveTimelapseFactionName(factionMap.get(id), frameId);
      if (resolved) return resolved;
      if (typeof fallbackName === 'string' && fallbackName) return fallbackName;
      return `勢力 #${id}`;
    }
    if (typeof fallbackName === 'string' && fallbackName) return fallbackName;
    return '不明勢力';
  };
  const savedOrFname = (fid: unknown, savedName: unknown): string => {
    if (typeof savedName === 'string' && savedName.trim().length > 0) {
      return savedName;
    }
    return fname(fid);
  };
  const p = event.payload ?? {};
  switch (event.kind) {
    case 'faction_created': {
      const actor = savedOrFname(p.faction_id ?? event.faction_a, p.name);
      return { badge: '建国', tone: 'faction', text: `${actor} が建国` };
    }
    case 'faction_seceded': {
      const actor = savedOrFname(p.faction_id ?? event.faction_a, p.name);
      const origin = savedOrFname(p.origin_faction_id ?? event.faction_b, p.origin_name);
      const cells = typeof p.seceded_cells === 'number' && p.seceded_cells > 0 ? p.seceded_cells : 0;
      const suffix = cells > 0 ? `（${cells.toLocaleString()}マス）` : '';
      return { badge: '独立', tone: 'faction', text: `${actor} が ${origin} から独立${suffix}` };
    }
    case 'faction_dissolved': {
      const actor = savedOrFname(p.faction_id ?? event.faction_a, p.name);
      if (p.reason === 'empty_faction') {
        return { badge: '解散', tone: 'extinct', text: `${actor} が無人・無領土のため解散` };
      }
      if (p.reason === 'admin_deleted') {
        return { badge: '解散', tone: 'extinct', text: `${actor} が管理者により削除` };
      }
      if (p.reason === 'leader_deleted') {
        return { badge: '解散', tone: 'extinct', text: `${actor} が勢力主削除により解散` };
      }
      return { badge: '解散', tone: 'extinct', text: `${actor} が解散` };
    }
    case 'war_declared': {
      const att = fname(p.attacker ?? event.faction_a);
      const def = fname(p.defender ?? event.faction_b);
      const defAllies = Array.isArray(p.auto_defenders) ? p.auto_defenders.length : 0;
      const suffix = defAllies > 0 ? `（防衛参戦 +${defAllies}）` : '';
      return { badge: '開戦', tone: 'war', text: `${att} が ${def} へ宣戦布告${suffix}` };
    }
    case 'war_pair_started':
      return { badge: '交戦', tone: 'war', text: `${fname(event.faction_a)} と ${fname(event.faction_b)} が不可侵満了で交戦開始` };
    case 'war_joined': {
      const actorId = typeof p.faction_id === 'number' ? p.faction_id : event.faction_a;
      const actor = fname(actorId);
      const entrants = Array.isArray(p.entrants)
        ? Array.from(new Set(p.entrants.filter((id): id is number => typeof id === 'number' && id > 0)))
        : [];
      const extraEntrants = entrants.filter((id) => id !== actorId);
      const reason = p.reason === 'truce_expired' ? '不可侵満了で自動参戦' : '同盟戦に参戦';
      if (extraEntrants.length > 0) {
        const extraNames = extraEntrants.map((id) => fname(id)).join('・');
        return { badge: '参戦', tone: 'war', text: `${actor} が${reason}（同時参戦: ${extraNames}）` };
      }
      return { badge: '参戦', tone: 'war', text: `${actor} が${reason}` };
    }
    case 'war_ended': {
      const aId = typeof p.a === 'number' ? p.a : event.faction_a;
      const bId = typeof p.b === 'number' ? p.b : event.faction_b;
      const aName = fname(aId);
      const bName = fname(bId);
      const aCap = typeof p.a_captures === 'number' ? p.a_captures : 0;
      const bCap = typeof p.b_captures === 'number' ? p.b_captures : 0;
      const removal = new Map([
        ['extinct', '滅亡'], ['dissolved', '自主解散'], ['admin_deleted', '管理者による削除'],
        ['leader_deleted', '勢力主の削除'], ['annexed', '併合'],
      ]).get(String(p.reason));
      const reasonLabel = removal ? `${removal}により終戦` : p.reason === 'joint_ceasefire' ? '一括停戦' : '停戦';
      return {
        badge: removal ? '終戦' : '停戦',
        tone: removal ? 'extinct' : 'peace',
        text: `${aName} vs ${bName} ${reasonLabel}（戦績 ${aCap}-${bCap}）`,
      };
    }
    case 'truce_expired': {
      const aName = fname(p.a ?? event.faction_a);
      const bName = fname(p.b ?? event.faction_b);
      const renewal = typeof p.remaining_ticks === 'number' && p.remaining_ticks > 0
        ? `（再設定後の残り${p.remaining_ticks}Tick）` : '';
      return { badge: '不可侵満了', tone: 'peace', text: `${aName}・${bName} の不可侵期間が終了${renewal}` };
    }
    case 'alliance_formed': {
      const founder = fname(p.founder_id ?? event.faction_a);
      const name = typeof p.name === 'string' && p.name ? `「${p.name}」` : '';
      return { badge: '同盟設立', tone: 'alliance', text: `${founder} が同盟${name}を設立` };
    }
    case 'alliance_joined': {
      const actor = fname(p.faction_id ?? event.faction_a);
      const name = typeof p.name === 'string' && p.name ? `「${p.name}」` : '同盟';
      return { badge: '同盟加盟', tone: 'alliance', text: `${actor} が${name}に加盟` };
    }
    case 'alliance_left': {
      const actor = fname(p.faction_id ?? event.faction_a);
      const name = typeof p.name === 'string' && p.name ? `「${p.name}」` : '同盟';
      const verb = p.reason === 'kick' ? 'から除名' : 'を脱退';
      return { badge: '同盟離脱', tone: 'alliance', text: `${actor} が${name}${verb}` };
    }
    case 'alliance_dissolved': {
      const name = typeof p.name === 'string' && p.name ? `「${p.name}」` : '同盟';
      return { badge: '同盟解散', tone: 'alliance', text: `同盟${name}が解散` };
    }
    case 'alliance_renamed': {
      const oldName = typeof p.old_name === 'string' ? p.old_name : '';
      const newName = typeof p.new_name === 'string' ? p.new_name : '';
      return { badge: '同盟改名', tone: 'alliance', text: `同盟「${oldName}」→「${newName}」` };
    }
    case 'protectorate_formed': {
      const suz = savedOrFname(p.suzerain_faction_id ?? event.faction_a, p.suzerain_name);
      const sub = savedOrFname(p.protectorate_faction_id ?? event.faction_b, p.protectorate_name);
      return { badge: '保護国成立', tone: 'alliance', text: `${sub} が ${suz} の保護国となった` };
    }
    case 'protectorate_ended': {
      const suz = savedOrFname(p.suzerain_faction_id ?? event.faction_a, p.suzerain_name);
      const sub = savedOrFname(p.protectorate_faction_id ?? event.faction_b, p.protectorate_name);
      let reason = '保護解除';
      switch (p.reason) {
        case 'independence': reason = '独立戦争を宣言'; break;
        case 'extinct': reason = '滅亡により終了'; break;
        case 'annexed': reason = '併合により終了'; break;
        case 'dissolved': reason = '自主解散により終了'; break;
        case 'admin_deleted': reason = '管理者による削除で終了'; break;
        case 'leader_deleted': reason = '勢力主の削除により終了'; break;
      }
      return { badge: '保護国終了', tone: 'alliance', text: `${suz}・${sub} の保護国関係が${reason}` };
    }
    case 'cession': {
      const fromName = savedOrFname(p.from_faction_id ?? event.faction_a, p.from_name);
      const toName = savedOrFname(p.to_faction_id ?? event.faction_b, p.to_name);
      const cells = typeof p.cell_count === 'number' ? p.cell_count : 0;
      const isAnnex = Boolean(p.is_annexation);
      return {
        badge: isAnnex ? '併合' : '割譲',
        tone: 'cession',
        text: isAnnex
          ? `${toName} が ${fromName} を併合（${cells.toLocaleString()}マス）`
          : `${fromName} → ${toName} へ ${cells.toLocaleString()}マス割譲`,
      };
    }
    case 'faction_extinct': {
      const actor = fname(p.faction_id ?? event.faction_a);
      const attackerId =
        typeof p.attacker_id === 'number' && p.attacker_id > 0
          ? p.attacker_id
          : typeof event.faction_b === 'number' && event.faction_b > 0
            ? event.faction_b
            : null;
      if (attackerId !== null) {
        return { badge: '滅亡', tone: 'extinct', text: `${actor} が ${fname(attackerId)} に滅ぼされた` };
      }
      return { badge: '滅亡', tone: 'extinct', text: `${actor} が滅亡` };
    }
    default:
      return { badge: '出来事', tone: 'alliance', text: event.kind };
  }
}
