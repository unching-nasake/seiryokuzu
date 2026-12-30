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
  // 支援ON時の同盟国のみ。保護関係だけでは重ね塗りできない。
  reinforceAllies?: number[];
  // 0 は空き地。自勢力を除いた支援元のみを保持する。
  allies: Record<number, number[]>;
  // 攻撃禁止（不可侵）対象ID。間接不可侵（同盟国の保護国・宗主国の同盟国）も含む。
  members?: number[];
  invitations: number[];
}

/** 勢力・交戦相手ごとの参戦同盟マップ（値は自勢力を含む共有リスト） */
export type SeaSupplySupport = Record<string, readonly number[]>;

const seaSupplySupportCache = new WeakMap<DiplomacyState, SeaSupplySupport | undefined>();

export function getSuzerainId(
  d: Pick<DiplomacyState, 'protectorates'> | undefined,
  fid: number
): number | null {
  if (!fid || !d?.protectorates?.length) return null;
  const rel = d.protectorates.find(p => p.protectorate_faction_id === fid);
  return rel ? rel.suzerain_faction_id : null;
}

export function getProtectorateIds(
  d: Pick<DiplomacyState, 'protectorates'> | undefined,
  fid: number
): number[] {
  if (!fid || !d?.protectorates?.length) return [];
  return d.protectorates
    .filter(p => p.suzerain_faction_id === fid)
    .map(p => p.protectorate_faction_id);
}

export function isProtectorateRelation(
  d: Pick<DiplomacyState, 'protectorates'> | undefined,
  a: number,
  b: number
): boolean {
  if (!a || !b || a === b || !d?.protectorates?.length) return false;
  return d.protectorates.some(
    p =>
      (p.suzerain_faction_id === a && p.protectorate_faction_id === b) ||
      (p.suzerain_faction_id === b && p.protectorate_faction_id === a)
  );
}

export function isBlockedByProtectorateAlliance(
  d: Pick<DiplomacyState, 'protectorates' | 'alliances'> | undefined,
  a: number,
  b: number
): boolean {
  if (!a || !b || a === b || !d?.protectorates?.length || !d?.alliances?.length) return false;
  const check = (protFid: number, otherFid: number) => {
    const suz = getSuzerainId(d, protFid);
    if (!suz) return false;
    return d.alliances!.some(al => al.members.includes(suz) && al.members.includes(otherFid));
  };
  return check(a, b) || check(b, a);
}

export function isProtectorateNonAggression(
  d: Pick<DiplomacyState, 'protectorates' | 'alliances'> | undefined,
  a: number,
  b: number
): boolean {
  return isProtectorateRelation(d, a, b) || isBlockedByProtectorateAlliance(d, a, b);
}

export function nonAggressionBlockReason(
  support: AllianceSupport | undefined,
  targetFactionId: number
): string {
  if (support?.allies[0]?.length && !support.allies[0].includes(targetFactionId)) {
    return '同盟国の保護国・宗主国の同盟国は攻撃できません';
  }
  return '同盟国・保護関係にある勢力は攻撃できません';
}

export function incomingProtectorateProposals(d: DiplomacyState, fid: number) {
  if (!fid || !d.protectorate_proposals?.length) return [];
  return d.protectorate_proposals.filter(
    p =>
      (p.initiated_by === 'suzerain' && p.protectorate_faction_id === fid) ||
      (p.initiated_by === 'protectorate' && p.suzerain_faction_id === fid)
  );
}

export interface ProtectorateApImpact {
  role: 'suzerain' | 'protectorate' | 'none';
  tributePct: number;
  /** 保護国時: 宗主国ID / 宗主国時: 保護国ID一覧 */
  suzerainId?: number;
  protectorateIds?: number[];
  /** 保護国時の実効補充範囲、または宗主国時の1人あたり上乗せ見込範囲 */
  minDelta: number;
  maxDelta: number;
}

