import { Campaign, CeasefireTiming, DiplomacyState, FactionSummary, WarEntry } from './protocol';

export interface DiplomacyClock {
  seasonId: number;
  mapGeneration: number;
  clockTicks: number;
}

/** 外交スナップショットまたは Tick 通知から確定 Tick 基準を抽出する */
export function extractDiplomacyClock(
  value:
    | {
        season_id?: unknown;
        map_generation?: unknown;
        clock_ticks?: unknown;
      }
    | null
    | undefined
): DiplomacyClock | null {
  if (!value) return null;
  const seasonId = Number(value.season_id);
  const mapGeneration = Number(value.map_generation);
  const clockTicks = Number(value.clock_ticks);
  if (
    !Number.isFinite(seasonId) ||
    !Number.isFinite(mapGeneration) ||
    !Number.isFinite(clockTicks) ||
    seasonId <= 0 ||
    mapGeneration < 0 ||
    clockTicks < 0
  ) {
    return null;
  }
  return { seasonId, mapGeneration, clockTicks };
}

/** 現在の確定 Tick 基準に対して incoming が切替・同一世代・古いのどれかを判定する */
export function compareDiplomacyClock(
  current: DiplomacyClock | null,
  incoming: DiplomacyClock
): 'accept-switch' | 'accept-same' | 'stale' {
  if (!current) return 'accept-switch';
  if (incoming.seasonId < current.seasonId) return 'stale';
  if (incoming.seasonId > current.seasonId) return 'accept-switch';
  if (incoming.mapGeneration < current.mapGeneration) return 'stale';
  if (incoming.mapGeneration > current.mapGeneration) return 'accept-switch';
  if (incoming.clockTicks < current.clockTicks) return 'stale';
  return 'accept-same';
}

/** 自勢力の有効な停戦相手 ID 集合を構築し、中身が同一なら前回の Set 参照を再利用する */
export function resolveStableTrucePartnerSet(
  prev: Set<number>,
  truces: readonly { faction_a: number; faction_b: number; remaining_ticks: number }[] | undefined,
  myFactionId: number
): Set<number> {
  const next = new Set<number>();
  if (myFactionId > 0 && truces) {
    for (const t of truces) {
      if (t.remaining_ticks <= 0) continue;
      if (t.faction_a === myFactionId) next.add(t.faction_b);
      else if (t.faction_b === myFactionId) next.add(t.faction_a);
    }
  }
  if (next.size === prev.size) {
    let same = true;
    for (const id of next) {
      if (!prev.has(id)) {
        same = false;
        break;
      }
    }
    if (same) return prev;
  }
  return next;
}

export interface AllianceSupport {
  // 0 は空き地。自勢力を除いた支援元のみを保持する。
  allies: Record<number, number[]>;
  members?: number[];
  invitations: number[];
}

/** 勢力・交戦相手ごとの参戦同盟マップ（値は自勢力を含む共有リスト） */
export type SeaSupplySupport = Record<string, readonly number[]>;

const seaSupplySupportCache = new WeakMap<DiplomacyState, SeaSupplySupport | undefined>();

