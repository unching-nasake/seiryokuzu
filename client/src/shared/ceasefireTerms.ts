import { campaignStats } from './diplomacy';
import {
  DEFAULT_POINT_UNIT,
  type CeasefireProposalDetail,
  type CeasefireTermDetail,
  type CeasefireTermSummary,
  type CessionSpan,
  type DiplomacyState,
  type FactionSummary,
} from './protocol';

/** 1停戦案に含められる保護国解除条件の上限件数（サーバー側と同期） */
export const MAX_CEASEFIRE_RELEASE_TERMS = 20;

export type CeasefireTermRole = 'demand' | 'offer' | 'other';

type TermLike = CeasefireTermSummary | CeasefireTermDetail;

/** 閲覧勢力視点で条件が「相手への要求 (demand)」か「自勢力からの提供 (offer)」か判定する */
export function classifyCeasefireTerm(term: TermLike, viewerFactionId: number, partnerId?: number): CeasefireTermRole {
  if (term.kind === 'release_protectorate' && partnerId != null &&
      term.suzerain_faction_id !== viewerFactionId && term.suzerain_faction_id !== partnerId) return 'other';
  if (term.kind === 'disband_alliance' || term.kind === 'alliance_ban') {
    if (partnerId != null && term.faction_id !== viewerFactionId && term.faction_id !== partnerId) return 'other';
    return term.faction_id === viewerFactionId ? 'offer' : 'demand';
  }
  if (term.kind === 'cession' || term.kind === 'point_transfer') {
    return term.to_faction_id === viewerFactionId ? 'demand' : 'offer';
  }
  if (term.kind === 'protectorate') {
    return term.suzerain_faction_id === viewerFactionId ? 'demand' : 'offer';
  }
  return term.suzerain_faction_id !== viewerFactionId ? 'demand' : 'offer';
}

function factionName(
  factionMap: ReadonlyMap<number, Pick<FactionSummary, 'id' | 'name'>>,
  fid: number,
  fallback?: string
): string {
  return factionMap.get(fid)?.name ?? (fallback && fallback.length > 0 ? fallback : `勢力 #${fid}`);
}

/** 停戦条件を簡潔な日本語テキストへ整形する */
export function formatCeasefireTermText(
  term: TermLike,
  factionMap: ReadonlyMap<number, Pick<FactionSummary, 'id' | 'name'>>,
  pointUnit: string = DEFAULT_POINT_UNIT
): string {
  if (term.kind === 'cession') {
    const fromName = factionName(factionMap, term.from_faction_id);
    const toName = factionName(factionMap, term.to_faction_id);
    if ('active_cell_count' in term) {
      const coreText =
        term.active_core_count > 0
          ? `（うち中核 ${term.active_core_count.toLocaleString()}マス）`
          : '';
      const lostText =
        term.lost_cell_count > 0 ? ` / 失効 ${term.lost_cell_count.toLocaleString()}マス` : '';
      return `${fromName} → ${toName} へ ${term.active_cell_count.toLocaleString()}マス割譲${coreText}${lostText}`;
    }
    const coreText =
      term.core_count > 0 ? `（うち中核 ${term.core_count.toLocaleString()}マス）` : '';
    return `${fromName} → ${toName} へ ${term.cell_count.toLocaleString()}マス割譲${coreText}`;
  }
  if (term.kind === 'disband_alliance') {
    return `${factionName(factionMap, term.faction_id)} が同盟「${term.alliance_name}」を解散`;
  }
  if (term.kind === 'alliance_ban') {
    return `${factionName(factionMap, term.faction_id)} の同盟加入・設立禁止（${term.ticks} Tick）`;
  }
  if (term.kind === 'point_transfer') {
    const fromName = factionName(factionMap, term.from_faction_id);
    const toName = factionName(factionMap, term.to_faction_id);
    if ('current_points' in term) {
      return `${fromName} → ${toName} へ ${term.amount.toLocaleString()}${pointUnit}（現在保有 ${term.current_points.toLocaleString()}${pointUnit}）`;
    }
    return `${fromName} → ${toName} へ ${term.amount.toLocaleString()}${pointUnit}`;
  }
  if (term.kind === 'protectorate') {
    const suzName = factionName(factionMap, term.suzerain_faction_id);
    const protName = factionName(factionMap, term.protectorate_faction_id);
    return `${suzName} が ${protName} を保護国化`;
  }
  const suzName = factionName(factionMap, term.suzerain_faction_id);
  const protName = factionName(factionMap, term.protectorate_faction_id, term.protectorate_name);
  return `${suzName} による ${protName} の保護国解除`;
}

