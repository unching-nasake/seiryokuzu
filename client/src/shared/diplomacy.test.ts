import { describe, expect, it } from 'vitest';
import {
  buildDeclareWarScope,
  campaignStats,
  computeProtectorateApImpact,
  groupWarsByCampaignId,
  hasJoinInvitation,
  nonAggressionBlockReason,
  resolveSeaSupplySupport,
  resolveSupport,
  warCount,
  computeWarCaptureBarRatio,
  getMyWarPerspective,
  getWarCaptureStats,
  resolveStableTrucePartnerSet,
  resolveWarSides,
  warWarning,
} from './diplomacy';
import { WarEntry } from './protocol';

it('脱退勢力の戦績を含めた一戦を集計し、脱退済みの相手を一括停戦から除外する', () => {
  const wars = [1, 2].map(id => ({war_id: 7, faction_a:id, faction_b:3, started_at:'', faction_a_captures:4}));
  const stats = campaignStats({
    id:7, attacker:1, defender:3, attack_name:'赤', defense_name:null, started_at:'', waiting:[], offers:[],
    members: [1,2,3].map(id => ({id, name:String(id), alliance_id:id===1?1:null, leader:id===2?null:id,
      attacking:Number(id!==3), joined:1, alive:1, captured:id===2?5:0, lost:0})),
  }, wars);
  expect(warCount(wars)).toBe(1);
  expect(stats.attack).toBe(13);
  expect(stats.joint.size).toBe(1);
  expect(stats.roster.get(3)?.lost).toBe(8);
});

it('groupWarsByCampaignId は同一参照で索引を再利用し、単独戦が混在しても戦争ID別に引く', () => {
  const solo: WarEntry[] = Array.from({ length: 50 }, (_, i) => ({
    faction_a: 100 + i, faction_b: 200 + i, started_at: '',
  }));
  const jointWar = { war_id: 7, faction_a: 1, faction_b: 3, started_at: '', faction_a_captures: 4 };
  const leaverWar = { war_id: 7, faction_a: 2, faction_b: 3, started_at: '', faction_a_captures: 4 };
  const wars: WarEntry[] = [...solo, jointWar, leaverWar];

  const idx1 = groupWarsByCampaignId(wars);
  const idx2 = groupWarsByCampaignId(wars);
  expect(idx2).toBe(idx1);
  expect(idx1.size).toBe(1);
  expect(idx1.get(7)).toEqual([jointWar, leaverWar]);

  const nextWars = [...wars, { war_id: 9, faction_a: 4, faction_b: 5, started_at: '' }];
  const idx3 = groupWarsByCampaignId(nextWars);
  expect(idx3).not.toBe(idx1);
  expect(idx3.get(9)).toHaveLength(1);

  const stats = campaignStats({
    id: 7, attacker: 1, defender: 3, attack_name: '赤', defense_name: null, started_at: '', waiting: [], offers: [],
    members: [1, 2, 3].map(id => ({
      id, name: String(id), alliance_id: id === 1 ? 1 : null, leader: id === 2 ? null : id,
      attacking: Number(id !== 3), joined: 1, alive: 1, captured: 0, lost: 0,
    })),
  }, idx1.get(7) ?? []);
  expect(stats.joint.has(jointWar)).toBe(true);
  expect(stats.joint.has(leaverWar)).toBe(false);
});

it('宣戦国が脱退しても未参戦国の参戦権は残り、同盟を抜けて再加盟した勢力には戻らない', () => {
  const state = {
    alliances: [{ id: 1, name: '赤', color_id: 0, members: [2, 4] }],
    campaigns: [{
      id: 7, attacker: 1, defender: 3, attack_name: '赤', defense_name: null,
      started_at: '', waiting: [], offers: [],
      members: [1, 2, 3, 4].map(id => ({
        id, name: String(id), alliance_id: id === 2 ? 1 : null, leader: id === 2 || id === 3 ? id : null,
        attacking: Number(id !== 3), joined: id % 2, alive: 1, captured: 0, lost: 0,
      })),
    }],
    wars: [{war_id: 7, faction_a: 1, faction_b: 3, started_at: ''}],
    ceasefire_proposals: [], truces: [],
  };
  expect(resolveSupport(state, 2)).toEqual({ reinforceAllies: [4], allies: { 0: [4] }, invitations: [3] });
  const blocked = { ...state, alliances: [{ ...state.alliances[0], members: [2, 3, 4] }] };
  expect(resolveSupport(blocked, 2)?.invitations).toEqual([]);
  expect(resolveSupport(state, 4)).toEqual({ reinforceAllies: [2], allies: { 0: [2] }, invitations: [] });
});