/** 保護国システムによるAP補充増減見込み（AP上納は廃止済みのため常に0。勢力ポイント純利益の50%移転は別表示） */
export function computeProtectorateApImpact(
  d: Pick<DiplomacyState, 'protectorates' | 'protectorate_point_tribute_pct'> | undefined,
  _factions: readonly Pick<FactionSummary, 'id' | 'member_count'>[],
  myFactionId: number,
  _effRefillMin: number,
  _effRefillMax: number,
  fallbackTributePct = 50
): ProtectorateApImpact {
  const tributePct = Math.max(0, Math.min(100, d?.protectorate_point_tribute_pct ?? fallbackTributePct));
  if (!myFactionId || !d?.protectorates?.length) {
    return { role: 'none', tributePct, minDelta: 0, maxDelta: 0 };
  }
  const suzerainId = getSuzerainId(d, myFactionId);
  if (suzerainId !== null) {
    return { role: 'protectorate', tributePct, suzerainId, minDelta: 0, maxDelta: 0 };
  }
  const protIds = getProtectorateIds(d, myFactionId);
  if (protIds.length > 0) {
    return { role: 'suzerain', tributePct, protectorateIds: protIds, minDelta: 0, maxDelta: 0 };
  }
  return { role: 'none', tributePct, minDelta: 0, maxDelta: 0 };
}