/** 外交状態から全勢力分の海上補給用参戦同盟マップを構築する（サーバーの db::support::load と同一定義） */
export function resolveSeaSupplySupport(d: DiplomacyState): SeaSupplySupport | undefined {
  if (seaSupplySupportCache.has(d)) return seaSupplySupportCache.get(d);
  const alliances = d.alliances;
  const campaigns = d.campaigns;
  if (!alliances || alliances.length === 0 || !campaigns || campaigns.length === 0 || d.wars.length === 0) {
    seaSupplySupportCache.set(d, undefined);
    return undefined;
  }

  const allianceByFaction = new Map<number, number>();
  for (const a of alliances) {
    for (const fid of a.members) {
      allianceByFaction.set(fid, a.id);
    }
  }
  if (allianceByFaction.size < 2) {
    seaSupplySupportCache.set(d, undefined);
    return undefined;
  }

  const warsById = new Map<number, WarEntry[]>();
  for (const w of d.wars) {
    if (!w.war_id) continue;
    const list = warsById.get(w.war_id);
    if (list) list.push(w);
    else warsById.set(w.war_id, [w]);
  }

  const groups = new Map<string, Set<number>>();
  for (const c of campaigns) {
    const pairs = warsById.get(c.id);
    if (!pairs || pairs.length === 0) continue;
    const activeAllianceByMember = new Map<number, number>();
    for (const m of c.members) {
      if (!m.alive || !m.joined || !m.alliance_id) continue;
      if (allianceByFaction.get(m.id) !== m.alliance_id) continue;
      activeAllianceByMember.set(m.id, m.alliance_id);
    }
    if (activeAllianceByMember.size < 2) continue;

    for (const { faction_a: a, faction_b: b } of pairs) {
      const aAid = activeAllianceByMember.get(a);
      if (aAid !== undefined) {
        const key = `${aAid}:${c.id}:${b}`;
        let set = groups.get(key);
        if (!set) {
          set = new Set<number>();
          groups.set(key, set);
        }
        set.add(a);
      }
      const bAid = activeAllianceByMember.get(b);
      if (bAid !== undefined) {
        const key = `${bAid}:${c.id}:${a}`;
        let set = groups.get(key);
        if (!set) {
          set = new Set<number>();
          groups.set(key, set);
        }
        set.add(b);
      }
    }
  }

  const result: Record<string, number[]> = {};
  let hasEntry = false;
  for (const [groupKey, members] of groups) {
    if (members.size < 2) continue;
    const enemy = Number(groupKey.slice(groupKey.lastIndexOf(':') + 1));
    // 交戦ペアはシーズン内で一意。自勢力は発進港の判定時に除外する。
    const memberList = Array.from(members);
    hasEntry = true;
    for (const owner of memberList) {
      result[`${owner}:${enemy}`] = memberList;
    }
  }

  const finalResult = hasEntry ? result : undefined;
  seaSupplySupportCache.set(d, finalResult);
  return finalResult;
}
export function hasJoinInvitation(c: Campaign, fid: number, d: DiplomacyState) {
  const me = c.members.find(m => m.id === fid && m.attacking && !m.joined && m.alliance_id);
  const alliance = me && d.alliances?.find(a => a.id === me.alliance_id && a.members.includes(fid));
  if (!alliance) return false;
  const defenders = c.members.filter(m => !m.attacking && m.alive && m.leader);
  return defenders.length > 0 && !defenders.some(m => alliance.members.includes(m.id));
}

export function campaignOpponents(fid: number, diplomacy: Pick<DiplomacyState, 'wars' | 'truces'>) {
  const inTruce = new Set<number>();
  for (const pair of diplomacy.truces) {
    if (pair.faction_a === fid) inTruce.add(pair.faction_b);
    if (pair.faction_b === fid) inTruce.add(pair.faction_a);
  }
  const atWar = new Set<number>();
  for (const pair of diplomacy.wars) {
    if (pair.faction_a === fid) atWar.add(pair.faction_b);
    if (pair.faction_b === fid) atWar.add(pair.faction_a);
  }
  return { inTruce, atWar };
}

export function incomingAllianceRequests(d: DiplomacyState, fid: number) {
  if (!fid || !d.alliance_requests?.length) return [];
  const led = d.alliances?.find(a => a.members[0] === fid);
  return led ? d.alliance_requests.filter(r => r.alliance_id === led.id && r.faction_id !== fid) : [];
}

export function pendingDiplomacy(d: DiplomacyState, fid: number) {
  const invites = d.alliance_invites?.filter(i => i.faction_id === fid).length ?? 0;
  let opponents: ReturnType<typeof campaignOpponents> | undefined;
  const campaigns = (d.campaigns ?? []).filter(c => {
    if (c.offers.some(p => p.to === fid)) return true;
    if (!hasJoinInvitation(c, fid, d)) return false;
    const { inTruce, atWar } = opponents ??= campaignOpponents(fid, d);
    return c.members.some(m => !m.attacking && m.alive && m.leader && !inTruce.has(m.id) && !atWar.has(m.id));
  });
  return { invites, campaigns };
}