it('宣戦確認では同盟の即時参戦・停戦待ち・別の戦争で交戦中の相手を分ける', () => {
  const d = {
    alliances: [
      { id: 1, name: '防衛同盟', color_id: 0, members: [1, 2, 3, 4] },
      { id: 2, name: '攻撃同盟', color_id: 1, members: [5, 6] },
    ],
    wars: [{ war_id: 7, faction_a: 2, faction_b: 5, started_at: '' }],
    truces: [{ faction_a: 3, faction_b: 5, remaining_ticks: 1, started_at: '' }],
    ceasefire_proposals: [],
  };
  const single = warWarning(d, 5, [1], new Map());
  expect(single).toContain('防衛側「防衛同盟」は #1・#4 が参戦します。');
  expect(single).toContain('停戦満了後に参戦予定　#3');
  expect(single).toContain('#2 とは別の戦争で交戦を継続します。');
  expect(single).toContain('侵略側「攻撃同盟」の他の加盟国は任意参戦です。');
  expect(warWarning(d, 5, [1, 4], new Map())).toBe(single);
  expect(warWarning(d, 5, [2], new Map())).toBe('');
  expect(warWarning(d, 5, [3], new Map())).toBe('');
  const solo = { ...d, alliances: [{ ...d.alliances[1], members: [5] }] };
  expect(warWarning(solo, 5, [7], new Map())).toBe('');
});

describe('resolveWarSides', () => {
  it('attacker_faction_id が faction_a と一致する場合は侵略側・防衛側を解決する', () => {
    const war: WarEntry = {
      faction_a: 1,
      faction_b: 5,
      attacker_faction_id: 1,
      defender_faction_id: 5,
      started_at: '2026-12-01T00:00:00Z',
    };
    expect(resolveWarSides(war)).toEqual({ known: true, attackerId: 1, defenderId: 5 });

    const withoutDef: WarEntry = {
      faction_a: 1,
      faction_b: 5,
      attacker_faction_id: 1,
      started_at: '2026-12-01T00:00:00Z',
    };
    expect(resolveWarSides(withoutDef)).toEqual({ known: true, attackerId: 1, defenderId: 5 });
  });

  it('attacker_faction_id が faction_b と一致する場合は防衛側に faction_a を返す', () => {
    const war: WarEntry = {
      faction_a: 2,
      faction_b: 7,
      attacker_faction_id: 7,
      defender_faction_id: 2,
      started_at: '2026-12-01T00:00:00Z',
    };
    expect(resolveWarSides(war)).toEqual({ known: true, attackerId: 7, defenderId: 2 });

    const withoutDef: WarEntry = {
      faction_a: 2,
      faction_b: 7,
      attacker_faction_id: 7,
      started_at: '2026-12-01T00:00:00Z',
    };
    expect(resolveWarSides(withoutDef)).toEqual({ known: true, attackerId: 7, defenderId: 2 });
  });

  it('未設定（null / undefined）や不整合値の場合は判定不能を返す', () => {
    expect(
      resolveWarSides({
        faction_a: 1,
        faction_b: 2,
        attacker_faction_id: null,
        defender_faction_id: null,
        started_at: '2026-12-01T00:00:00Z',
      })
    ).toEqual({ known: false, factionA: 1, factionB: 2 });

    expect(
      resolveWarSides({
        faction_a: 1,
        faction_b: 2,
        started_at: '2026-12-01T00:00:00Z',
      })
    ).toEqual({ known: false, factionA: 1, factionB: 2 });

    expect(
      resolveWarSides({
        faction_a: 1,
        faction_b: 2,
        attacker_faction_id: 99,
        defender_faction_id: 1,
        started_at: '2026-12-01T00:00:00Z',
      })
    ).toEqual({ known: false, factionA: 1, factionB: 2 });

    expect(
      resolveWarSides({
        faction_a: 1,
        faction_b: 2,
        attacker_faction_id: 1,
        defender_faction_id: 99,
        started_at: '2026-12-01T00:00:00Z',
      })
    ).toEqual({ known: false, factionA: 1, factionB: 2 });
  });
});

