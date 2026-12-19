import { Campaign, CeasefireTiming, DiplomacyState, FactionSummary, WarEntry } from './protocol';

export interface AllianceSupport {
  // 0 は空き地。自勢力を除いた支援元のみを保持する。
  allies: Record<number, number[]>;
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
export function resolveSupport(d: DiplomacyState, fid: number): AllianceSupport | undefined {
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
        invitations.push(...c.members.filter(m => !m.attacking && m.alive && m.leader).map(m => m.id));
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

export function warCount(wars: WarEntry[]) {
  return new Set(wars.map(w => w.war_id ?? w)).size;
}

export function ceasefireTiming(offer: CeasefireTiming) {
  return offer.expires_in == null || offer.effective_in == null ? ''
    : `（回答期限まで ${offer.expires_in} Tick ／ 発効まで ${offer.effective_in} Tick）`;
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

export function warWarning(d: DiplomacyState, fid: number, targets: number[], factions: ReadonlyMap<number, FactionSummary>) {
  const ids = new Set(targets);
  const names = (list: number[]) => list.map(id => factions.get(id)?.name ?? '#' + id).join('・');
  const lines: string[] = [];
  for (const a of d.alliances ?? []) {
    if (a.members.includes(fid)) {
      lines.push(`侵略側「${a.name}」の他の加盟国は任意参戦です。`);
    } else if (a.members.some(id => ids.has(id))) {
      const wait = new Set(d.truces.flatMap(t => t.faction_a === fid ? [t.faction_b] : t.faction_b === fid ? [t.faction_a] : []));
      lines.push(`防衛側「${a.name}」は ${names(a.members.filter(id => !wait.has(id)))} が参戦します。`);
      const waiting = a.members.filter(id => wait.has(id));
      if (waiting.length) lines.push(`停戦満了後に参戦予定　${names(waiting)}`);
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