// ホバーや一括操作の各ステップから同じ外交情報を再利用する。
const supportCache = new WeakMap<DiplomacyState, { fid: number; result: AllianceSupport }>();
export function resolveSupport(d: DiplomacyState, fid: number, enabled = true): AllianceSupport | undefined {
  if (!enabled) {
    const support = resolveSupport(d, fid);
    // 支援を切っても同盟国への攻撃禁止と参戦要請は維持する。
    return support && { allies: { 0: [] }, members: support.allies[0], invitations: support.invitations };
  }
  const cached = supportCache.get(d);
  if (cached?.fid === fid) return cached.result;
  const alliance = d.alliances?.find(a => a.members.includes(fid));
  if (!alliance) return undefined;
  const allies: Record<number, number[]> = { 0: alliance.members.filter(id => id !== fid) };
  const invitations: number[] = [];
  const wars = new Map<number, WarEntry[]>();
  for (const w of d.wars) {
    if (!w.war_id) continue;
    const pairs = wars.get(w.war_id);
    if (pairs) pairs.push(w);
    else wars.set(w.war_id, [w]);
  }
  for (const c of d.campaigns ?? []) {
    const me = c.members.find(m => m.id === fid && m.alliance_id === alliance.id);
    if (!me) continue;
    const pairs = wars.get(c.id) ?? [];
    if (!me.joined) {
      if (hasJoinInvitation(c, fid, d)) {
        const { inTruce, atWar } = campaignOpponents(fid, d);
        const immediateDefenders = c.members
          .filter(m => !m.attacking && m.alive && m.leader && !inTruce.has(m.id) && !atWar.has(m.id))
          .map(m => m.id);
        if (immediateDefenders.length > 0) {
          invitations.push(...immediateDefenders);
        }
      }
      continue;
    }
    const sameSide = new Set(c.members.filter(m => m.alive && m.joined && m.alliance_id === alliance.id && m.id !== fid).map(m => m.id));
    const enemies = new Set<number>();
    for (const w of pairs) {
      if (w.faction_a === fid) enemies.add(w.faction_b);
      if (w.faction_b === fid) enemies.add(w.faction_a);
    }
    for (const { faction_a: a, faction_b: b } of pairs) {
      if (enemies.has(b) && sameSide.has(a)) (allies[b] ??= []).push(a);
      if (enemies.has(a) && sameSide.has(b)) (allies[a] ??= []).push(b);
    }
  }
  const result = { allies, invitations };
  supportCache.set(d, { fid, result });
  return result;
}

export function supportedDistance(fid: number, allies: readonly number[] | undefined, distance: (id: number) => number) {
  let best = distance(fid);
  if (allies) for (const id of allies) {
    const d = distance(id);
    if (d >= 0 && (best < 0 || d < best)) best = d;
  }
  return best;
}

export function warCount(wars: WarEntry[], campaigns: Campaign[] = []) {
  const parents = new Map(campaigns.map(c => [c.id, c.parent_id]));
  return new Set(wars.map(w => w.war_id == null ? w : parents.get(w.war_id) ?? w.war_id)).size;
}

export function ceasefireTiming(offer: CeasefireTiming) {
  return offer.expires_in == null || offer.effective_in == null ? ''
    : `（回答期限まで ${offer.expires_in} Tick ／ 発効まで ${offer.effective_in} Tick）`;
}

const warsByCampaignCache = new WeakMap<ReadonlyArray<WarEntry>, Map<number, WarEntry[]>>();

/** 戦争配列から war_id 別の索引を構築し、同一参照の間は再利用して全件×全件の照合を避ける */
export function groupWarsByCampaignId(wars: ReadonlyArray<WarEntry>): Map<number, WarEntry[]> {
  const cached = warsByCampaignCache.get(wars);
  if (cached) return cached;
  const map = new Map<number, WarEntry[]>();
  for (const w of wars) {
    if (w.war_id == null) continue;
    const list = map.get(w.war_id);
    if (list) list.push(w);
    else map.set(w.war_id, [w]);
  }
  warsByCampaignCache.set(wars, map);
  return map;
}

export function campaignStats(c: Campaign, wars: WarEntry[]) {
  const roster = new Map(c.members.map(m => [m.id, { ...m, enemies: [] as number[] }]));
  const joint = new Set<WarEntry>();
  const leaders = new Set<number>();
  for (const w of wars) {
    if (w.war_id !== c.id) continue;
    const a = roster.get(w.faction_a), b = roster.get(w.faction_b);
    if (!a || !b) continue;
    a.enemies.push(b.id);
    b.enemies.push(a.id);
    a.captured += w.faction_a_captures ?? 0;
    a.lost += w.faction_b_captures ?? 0;
    b.captured += w.faction_b_captures ?? 0;
    b.lost += w.faction_a_captures ?? 0;
    if (a.leader && b.leader && (a.alliance_id || b.alliance_id)) {
      joint.add(w);
      leaders.add(a.leader);
      leaders.add(b.leader);
    }
  }
  const members = Array.from(roster.values());
  const sum = (attack: boolean) => members.reduce((n, m) => n + (Boolean(m.attacking) === attack ? m.captured : 0), 0);
  return { roster, members, leaders, joint, attack: sum(true), defense: sum(false) };
}

export interface WarScope {
  immediate: number[];
  waiting: number[];
}