describe('getMyWarPerspective', () => {
  it('自勢力視点での立場・相手勢力ID・奪取/被奪取数を返す', () => {
    const war: WarEntry = {
      faction_a: 3,
      faction_b: 8,
      attacker_faction_id: 8,
      defender_faction_id: 3,
      faction_a_captures: 4,
      faction_b_captures: 11,
      started_at: '2026-12-01T00:00:00Z',
    };
    expect(getMyWarPerspective(war, 8)).toEqual({
      enemyId: 3,
      myRole: 'attacker',
      capturedCount: 11,
      lostCount: 4,
    });
    expect(getMyWarPerspective(war, 3)).toEqual({
      enemyId: 8,
      myRole: 'defender',
      capturedCount: 4,
      lostCount: 11,
    });

    const unknownWar: WarEntry = {
      faction_a: 3,
      faction_b: 8,
      attacker_faction_id: null,
      defender_faction_id: null,
      faction_a_captures: 2,
      faction_b_captures: 5,
      started_at: '2026-12-01T00:00:00Z',
    };
    expect(getMyWarPerspective(unknownWar, 3)).toEqual({
      enemyId: 8,
      myRole: 'unknown',
      capturedCount: 2,
      lostCount: 5,
    });
    expect(getMyWarPerspective(unknownWar, 8)).toEqual({
      enemyId: 3,
      myRole: 'unknown',
      capturedCount: 5,
      lostCount: 2,
    });

    const omittedCapturesWar: WarEntry = {
      faction_a: 3,
      faction_b: 8,
      attacker_faction_id: 3,
      started_at: '2026-12-01T00:00:00Z',
    };
    expect(getMyWarPerspective(omittedCapturesWar, 3)).toEqual({
      enemyId: 8,
      myRole: 'attacker',
      capturedCount: 0,
      lostCount: 0,
    });
  });
});

describe('getWarCaptureStats', () => {
  it('侵略側・防衛側それぞれの奪取数または不明時の左右奪取数を返す', () => {
    expect(
      getWarCaptureStats({
        faction_a: 1,
        faction_b: 5,
        attacker_faction_id: 1,
        defender_faction_id: 5,
        faction_a_captures: 9,
        faction_b_captures: 2,
        started_at: '2026-12-01T00:00:00Z',
      })
    ).toEqual({
      known: true,
      attackerId: 1,
      defenderId: 5,
      attackerCaptures: 9,
      defenderCaptures: 2,
    });

    expect(
      getWarCaptureStats({
        faction_a: 2,
        faction_b: 7,
        attacker_faction_id: 7,
        defender_faction_id: 2,
        faction_a_captures: 3,
        faction_b_captures: 8,
        started_at: '2026-12-01T00:00:00Z',
      })
    ).toEqual({
      known: true,
      attackerId: 7,
      defenderId: 2,
      attackerCaptures: 8,
      defenderCaptures: 3,
    });

    expect(
      getWarCaptureStats({
        faction_a: 4,
        faction_b: 9,
        attacker_faction_id: null,
        defender_faction_id: null,
        faction_a_captures: -1,
        faction_b_captures: 6.8,
        started_at: '2026-12-01T00:00:00Z',
      })
    ).toEqual({
      known: false,
      factionA: 4,
      factionB: 9,
      factionACaptures: 0,
      factionBCaptures: 6,
    });
  });
});

describe('computeWarCaptureBarRatio', () => {
  it('双方 0 または未設定・負数のときはバー無し（none）を返す', () => {
    expect(computeWarCaptureBarRatio(0, 0)).toEqual({
      leftPct: 0,
      rightPct: 0,
      total: 0,
      advantage: 'none',
    });
    expect(computeWarCaptureBarRatio(null, undefined)).toEqual({
      leftPct: 0,
      rightPct: 0,
      total: 0,
      advantage: 'none',
    });
    expect(computeWarCaptureBarRatio(-5, Number.NaN)).toEqual({
      leftPct: 0,
      rightPct: 0,
      total: 0,
      advantage: 'none',
    });
  });

  it('片側のみ正の場合は 100% / 0% または 0% / 100% を返す', () => {
    expect(computeWarCaptureBarRatio(10, 0)).toEqual({
      leftPct: 100,
      rightPct: 0,
      total: 10,
      advantage: 'left',
    });
    expect(computeWarCaptureBarRatio(0, 5)).toEqual({
      leftPct: 0,
      rightPct: 100,
      total: 5,
      advantage: 'right',
    });
  });

  it('互角と通常の優勢比率を算出する', () => {
    expect(computeWarCaptureBarRatio(12, 12)).toEqual({
      leftPct: 50,
      rightPct: 50,
      total: 24,
      advantage: 'even',
    });
    expect(computeWarCaptureBarRatio(3, 1)).toEqual({
      leftPct: 75,
      rightPct: 25,
      total: 4,
      advantage: 'left',
    });
  });

  it('双方が正で極端な差がある場合は 4%〜96% にクランプする', () => {
    expect(computeWarCaptureBarRatio(1000, 1)).toEqual({
      leftPct: 96,
      rightPct: 4,
      total: 1001,
      advantage: 'left',
    });
    expect(computeWarCaptureBarRatio(1, 1000)).toEqual({
      leftPct: 4,
      rightPct: 96,
      total: 1001,
      advantage: 'right',
    });
  });
});

