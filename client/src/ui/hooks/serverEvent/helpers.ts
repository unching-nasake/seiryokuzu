import {
  CessionProposalDetail,
  DiplomacyState,
  UserProfile,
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
  const nextWars = prev.wars.filter((w) => w.faction_a !== fid && w.faction_b !== fid);
  const nextProposals = prev.ceasefire_proposals.filter(
    (p) => p.from_faction_id !== fid && p.to_faction_id !== fid
  );
  const prevTruces = prev.truces ?? [];
  const nextTruces = prevTruces.filter((t) => t.faction_a !== fid && t.faction_b !== fid);
  const prevCessions = prev.cession_proposals ?? [];
  const nextCessions = prevCessions.filter(
    (c) => c.from_faction_id !== fid && c.to_faction_id !== fid
  );
  if (
    !prev.alliances?.some(a => a.members.includes(fid)) &&
    !prev.alliance_requests?.some(i => i.faction_id === fid) &&
    !prev.alliance_invites?.some(i => i.faction_id === fid) &&
    !prev.campaigns?.some(c => c.members.some(m => m.id === fid || m.leader === fid)) &&
    nextWars.length === prev.wars.length &&
    nextProposals.length === prev.ceasefire_proposals.length &&
    nextTruces.length === prevTruces.length &&
    nextCessions.length === prevCessions.length
  ) {
    return prev;
  }
  const alliances = prev.alliances?.map(a => ({ ...a, members: a.members.filter(id => id !== fid) }))
    .filter(a => a.members.length);
  const leaders = new Map(alliances?.map(a => [a.id, a.members[0]]));
  const active = new Set(nextWars.map(w => w.war_id));
  // 継続中の戦争では滅亡勢力の戦績を残し、操作対象から外す。
  const campaigns = prev.campaigns?.filter(c => active.has(c.id)).map(c => ({
    ...c,
    members: c.members.map(m => m.id === fid
      ? { ...m, alive: 0, leader: null, alliance_id: null }
      : m.leader === fid ? { ...m, leader: leaders.get(m.alliance_id ?? 0) ?? null } : m),
    offers: c.members.some(m => m.id === fid && m.alliance_id)
      ? [] : c.offers.filter(o => o.from !== fid && o.to !== fid),
    waiting: c.waiting.filter(pair => !pair.includes(fid)),
  }));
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
