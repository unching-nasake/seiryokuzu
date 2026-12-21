import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { describe, expect, it, vi } from 'vitest';
import type { DiplomacyState, FactionDetail, FactionSummary } from '../../../shared/protocol';
import { handleDiplomacyServerEvent } from '../../hooks/serverEvent/diplomacyEvents';
import type { ServerEventDeps } from '../../hooks/serverEvent/types';
import { FakeDocument } from '../../testFakeDom';
import { FactionPointsPanel } from './FactionPointsPanel';

describe('FactionPointsPanel & diplomacy_updated', () => {
  it('保有ポイント・産出・配布コスト・受信/送信要求を表示する', ({ onTestFinished }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    onTestFinished(() => {
      render(null, root);
      vi.unstubAllGlobals();
    });

    const detail: FactionDetail = {
      id: 1,
      name: '赤国',
      color_id: 1,
      leader_user_id: 10,
      initial_core_used: 1,
      territory_count: 10,
      core_count: 2,
      allow_auto_paint: true,
      points: 250,
      points_per_tick: 14,
      ap_grant_cooldown_ticks: 3,
      members: [
        { user_id: 10, username: 'L1', is_leader: true, is_vice_leader: false, joined_gen: 1 },
        { user_id: 11, username: 'M1', is_leader: false, is_vice_leader: false, joined_gen: 1 },
      ],
    };
    const factions: FactionSummary[] = [
      { id: 1, name: '赤国', color_id: 1, leader_user_id: 10, leader_name: 'L1', initial_core_used: 1, territory_count: 10, core_count: 2, member_count: 2, points: 250 },
      { id: 2, name: '青国', color_id: 2, leader_user_id: 20, leader_name: 'L2', initial_core_used: 1, territory_count: 8, core_count: 1, member_count: 1, points: 80 },
    ];
    const diplomacy: DiplomacyState = {
      wars: [],
      ceasefire_proposals: [],
      truces: [],
      point_proposals: [
        { id: 1, from_faction_id: 1, to_faction_id: 2, from_faction_name: '赤国', to_faction_name: '青国', amount: 300, created_at: '2026' },
        { id: 2, from_faction_id: 2, to_faction_id: 1, from_faction_name: '青国', to_faction_name: '赤国', amount: 40, created_at: '2026' },
      ],
    };

    act(() =>
      render(
        h(FactionPointsPanel, {
          actor: { id: 10, faction_id: 1, logout_id: 'tok' },
          detail,
          factions,
          diplomacy,
          myFactionId: 1,
          canManage: true,
          pointUnit: 'G',
          pointApGrantCooldownTicks: 10,
          pointApGrantCostPerMemberAp: 10,
          pointApGrantMaxAp: 100,
          isPhaseLocked: false,
          busy: false,
          busyRef: { current: false },
          mountedRef: { current: true },
          setBusy: vi.fn(),
          onReloadDetail: vi.fn(async () => {}),
          onRefresh: vi.fn(async () => {}),
          onToast: vi.fn(),
        }),
        root
      )
    );

    const text = root.textContent ?? '';
    expect(text).toContain('250G');
    expect(text).toContain('+14G/T');
    expect(text).toContain('残り 3 Tick');
    expect(text).toContain('200G');
    expect(text).toContain('300G');
    expect(text).toContain('残高不足');
    expect(text).toContain('40G');
    expect(text).toContain('取り下げ');
  });

  it('diplomacy_updated イベントで外交再同期をスケジュールする', () => {
    const scheduleJitteredDiplomacyRefresh = vi.fn();
    const handled = handleDiplomacyServerEvent(
      { type: 'diplomacy_updated' },
      { scheduleJitteredDiplomacyRefresh } as unknown as ServerEventDeps
    );
    expect(handled).toBe(true);
    expect(scheduleJitteredDiplomacyRefresh).toHaveBeenCalledTimes(1);
  });
});