describe('resolveSeaSupplySupport', () => {
  it('同一同盟・同一戦争で参戦中の防衛側同盟国を解決し、未参戦・離脱・別戦争を除外する', () => {
    const state = {
      alliances: [{ id: 10, name: '連合', color_id: 2, members: [2, 3, 4, 6, 7] }],
      campaigns: [
        {
          id: 100,
          attacker: 1,
          defender: 2,
          attack_name: null,
          defense_name: '連合',
          started_at: '',
          waiting: [],
          offers: [],
          members: [
            { id: 1, name: 'F1', alliance_id: null, leader: 1, attacking: 1, joined: 1, alive: 1, captured: 0, lost: 0 },
            { id: 2, name: 'F2', alliance_id: 10, leader: 2, attacking: 0, joined: 1, alive: 1, captured: 0, lost: 0 },
            { id: 3, name: 'F3', alliance_id: 10, leader: 2, attacking: 0, joined: 1, alive: 1, captured: 0, lost: 0 },
            // 未参戦の同盟国 (joined: 0)
            { id: 4, name: 'F4', alliance_id: 10, leader: 2, attacking: 0, joined: 0, alive: 1, captured: 0, lost: 0 },
            // 同盟離脱済み (alliances[0].members に含まれない)
            { id: 5, name: 'F5', alliance_id: 10, leader: 2, attacking: 0, joined: 1, alive: 1, captured: 0, lost: 0 },
          ],
        },
        // 同じ敵と戦う同盟国でも、補給は戦争ごとに分かれる。
        {
          id: 101,
          attacker: 1,
          defender: 6,
          attack_name: null,
          defense_name: '連合',
          started_at: '',
          waiting: [],
          offers: [],
          members: [
            { id: 1, name: 'F1', alliance_id: null, leader: 1, attacking: 1, joined: 1, alive: 1, captured: 0, lost: 0 },
            { id: 6, name: 'F6', alliance_id: 10, leader: 6, attacking: 0, joined: 1, alive: 1, captured: 0, lost: 0 },
            { id: 7, name: 'F7', alliance_id: 10, leader: 6, attacking: 0, joined: 1, alive: 1, captured: 0, lost: 0 },
          ],
        },
      ],
      wars: [
        { war_id: 100, faction_a: 1, faction_b: 2, started_at: '' },
        { war_id: 100, faction_a: 1, faction_b: 3, started_at: '' },
        // joined の判定だけで未参戦を除外できるよう、交戦ペアには含める。
        { war_id: 100, faction_a: 1, faction_b: 4, started_at: '' },
        { war_id: 100, faction_a: 1, faction_b: 5, started_at: '' },
        { war_id: 101, faction_a: 1, faction_b: 6, started_at: '' },
        { war_id: 101, faction_a: 1, faction_b: 7, started_at: '' },
      ],
      ceasefire_proposals: [],
      truces: [],
    };
    const support = resolveSeaSupplySupport(state)!;
    expect(support).toEqual({
      '2:0': [2, 3, 4, 6, 7],
      '3:0': [2, 3, 4, 6, 7],
      '4:0': [2, 3, 4, 6, 7],
      '6:0': [2, 3, 4, 6, 7],
      '7:0': [2, 3, 4, 6, 7],
      '2:1': [2, 3],
      '3:1': [2, 3],
      '6:1': [6, 7],
      '7:1': [6, 7],
    });
    expect(support['2:1']).toBe(support['3:1']);
    expect(resolveSeaSupplySupport(state)).toBe(support);
  });
});