/** 外交状態から全勢力分の海上補給用参戦同盟・保護国マップを構築する（サーバーの db::support::load と同一定義） */
export function resolveSeaSupplySupport(d: DiplomacyState): SeaSupplySupport | undefined {
  if (seaSupplySupportCache.has(d)) return seaSupplySupportCache.get(d);
  const alliances = d.alliances ?? [];
  const protectorates = d.protectorates ?? [];
  const campaigns = d.campaigns;
  if (alliances.length === 0 && protectorates.length === 0) {
    seaSupplySupportCache.set(d, undefined);
    return undefined;
  }

  const byOwnerEnemy = new Map<string, Set<number>>();
  const addSupportPair = (owner: number, enemy: number, ids: Iterable<number>) => {
    const key = `${owner}:${enemy}`;
    let set = byOwnerEnemy.get(key);
    if (!set) {
      set = new Set<number>();
      byOwnerEnemy.set(key, set);
    }
    for (const id of ids) set.add(id);
  };

  // 0. 平時含む同盟・保護関係の領土経由補給グループ (owner:0)
  for (const a of alliances) {
    if (a.members.length < 2) continue;
    for (const owner of a.members) addSupportPair(owner, 0, a.members);
  }
  for (const p of protectorates) {
    addSupportPair(p.suzerain_faction_id, 0, [p.suzerain_faction_id, p.protectorate_faction_id]);
    addSupportPair(p.protectorate_faction_id, 0, [p.suzerain_faction_id, p.protectorate_faction_id]);
  }

  const allianceByFaction = new Map<number, number>();
  for (const a of alliances) {
    for (const fid of a.members) {
      allianceByFaction.set(fid, a.id);
    }
  }
  const protById = new Map(protectorates.map(p => [p.id, p]));

  const warsById = new Map<number, WarEntry[]>();
  if (campaigns && campaigns.length > 0 && d.wars.length > 0) {
    for (const w of d.wars) {
      if (!w.war_id) continue;
      const list = warsById.get(w.war_id);
      if (list) list.push(w);
      else warsById.set(w.war_id, [w]);
    }
  }

  for (const c of campaigns ?? []) {
    const pairs = warsById.get(c.id);
    if (!pairs || pairs.length === 0) continue;

    // 1. 同盟参戦支援
    const activeAllianceByMember = new Map<number, number>();
    for (const m of c.members) {
      const aid = allianceByFaction.get(m.id);
      if (!aid || !m.alive || !m.joined || m.seat_expired || !m.leader) continue;
      if (m.alliance_id != null && aid !== m.alliance_id) continue;
      activeAllianceByMember.set(m.id, aid);
    }
    if (activeAllianceByMember.size >= 2) {
      const groups = new Map<string, Set<number>>();
      for (const { faction_a: a, faction_b: b } of pairs) {
        const aAid = activeAllianceByMember.get(a);
        if (aAid !== undefined) {
          const key = `${aAid}:${b}`;
          let set = groups.get(key);
          if (!set) { set = new Set<number>(); groups.set(key, set); }
          set.add(a);
        }
        const bAid = activeAllianceByMember.get(b);
        if (bAid !== undefined) {
          const key = `${bAid}:${a}`;
          let set = groups.get(key);
          if (!set) { set = new Set<number>(); groups.set(key, set); }
          set.add(b);
        }
      }
      for (const [groupKey, members] of groups) {
        if (members.size < 2) continue;
        const enemy = Number(groupKey.slice(groupKey.lastIndexOf(':') + 1));
        for (const owner of members) addSupportPair(owner, enemy, members);
      }
    }

    // 2. 保護国⇔宗主国の共同参戦支援
    if (protById.size > 0) {
      const joinedAlive = new Set(c.members.filter(m => m.alive && m.joined).map(m => m.id));
      const enemyPairs = new Set<string>();
      for (const { faction_a: a, faction_b: b } of pairs) {
        enemyPairs.add(`${a}:${b}`);
        enemyPairs.add(`${b}:${a}`);
      }
      for (const m of c.members) {
        if (!m.alive || !m.joined || !m.protectorate_id) continue;
        const rel = protById.get(m.protectorate_id);
        if (!rel || rel.suzerain_faction_id !== m.id || !joinedAlive.has(rel.protectorate_faction_id)) continue;
        for (const { faction_a: a, faction_b: b } of pairs) {
          const enemy = a === m.id ? b : b === m.id ? a : 0;
          if (!enemy) continue;
          if (enemyPairs.has(`${rel.protectorate_faction_id}:${enemy}`)) {
            addSupportPair(rel.suzerain_faction_id, enemy, [rel.suzerain_faction_id, rel.protectorate_faction_id]);
            addSupportPair(rel.protectorate_faction_id, enemy, [rel.suzerain_faction_id, rel.protectorate_faction_id]);
          }
        }
      }
    }
  }

  const result: Record<string, number[]> = {};
  const sharedArrays = new Map<string, number[]>();
  let hasEntry = false;
  for (const [key, set] of byOwnerEnemy) {
    if (set.size < 2) continue;
    hasEntry = true;
    const sorted = Array.from(set).sort((a, b) => a - b);
    const sig = sorted.join(',');
    let shared = sharedArrays.get(sig);
    if (!shared) {
      shared = sorted;
      sharedArrays.set(sig, shared);
    }
    result[key] = shared;
  }

  const finalResult = hasEntry ? result : undefined;
  seaSupplySupportCache.set(d, finalResult);
  return finalResult;
}
function isProtectorateParticipantActive(m: {
  protectorate_id?: number | null;
  protectorate_active?: number | boolean;
}): boolean {
  return m.protectorate_active != null ? Boolean(m.protectorate_active) : m.protectorate_id != null;
}

export function hasJoinInvitation(c: Campaign, fid: number, d: DiplomacyState) {
  const me = c.members.find(
    m =>
      m.id === fid &&
      !m.joined &&
      m.alliance_id &&
      (m.defense_invite_active == null || Boolean(m.defense_invite_active))
  );
  const alliance = me && d.alliances?.find(a => a.id === me.alliance_id && a.members.includes(fid));
  if (!alliance || !me) return false;
  const opponents = c.members.filter(
    m =>
      !c.closed?.some(([who, opp]) => who === fid && opp === m.id) && Boolean(m.attacking) !== Boolean(me.attacking) &&
      m.joined &&
      m.alive &&
      m.leader &&
      (m.protectorate_id == null || isProtectorateParticipantActive(m))
  );
  return opponents.length > 0 && !opponents.some(m => alliance.members.includes(m.id));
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
    const me = c.members.find(m => m.id === fid);
    if (!me) return false;
    const { inTruce, atWar } = opponents ??= campaignOpponents(fid, d);
    return c.members.some(
      m =>
        !c.closed?.some(([who, opp]) => who === fid && opp === m.id) && Boolean(m.attacking) !== Boolean(me.attacking) &&
        m.joined &&
        m.alive &&
        m.leader &&
        (m.protectorate_id == null || isProtectorateParticipantActive(m)) &&
        !isProtectorateNonAggression(d, fid, m.id) &&
        !inTruce.has(m.id) &&
        !atWar.has(m.id)
    );
  });
  return { invites, campaigns };
}

