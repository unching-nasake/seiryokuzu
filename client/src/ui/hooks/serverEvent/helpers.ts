import { campaignStats } from '../../../shared/diplomacy';
import {
  CessionProposalDetail,
  DiplomacyState,
  UserProfile,
  WarEntry,
} from '../../../shared/protocol';
import {
  removeJoinRequestCooldownFaction,
  removeOutgoingJoinRequestFaction,
} from '../../appHelpers';
import { ServerEventDeps } from './types';

/** 二勢力間の交戦ペアが DiplomacyState に含まれているかを判定する */
export function isAtWarInDiplomacy(
  diplomacy: DiplomacyState | undefined,
  factionA: number,
  factionB: number
): boolean {
  if (!diplomacy || factionA <= 0 || factionB <= 0 || factionA === factionB) {
    return false;
  }
  const fa = Math.min(factionA, factionB);
  const fb = Math.max(factionA, factionB);
  return diplomacy.wars.some(
    (w) => Math.min(w.faction_a, w.faction_b) === fa && Math.max(w.faction_a, w.faction_b) === fb
  );
}

/** 開戦直後の遅延による二重開戦確認を防ぐため、ローカルの DiplomacyState へ交戦ペアを即時反映する */
export function addWarToDiplomacy(
  prev: DiplomacyState,
  attackerFid: number,
  defenderFid: number
): DiplomacyState {
  if (attackerFid <= 0 || defenderFid <= 0 || attackerFid === defenderFid) {
    return prev;
  }
  if (isAtWarInDiplomacy(prev, attackerFid, defenderFid)) {
    return prev;
  }
  const fa = Math.min(attackerFid, defenderFid);
  const fb = Math.max(attackerFid, defenderFid);
  return {
    ...prev,
    wars: [
      ...prev.wars,
      {
        faction_a: fa,
        faction_b: fb,
        attacker_faction_id: attackerFid,
        defender_faction_id: defenderFid,
        started_at: new Date().toISOString(),
      },
    ],
  };
}