describe('resolveStableTrucePartnerSet', () => {
  it('無関係な停戦変化や残りTick減算では参照を維持し、成立・満了・所属変更でのみ更新する', () => {
    const initial = new Set<number>();
    const s1 = resolveStableTrucePartnerSet(
      initial,
      [
        { faction_a: 1, faction_b: 2, remaining_ticks: 5 },
        { faction_a: 3, faction_b: 4, remaining_ticks: 10 },
      ],
      1
    );
    expect(s1).not.toBe(initial);
    expect([...s1]).toEqual([2]);

    // 残り Tick が減っても対象相手が同じ、かつ無関係な停戦が変化しても同じ参照を維持
    const s2 = resolveStableTrucePartnerSet(
      s1,
      [
        { faction_a: 1, faction_b: 2, remaining_ticks: 4 },
        { faction_a: 3, faction_b: 5, remaining_ticks: 8 },
      ],
      1
    );
    expect(s2).toBe(s1);

    // 新規停戦成立で更新される
    const s3 = resolveStableTrucePartnerSet(
      s2,
      [
        { faction_a: 1, faction_b: 2, remaining_ticks: 3 },
        { faction_a: 6, faction_b: 1, remaining_ticks: 2 },
      ],
      1
    );
    expect(s3).not.toBe(s2);
    expect([...s3].sort((a, b) => a - b)).toEqual([2, 6]);

    // 満了 (remaining_ticks <= 0) で更新される
    const s4 = resolveStableTrucePartnerSet(
      s3,
      [
        { faction_a: 1, faction_b: 2, remaining_ticks: 0 },
        { faction_a: 6, faction_b: 1, remaining_ticks: 1 },
      ],
      1
    );
    expect(s4).not.toBe(s3);
    expect([...s4]).toEqual([6]);

    // 所属変更で更新される
    const s5 = resolveStableTrucePartnerSet(
      s4,
      [{ faction_a: 6, faction_b: 1, remaining_ticks: 1 }],
      6
    );
    expect(s5).not.toBe(s4);
    expect([...s5]).toEqual([1]);

    // 無所属 (0) は空集合
    const s6 = resolveStableTrucePartnerSet(
      s5,
      [{ faction_a: 6, faction_b: 1, remaining_ticks: 1 }],
      0
    );
    expect(s6).not.toBe(s5);
    expect(s6.size).toBe(0);
  });
});