function normalizeWarScopeIds(ids: Iterable<number>): number[] {
  return Array.from(new Set(ids))
    .filter(id => Number.isInteger(id) && id > 0)
    .sort((a, b) => a - b);
}

/**
 * 即時交戦先・不可侵満了待ちの勢力ID集合を昇順・重複排除して決定論的 64-bit 版へ変換する。
 * サーバー (`server/src/db/wars.rs::compute_war_scope_version`) と同一の FNV-1a 64-bit 手順。
 */
export function computeWarScopeVersion(immediate: Iterable<number>, waiting: Iterable<number>): bigint {
  const FNV_OFFSET = 0xcbf29ce484222325n;
  const FNV_PRIME = 0x0100000001b3n;
  const MASK_64 = 0xffffffffffffffffn;
  let hash = FNV_OFFSET;
  for (const id of normalizeWarScopeIds(immediate)) {
    hash ^= BigInt(id);
    hash = (hash * FNV_PRIME) & MASK_64;
  }
  hash ^= 0xffffffffn;
  hash = (hash * FNV_PRIME) & MASK_64;
  for (const id of normalizeWarScopeIds(waiting)) {
    hash ^= BigInt(id);
    hash = (hash * FNV_PRIME) & MASK_64;
  }
  return hash;
}

/** 単発・一括の開戦確認時にサーバーへ照合させる即時交戦先・不可侵満了待ちの勢力ID集合を返す */
export function buildDeclareWarScope(
  d: Pick<DiplomacyState, 'wars' | 'truces' | 'alliances'>,
  fid: number,
  targets: readonly number[]
): WarScope {
  const { inTruce, atWar } = campaignOpponents(fid, d);
  const immediate = new Set<number>();
  const waiting = new Set<number>();
  for (const target of targets) {
    if (!Number.isInteger(target) || target <= 0 || inTruce.has(target) || atWar.has(target)) continue;
    const alliance = d.alliances?.find(a => a.members.includes(target));
    if (alliance && !alliance.members.includes(fid)) {
      for (const m of alliance.members) {
        if (atWar.has(m)) continue;
        if (inTruce.has(m)) waiting.add(m);
        else immediate.add(m);
      }
    } else {
      immediate.add(target);
    }
  }
  return {
    immediate: normalizeWarScopeIds(immediate),
    waiting: normalizeWarScopeIds(waiting),
  };
}

export function warWarning(d: DiplomacyState, fid: number, targets: number[], factions: ReadonlyMap<number, FactionSummary>) {
  if (!targets.length || !d.alliances?.length) return '';
  const { inTruce, atWar } = campaignOpponents(fid, d);
  const ids = new Set(targets.filter(id => !inTruce.has(id) && !atWar.has(id)));
  if (!ids.size) return '';
  const names = (list: number[]) => list.map(id => factions.get(id)?.name ?? '#' + id).join('・');
  const lines: string[] = [];
  for (const a of d.alliances) {
    if (a.members.includes(fid)) {
      if (a.members.length > 1) lines.push(`侵略側「${a.name}」の他の加盟国は任意参戦です。`);
    } else if (a.members.some(id => ids.has(id))) {
      // 既存の交戦ペアは元の戦役に残り、今回の一括停戦の対象にもならない。
      const immediate = a.members.filter(id => !inTruce.has(id) && !atWar.has(id));
      const waiting = a.members.filter(id => inTruce.has(id) && !atWar.has(id));
      const ongoing = a.members.filter(id => atWar.has(id));
      lines.push(`防衛側「${a.name}」は ${names(immediate)} が参戦します。`);
      if (waiting.length) lines.push(`停戦満了後に参戦予定　${names(waiting)}。`);
      if (ongoing.length) lines.push(`${names(ongoing)} とは別の戦争で交戦を継続します。`);
    }
  }
  return lines.join(' ');
}

export type ResolvedWarSides =
  | { known: true; attackerId: number; defenderId: number }
  | { known: false; factionA: number; factionB: number };

export type MyWarRole = 'attacker' | 'defender' | 'unknown';

/**
 * 戦争エントリから侵略側・防衛側の勢力IDを整合性検証付きで解決する。
 * 開戦記録が欠けている場合や不整合がある場合は判定不能（known: false）を返す。
 */
export function resolveWarSides(war: WarEntry): ResolvedWarSides {
  const { faction_a: fa, faction_b: fb, attacker_faction_id: att, defender_faction_id: def } = war;
  if (fa === fb) {
    return { known: false, factionA: fa, factionB: fb };
  }
  if (typeof att === 'number' && att === fa) {
    if (def != null && def !== fb) {
      return { known: false, factionA: fa, factionB: fb };
    }
    return { known: true, attackerId: fa, defenderId: fb };
  }
  if (typeof att === 'number' && att === fb) {
    if (def != null && def !== fa) {
      return { known: false, factionA: fa, factionB: fb };
    }
    return { known: true, attackerId: fb, defenderId: fa };
  }
  return { known: false, factionA: fa, factionB: fb };
}

