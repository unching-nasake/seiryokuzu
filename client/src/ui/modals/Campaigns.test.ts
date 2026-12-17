import { describe, expect, it } from 'vitest';
import { buildCampaignJoinConfirmMessage } from './Campaigns';

describe('buildCampaignJoinConfirmMessage', () => {
  const baseMembers = [
    { id: 1, name: '宣戦国A', attacking: 1, alive: 1, leader: 1, alliance_id: 10 },
    { id: 2, name: '参戦候補B', attacking: 1, alive: 1, leader: 1, alliance_id: 10 },
    { id: 3, name: '防衛国C', attacking: 0, alive: 1, leader: 3, alliance_id: 20 },
    { id: 4, name: '防衛同盟D', attacking: 0, alive: 1, leader: 3, alliance_id: 20 },
    { id: 5, name: '離脱済み防衛E', attacking: 0, alive: 1, leader: null, alliance_id: null },
  ];

  it('停戦中の防衛同盟がいる場合、すぐ交戦する相手と停戦満了後に交戦し得る相手を分けて表示する', () => {
    const plan = buildCampaignJoinConfirmMessage(baseMembers, 2, {
      wars: [],
      truces: [
        { faction_a: 2, faction_b: 4, remaining_ticks: 5, started_at: '2026-01-01T00:00:00Z' },
        { faction_a: 2, faction_b: 5, remaining_ticks: 5, started_at: '2026-01-01T00:00:00Z' },
      ],
    });
    expect(plan).not.toBeNull();
    expect(plan!.immediate).toEqual(['防衛国C']);
    // 離脱済み (alliance_id == null) の防衛Eは war_wait 対象外のため含めない
    expect(plan!.deferred).toEqual(['防衛同盟D']);
    expect(plan!.message).toContain('すぐ交戦する相手: 防衛国C');
    expect(plan!.message).toContain('停戦満了後に交戦し得る相手: 防衛同盟D');
  });

  it('停戦中の防衛相手がいなければ即時交戦相手のみを表示する', () => {
    const plan = buildCampaignJoinConfirmMessage(baseMembers, 2, {
      wars: [],
      truces: [],
    });
    expect(plan).not.toBeNull();
    expect(plan!.immediate).toEqual(['防衛国C', '防衛同盟D']);
    expect(plan!.deferred).toEqual([]);
    expect(plan!.message).toContain('すぐ交戦する相手: 防衛国C・防衛同盟D');
    expect(plan!.message).not.toContain('停戦満了後');
  });

  it('即時交戦可能な防衛相手がいない場合は null を返す', () => {
    const plan = buildCampaignJoinConfirmMessage(baseMembers, 2, {
      wars: [{ faction_a: 2, faction_b: 3, started_at: '2026-01-01T00:00:00Z' }],
      truces: [{ faction_a: 2, faction_b: 4, remaining_ticks: 3, started_at: '2026-01-01T00:00:00Z' }],
    });
    expect(plan).toBeNull();
  });
});