describe('protectorate diplomacy helpers', () => {
  it('buildDeclareWarScope と warWarning が保護国の宗主国自動参戦および宗主国同盟任意参戦を正しく反映する', () => {
    const diplomacy = {
      alliances: [{ id: 10, name: '宗主同盟', color_id: 3, members: [1, 3] }],
      protectorates: [{ id: 1, suzerain_faction_id: 1, protectorate_faction_id: 2, created_at: '' }],
      wars: [],
      ceasefire_proposals: [],
      truces: [],
    };
    const factions = new Map([
      [1, { id: 1, name: '宗主国', color_id: 1, leader_user_id: 1, leader_name: 'u1', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1 }],
      [2, { id: 2, name: '保護国', color_id: 2, leader_user_id: 2, leader_name: 'u2', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1 }],
      [3, { id: 3, name: '同盟国', color_id: 3, leader_user_id: 3, leader_name: 'u3', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1 }],
      [4, { id: 4, name: '攻撃国', color_id: 4, leader_user_id: 4, leader_name: 'u4', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1 }],
    ]);

    const scope = buildDeclareWarScope(diplomacy, 4, [2]);
    expect(scope).toEqual({ immediate: [1, 2], waiting: [] });

    const warning = warWarning(diplomacy, 4, [2], factions);
    expect(warning).toContain('宗主国「宗主国」が自動参戦');
    expect(warning).toContain('宗主同盟');
  });

  it('buildDeclareWarScope と warWarning が同一宗主国の保護国同士の対立で宗主国を除外する', () => {
    const diplomacy = {
      alliances: [{ id: 10, name: '宗主同盟', color_id: 3, members: [1, 3] }],
      protectorates: [
        { id: 1, suzerain_faction_id: 1, protectorate_faction_id: 2, created_at: '' },
        { id: 2, suzerain_faction_id: 1, protectorate_faction_id: 5, created_at: '' },
      ],
      wars: [],
      ceasefire_proposals: [],
      truces: [],
    };
    const factions = new Map([
      [1, { id: 1, name: '宗主国', color_id: 1, leader_user_id: 1, leader_name: 'u1', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1 }],
      [2, { id: 2, name: '保護国A', color_id: 2, leader_user_id: 2, leader_name: 'u2', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1 }],
      [5, { id: 5, name: '保護国B', color_id: 5, leader_user_id: 5, leader_name: 'u5', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1 }],
      [4, { id: 4, name: '第三国', color_id: 4, leader_user_id: 4, leader_name: 'u4', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1 }],
    ]);

    expect(buildDeclareWarScope(diplomacy, 2, [5])).toEqual({ immediate: [5], waiting: [] });
    expect(warWarning(diplomacy, 2, [5], factions)).toBe('');
    expect(buildDeclareWarScope(diplomacy, 4, [5])).toEqual({ immediate: [1, 5], waiting: [] });
  });

  it('resolveSupport が間接不可侵を支援元 allies[0] とは別に members へ保持し、支援OFFでも維持する', () => {
    const diplomacy = {
      alliances: [{ id: 10, name: '宗主同盟', color_id: 3, members: [1, 3] }],
      protectorates: [{ id: 1, suzerain_faction_id: 1, protectorate_faction_id: 2, created_at: '' }],
      wars: [],
      ceasefire_proposals: [],
      truces: [],
    };
    // 同盟国(3)から見て: 支援元は宗主国(1)のみ、不可侵対象は宗主国(1)と保護国(2)、第三国(4)は含めない
    const allyOn = resolveSupport(diplomacy, 3, true);
    expect(allyOn?.allies[0]).toEqual([1]);
    expect(allyOn?.members).toEqual([1, 2]);
    expect(allyOn?.members).not.toContain(4);
    const allyOff = resolveSupport(diplomacy, 3, false);
    expect(allyOff?.allies[0]).toEqual([]);
    expect(allyOff?.members).toEqual([1, 2]);

    // 保護国(2)から見て: 支援元は宗主国(1)のみ、不可侵対象は宗主国(1)と同盟国(3)、第三国(4)は含めない
    const protOn = resolveSupport(diplomacy, 2, true);
    expect(protOn?.allies[0]).toEqual([1]);
    expect(protOn?.members).toEqual([1, 3]);
    expect(protOn?.members).not.toContain(4);
    expect(allyOff?.reinforceAllies).toBeUndefined();
    expect(protOn?.reinforceAllies).toBeUndefined();
    const protOff = resolveSupport(diplomacy, 2, false);
    expect(protOff?.allies[0]).toEqual([]);
    expect(protOff?.members).toEqual([1, 3]);
    expect(nonAggressionBlockReason(protOn, 3)).toBe('同盟国の保護国・宗主国の同盟国は攻撃できません');
    expect(nonAggressionBlockReason(protOn, 1)).toBe('同盟国・保護関係にある勢力は攻撃できません');
    expect(nonAggressionBlockReason(protOff, 3)).toBe('同盟国・保護関係にある勢力は攻撃できません');
  });

  it('buildDeclareWarScope と warWarning が間接不可侵（同盟A・Bの保護国P・Q対立）でBを除外する', () => {
    const baseDiplomacy = {
      alliances: [{ id: 10, name: '宗主同盟', color_id: 3, members: [1, 2] }],
      protectorates: [
        { id: 1, suzerain_faction_id: 1, protectorate_faction_id: 3, created_at: '' },
        { id: 2, suzerain_faction_id: 2, protectorate_faction_id: 4, created_at: '' },
      ],
      wars: [],
      ceasefire_proposals: [],
      truces: [] as { faction_a: number; faction_b: number; remaining_ticks: number; started_at: string }[],
    };
    const factions = new Map([
      [1, { id: 1, name: '宗主A', color_id: 1, leader_user_id: 1, leader_name: 'u1', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1 }],
      [2, { id: 2, name: '宗主B', color_id: 2, leader_user_id: 2, leader_name: 'u2', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1 }],
      [3, { id: 3, name: '保護P', color_id: 3, leader_user_id: 3, leader_name: 'u3', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1 }],
      [4, { id: 4, name: '保護Q', color_id: 4, leader_user_id: 4, leader_name: 'u4', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1 }],
    ]);
    for (const truces of [[], [{ faction_a: 2, faction_b: 3, remaining_ticks: 5, started_at: '' }]]) {
      const diplomacy = { ...baseDiplomacy, truces };
      expect(buildDeclareWarScope(diplomacy, 3, [4])).toEqual({ immediate: [4], waiting: [] });
      expect(warWarning(diplomacy, 3, [4], factions)).toBe('');
    }
  });

  it('campaignStats は片側の加盟席が失効(seat_expired)したペアを一括停戦対象から外す', () => {
    const campaign = {
      id: 77,
      attacker: 1,
      defender: 2,
      attack_name: '攻撃同盟',
      defense_name: null,
      started_at: '',
      waiting: [],
      offers: [],
      members: [
        { id: 1, name: '攻撃A', alliance_id: 10, seat_expired: 0, leader: 1, attacking: 1, joined: 1, alive: 1, captured: 0, lost: 0 },
        { id: 3, name: '脱退宗主S', alliance_id: null, seat_expired: 1, protectorate_id: 1, leader: 3, attacking: 0, joined: 1, alive: 1, captured: 0, lost: 0 },
        { id: 4, name: '現役同盟T', alliance_id: 20, seat_expired: 0, leader: 4, attacking: 0, joined: 1, alive: 1, captured: 0, lost: 0 },
        { id: 5, name: '開戦時無所属X', alliance_id: null, seat_expired: 0, leader: 5, attacking: 0, joined: 1, alive: 1, captured: 0, lost: 0 },
      ],
    };
    const wars: WarEntry[] = [
      { faction_a: 1, faction_b: 3, started_at: '', war_id: 77 },
      { faction_a: 1, faction_b: 4, started_at: '', war_id: 77 },
      { faction_a: 1, faction_b: 5, started_at: '', war_id: 77 },
    ];
    const stats = campaignStats(campaign, wars);
    const pairs = Array.from(stats.joint).map(w => `${w.faction_a}-${w.faction_b}`).sort();
    expect(pairs).toEqual(['1-4', '1-5']);
    expect(stats.leaders.has(3)).toBe(false);
    expect(stats.leaders.has(1)).toBe(true);
    expect(stats.leaders.has(4)).toBe(true);
    expect(stats.leaders.has(5)).toBe(true);
  });

  it('hasJoinInvitation が防衛側の宗主国同盟国（未参戦）を任意参戦可能と判定する', () => {
    const campaign = {
      id: 50,
      attacker: 4,
      defender: 2,
      attack_name: null,
      defense_name: null,
      started_at: '',
      waiting: [],
      offers: [],
      members: [
        { id: 4, name: '攻撃国', alliance_id: null, leader: 4, attacking: 1, joined: 1, alive: 1, captured: 0, lost: 0 },
        { id: 2, name: '保護国', alliance_id: null, leader: 2, attacking: 0, joined: 1, alive: 1, captured: 0, lost: 0 },
        { id: 1, name: '宗主国', alliance_id: 10, protectorate_id: 1, leader: 1, attacking: 0, joined: 1, alive: 1, captured: 0, lost: 0 },
        { id: 3, name: '同盟国', alliance_id: 10, leader: 1, attacking: 0, joined: 0, alive: 1, captured: 0, lost: 0 },
      ],
    };
    const diplomacy = {
      alliances: [{ id: 10, name: '宗主同盟', color_id: 3, members: [1, 3] }],
      protectorates: [{ id: 1, suzerain_faction_id: 1, protectorate_faction_id: 2, created_at: '' }],
      campaigns: [campaign],
      wars: [
        { war_id: 50, faction_a: 2, faction_b: 4, started_at: '' },
        { war_id: 50, faction_a: 1, faction_b: 4, started_at: '' },
      ],
      ceasefire_proposals: [],
      truces: [],
    };
    expect(hasJoinInvitation(campaign, 3, diplomacy)).toBe(true);
    expect(hasJoinInvitation(campaign, 1, diplomacy)).toBe(false);
    expect(
      hasJoinInvitation(
        {
          ...campaign,
          members: campaign.members.map(m => (m.id === 3 ? { ...m, defense_invite_active: 0 } : m)),
        },
        3,
        diplomacy
      )
    ).toBe(false);

    // 保護国⇔宗主国の支援（空き地・対敵）
    const supProt = resolveSupport(diplomacy, 2)!;
    expect(supProt.allies[0]).toEqual([1]);
    expect(supProt.allies[4]).toEqual([1]);
    campaign.members[3].joined = 1;
    diplomacy.wars.push({ war_id: 50, faction_a: 3, faction_b: 4, started_at: '' });
    expect(resolveSupport(diplomacy, 1)!.allies[4].sort()).toEqual([2, 3]);
    Object.assign(campaign.members[2], { seat_expired: 1, alliance_id: null });
    expect(resolveSupport({ ...diplomacy }, 1)!.allies[4]).toEqual([2]);
    expect(resolveSupport({ ...diplomacy, protectorates: [] }, 1)!.allies[4]).toBeUndefined();
  });

  it('computeProtectorateApImpact は AP 上納廃止に伴い delta 0 を返し保護国移転率を保持する', () => {
    const diplomacy = {
      protectorates: [
        { id: 1, suzerain_faction_id: 1, protectorate_faction_id: 2, created_at: '' },
        { id: 2, suzerain_faction_id: 1, protectorate_faction_id: 3, created_at: '' },
      ],
      protectorate_point_tribute_pct: 50,
    };
    const factions = [
      { id: 1, member_count: 2 },
      { id: 2, member_count: 2 },
      { id: 3, member_count: 1 },
    ];
    expect(computeProtectorateApImpact(diplomacy, factions, 2, 100, 100)).toEqual({
      role: 'protectorate',
      tributePct: 50,
      suzerainId: 1,
      minDelta: 0,
      maxDelta: 0,
    });
    expect(computeProtectorateApImpact(diplomacy, factions, 1, 100, 100)).toEqual({
      role: 'suzerain',
      tributePct: 50,
      protectorateIds: [2, 3],
      minDelta: 0,
      maxDelta: 0,
    });
  });
});