/** 同盟加盟または直接の保護関係（宗主国・保護国）がある場合に支援ON/OFF切替の対象となる */
export function hasSupportRelation(
  d: Pick<DiplomacyState, 'alliances' | 'protectorates'> | undefined,
  fid: number
): boolean {
  if (!d || !fid) return false;
  if (d.alliances?.some(a => a.members.includes(fid))) return true;
  if (getSuzerainId(d, fid) !== null) return true;
  return getProtectorateIds(d, fid).length > 0;
}

// ホバーや一括操作の各ステップから同じ外交情報を再利用する。
const supportCache = new WeakMap<DiplomacyState, { fid: number; result: AllianceSupport }>();
// 支援OFF中に枠を消費した可能性がある勢力。世代確認済みの一覧が届くまで残枠を見込まない。
export const pendingSupportQuotas = new WeakMap<object, Set<number>>();

export function resolveSupport(d: DiplomacyState, fid: number, enabled = true): AllianceSupport | undefined {
  if (!enabled) {
    const support = resolveSupport(d, fid);
    // 支援を切っても同盟国・保護国関係（間接不可侵を含む）への攻撃禁止と参戦要請は維持する。
    return support && { allies: { 0: [] }, members: support.members ?? support.allies[0], invitations: support.invitations };
  }
  const cached = supportCache.get(d);
  if (cached?.fid === fid) return cached.result;
  const alliance = d.alliances?.find(a => a.members.includes(fid));
  const suzerainId = getSuzerainId(d, fid);
  const protectorateIds = getProtectorateIds(d, fid);
  const hasProt = suzerainId !== null || protectorateIds.length > 0;
  if (!alliance && !hasProt) return undefined;

  const neutralSet = new Set<number>();
  if (alliance) {
    for (const id of alliance.members) {
      if (id !== fid) neutralSet.add(id);
    }
  }
  if (suzerainId !== null) neutralSet.add(suzerainId);
  for (const id of protectorateIds) neutralSet.add(id);

  // 間接不可侵（同盟国の保護国・宗主国の同盟国）は支援元 allies[0] とは別に members で管理する。
  const nonAggressionSet = new Set<number>(neutralSet);
  if (alliance && d.protectorates?.length) {
    for (const memberId of alliance.members) {
      for (const id of getProtectorateIds(d, memberId)) {
        if (id !== fid) nonAggressionSet.add(id);
      }
    }
  }
  if (suzerainId !== null && d.alliances?.length) {
    const suzAlliance = d.alliances.find(a => a.members.includes(suzerainId));
    if (suzAlliance) {
      for (const id of suzAlliance.members) {
        if (id !== fid) nonAggressionSet.add(id);
      }
    }
  }
  const members = nonAggressionSet.size > neutralSet.size ? Array.from(nonAggressionSet) : undefined;
  const allies: Record<number, number[]> = { 0: Array.from(neutralSet) };
  const invitations: number[] = [];
  const wars = new Map<number, WarEntry[]>();
  for (const w of d.wars) {
    if (!w.war_id) continue;
    const pairs = wars.get(w.war_id);
    if (pairs) pairs.push(w);
    else wars.set(w.war_id, [w]);
  }
  const protById = new Map((d.protectorates ?? []).map(p => [p.id, p]));
  for (const c of d.campaigns ?? []) {
    const pairs = wars.get(c.id) ?? [];
    const me = c.members.find(m => m.id === fid);
    if (!me) continue;

    // 1. 同盟メンバーとしての参戦・任意参戦
    if (alliance && !me.seat_expired && me.leader && (me.alliance_id == null || me.alliance_id === alliance.id)) {
      if (!me.joined) {
        if (hasJoinInvitation(c, fid, d)) {
          const { inTruce, atWar } = campaignOpponents(fid, d);
          const immediateOpps = c.members
            .filter(
              m =>
                !c.closed?.some(([who, opp]) => who === fid && opp === m.id) && Boolean(m.attacking) !== Boolean(me.attacking) &&
                m.joined &&
                m.alive &&
                m.leader &&
                (m.protectorate_id == null || isProtectorateParticipantActive(m)) &&
                !isProtectorateNonAggression(d, fid, m.id) &&
                !inTruce.has(m.id) &&
                !atWar.has(m.id)
            )
            .map(m => m.id);
          if (immediateOpps.length > 0) {
            invitations.push(...immediateOpps);
          }
        }
      } else {
        const sameSide = new Set(c.members.filter(m => m.alive && m.joined && !m.seat_expired && m.leader && alliance.members.includes(m.id) && (m.alliance_id == null || m.alliance_id === alliance.id) && m.id !== fid).map(m => m.id));
        const enemies = new Set<number>();
        for (const w of pairs) {
          if (w.faction_a === fid) enemies.add(w.faction_b);
          if (w.faction_b === fid) enemies.add(w.faction_a);
        }
        for (const { faction_a: a, faction_b: b } of pairs) {
          if (enemies.has(b) && sameSide.has(a)) {
            const list = (allies[b] ??= []);
            if (!list.includes(a)) list.push(a);
          }
          if (enemies.has(a) && sameSide.has(b)) {
            const list = (allies[a] ??= []);
            if (!list.includes(b)) list.push(b);
          }
        }
      }
    }

    // 2. 保護国⇔宗主国の共同参戦支援
    if (hasProt && me.joined && me.alive) {
      const enemies = new Set<number>();
      for (const w of pairs) {
        if (w.faction_a === fid) enemies.add(w.faction_b);
        if (w.faction_b === fid) enemies.add(w.faction_a);
      }
      for (const other of c.members) {
        if (!other.alive || !other.joined || other.id === fid) continue;
        // 相手が自分の宗主国（other.protectorate_id が有効）または自分が宗主国（me.protectorate_id が有効）
        const rel =
          (other.protectorate_id ? protById.get(other.protectorate_id) : undefined) ??
          (me.protectorate_id ? protById.get(me.protectorate_id) : undefined);
        if (!rel) continue;
        const isPair =
          (rel.suzerain_faction_id === fid && rel.protectorate_faction_id === other.id) ||
          (rel.suzerain_faction_id === other.id && rel.protectorate_faction_id === fid);
        if (!isPair) continue;
        for (const { faction_a: a, faction_b: b } of pairs) {
          if (enemies.has(b) && a === other.id) {
            const list = (allies[b] ??= []);
            if (!list.includes(other.id)) list.push(other.id);
          }
          if (enemies.has(a) && b === other.id) {
            const list = (allies[a] ??= []);
            if (!list.includes(other.id)) list.push(other.id);
          }
        }
      }
    }
  }
  const result: AllianceSupport = members ? { allies, members, invitations } : { allies, invitations };
  if (alliance) result.reinforceAllies = alliance.members.filter(id => id !== fid);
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
  const representatives = new Map<number, Set<number>>();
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
    if (
      a.leader &&
      b.leader &&
      !a.seat_expired &&
      !b.seat_expired &&
      (a.alliance_id || b.alliance_id)
    ) {
      joint.add(w);
      leaders.add(a.leader);
      leaders.add(b.leader);
      for (const [from, to] of [[a.leader, b.leader], [b.leader, a.leader]]) {
        if (!representatives.has(from)) representatives.set(from, new Set());
        representatives.get(from)!.add(to);
      }
    }
  }
  const members = Array.from(roster.values());
  const sum = (attack: boolean) => members.reduce((n, m) => n + (Boolean(m.attacking) === attack ? m.captured : 0), 0);
  return { roster, members, leaders, representatives, joint, attack: sum(true), defense: sum(false) };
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
  d: Pick<DiplomacyState, 'wars' | 'truces' | 'alliances' | 'protectorates'>,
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
        if (atWar.has(m) || isProtectorateNonAggression(d, fid, m)) continue;
        if (inTruce.has(m)) waiting.add(m);
        else immediate.add(m);
      }
    } else {
      immediate.add(target);
      const suzerain = getSuzerainId(d, target);
      if (suzerain && suzerain !== fid && !atWar.has(suzerain) && !isProtectorateNonAggression(d, fid, suzerain)) {
        if (inTruce.has(suzerain)) waiting.add(suzerain);
        else immediate.add(suzerain);
      }
    }
  }
  return {
    immediate: normalizeWarScopeIds(immediate),
    waiting: normalizeWarScopeIds(waiting),
  };
}