export interface ProtectorateTermEligibilityInput {
  diplomacy: Pick<
    DiplomacyState,
    | 'alliances'
    | 'protectorates'
    | 'protectorate_max_subjects'
    | 'protectorate_suzerain_rank_limit'
    | 'protectorate_rejoin_remaining_ticks'
    | 'campaigns'
    | 'wars'
  >;
  factionMap?: ReadonlyMap<number, Pick<FactionSummary, 'id' | 'territory_count' | 'core_count' | 'is_extinct'>>;
  viewerFactionId: number;
  suzerainId: number;
  protectorateId: number;
  releasedPairs: ReadonlySet<string>;
  jointWarId?: number;
  effectiveInTicks?: number;
}

/**
 * 保護国化条件の締結可否をサーバー `validate_protectorate_term_in_db` と同等の規則で事前判定する。
 * クールダウン残数は `diplomacy.protectorate_rejoin_remaining_ticks` が自勢力分のみ配信されるため、
 * 相手側の残数はサーバー最終検証で判定する。
 */
export function evaluateProtectorateTermEligibility({
  diplomacy,
  factionMap,
  viewerFactionId,
  suzerainId,
  protectorateId,
  releasedPairs,
  jointWarId,
  effectiveInTicks = 0,
}: ProtectorateTermEligibilityInput): { eligible: boolean; reason: string | null } {
  if (suzerainId <= 0 || protectorateId <= 0 || suzerainId === protectorateId) {
    return { eligible: false, reason: '保護国化の対象勢力が不正です' };
  }
  if (factionMap) {
    const suz = factionMap.get(suzerainId);
    const prot = factionMap.get(protectorateId);
    if (suz && prot) {
      if (suz.is_extinct || prot.is_extinct) return { eligible: false, reason: '滅亡勢力は保護関係を結べません' };
      const sorted = Array.from(factionMap.values()).filter(f => !f.is_extinct).sort((a, b) => {
        if (b.territory_count !== a.territory_count) return b.territory_count - a.territory_count;
        if (b.core_count !== a.core_count) return b.core_count - a.core_count;
        return a.id - b.id;
      });
      const suzRank = sorted.findIndex((f) => f.id === suzerainId) + 1;
      const protRank = sorted.findIndex((f) => f.id === protectorateId) + 1;
      const suzerainRankLimit = diplomacy.protectorate_suzerain_rank_limit ?? 5;
      if (suzerainRankLimit > 0 && suzRank > suzerainRankLimit) {
        return {
          eligible: false,
          reason: `保護国を持てるのはランキング上位 ${suzerainRankLimit} 勢力のみです`,
        };
      }
      if (suzRank >= protRank) {
        return {
          eligible: false,
          reason: '宗主国は保護国よりランキング上位である必要があります',
        };
      }
    }
  }
  const alliances = diplomacy.alliances ?? [];
  if (alliances.some((a) => a.members.includes(protectorateId))) {
    return { eligible: false, reason: '同盟に加盟している勢力は保護国にできません' };
  }

  let suzSubjectCount = 0;
  for (const rel of diplomacy.protectorates ?? []) {
    const key = `${rel.suzerain_faction_id}:${rel.protectorate_faction_id}`;
    if (releasedPairs.has(key)) continue;
    if (rel.protectorate_faction_id === protectorateId) {
      return { eligible: false, reason: '対象勢力は既に他国の保護国です' };
    }
    if (rel.suzerain_faction_id === protectorateId) {
      return {
        eligible: false,
        reason: '他国の宗主国となっている勢力は保護国にできません（先に保護国解除条件を追加してください）',
      };
    }
    if (rel.protectorate_faction_id === suzerainId) {
      return { eligible: false, reason: '保護国となっている勢力は他国の宗主国になれません' };
    }
    if (rel.suzerain_faction_id === suzerainId) {
      suzSubjectCount += 1;
    }
  }

  const maxSubjects = diplomacy.protectorate_max_subjects ?? 0;
  if (maxSubjects > 0 && suzSubjectCount >= maxSubjects) {
    return {
      eligible: false,
      reason: `宗主国の保護国保有上限（${maxSubjects}勢力）に達しています（先に保護国解除条件を追加してください）`,
    };
  }

  const myCooldown = diplomacy.protectorate_rejoin_remaining_ticks ?? 0;
  if (
    myCooldown > Math.max(0, effectiveInTicks) &&
    (suzerainId === viewerFactionId || protectorateId === viewerFactionId)
  ) {
    const label = suzerainId === viewerFactionId ? '宗主国（自勢力）' : '保護国（自勢力）';
    return {
      eligible: false,
      reason: `${label}は停戦発効時点で保護国再締結待機中です（残り ${myCooldown} Tick / 発効まで ${Math.max(0, effectiveInTicks)} Tick）`,
    };
  }

  const suzAlliance = alliances.find((a) => a.members.includes(suzerainId));
  if (suzAlliance) {
    const allySet = new Set(suzAlliance.members.filter((id) => id !== suzerainId));
    const campaign = diplomacy.campaigns?.find(c => c.id === jointWarId);
    const scope = campaign && campaignStats(campaign, diplomacy.wars);
    for (const w of diplomacy.wars) {
      if (scope?.joint.has(w)) {
        const a = scope.roster.get(w.faction_a)?.leader;
        const b = scope.roster.get(w.faction_b)?.leader;
        const suzRep = scope.roster.get(suzerainId)?.leader;
        const protRep = scope.roster.get(protectorateId)?.leader;
        if (suzRep && protRep && ((a === suzRep && b === protRep) || (b === suzRep && a === protRep))) continue;
        if ((a === suzerainId && b === protectorateId) || (b === suzerainId && a === protectorateId)) continue;
      }
      const other =
        w.faction_a === protectorateId
          ? w.faction_b
          : w.faction_b === protectorateId
            ? w.faction_a
            : 0;
      if (other > 0 && allySet.has(other)) {
        return { eligible: false, reason: '宗主国の同盟国と交戦中の勢力は保護国にできません' };
      }
    }
  }

  return { eligible: true, reason: null };
}