it('外交GETが完了するまで再確認は旧集合を保持し、取得前・交戦済みは確定対象外', async () => {
  const { singleWarScopeVersion, computeWarScopeVersion } = await import('./diplomacy');
  const initial = { wars: [], truces: [], ceasefire_proposals: [] };
  expect(singleWarScopeVersion(initial, 1, 2)).toBeUndefined();
  const old = { ...initial, alliances: [], protectorates: [] };
  const fresh = { ...old, alliances: [{ id: 1, name: 'BC', color_id: 1, members: [2,3,4] }],
    truces: [{ faction_a: 1, faction_b: 4, remaining_ticks: 1, started_at: '' }] };
  let resolve!: (value: typeof fresh) => void;
  const gate = new Promise<typeof fresh>(done => { resolve = done; });
  let shown: Parameters<typeof singleWarScopeVersion>[0] = old;
  const refresh = gate.then(d => { shown = d; });
  const retry = singleWarScopeVersion(shown, 1, 2);
  resolve(fresh);
  await refresh;
  expect(retry).toBe(computeWarScopeVersion([2], []));
  expect(singleWarScopeVersion(shown, 1, 2)).toBe(computeWarScopeVersion([2,3], [4]));
  expect(singleWarScopeVersion({ ...fresh, wars: [{ faction_a: 1, faction_b: 2, started_at: '' }] }, 1, 2)).toBeUndefined();
});