/** 初回GET前の空の外交状態では、単独防衛と判断しない。 */
export function singleWarScopeVersion(d: DiplomacyState, actor: number, target: number) {
  if (actor <= 0 || !d?.alliances || !d.protectorates) return undefined;
  const scope = buildDeclareWarScope(d, actor, [target]);
  return scope.immediate.includes(target) ? computeWarScopeVersion(scope.immediate, scope.waiting) : undefined;
}

export function warWarning(d: DiplomacyState, fid: number, targets: number[], factions: ReadonlyMap<number, FactionSummary>) {
  if (!targets.length || (!d.alliances?.length && !d.protectorates?.length)) return '';
  const { inTruce, atWar } = campaignOpponents(fid, d);
  const ids = new Set(targets.filter(id => !inTruce.has(id) && !atWar.has(id)));
  if (!ids.size) return '';
  const names = (list: number[]) => list.map(id => factions.get(id)?.name ?? '#' + id).join('・');
  const lines: string[] = [];
  for (const a of d.alliances ?? []) {
    if (a.members.includes(fid)) {
      if (a.members.length > 1) lines.push(`侵略側「${a.name}」の他の加盟国は任意参戦です。`);
    } else if (a.members.some(id => ids.has(id))) {
      // 既存の交戦ペアは元の戦役に残り、今回の一括停戦の対象にもならない。
      const immediate = a.members.filter(id => !inTruce.has(id) && !atWar.has(id) && !isProtectorateNonAggression(d, fid, id));
      const waiting = a.members.filter(id => inTruce.has(id) && !atWar.has(id) && !isProtectorateNonAggression(d, fid, id));
      const ongoing = a.members.filter(id => atWar.has(id));
      lines.push(`防衛側「${a.name}」は ${names(immediate)} が参戦します。`);
      if (waiting.length) lines.push(`停戦満了後に参戦予定　${names(waiting)}。`);
      if (ongoing.length) lines.push(`${names(ongoing)} とは別の戦争で交戦を継続します。`);
    }
  }
  for (const targetId of ids) {
    const suzerainId = getSuzerainId(d, targetId);
    if (!suzerainId || suzerainId === fid || isProtectorateNonAggression(d, fid, suzerainId)) continue;
    const tName = factions.get(targetId)?.name ?? '#' + targetId;
    const sName = factions.get(suzerainId)?.name ?? '#' + suzerainId;
    if (atWar.has(suzerainId)) {
      lines.push(`防衛側「${tName}」は「${sName}」の保護国です（宗主国「${sName}」とは別の戦争で交戦継続中）。`);
    } else if (inTruce.has(suzerainId)) {
      lines.push(`防衛側「${tName}」は「${sName}」の保護国のため、停戦満了後に宗主国「${sName}」が自動参戦します。`);
    } else {
      lines.push(`防衛側「${tName}」は「${sName}」の保護国のため、宗主国「${sName}」が自動参戦します。`);
    }
    const suzAlliance = d.alliances?.find(a => a.members.includes(suzerainId));
    if (suzAlliance && suzAlliance.members.length > 1 && !suzAlliance.members.includes(fid)) {
      lines.push(`宗主国の同盟「${suzAlliance.name}」の他加盟国は任意参戦できます。`);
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
