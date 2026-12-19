import { describe, expect, it } from 'vitest';
import { hasJoinInvitation, pendingDiplomacy } from '../../shared/diplomacy';
import type { Campaign, DiplomacyState } from '../../shared/protocol';
import { buildCampaignJoinConfirmMessage } from './Campaigns';

describe('buildCampaignJoinConfirmMessage', () => {
  const baseMembers = [
    { id: 1, name: '宣戦国A', attacking: 1, alive: 1, leader: 1, alliance_id: 10 },
    { id: 2, name: '参戦候補B', attacking: 1, alive: 1, leader: 1, alliance_id: 10 },
    { id: 3, name: '防衛国C', attacking: 0, alive: 1, leader: 3, alliance_id: 20 },
    { id: 4, name: '防衛同盟D', attacking: 0, alive: 1, leader: 3, alliance_id: 20 },
    { id: 5, name: '離脱済み防衛E', attacking: 0, alive: 1, leader: null, alliance_id: null },
  ];

  it('案内資格を残し、停戦と別戦役が解消したら再判定し、受信提案は常に数える', () => {
    const campaign: Campaign = {
      id: 1, attacker: 1, defender: 3, attack_name: null, defense_name: null, started_at: '',
      members: baseMembers.map(m => ({ ...m, joined: Number(m.id !== 2), captured: 0, lost: 0 })),
      waiting: [], offers: [],
    };
    const d: DiplomacyState = {
      campaigns: [campaign], alliances: [{ id: 10, name: '同盟', members: [1, 2], color_id: 1 }],
      wars: [{ faction_a: 2, faction_b: 3, war_id: 9, started_at: '' }],
      truces: [{ faction_a: 2, faction_b: 4, remaining_ticks: 1, started_at: '' }],
      ceasefire_proposals: [],
    };
    expect(hasJoinInvitation(campaign, 2, d)).toBe(true);
    expect(pendingDiplomacy(d, 2).campaigns).toHaveLength(0);
    expect(pendingDiplomacy({ ...d, wars: [] }, 2).campaigns).toHaveLength(1);
    expect(pendingDiplomacy({ ...d, truces: [] }, 2).campaigns).toHaveLength(1);
    campaign.offers.push({ id: 1, from: 3, to: 2 });
    expect(pendingDiplomacy(d, 2).campaigns).toHaveLength(1);
  });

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
