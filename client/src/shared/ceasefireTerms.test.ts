import { describe, expect, it } from 'vitest';
import {
  classifyCeasefireTerm,
  collectAllCeasefireDetailSpans,
  evaluateProtectorateTermEligibility,
  extractCeasefireDetailCessions,
  formatCeasefireTermText,
  releasePairKey,
  spansToCellKeys,
} from './ceasefireTerms';
import type { CeasefireProposalDetail, FactionSummary } from './protocol';

const factionMap = new Map<number, Pick<FactionSummary, 'id' | 'name'>>([
  [1, { id: 1, name: '赤国' }],
  [2, { id: 2, name: '青国' }],
  [3, { id: 3, name: '緑国' }],
  [4, { id: 4, name: '黄国' }],
]);

describe('ceasefireTerms helpers', () => {
  it('閲覧勢力視点で要求・提供を正しく分類する', () => {
    expect(
      classifyCeasefireTerm(
        { kind: 'cession', from_faction_id: 2, to_faction_id: 1, cell_count: 5, core_count: 0, bbox: null },
        1
      )
    ).toBe('demand');
    expect(
      classifyCeasefireTerm(
        { kind: 'cession', from_faction_id: 1, to_faction_id: 2, cell_count: 5, core_count: 0, bbox: null },
        1
      )
    ).toBe('offer');
    expect(
      classifyCeasefireTerm({ kind: 'protectorate', suzerain_faction_id: 1, protectorate_faction_id: 2 }, 1)
    ).toBe('demand');
    expect(
      classifyCeasefireTerm({ kind: 'protectorate', suzerain_faction_id: 2, protectorate_faction_id: 1 }, 1)
    ).toBe('offer');
    expect(
      classifyCeasefireTerm({ kind: 'release_protectorate', suzerain_faction_id: 2, protectorate_faction_id: 3 }, 1)
    ).toBe('demand');
    expect(
      classifyCeasefireTerm({ kind: 'release_protectorate', suzerain_faction_id: 1, protectorate_faction_id: 3 }, 1)
    ).toBe('offer');
    expect(
      classifyCeasefireTerm({ kind: 'point_transfer', from_faction_id: 2, to_faction_id: 1, amount: 50 }, 1)
    ).toBe('demand');
    expect(
      classifyCeasefireTerm({ kind: 'point_transfer', from_faction_id: 1, to_faction_id: 2, amount: 50 }, 1)
    ).toBe('offer');
  });

  it('停戦条件の日本語テキスト整形が割譲・中核・失効・保護国化・保護解除に対応する', () => {
    expect(
      formatCeasefireTermText(
        { kind: 'cession', from_faction_id: 2, to_faction_id: 1, cell_count: 10, core_count: 2, bbox: null },
        factionMap
      )
    ).toBe('青国 → 赤国 へ 10マス割譲（うち中核 2マス）');
    expect(
      formatCeasefireTermText(
        { kind: 'protectorate', suzerain_faction_id: 1, protectorate_faction_id: 2 },
        factionMap
      )
    ).toBe('赤国 が 青国 を保護国化');
    expect(
      formatCeasefireTermText(
        { kind: 'release_protectorate', suzerain_faction_id: 2, protectorate_faction_id: 3 },
        factionMap
      )
    ).toBe('青国 による 緑国 の保護国解除');
    expect(
      formatCeasefireTermText(
        { kind: 'point_transfer', from_faction_id: 2, to_faction_id: 1, amount: 1200 },
        factionMap,
        'G'
      )
    ).toBe('青国 → 赤国 へ 1,200G');
    expect(
      formatCeasefireTermText(
        {
          kind: 'point_transfer',
          from_faction_id: 2,
          to_faction_id: 1,
          amount: 1200,
          current_points: 500,
          fulfillable: false,
          block_reason: '残高不足',
        },
        factionMap,
        'P'
      )
    ).toBe('青国 → 赤国 へ 1,200P（現在保有 500P）');
  });

  it('保護国化の事前判定は多段保護・解除予定除外・同盟加盟・上限・クールダウン・同盟交戦を正しく扱う', () => {
    const baseDiplomacy = {
      wars: [{ faction_a: 1, faction_b: 2, started_at: '2026' }],
      alliances: [] as Array<{ id: number; name: string; color_id: number; members: number[] }>,
      protectorates: [
        { id: 1, suzerain_faction_id: 2, protectorate_faction_id: 3, created_at: '2026' },
      ],
      protectorate_max_subjects: 2,
      protectorate_rejoin_remaining_ticks: 0,
    };

    // 解除予定なしでは多段保護になり不可
    expect(
      evaluateProtectorateTermEligibility({
        diplomacy: baseDiplomacy,
        viewerFactionId: 1,
        suzerainId: 1,
        protectorateId: 2,
        releasedPairs: new Set(),
      }).eligible
    ).toBe(false);

    // 同一条約内で (2, 3) を解除予定なら可
    expect(
      evaluateProtectorateTermEligibility({
        diplomacy: baseDiplomacy,
        viewerFactionId: 1,
        suzerainId: 1,
        protectorateId: 2,
        releasedPairs: new Set([releasePairKey(2, 3)]),
      }).eligible
    ).toBe(true);

    // 同盟加盟中の保護国化は不可
    expect(
      evaluateProtectorateTermEligibility({
        diplomacy: {
          ...baseDiplomacy,
          protectorates: [],
          alliances: [{ id: 10, name: 'A', color_id: 1, members: [2, 4] }],
        },
        viewerFactionId: 1,
        suzerainId: 1,
        protectorateId: 2,
        releasedPairs: new Set(),
      }).eligible
    ).toBe(false);

    // クールダウンは発効 Tick 時点で満了していれば可
    expect(
      evaluateProtectorateTermEligibility({
        diplomacy: { ...baseDiplomacy, protectorates: [], protectorate_rejoin_remaining_ticks: 10 },
        viewerFactionId: 1,
        suzerainId: 1,
        protectorateId: 2,
        releasedPairs: new Set(),
        effectiveInTicks: 10,
      }).eligible
    ).toBe(true);
    expect(
      evaluateProtectorateTermEligibility({
        diplomacy: { ...baseDiplomacy, protectorates: [], protectorate_rejoin_remaining_ticks: 11 },
        viewerFactionId: 1,
        suzerainId: 1,
        protectorateId: 2,
        releasedPairs: new Set(),
        effectiveInTicks: 10,
      }).eligible
    ).toBe(false);

    // 順位上限と上位順位条件（territory_count DESC, core_count DESC, id ASC）
    const rankedFactions = new Map([
      [1, { id: 1, territory_count: 100, core_count: 1 }],
      [2, { id: 2, territory_count: 50, core_count: 1 }],
      [3, { id: 3, territory_count: 20, core_count: 1 }],
    ]);
    // 1位(赤) → 2位(青) は上限1でも可
    expect(
      evaluateProtectorateTermEligibility({
        diplomacy: { ...baseDiplomacy, protectorates: [], protectorate_suzerain_rank_limit: 1 },
        factionMap: rankedFactions,
        viewerFactionId: 1,
        suzerainId: 1,
        protectorateId: 2,
        releasedPairs: new Set(),
      }).eligible
    ).toBe(true);
    // 2位(青) → 3位(緑) は上限1で不可、上限0なら可
    expect(
      evaluateProtectorateTermEligibility({
        diplomacy: { ...baseDiplomacy, protectorates: [], protectorate_suzerain_rank_limit: 1 },
        factionMap: rankedFactions,
        viewerFactionId: 2,
        suzerainId: 2,
        protectorateId: 3,
        releasedPairs: new Set(),
      }).eligible
    ).toBe(false);
    expect(
      evaluateProtectorateTermEligibility({
        diplomacy: { ...baseDiplomacy, protectorates: [], protectorate_suzerain_rank_limit: 0 },
        factionMap: rankedFactions,
        viewerFactionId: 2,
        suzerainId: 2,
        protectorateId: 3,
        releasedPairs: new Set(),
      }).eligible
    ).toBe(true);
    // 下位(2位) → 上位(1位) は上限0でも常に不可
    expect(
      evaluateProtectorateTermEligibility({
        diplomacy: { ...baseDiplomacy, protectorates: [], protectorate_suzerain_rank_limit: 0 },
        factionMap: rankedFactions,
        viewerFactionId: 2,
        suzerainId: 2,
        protectorateId: 1,
        releasedPairs: new Set(),
      }).eligible
    ).toBe(false);
  });

  it('スパン展開と停戦詳細からの割譲スパン抽出が正しく動く', () => {
    expect(Array.from(spansToCellKeys([[2, 3, 5]], 10, 10))).toEqual([23, 24, 25]);
    const detail: CeasefireProposalDetail = {
      id: 1,
      from_faction_id: 1,
      to_faction_id: 2,
      expires_in: 5,
      effective_in: 15,
      created_at: '2026',
      is_scheduled: false,
      can_accept: true,
      accept_block_reasons: [],
      terms: [
        {
          kind: 'cession',
          from_faction_id: 1,
          to_faction_id: 2,
          proposed_cell_count: 2,
          proposed_core_count: 0,
          spans: [[1, 1, 2]],
          active_spans: [[1, 1, 2]],
          lost_spans: [],
          active_cell_count: 2,
          active_core_count: 0,
          lost_cell_count: 0,
          from_total_territory: 5,
          from_total_cores: 1,
          would_lose_all_on_partial: false,
          would_lose_all_cores_on_partial: false,
          not_adjacent_to_target: false,
          bbox: [1, 1, 2, 1],
          fulfillable: true,
          block_reason: null,
        },
        {
          kind: 'protectorate',
          suzerain_faction_id: 1,
          protectorate_faction_id: 2,
          fulfillable: true,
          block_reason: null,
        },
      ],
    };
    expect(extractCeasefireDetailCessions(detail)).toHaveLength(1);
    expect(collectAllCeasefireDetailSpans(detail)).toEqual([[1, 1, 2]]);
  });
});