/** 水平スパン配列をセルキー集合（y * boardWidth + x）へ展開する */
export function spansToCellKeys(
  spans: ReadonlyArray<CessionSpan>,
  boardWidth: number,
  boardHeight = boardWidth
): Set<number> {
  const keys = new Set<number>();
  if (boardWidth <= 0 || boardHeight <= 0) return keys;
  for (const [y, rawX1, rawX2] of spans) {
    if (!Number.isInteger(y) || y < 0 || y >= boardHeight) continue;
    const x1 = Math.max(0, Math.min(rawX1, rawX2));
    const x2 = Math.min(boardWidth - 1, Math.max(rawX1, rawX2));
    if (x1 > x2) continue;
    const rowBase = y * boardWidth;
    for (let x = x1; x <= x2; x++) {
      keys.add(rowBase + x);
    }
  }
  return keys;
}

export type CeasefireDetailCession = Extract<CeasefireTermDetail, { kind: 'cession' }>;

/** 停戦詳細から割譲条件（最大2方向）のみ抽出する */
export function extractCeasefireDetailCessions(
  detail: Pick<CeasefireProposalDetail, 'terms'>
): CeasefireDetailCession[] {
  return detail.terms.filter((t): t is CeasefireDetailCession => t.kind === 'cession');
}

/** 停戦詳細に含まれる全割譲条件の表示用スパン（有効分優先、なければ失効分）を集める */
export function collectAllCeasefireDetailSpans(
  detail: Pick<CeasefireProposalDetail, 'terms'>
): CessionSpan[] {
  const out: CessionSpan[] = [];
  for (const c of extractCeasefireDetailCessions(detail)) {
    if (c.active_spans.length > 0) {
      out.push(...c.active_spans);
    } else if (c.lost_spans.length > 0) {
      out.push(...c.lost_spans);
    } else if (c.spans.length > 0) {
      out.push(...c.spans);
    }
  }
  return out;
}

/** 保護国解除条件のペアキーを正規化する */
export function releasePairKey(suzerainId: number, protectorateId: number): string {
  return `${suzerainId}:${protectorateId}`;
}