it('元単独席は同じ戦役で同じ敵と交戦した場合のみ現同盟と補給・隣接支援を共有する', () => {
  const d = {
    alliances: [{ id: 7, name: 'X', color_id: 1, members: [1,2] }],
    wars: [1,2].map(id => ({ faction_a:id, faction_b:3, war_id:1, started_at:'' })),
    campaigns: [{ id:1, attacker:2, defender:3, started_at:'', attack_name:'X', defense_name:null,
      waiting:[], offers:[], members:[1,2,3].map(id => ({id, name:String(id), attacking:Number(id!==3),
        alive:1, joined:1, leader:id, seat_expired:false, alliance_id:id===1?7:null, captured:0, lost:0})) }],
    truces:[], ceasefire_proposals:[],
  };
  for (const id of [1,2]) {
    expect(resolveSeaSupplySupport(d)?.[id+':3']).toEqual([1,2]);
    expect(resolveSupport(d,id)?.allies[3]).toEqual([3-id]);
  }
  expect(resolveSeaSupplySupport({...d,wars:[d.wars[1]]})?.['1:3']).toBeUndefined();
  expect(resolveSeaSupplySupport({...d,wars:[d.wars[1]]})?.['2:3']).toBeUndefined();
  expect(resolveSeaSupplySupport({...d,wars:[d.wars[1],{...d.wars[0],war_id:2}]})?.['1:3']).toBeUndefined();
  d.campaigns[0].members[0].seat_expired = true;
  expect(resolveSeaSupplySupport({...d})?.['1:3']).toBeUndefined();
  expect(resolveSupport({...d},2)?.allies[3]).toBeUndefined();
});