export type WarCaptureStats =
  | {
      known: true;
      attackerId: number;
      defenderId: number;
      attackerCaptures: number;
      defenderCaptures: number;
    }
  | {
      known: false;
      factionA: number;
      factionB: number;
      factionACaptures: number;
      factionBCaptures: number;
    };

function normalizeCaptureCount(value?: number | null): number {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? Math.floor(value) : 0;
}

/**
 * 戦争エントリから双方の奪取マス数を侵略側・防衛側（不明時は faction_a / faction_b）に対応付けて返す。
 */
export function getWarCaptureStats(war: WarEntry): WarCaptureStats {
  const sides = resolveWarSides(war);
  const aCap = normalizeCaptureCount(war.faction_a_captures);
  const bCap = normalizeCaptureCount(war.faction_b_captures);
  if (!sides.known) {
    return {
      known: false,
      factionA: sides.factionA,
      factionB: sides.factionB,
      factionACaptures: aCap,
      factionBCaptures: bCap,
    };
  }
  const attackerCaptures = sides.attackerId === war.faction_a ? aCap : bCap;
  const defenderCaptures = sides.defenderId === war.faction_a ? aCap : bCap;
  return {
    known: true,
    attackerId: sides.attackerId,
    defenderId: sides.defenderId,
    attackerCaptures,
    defenderCaptures,
  };
}

/**
 * 自勢力視点での相手勢力ID・立場（侵略側 / 防衛側 / 不明）・奪ったマス数・奪われたマス数を返す。
 */
export function getMyWarPerspective(
  war: WarEntry,
  myFactionId: number
): { enemyId: number; myRole: MyWarRole; capturedCount: number; lostCount: number } {
  const enemyId = war.faction_a === myFactionId ? war.faction_b : war.faction_a;
  const aCap = normalizeCaptureCount(war.faction_a_captures);
  const bCap = normalizeCaptureCount(war.faction_b_captures);
  const capturedCount =
    myFactionId === war.faction_a ? aCap : myFactionId === war.faction_b ? bCap : 0;
  const lostCount =
    myFactionId === war.faction_a ? bCap : myFactionId === war.faction_b ? aCap : 0;
  const sides = resolveWarSides(war);
  if (!sides.known) {
    return { enemyId, myRole: 'unknown', capturedCount, lostCount };
  }
  if (sides.attackerId === myFactionId) {
    return { enemyId, myRole: 'attacker', capturedCount, lostCount };
  }
  if (sides.defenderId === myFactionId) {
    return { enemyId, myRole: 'defender', capturedCount, lostCount };
  }
  return { enemyId, myRole: 'unknown', capturedCount, lostCount };
}

export type WarCaptureAdvantage = 'left' | 'right' | 'even' | 'none';

export interface WarCaptureBarRatio {
  leftPct: number;
  rightPct: number;
  total: number;
  advantage: WarCaptureAdvantage;
}

/**
 * 奪取数バーの左右割合（0〜100%）と優勢側を算出する。
 * - 双方 0 のときは leftPct=0, rightPct=0, advantage='none'
 * - 片方のみ正のときは 100/0 または 0/100
 * - 双方正のときは視認性確保のため 4%〜96% にクランプする
 */
export function computeWarCaptureBarRatio(
  leftCount?: number | null,
  rightCount?: number | null
): WarCaptureBarRatio {
  const left = normalizeCaptureCount(leftCount);
  const right = normalizeCaptureCount(rightCount);
  const total = left + right;
  if (total === 0) {
    return { leftPct: 0, rightPct: 0, total: 0, advantage: 'none' };
  }
  const advantage: WarCaptureAdvantage =
    left > right ? 'left' : right > left ? 'right' : 'even';
  if (left === 0) {
    return { leftPct: 0, rightPct: 100, total, advantage };
  }
  if (right === 0) {
    return { leftPct: 100, rightPct: 0, total, advantage };
  }
  const rawLeft = (left / total) * 100;
  const leftPct = Math.min(96, Math.max(4, Math.round(rawLeft * 10) / 10));
  const rightPct = Math.round((100 - leftPct) * 10) / 10;
  return { leftPct, rightPct, total, advantage };
}