it('同じ一括停戦の対象戦線だけを保護国化の交戦判定から外す', () => {
  const members = [{ id: 3, leader: 1, alliance_id: 5 }, { id: 2, leader: 2 }];
  const eligible = (war_id: number) => evaluateProtectorateTermEligibility({
    diplomacy: {
      wars: [{ faction_a: 2, faction_b: 3, war_id, started_at: '2026' }],
      campaigns: [{ id: 7, members }] as unknown as import('./protocol').Campaign[],
      alliances: [{ id: 5, name: 'AC', color_id: 1, members: [1, 3] }],
      protectorates: [],
    },
    jointWarId: 7, viewerFactionId: 1, suzerainId: 1, protectorateId: 2, releasedPairs: new Set(),
  }).eligible;
  expect(eligible(7)).toBe(true);
  expect(eligible(8)).toBe(false);
});

it('同盟条件は対象勢力基準で要求と提供を区別し同盟名と期間を表示する', () => {
  const disband = { kind: 'disband_alliance', faction_id: 2, alliance_id: 8, alliance_name: '東西' } as const;
  const ban = { kind: 'alliance_ban', faction_id: 1, ticks: 37 } as const;
  expect(classifyCeasefireTerm(disband, 1)).toBe('demand');
  expect(classifyCeasefireTerm(disband, 1, 3)).toBe('other');
  expect(classifyCeasefireTerm(ban, 1)).toBe('offer');
  expect(formatCeasefireTermText(disband, factionMap)).toBe('青国 が同盟「東西」を解散');
  expect(formatCeasefireTermText(ban, factionMap)).toContain('37 Tick');
});

it('保護解除の宗主国と代表の組を照合する', () => {
  const term = { kind: 'release_protectorate' as const, suzerain_faction_id: 3, protectorate_faction_id: 4 };
  expect(classifyCeasefireTerm(term, 1, 2)).toBe('other');
  expect(classifyCeasefireTerm(term, 2, 1)).toBe('other');
  expect(classifyCeasefireTerm(term, 1, 3)).toBe('demand');
  expect(classifyCeasefireTerm(term, 3, 1)).toBe('offer');
});