export function filterDiplomacyWithoutFaction(prev: DiplomacyState, fid: number): DiplomacyState {
  const pairs = new Map<number, { ended: WarEntry[]; active: WarEntry[] }>();
  const nextWars = prev.wars.filter(w => {
    const ended = w.faction_a === fid || w.faction_b === fid;
    if (w.war_id != null && prev.campaigns?.length) {
      let group = pairs.get(w.war_id);
      if (!group) {
        group = { ended: [], active: [] };
        pairs.set(w.war_id, group);
      }
      (ended ? group.ended : group.active).push(w);
    }
    return !ended;
  });
  const nextProposals = prev.ceasefire_proposals.filter(
    (p) => p.from_faction_id !== fid && p.to_faction_id !== fid
  );
  const prevTruces = prev.truces ?? [];
  const nextTruces = prevTruces.filter((t) => t.faction_a !== fid && t.faction_b !== fid);
  const prevCessions = prev.cession_proposals ?? [];
  const nextCessions = prevCessions.filter(
    (c) => c.from_faction_id !== fid && c.to_faction_id !== fid
  );
  const prevPointProposals = prev.point_proposals ?? [];
  const nextPointProposals = prevPointProposals.filter(
    (p) => p.from_faction_id !== fid && p.to_faction_id !== fid
  );
  const prevProtectorates = prev.protectorates ?? [];
  const nextProtectorates = prevProtectorates.filter(
    (p) => p.suzerain_faction_id !== fid && p.protectorate_faction_id !== fid
  );
  const prevProtectorateProposals = prev.protectorate_proposals ?? [];
  const nextProtectorateProposals = prevProtectorateProposals.filter(
    (p) => p.suzerain_faction_id !== fid && p.protectorate_faction_id !== fid
  );
  if (
    !prev.alliances?.some(a => a.members.includes(fid)) &&
    !prev.alliance_requests?.some(i => i.faction_id === fid) &&
    !prev.alliance_invites?.some(i => i.faction_id === fid) &&
    !prev.campaigns?.some(c => c.members.some(m => m.id === fid || m.leader === fid)) &&
    nextWars.length === prev.wars.length &&
    nextProposals.length === prev.ceasefire_proposals.length &&
    nextTruces.length === prevTruces.length &&
    nextCessions.length === prevCessions.length &&
    nextPointProposals.length === prevPointProposals.length &&
    nextProtectorates.length === prevProtectorates.length &&
    nextProtectorateProposals.length === prevProtectorateProposals.length
  ) {
    return prev;
  }
  const alliances = prev.alliances?.map(a => {
    const index = a.members.indexOf(fid);
    if (index < 0) return a;
    const seats = a.member_seats?.length === a.members.length
      ? a.member_seats.filter((_, i) => i !== index) : undefined;
    return { ...a, members: a.members.filter((_, i) => i !== index), member_seats: seats };
  })
    .filter(a => a.members.length);
  const leaders = new Map(alliances?.map(a => [a.id, a.members[0]]));
  const campaigns = prev.campaigns?.filter(c => pairs.get(c.id)?.active.length).map(c => {
    const { ended, active } = pairs.get(c.id)!;
    if (!ended.length && !c.members.some(m => m.id === fid || m.leader === fid)) return c;
    // DB の archive_war と同様、終了したペアの戦績だけを双方の累計に移す。
    const archived = campaignStats(c, ended);
    const members = archived.members.map(({ enemies: _enemies, ...m }) => m.id === fid
      ? { ...m, alive: 0, leader: null, alliance_id: null }
      : m.leader === fid ? { ...m, leader: leaders.get(m.alliance_id ?? 0) ?? null } : m);
    const remaining = campaignStats({ ...c, members }, active);
    return {
      ...c,
      members,
      // 一括交戦の対象ペアか代表が失われた場合だけ提案を失効させる。
      offers: archived.joint.size ? [] : c.offers.filter(o => o.from !== fid && o.to !== fid),
      ...(c.effective_in != null && !remaining.joint.size && { effective_in: null }),
      waiting: c.waiting.filter(([a, b]) => a !== fid && b !== fid && remaining.roster.get(a)?.enemies.length),
    };
  });
  return {
    ...prev,
    ...(alliances && { alliances }),
    ...(campaigns && { campaigns }),
    ...(prev.alliance_requests && { alliance_requests: prev.alliance_requests.filter(i =>
      i.faction_id !== fid && (!alliances || leaders.has(i.alliance_id))) }),
    ...(prev.alliance_invites && { alliance_invites: prev.alliance_invites.filter(i =>
      i.faction_id !== fid && (!alliances || leaders.has(i.alliance_id))) }),
    wars: nextWars,
    ceasefire_proposals: nextProposals,
    truces: nextTruces,
    cession_proposals: nextCessions,
    ...(prev.point_proposals !== undefined ? { point_proposals: nextPointProposals } : {}),
    ...(prev.protectorates !== undefined ? { protectorates: nextProtectorates } : {}),
    ...(prev.protectorate_proposals !== undefined
      ? { protectorate_proposals: nextProtectorateProposals }
      : {}),
  };
}

export function clearOutgoingJoinAndCooldown(
  deps: ServerEventDeps,
  curUser: UserProfile,
  fid: number
): void {
  if (
    curUser.outgoing_join_request_faction_ids?.includes(fid) ||
    (curUser.join_request_cooldowns?.[String(fid)] ?? 0) > 0
  ) {
    const updated = removeJoinRequestCooldownFaction(
      removeOutgoingJoinRequestFaction(curUser, fid),
      fid
    );
    deps.stateRef.current = { ...deps.stateRef.current, user: updated };
    deps.setUser((prev) =>
      prev
        ? removeJoinRequestCooldownFaction(removeOutgoingJoinRequestFaction(prev, fid), fid)
        : prev
    );
  }
}

export function clearCessionConfirmForFaction(deps: ServerEventDeps, fid: number): void {
  deps.setCessionConfirm((prev) => {
    if (!prev) return prev;
    if (
      (prev.kind === 'accept' || prev.kind === 'reject') &&
      (prev.fromFactionId === fid || prev.toFactionId === fid)
    ) {
      return null;
    }
    if (prev.kind === 'propose' && prev.targetFactionId === fid) {
      return null;
    }
    return prev;
  });
}

export function clearCessionPreviewIfMatched(
  deps: ServerEventDeps,
  predicate: (cur: CessionProposalDetail) => boolean
): void {
  const curPreview = deps.cessionPreviewRef.current;
  if (curPreview && predicate(curPreview)) {
    deps.cessionPreviewRef.current = null;
    deps.setCessionPreview(null);
    deps.requestOverlayRedraw();
  }
}
