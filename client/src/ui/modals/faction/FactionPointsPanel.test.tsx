import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { describe, expect, it, vi } from 'vitest';
import type { DiplomacyState, FactionDetail, FactionSummary } from '../../../shared/protocol';
import { handleDiplomacyServerEvent } from '../../hooks/serverEvent/diplomacyEvents';
import type { ServerEventDeps } from '../../hooks/serverEvent/types';
import { api } from '../../../shared/api';
import { getNotificationCategory, mergeServerNotifications } from '../../../shared/notifications';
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

  it('point_request 通知は外交カテゴリに分類され、point_request_notice で再同期をトリガする', () => {
    expect(getNotificationCategory({ kind: 'diplomacy', title: 'ポイント要求' })).toBe('diplomacy');
    const merged = mergeServerNotifications([], [
      {
        id: 99,
        kind: 'diplomacy',
        title: 'ポイント要求',
        message: '支払い要求',
        action_kind: 'point_request',
        action_target_id: 2,
        read: false,
        created_at: '2026-12-21T00:00:00Z',
      },
    ]);
    expect(merged.merged).toHaveLength(1);
    expect(merged.merged[0].kind).toBe('diplomacy');
    expect(merged.merged[0].actionKind).toBe('point_request');

    const scheduleNotifReconnectFetch = vi.fn();
    const scheduleJitteredDiplomacyRefresh = vi.fn();
    const handled = handleDiplomacyServerEvent(
      { type: 'point_request_notice' },
      {
        stateRef: { current: { user: { logout_id: 's1' } } },
        scheduleNotifReconnectFetch,
        scheduleJitteredDiplomacyRefresh,
      } as unknown as ServerEventDeps
    );
    expect(handled).toBe(true);
    expect(scheduleNotifReconnectFetch).toHaveBeenCalledWith('refresh');
    expect(scheduleJitteredDiplomacyRefresh).toHaveBeenCalledTimes(1);
  });

  it('選択中の勢力が一覧から消えた場合は未選択へ戻し別勢力へ自動切替せず送信無効にする', ({ onTestFinished }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    const sendSpy = vi.spyOn(api, 'sendFactionPoints').mockResolvedValue({ ok: true, amount: 50, remaining_points: 200 });
    const reqSpy = vi.spyOn(api, 'requestFactionPoints').mockResolvedValue({ ok: true, id: 1 });
    onTestFinished(() => {
      render(null, root);
      sendSpy.mockRestore();
      reqSpy.mockRestore();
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
      ap_grant_cooldown_ticks: 0,
      members: [{ user_id: 10, username: 'L1', is_leader: true, is_vice_leader: false, joined_gen: 1 }],
    };
    const fA: FactionSummary = { id: 1, name: '赤国', color_id: 1, leader_user_id: 10, leader_name: 'L1', initial_core_used: 1, territory_count: 10, core_count: 2, member_count: 1, points: 250 };
    const fB: FactionSummary = { ...fA, id: 2, name: '青国', color_id: 2, leader_user_id: 20, leader_name: 'L2' };
    const fC: FactionSummary = { ...fA, id: 3, name: '緑国', color_id: 3, leader_user_id: 30, leader_name: 'L3' };
    const baseProps = {
      actor: { id: 10, faction_id: 1, logout_id: 'tok' },
      detail,
      diplomacy: { wars: [], ceasefire_proposals: [], truces: [] } as DiplomacyState,
      myFactionId: 1,
      canManage: true,
      isPhaseLocked: false,
      busy: false,
      busyRef: { current: false },
      mountedRef: { current: true },
      setBusy: vi.fn(),
      onReloadDetail: vi.fn(async () => {}),
      onRefresh: vi.fn(async () => {}),
      onToast: vi.fn(),
    };

    type FakeEl = {
      tagName?: string;
      textContent?: string;
      value?: string;
      disabled?: boolean;
      attributes?: Map<string, string>;
      childNodes?: FakeEl[];
      listeners?: Map<string, Array<(ev: unknown) => void>>;
    };
    const findAll = (node: FakeEl, pred: (n: FakeEl) => boolean, out: FakeEl[] = []): FakeEl[] => {
      if (pred(node)) out.push(node);
      for (const c of node.childNodes ?? []) findAll(c, pred, out);
      return out;
    };
    const emit = (el: FakeEl, type: string, value?: string) => {
      if (value !== undefined) el.value = value;
      const ev = { type, target: el, preventDefault: () => {}, stopPropagation: () => {} };
      const cap = type[0].toUpperCase() + type.slice(1);
      for (const cb of el.listeners?.get(type) ?? []) {
        cb.call(el, ev);
      }
      for (const cb of el.listeners?.get(cap) ?? []) {
        cb.call(el, { ...ev, type: cap });
      }
      const prop = (el as Record<string, unknown>)[`on${type}`];
      if (typeof prop === 'function') {
        (prop as (e: unknown) => void).call(el, ev);
      }
    };

    // 初期描画: 未選択のため送金・要求は無効
    act(() => render(h(FactionPointsPanel, { ...baseProps, factions: [fA, fB, fC] }), root));
    const getButtons = () => {
      const btns = findAll(root as unknown as FakeEl, (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON');
      return {
        sendBtn: btns.find((b) => (b.textContent ?? '').includes('送金する'))!,
        reqBtn: btns.find((b) => (b.textContent ?? '').includes('要求する'))!,
      };
    };
    expect(getButtons().sendBtn.disabled).toBe(true);
    expect(getButtons().reqBtn.disabled).toBe(true);

    // B(2) を選択して金額 50 を入力 -> 有効化
    const select = findAll(root as unknown as FakeEl, (n) => String(n.tagName ?? '').toUpperCase() === 'SELECT')[0];
    const amountInput = findAll(root as unknown as FakeEl, (n) => n.attributes?.get('aria-label') === 'ポイント量')[0];
    act(() => {
      emit(select, 'change', '2');
    });
    act(() => {
      emit(amountInput, 'input', '50');
    });
    expect(select.value).toBe('2');
    expect(amountInput.value).toBe('50');
    expect(getButtons().sendBtn.disabled).toBe(false);
    expect(getButtons().reqBtn.disabled).toBe(false);

    // 一覧更新で B が消え C だけ残る -> 未選択に戻り無効化、金額は 50 を保持、API 呼び出し 0 件
    act(() => render(h(FactionPointsPanel, { ...baseProps, factions: [fA, fC] }), root));
    const after = getButtons();
    expect(after.sendBtn.disabled).toBe(true);
    expect(after.reqBtn.disabled).toBe(true);
    expect(sendSpy).not.toHaveBeenCalled();
    expect(reqSpy).not.toHaveBeenCalled();
  });
});
