import { onTestFinished } from 'vitest';
import { FactionModal, type FactionModalProps } from '../../FactionModal';
vi.mock('../../useModalFocusTrap', () => ({ useModalFocusTrap: () => {} }));
import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { pendingOperations, reserveOperation } from './pendingPoints';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { DiplomacyState, FactionDetail, FactionSummary } from '../../../shared/protocol';
import { handleDiplomacyServerEvent } from '../../hooks/serverEvent/diplomacyEvents';
import type { ServerEventDeps } from '../../hooks/serverEvent/types';
import { api, ApiError } from '../../../shared/api';
import { getNotificationCategory, mergeServerNotifications } from '../../../shared/notifications';
import { FakeDocument } from '../../testFakeDom';
import { clearStoredPendingSendOpsForTests, FactionPointsPanel } from './FactionPointsPanel';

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
  const ev = { type, target: el, currentTarget: el, preventDefault: () => {}, stopPropagation: () => {} };
  const cap = type[0].toUpperCase() + type.slice(1);
  for (const cb of el.listeners?.get(type) ?? []) cb.call(el, ev);
  for (const cb of el.listeners?.get(cap) ?? []) cb.call(el, { ...ev, type: cap });
  const prop = (el as Record<string, unknown>)[`on${type}`];
  if (typeof prop === 'function') (prop as (e: unknown) => void).call(el, ev);
};

beforeEach(() => {
  const data = new Map<string, string>();
  vi.stubGlobal('localStorage', {
    get length() { return data.size; },
    key: (i: number) => [...data.keys()][i],
    getItem: (k: string) => data.get(k) ?? null,
    setItem: (k: string, v: string) => data.set(k, v),
    removeItem: (k: string) => data.delete(k),
  });
  vi.stubGlobal('navigator', { locks: { request: (_: string, fn: () => void) => fn() } });
});

describe('FactionPointsPanel & diplomacy_updated', () => {
  it('K/M表記・決算内訳・赤字AP半減警告・APチャージボタン・受信/送信要求を表示する', ({
    onTestFinished,
  }) => {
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
      points: -2_500,
      settlement_income: 10_000,
      settlement_upkeep: 12_500,
      settlement_tribute_delta: -500,
      settlement_net: -3_000,
      ap_refill_halved: true,
      point_settlement_interval_ticks: 10,
      next_point_settlement_in_ticks: 4,
      point_ap_distribution_cost: 1_099_999,
      point_ap_distribution_ticks: 100,
      point_ap_grant_cooldown_ticks: 10,
      ap_grant_cooldown_ticks: 3,
      members: [
        { user_id: 10, username: 'L1', is_leader: true, is_vice_leader: false, joined_gen: 1 },
        { user_id: 11, username: 'M1', is_leader: false, is_vice_leader: false, joined_gen: 1 },
      ],
    };
    const factions: FactionSummary[] = [
      { id: 1, name: '赤国', color_id: 1, leader_user_id: 10, leader_name: 'L1', initial_core_used: 1, territory_count: 10, core_count: 2, member_count: 2, points: -2_500 },
      { id: 2, name: '青国', color_id: 2, leader_user_id: 20, leader_name: 'L2', initial_core_used: 1, territory_count: 8, core_count: 1, member_count: 1, points: 80 },
    ];
    const diplomacy: DiplomacyState = { points_generation: '7',
      wars: [],
      ceasefire_proposals: [],
      truces: [],
      point_proposals: [
        { id: 1, from_faction_id: 1, to_faction_id: 2, from_faction_name: '赤国', to_faction_name: '青国', amount: 1_000_001, created_at: '2026' },
        { id: 2, from_faction_id: 2, to_faction_id: 1, from_faction_name: '青国', to_faction_name: '赤国', amount: 1_500, created_at: '2026' },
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
          apRefillMin: 10,
          apRefillMax: 50,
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
    expect(text).toContain('赤字状態（AP補充半減中）');
    expect(text).toContain('-2.5KG');
    expect(text).toContain('+10KG');
    expect(text).toContain('-12.5KG');
    expect(text).toContain('-500G');
    expect(text).toContain('-3KG');
    expect(text).toContain('10Tごと / 残4T');
    expect(text).toContain('10KG');
    expect(text).toContain('1,000〜5,000 AP');
    expect(text).toContain('残り 3 Tick');
    expect(text).toContain('1,000,001G');
    expect(text).toContain('1,099,999G');
    expect(text).toContain('残高不足');
    expect(text).toContain('1,500G');
    expect(text).toContain('取り下げ');
    expect(text).not.toContain('満杯');

    const distBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === 'APチャージ'
    )[0];
    expect(distBtn.disabled).toBe(true);
  });

  it('APチャージの確認・送信・実配布表示・409条件変更時の再同期・再マウント後の結果照合を行う', async ({ onTestFinished }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    const distSpy = vi.spyOn(api, 'distributeFactionAp').mockResolvedValueOnce({
      ok: true,
      distributed: true,
      spent_points: 10_000,
      remaining_points: 140_000,
      drawn_total_ap: 5_431,
      member_count: 2,
      per_member_ap: 2_715,
      actual_total_ap: 4_100,
      effective_max_ap: 10_000,
      cooldown_ticks: 10,
      min_total_ap: 1_000,
      max_total_ap: 5_000,
      distribution_ticks: 100,
    });
    const onReloadDetail = vi.fn(async () => {});
    const onRefresh = vi.fn(async () => {});
    const onToast = vi.fn();
    onTestFinished(() => {
      render(null, root);
      distSpy.mockRestore();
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
      points: 150_000,
      settlement_income: 20_000,
      settlement_upkeep: 5_000,
      settlement_tribute_delta: 0,
      settlement_net: 15_000,
      ap_refill_halved: false,
      point_settlement_interval_ticks: 10,
      next_point_settlement_in_ticks: 10,
      point_ap_distribution_cost: 10_000,
      point_ap_distribution_ticks: 100,
      point_ap_grant_cooldown_ticks: 10,
      ap_grant_cooldown_ticks: 0,
      members: [
        { user_id: 10, username: 'L1', is_leader: true, is_vice_leader: false, joined_gen: 1 },
        { user_id: 11, username: 'M1', is_leader: false, is_vice_leader: false, joined_gen: 1 },
      ],
    };
    const baseProps = {
      actor: { id: 10, faction_id: 1, logout_id: 'tok' },
      detail,
      factions: [{ id: 1, name: '赤国', color_id: 1, leader_user_id: 10, leader_name: 'L1', initial_core_used: 1, territory_count: 10, core_count: 2, member_count: 2, points: 150_000 }],
      diplomacy: { points_generation: '7', wars: [], ceasefire_proposals: [], truces: [] } as DiplomacyState,
      myFactionId: 1,
      canManage: true,
      pointUnit: 'G',
      apRefillMin: 10,
      apRefillMax: 50,
      isPhaseLocked: false,
      busy: false,
      busyRef: { current: false },
      mountedRef: { current: true },
      setBusy: vi.fn(),
      onReloadDetail,
      onRefresh,
      onToast,
    };

    act(() => render(h(FactionPointsPanel, baseProps), root));
    const openBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === 'APチャージ'
    )[0];
    expect(openBtn.disabled).toBe(false);
    act(() => emit(openBtn, 'click'));
    const confirmText = root.textContent ?? '';
    expect(confirmText).toContain('1,000〜5,000 AP');
    expect(confirmText).toContain('2人');
    expect(confirmText).toContain('個人AP上限');
    expect(confirmText).toContain('購入後の待機は 10 Tick');
    act(() => render(h(FactionPointsPanel, { ...baseProps, pointApGrantCooldownTicks: 1000 }), root));
    expect(root.textContent).not.toContain('実行する');
    act(() => render(h(FactionPointsPanel, baseProps), root));
    act(() => emit(openBtn, 'click'));

    const execBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '実行する'
    )[0];
    await act(async () => {
      emit(execBtn, 'click');
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(distSpy).toHaveBeenCalledWith(
      1,
      baseProps.actor,
      expect.objectContaining({
        expectedCost: 10_000,
        expectedRefillMin: 10,
        expectedRefillMax: 50,
        expectedDistributionTicks: 100,
        expectedMemberCount: 2,
      })
    );
    expect(onToast).toHaveBeenCalledWith(
      expect.stringContaining('実付与合計: 4,100 AP'),
      'success'
    );
    expect(onToast).toHaveBeenCalledWith(
      expect.stringContaining('1人あたり割当（上限適用前）: 2,715 AP'),
      'success'
    );
    expect(onReloadDetail).toHaveBeenCalled();

    // 409 条件変更時は確認を閉じて再同期
    onToast.mockClear();
    distSpy.mockRejectedValueOnce(new ApiError(409, '費用が変更されました'));
    act(() => emit(openBtn, 'click'));
    const execBtn2 = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '実行する'
    )[0];
    await act(async () => {
      emit(execBtn2, 'click');
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(onToast).toHaveBeenCalledWith('費用が変更されました', 'error');
    const stillOpen = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '実行する'
    );
    expect(stillOpen).toHaveLength(0);

    // 結果未確定エラー → 429 → 残高0・CD中でも「前回の結果を確認」で元のID・確認条件＋checkOnly:trueで照合する
    distSpy.mockClear();
    const sharedPendingRef = {
      current: null as {
        scopeKey: string;
        opId: string;
        expectedCost: number;
        expectedRefillMin?: number;
        expectedRefillMax?: number;
        expectedDistributionTicks: number;
        expectedMemberCount: number;
      } | null,
    };
    distSpy
      .mockRejectedValueOnce(new TypeError('Failed to fetch'))
      .mockRejectedValueOnce(new ApiError(429, 'レート制限'))
      .mockResolvedValueOnce({
        ok: true,
        distributed: true,
        spent_points: 10_000,
        remaining_points: 140_000,
        drawn_total_ap: 5_000,
        member_count: 2,
        per_member_ap: 2_500,
        actual_total_ap: 5_000,
        effective_max_ap: 10_000,
        cooldown_ticks: 10,
        min_total_ap: 1_000,
        max_total_ap: 5_000,
        distribution_ticks: 100,
      });
    act(() =>
      render(
        h(FactionPointsPanel, {
          ...baseProps,
          seasonId: 1,
          pendingDistributionOpRef: sharedPendingRef,
        }),
        root
      )
    );
    const openBtn3 = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === 'APチャージ'
    )[0];
    act(() => emit(openBtn3, 'click'));
    const execBtn3 = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '実行する'
    )[0];
    await act(async () => {
      emit(execBtn3, 'click');
      await new Promise((r) => setTimeout(r, 0));
    });
    const firstOpts = distSpy.mock.calls[0][2] as {
      idempotencyKey: string;
      expectedCost: number;
      expectedDistributionTicks: number;
      expectedMemberCount: number;
    };
    expect(firstOpts).toHaveProperty("expectedCooldownTicks", detail.point_ap_grant_cooldown_ticks);
    expect(firstOpts.expectedCost).toBe(10_000);
    expect(firstOpts.expectedDistributionTicks).toBe(100);
    expect(firstOpts.expectedMemberCount).toBe(2);
    expect(sharedPendingRef.current?.opId).toBe(firstOpts.idempotencyKey);

    // タブ再表示を模擬（アンマウント→再マウント）し、残高0・CD中でも照合ボタンが有効であること
    act(() => render(null, root));
    act(() =>
      render(
        h(FactionPointsPanel, {
          ...baseProps,
          seasonId: 1,
          pendingDistributionOpRef: { current: null },
          detail: {
            ...detail,
            points: 0,
            ap_grant_cooldown_ticks: 8,
            point_ap_distribution_cost: 25_000,
          },
        }),
        root
      )
    );
    const newBtnDuringPending = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === 'APチャージ'
    )[0];
    expect(newBtnDuringPending.disabled).toBe(true);
    const checkBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '前回の結果を確認'
    )[0];
    expect(checkBtn.disabled).toBe(false);

    // 1回目の照合は 429 → 操作IDは消えずに保持される
    await act(async () => {
      emit(checkBtn, 'click');
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(localStorage.length).toBe(1);

    // 2回目の照合で保存済み成功が返り、checkOnly: true・元のID・元の確認条件が使われ、終了後はクリアされる
    await act(async () => {
      emit(checkBtn, 'click');
      await new Promise((r) => setTimeout(r, 0));
    });
    const checkOpts = distSpy.mock.calls[2][2] as {
      idempotencyKey: string;
      expectedCost: number;
      expectedDistributionTicks: number;
      expectedMemberCount: number;
      checkOnly?: boolean;
    };
    expect(checkOpts.idempotencyKey).toBe(firstOpts.idempotencyKey);
    expect(checkOpts.expectedCost).toBe(10_000);
    expect(checkOpts.expectedDistributionTicks).toBe(100);
    expect(checkOpts.expectedMemberCount).toBe(2);
    expect(checkOpts.checkOnly).toBe(true);
    expect(localStorage.length).toBe(0);
    act(() => render(h(FactionPointsPanel, {
      ...baseProps, pointUnit: 'PT', pointApDistributionCost: 1_099_999,
      detail: { ...detail, points: 2_000_000 },
    }), root));
    const purchase = findAll(root as unknown as FakeEl, n => n.tagName === 'BUTTON' && n.textContent === 'APチャージ')[0];
    act(() => emit(purchase, 'click'));
    expect(root.textContent).toContain('1,099,999PT を消費');

  });

  it('見積もり未取得中は購入ボタンを無効化して送信せず、取得後に全条件を送る', async ({ onTestFinished }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    const distSpy = vi.spyOn(api, 'distributeFactionAp').mockResolvedValueOnce({
      ok: true,
      distributed: true,
      spent_points: 10_000,
      remaining_points: 140_000,
      drawn_total_ap: 3_000,
      member_count: 2,
      per_member_ap: 1_500,
      actual_total_ap: 3_000,
      effective_max_ap: 10_000,
      cooldown_ticks: 10,
      min_total_ap: 1_000,
      max_total_ap: 5_000,
      distribution_ticks: 100,
    });
    onTestFinished(() => {
      render(null, root);
      distSpy.mockRestore();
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
      points: 150_000,
      point_ap_distribution_cost: 10_000,
      point_ap_distribution_ticks: 100,
      point_ap_grant_cooldown_ticks: 10,
      ap_grant_cooldown_ticks: 0,
      members: [
        { user_id: 10, username: 'L1', is_leader: true, is_vice_leader: false, joined_gen: 1 },
        { user_id: 11, username: 'M1', is_leader: false, is_vice_leader: false, joined_gen: 1 },
      ],
    };
    const baseProps = {
      actor: { id: 10, faction_id: 1, logout_id: 'tok' },
      detail,
      factions: [{ id: 1, name: '赤国', color_id: 1, leader_user_id: 10, leader_name: 'L1', initial_core_used: 1, territory_count: 10, core_count: 2, member_count: 2, points: 150_000 }],
      diplomacy: { points_generation: '7', wars: [], ceasefire_proposals: [], truces: [] } as DiplomacyState,
      myFactionId: 1,
      canManage: true,
      pointUnit: 'G',
      isPhaseLocked: false,
      busy: false,
      busyRef: { current: false },
      mountedRef: { current: true },
      setBusy: vi.fn(),
      onReloadDetail: vi.fn(async () => {}),
      onRefresh: vi.fn(async () => {}),
      onToast: vi.fn(),
    };

    // 1. 未取得（片側欠損含む）では無効かつ注意文表示・送信されない
    act(() => render(h(FactionPointsPanel, { ...baseProps, apRefillMin: 10, apRefillMax: undefined }), root));
    expect(root.textContent ?? '').toContain('見積もり範囲を取得できていない');
    const disabledBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === 'APチャージ'
    )[0];
    expect(disabledBtn.disabled).toBe(true);
    act(() => emit(disabledBtn, 'click'));
    expect(distSpy).not.toHaveBeenCalled();

    // 2. 取得完了後に有効になり、全5条件を送る
    act(() => render(h(FactionPointsPanel, { ...baseProps, apRefillMin: 10, apRefillMax: 50 }), root));
    const enabledBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === 'APチャージ'
    )[0];
    expect(enabledBtn.disabled).toBe(false);
    act(() => emit(enabledBtn, 'click'));
    const execBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '実行する'
    )[0];
    await act(async () => {
      emit(execBtn, 'click');
      await Promise.resolve();
    });
    expect(distSpy).toHaveBeenCalledWith(
      1,
      baseProps.actor,
      expect.objectContaining({
        expectedCost: 10_000,
        expectedRefillMin: 10,
        expectedRefillMax: 50,
        expectedDistributionTicks: 100,
        expectedMemberCount: 2,
      })
    );
  });

  it('確認表示中に最新ルールが100→20 Tickへ更新されたら旧詳細のままでも確認を閉じ最新条件を優先する', async ({ onTestFinished }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    const distSpy = vi.spyOn(api, 'distributeFactionAp').mockResolvedValueOnce({
      ok: true,
      distributed: true,
      spent_points: 10_000,
      remaining_points: 140_000,
      drawn_total_ap: 600,
      member_count: 2,
      per_member_ap: 300,
      actual_total_ap: 600,
      effective_max_ap: 10_000,
      cooldown_ticks: 10,
      min_total_ap: 200,
      max_total_ap: 1_000,
      distribution_ticks: 20,
    });
    onTestFinished(() => {
      render(null, root);
      distSpy.mockRestore();
      vi.unstubAllGlobals();
    });

    const staleDetail: FactionDetail = {
      id: 1,
      name: '赤国',
      color_id: 1,
      leader_user_id: 10,
      initial_core_used: 1,
      territory_count: 10,
      core_count: 2,
      allow_auto_paint: true,
      points: 150_000,
      point_ap_distribution_cost: 10_000,
      point_ap_distribution_ticks: 100,
      point_ap_grant_cooldown_ticks: 10,
      ap_grant_cooldown_ticks: 0,
      members: [
        { user_id: 10, username: 'L1', is_leader: true, is_vice_leader: false, joined_gen: 1 },
        { user_id: 11, username: 'M1', is_leader: false, is_vice_leader: false, joined_gen: 1 },
      ],
    };
    const baseProps = {
      actor: { id: 10, faction_id: 1, logout_id: 'tok' },
      detail: staleDetail,
      factions: [{ id: 1, name: '赤国', color_id: 1, leader_user_id: 10, leader_name: 'L1', initial_core_used: 1, territory_count: 10, core_count: 2, member_count: 2, points: 150_000 }],
      diplomacy: { points_generation: '7', wars: [], ceasefire_proposals: [], truces: [] } as DiplomacyState,
      myFactionId: 1,
      canManage: true,
      pointUnit: 'G',
      apRefillMin: 10,
      apRefillMax: 50,
      isPhaseLocked: false,
      busy: false,
      busyRef: { current: false },
      mountedRef: { current: true },
      setBusy: vi.fn(),
      onReloadDetail: vi.fn(async () => {}),
      onRefresh: vi.fn(async () => {}),
      onToast: vi.fn(),
    };

    // 1. 100 Tick で確認を開く
    act(() => render(h(FactionPointsPanel, { ...baseProps, pointApDistributionTicks: 100 }), root));
    const openBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === 'APチャージ'
    )[0];
    act(() => emit(openBtn, 'click'));
    expect(root.textContent ?? '').toContain('1,000〜5,000 AP');

    // 2. detail は 100 Tick のまま、season ルールだけ 20 Tick に更新 → 確認が閉じて最新範囲 (200〜1,000 AP) が表示される
    act(() => render(h(FactionPointsPanel, { ...baseProps, pointApDistributionTicks: 20 }), root));
    expect(
      findAll(
        root as unknown as FakeEl,
        (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '実行する'
      )
    ).toHaveLength(0);
    expect(root.textContent ?? '').toContain('200〜1,000 AP');

    // 3. 最新条件で再確認・送信すると expectedDistributionTicks: 20 が送られる
    const openBtn2 = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === 'APチャージ'
    )[0];
    act(() => emit(openBtn2, 'click'));
    const execBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '実行する'
    )[0];
    await act(async () => {
      emit(execBtn, 'click');
      await Promise.resolve();
    });
    expect(distSpy).toHaveBeenCalledWith(
      1,
      baseProps.actor,
      expect.objectContaining({ expectedDistributionTicks: 20 })
    );
  });

  it('上限で切り捨てられた場合に1人あたり割当（上限適用前）と実付与合計を区別して表示する', async ({ onTestFinished }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    const onToast = vi.fn();
    // 総1,000 AP / 2人（空きが 100 と 0）→ 割当 500 AP、実付与合計 100 AP
    const distSpy = vi.spyOn(api, 'distributeFactionAp').mockResolvedValueOnce({
      ok: true,
      distributed: true,
      spent_points: 10_000,
      remaining_points: 140_000,
      drawn_total_ap: 1_000,
      member_count: 2,
      per_member_ap: 500,
      actual_total_ap: 100,
      effective_max_ap: 1_000,
      cooldown_ticks: 10,
      min_total_ap: 1_000,
      max_total_ap: 5_000,
      distribution_ticks: 100,
    });
    onTestFinished(() => {
      render(null, root);
      distSpy.mockRestore();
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
      points: 150_000,
      point_ap_distribution_cost: 10_000,
      point_ap_distribution_ticks: 100,
      point_ap_grant_cooldown_ticks: 10,
      ap_grant_cooldown_ticks: 0,
      members: [
        { user_id: 10, username: 'L1', is_leader: true, is_vice_leader: false, joined_gen: 1 },
        { user_id: 11, username: 'M1', is_leader: false, is_vice_leader: false, joined_gen: 1 },
      ],
    };
    act(() =>
      render(
        h(FactionPointsPanel, {
          actor: { id: 10, faction_id: 1, logout_id: 'tok' },
          detail,
          factions: [{ id: 1, name: '赤国', color_id: 1, leader_user_id: 10, leader_name: 'L1', initial_core_used: 1, territory_count: 10, core_count: 2, member_count: 2, points: 150_000 }],
          diplomacy: { points_generation: '7', wars: [], ceasefire_proposals: [], truces: [] } as DiplomacyState,
          myFactionId: 1,
          canManage: true,
          pointUnit: 'G',
          apRefillMin: 10,
          apRefillMax: 50,
          isPhaseLocked: false,
          busy: false,
          busyRef: { current: false },
          mountedRef: { current: true },
          setBusy: vi.fn(),
          onReloadDetail: vi.fn(async () => {}),
          onRefresh: vi.fn(async () => {}),
          onToast,
        }),
        root
      )
    );
    const openBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === 'APチャージ'
    )[0];
    act(() => emit(openBtn, 'click'));
    const execBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '実行する'
    )[0];
    await act(async () => {
      emit(execBtn, 'click');
      await Promise.resolve();
    });
    await vi.waitFor(() => expect(onToast).toHaveBeenCalled());
    const toastMsg = String(onToast.mock.calls[0]?.[0] ?? '');
    expect(toastMsg).toContain('1人あたり割当（上限適用前）: 500 AP');
    expect(toastMsg).toContain('実付与合計: 100 AP');
    expect(toastMsg).not.toContain('2人へ各');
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
      settlement_income: 100,
      settlement_upkeep: 20,
      settlement_tribute_delta: 0,
      settlement_net: 80,
      ap_grant_cooldown_ticks: 0,
      members: [{ user_id: 10, username: 'L1', is_leader: true, is_vice_leader: false, joined_gen: 1 }],
    };
    const fA: FactionSummary = { id: 1, name: '赤国', color_id: 1, leader_user_id: 10, leader_name: 'L1', initial_core_used: 1, territory_count: 10, core_count: 2, member_count: 1, points: 250 };
    const fB: FactionSummary = { ...fA, id: 2, name: '青国', color_id: 2, leader_user_id: 20, leader_name: 'L2' };
    const fC: FactionSummary = { ...fA, id: 3, name: '緑国', color_id: 3, leader_user_id: 30, leader_name: 'L3' };
    const baseProps = {
      actor: { id: 10, faction_id: 1, logout_id: 'tok' },
      detail,
      diplomacy: { points_generation: '7', wars: [], ceasefire_proposals: [], truces: [] } as DiplomacyState,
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

    act(() => render(h(FactionPointsPanel, { ...baseProps, factions: [fA, fC] }), root));
    const after = getButtons();
    expect(after.sendBtn.disabled).toBe(true);
    expect(after.reqBtn.disabled).toBe(true);
    expect(sendSpy).not.toHaveBeenCalled();
    expect(reqSpy).not.toHaveBeenCalled();
  });

  it('凍結フェーズ後も新規購入は無効のまま「前回の結果を確認」で確定結果・未処理404を照会できる', async ({ onTestFinished }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    onTestFinished(() => {
      render(null, root);
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    });
    const onToast = vi.fn();
    const distSpy = vi.spyOn(api, 'distributeFactionAp');
    const detail: FactionDetail = {
      id: 1,
      name: '自勢力',
      color_id: 1,
      leader_user_id: 10,
      territory_count: 10,
      core_count: 1,
      join_policy: 0,
      allow_auto_paint: true,
      allow_member_declare_war: false,
      allow_member_recolor: false,
      members: [
        { user_id: 10, username: 'alice', is_leader: true, is_vice_leader: false, permissions: {} as never },
        { user_id: 11, username: 'bob', is_leader: false, is_vice_leader: false, permissions: {} as never },
      ],
      points: 150_000,
      last_point_settlement_delta: 0,
      ap_grant_cooldown_ticks: 0,
      point_ap_distribution_cost: 10_000,
      point_ap_distribution_ticks: 100,
      ap_refill_min: 5,
      ap_refill_max: 25,
      point_ap_grant_cooldown_ticks: 10,
    } as unknown as FactionDetail;
    const baseProps = {
      myFactionId: 1,
      actor: { id: 10, username: 'alice', logout_id: 's1', faction_id: 1, permissions: { is_leader: true, is_vice_leader: false } } as never,
      detail,
      factions: [],
      diplomacy: { points_generation: '7', wars: [], ceasefire_proposals: [], truces: [], cession_proposals: [], point_proposals: [] },
      isPhaseLocked: true,
      seasonId: 1,
      canManage: true,
      busyRef: { current: false },
      busy: false,
      setBusy: () => {},
      mountedRef: { current: true },
      onReloadDetail: vi.fn(async () => {}),
      onRefresh: vi.fn(async () => {}),
      onToast,
    };

    const pendingRef = {
      current: {
        scopeKey: '10:1:1:board:7',
        opId: 'frozen-op-1',
        expectedCost: 10_000,
        expectedRefillMin: 5,
        expectedRefillMax: 25,
        expectedDistributionTicks: 100,
        expectedMemberCount: 2,
      },
    };
    // 1) 確定済み結果の再生
    distSpy.mockResolvedValueOnce({
      ok: true,
      distributed: true,
      spent_points: 10_000,
      remaining_points: 140_000,
      drawn_total_ap: 5_000,
      member_count: 2,
      per_member_ap: 2_500,
      actual_total_ap: 5_000,
      effective_max_ap: 10_000,
      cooldown_ticks: 10,
      min_total_ap: 1_000,
      max_total_ap: 5_000,
      distribution_ticks: 100,
    });
    act(() => render(h(FactionPointsPanel, { ...baseProps, pendingDistributionOpRef: pendingRef }), root));
    const newBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === 'APチャージ'
    )[0];
    expect(newBtn.disabled).toBe(true);
    const checkBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '前回の結果を確認'
    )[0];
    expect(checkBtn.disabled).toBe(false);
    await act(async () => {
      emit(checkBtn, 'click');
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(distSpy).toHaveBeenCalledWith(
      1,
      baseProps.actor,
      expect.objectContaining({ idempotencyKey: 'frozen-op-1', checkOnly: true })
    );
    expect(pendingRef.current).toBeNull();

    // 2) 未処理404の確認
    pendingRef.current = {
      scopeKey: '10:1:1:board:7',
      opId: 'frozen-op-2',
      expectedCost: 10_000,
      expectedRefillMin: 5,
      expectedRefillMax: 25,
      expectedDistributionTicks: 100,
      expectedMemberCount: 2,
    };
    distSpy.mockRejectedValueOnce(new ApiError(404, 'not found', 'point_op_not_found', { cancelled: true }));
    act(() => render(h(FactionPointsPanel, { ...baseProps, pendingDistributionOpRef: pendingRef }), root));
    const checkBtn2 = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '前回の結果を確認'
    )[0];
    await act(async () => {
      emit(checkBtn2, 'click');
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(pendingRef.current).toBeNull();
    expect(onToast).toHaveBeenCalledWith(
      '前回の操作は未処理でした。最新の条件を確認して改めて実行してください',
      'info'
    );

    // 3) 開催中は「同じ条件で再試行」が同じ操作ID・確認条件のまま checkOnly なしで送れる（凍結時は無効）
    pendingRef.current = {
      scopeKey: '10:1:1:board:7',
      opId: 'retry-op-1',
      expectedCost: 10_000,
      expectedRefillMin: 5,
      expectedRefillMax: 25,
      expectedDistributionTicks: 100,
      expectedMemberCount: 2,
    };
    act(() =>
      render(
        h(FactionPointsPanel, {
          ...baseProps,
          isPhaseLocked: true,
          pendingDistributionOpRef: pendingRef,
        }),
        root
      )
    );
    const retryBtnFrozen = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '同じ条件で再試行'
    )[0];
    expect(retryBtnFrozen.disabled).toBe(true);

    distSpy.mockRejectedValueOnce(new ApiError(403, '権限がありません'));
    distSpy.mockResolvedValueOnce({
      ok: true,
      distributed: true,
      spent_points: 10_000,
      remaining_points: 140_000,
      drawn_total_ap: 5_000,
      member_count: 2,
      per_member_ap: 2_500,
      actual_total_ap: 5_000,
      effective_max_ap: 10_000,
      cooldown_ticks: 10,
      min_total_ap: 1_000,
      max_total_ap: 5_000,
      distribution_ticks: 100,
    });
    act(() =>
      render(
        h(FactionPointsPanel, {
          ...baseProps,
          isPhaseLocked: false,
          pendingDistributionOpRef: pendingRef,
        }),
        root
      )
    );
    const retryBtnActive = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '同じ条件で再試行'
    )[0];
    expect(retryBtnActive.disabled).toBe(false);
    await act(async () => {
      emit(retryBtnActive, 'click');
      await Promise.resolve();
    });
    expect(pendingRef.current?.opId).toBe('retry-op-1');
    await act(async () => {
      emit(retryBtnActive, 'click');
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(distSpy).toHaveBeenLastCalledWith(
      1,
      baseProps.actor,
      expect.objectContaining({
        idempotencyKey: 'retry-op-1',
        expectedCost: 10_000,
      })
    );
    expect(distSpy.mock.calls[distSpy.mock.calls.length - 1][2]?.checkOnly).toBeUndefined();
    expect(pendingRef.current).toBeNull();
  });

  for (const status of [408, 499, 200, 'invalid', 403, 500] as const) it(status + ' 直接送金の結果不明IDはタブ往復・再マウント・別入力で失われず、別本人に再利用せず、残高不足/凍結でも照会できる', async ({
    onTestFinished,
  }) => {
    clearStoredPendingSendOpsForTests();
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    const sendSpy = vi.spyOn(api, 'sendFactionPoints');
    onTestFinished(() => {
      clearStoredPendingSendOpsForTests();
      render(null, root);
      sendSpy.mockRestore();
      vi.unstubAllGlobals();
    });

    const onToast = vi.fn();
    const baseDetail: FactionDetail = {
      id: 1,
      name: '赤国',
      color_id: 1,
      leader_user_id: 10,
      initial_core_used: 1,
      territory_count: 10,
      core_count: 2,
      allow_auto_paint: true,
      points: 300,
      members: [
        { user_id: 10, username: 'leader', is_leader: true, is_vice_leader: false, joined_gen: 1 },
      ],
    };
    const factions: FactionSummary[] = [
      { id: 1, name: '赤国', color_id: 1, leader_user_id: 10, leader_name: 'leader', initial_core_used: 1, territory_count: 10, core_count: 2, member_count: 1, points: 500 },
      { id: 2, name: '青国', color_id: 2, leader_user_id: 20, leader_name: 'L2', initial_core_used: 1, territory_count: 10, core_count: 1, member_count: 1, points: 10 },
      { id: 3, name: '緑国', color_id: 3, leader_user_id: 30, leader_name: 'L3', initial_core_used: 1, territory_count: 10, core_count: 1, member_count: 1, points: 10 },
    ];
    const baseProps = {
      actor: { id: 10, faction_id: 1, logout_id: 'l-10' },
      detail: baseDetail,
      factions,
      diplomacy: {
        points_generation: '7',
        wars: [],
        ceasefire_proposals: [],
        truces: [],
        point_proposals: [],
      } as DiplomacyState,
      myFactionId: 1,
      seasonId: 1,
      canManage: true,
      isPhaseLocked: false,
      busy: false,
      busyRef: { current: false },
      mountedRef: { current: true },
      setBusy: () => {},
      onReloadDetail: async () => {},
      onRefresh: async () => {},
      onToast,
    };

    Object.assign(baseProps.diplomacy, { points_generation: "7", alliance_generation: "boot-a" });
    if (status === 500) {
      for (const request of [false, true]) {
        let release!: () => void;
        const gate = new Promise<void>(resolve => { release = resolve; });
        const writes = vi.fn(async () => {
          await gate;
          return Response.json(request ? { ok: true, id: 42 } : { ok: true, amount: 100, remaining_points: 400 });
        });
        vi.stubGlobal('fetch', writes);
        let sameOwner = true;
        onToast.mockClear();
        const open = () => {
          act(() => render(h(FactionPointsPanel, { ...baseProps, isPointsOwnerCurrent: () => sameOwner, busyRef: { current: false } }), root));
          const nodes = (tag: string) => findAll(root as unknown as FakeEl, el => el.tagName === tag);
          act(() => {
            emit(nodes('SELECT')[0], 'change', '2');
            emit(nodes('INPUT')[0], 'input', '100');
          });
          return nodes('BUTTON').find(b => b.textContent === (request ? '要求する' : '送金する'))!;
        };
        const initial = open();
        await act(async () => emit(initial, 'click'));
        expect(writes).toHaveBeenCalledOnce();
        act(() => render(null, root));
        const reopened = open();
        expect(reopened.disabled).toBe(true);
        act(() => emit(reopened, 'click'));
        expect(writes).toHaveBeenCalledOnce();
        sameOwner = request;
        await act(async () => { release(); await gate; });
        await vi.waitFor(() => expect(reopened.disabled).toBe(false));
        expect(onToast).toHaveBeenCalledTimes(request ? 1 : 0);
        act(() => render(null, root));
      }
      sendSpy.mockClear();
    }
    // 初回送金の確定後に応答だけが失われる。照会は同一IDの記録だけを返す。
    let balance = 300;
    let received = 0;
    const ledger = new Map<string, number>();
    const transport = vi.fn(async (_url: string, opts: RequestInit) => {
      const headers = new Headers(opts.headers);
      const key = headers.get('x-idempotency-key')!;
      if (headers.has('x-point-op-check-only')) {
        return Response.json({ ok: true, amount: ledger.get(key), remaining_points: balance });
      }
      if (status === 403) return Response.json({ error: '権限なし' }, { status });
      balance -= 100;
      received += 100;
      ledger.set(key, 100);
      if (status === 'invalid') return Response.json({ ok: true });
      return new Response('{', { status, headers: { 'Content-Type': 'application/json' } });
    });
    vi.stubGlobal('fetch', transport);
    act(() => render(h(FactionPointsPanel, baseProps), root));
    const sel = findAll(root as unknown as FakeEl, (n) => String(n.tagName ?? '').toUpperCase() === 'SELECT')[0];
    const inp = findAll(root as unknown as FakeEl, (n) => String(n.tagName ?? '').toUpperCase() === 'INPUT')[0];
    act(() => {
      emit(sel, 'change', '2');
      emit(inp, 'input', '100');
    });
    const sendBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '送金する'
    )[0];
    await act(async () => {
      emit(sendBtn, 'click');
      await vi.waitFor(() => expect(sendSpy).toHaveBeenCalled());
      await sendSpy.mock.results[0].value.catch(() => {});
    });
    expect(sendSpy).toHaveBeenCalledTimes(1);
    const firstOpId = sendSpy.mock.calls[0][3]?.idempotencyKey;
    expect(firstOpId).toBeTruthy();

    const checks = () => findAll(root as unknown as FakeEl, (el) =>
      el.tagName === 'BUTTON' && el.textContent === '前回の送金結果を確認');
    if (status === 403) {
      expect(checks()).toHaveLength(0);
      expect(ledger.size).toBe(0);
      return;
    }
    expect(checks()).toHaveLength(1);
    expect(sendBtn.disabled).toBe(true);
    act(() => emit(sendBtn, 'click'));
    expect(sendSpy).toHaveBeenCalledTimes(1);
    if (status === 200) {
      // 送金確定後に本文だけ失われ、再読込時の外交一覧が503で未取得になる。
      act(() => render(null, root));
      const offline = { ...baseProps, diplomacy: { ...baseProps.diplomacy, points_generation: null } };
      act(() => render(h(FactionPointsPanel, offline), root));
      const button = (label: string) => findAll(root as unknown as FakeEl,
        el => el.tagName === 'BUTTON' && el.textContent === label)[0];
      const field = (tag: string) => findAll(root as unknown as FakeEl, el => el.tagName === tag)[0];
      act(() => { emit(field('SELECT'), 'change', '2'); emit(field('INPUT'), 'input', '100'); });
      expect(button('送金する').disabled).toBe(true);
      act(() => emit(button('送金する'), 'click'));
      expect(transport).toHaveBeenCalledOnce();
      act(() => render(h(FactionPointsPanel, baseProps), root));
      expect(button('送金する').disabled).toBe(true);
    }
    if (status !== 500) {
      await act(async () => {
        emit(checks()[0], 'click');
        await sendSpy.mock.results[1].value;
      });
      expect(sendSpy.mock.calls[1][3]).toMatchObject({ idempotencyKey: firstOpId, checkOnly: true });
      expect(transport).toHaveBeenCalledTimes(2);
      expect([balance, received]).toEqual([200, 100]);
      expect([...ledger.keys()]).toEqual([firstOpId]);
      expect(checks()).toHaveLength(0);
      return;
    }
    expect(localStorage.getItem(localStorage.key(0)!)).not.toContain('l-10');
    clearStoredPendingSendOpsForTests();
    act(() => render(null, root));
    act(() => render(h(FactionPointsPanel, { ...baseProps,
      diplomacy: { ...baseProps.diplomacy, points_generation: undefined } }), root));
    const nodes = (tag: string) => findAll(root as unknown as FakeEl, el => el.tagName === tag);
    act(() => {
      emit(nodes('SELECT')[0], 'change', '2');
      emit(nodes('INPUT')[0], 'input', '100');
    });
    for (const button of nodes('BUTTON').filter(b => ['送金する', '要求する'].includes(b.textContent ?? ''))) {
      expect(button.disabled).toBe(true);
      act(() => emit(button, 'click'));
    }
    expect(transport).toHaveBeenCalledOnce();
    expect(checks()).toHaveLength(0);
    act(() => render(h(FactionPointsPanel, { ...baseProps, diplomacy: { ...baseProps.diplomacy, points_generation: "8" } }), root));
    expect(checks()).toHaveLength(0);
    act(() => render(h(FactionPointsPanel, { ...baseProps, seasonId: 2 }), root));
    expect(checks()).toHaveLength(0);
    act(() => render(h(FactionPointsPanel, { ...baseProps, actor: { ...baseProps.actor, id: 11 } }), root));
    expect(checks()).toHaveLength(0);
    baseProps.diplomacy.alliance_generation = "boot-b";
    // 2) タブ往復・モーダル再表示を模擬してアンマウント→再マウント、さらに別入力を行っても未確定送金は残る
    act(() => render(null, root));
    act(() => render(h(FactionPointsPanel, baseProps), root));
    const sel2 = findAll(root as unknown as FakeEl, (n) => String(n.tagName ?? '').toUpperCase() === 'SELECT')[0];
    const inp2 = findAll(root as unknown as FakeEl, (n) => String(n.tagName ?? '').toUpperCase() === 'INPUT')[0];
    act(() => {
      emit(sel2, 'change', '3');
      emit(inp2, 'input', '100');
    });

    // 明示的な別送金は新しい操作IDで実行できる
    sendSpy.mockResolvedValueOnce({ ok: true, amount: 100, remaining_points: 400 });
    const sendBtn2 = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '送金する'
    )[0];
    await act(async () => {
      emit(sendBtn2, 'click');
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    await vi.waitFor(() => expect(baseProps.busyRef.current).toBe(false));
    const secondOpId = sendSpy.mock.calls[1][3]?.idempotencyKey;
    expect(secondOpId).toBeTruthy();
    expect(secondOpId).not.toBe(firstOpId);

    // 3) 別本人には旧本人の保留送金を表示・再利用しない
    act(() =>
      render(
        h(FactionPointsPanel, {
          ...baseProps,
          actor: { id: 11, faction_id: 1, logout_id: 'l-11' },
        }),
        root
      )
    );
    expect(
      findAll(
        root as unknown as FakeEl,
        (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '前回の送金結果を確認'
      )
    ).toHaveLength(0);

    // 4) 元本人で残高0かつ凍結状態でも「前回の送金結果を確認」は押せて checkOnly: true で元IDを照会できる
    sendSpy.mockResolvedValueOnce({ ok: true, amount: 100, remaining_points: 0 });
    act(() =>
      render(
        h(FactionPointsPanel, {
          ...baseProps,
          detail: { ...baseDetail, points: 0 },
          isPhaseLocked: true,
        }),
        root
      )
    );
    const checkBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '前回の送金結果を確認'
    )[0];
    expect(checkBtn).toBeDefined();
    expect(checkBtn.disabled).toBe(false);
    await act(async () => {
      emit(checkBtn, 'click');
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(sendSpy).toHaveBeenNthCalledWith(
      3,
      2,
      100,
      baseProps.actor,
      expect.objectContaining({ idempotencyKey: firstOpId, checkOnly: true })
    );
    // 照会完了後は保留UIが消える
    expect(
      findAll(
        root as unknown as FakeEl,
        (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '前回の送金結果を確認'
      )
    ).toHaveLength(0);
  });

  it('支払要求の結果不明IDは画面再マウント後も保持され、checkOnly照会と明示的な別要求を分離できる', async ({
    onTestFinished,
  }) => {
    clearStoredPendingSendOpsForTests();
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    const reqSpy = vi.spyOn(api, 'requestFactionPoints');
    onTestFinished(() => {
      clearStoredPendingSendOpsForTests();
      render(null, root);
      reqSpy.mockRestore();
      vi.unstubAllGlobals();
    });

    const baseDetail: FactionDetail = {
      id: 1,
      name: '赤国',
      color_id: 1,
      leader_user_id: 10,
      initial_core_used: 1,
      territory_count: 10,
      core_count: 2,
      allow_auto_paint: true,
      points: 500,
      members: [
        { user_id: 10, username: 'leader', is_leader: true, is_vice_leader: false, joined_gen: 1 },
      ],
    };
    const factions: FactionSummary[] = [
      { id: 1, name: '赤国', color_id: 1, leader_user_id: 10, leader_name: 'leader', initial_core_used: 1, territory_count: 10, core_count: 2, member_count: 1, points: 500 },
      { id: 2, name: '青国', color_id: 2, leader_user_id: 20, leader_name: 'L2', initial_core_used: 1, territory_count: 10, core_count: 1, member_count: 1, points: 10 },
    ];
    const baseProps = {
      actor: { id: 10, faction_id: 1, logout_id: 'l-10' },
      detail: baseDetail,
      factions,
      diplomacy: {
        points_generation: '7',
        wars: [],
        ceasefire_proposals: [],
        truces: [],
        point_proposals: [],
      } as DiplomacyState,
      myFactionId: 1,
      seasonId: 1,
      canManage: true,
      isPhaseLocked: false,
      busy: false,
      busyRef: { current: false },
      mountedRef: { current: true },
      setBusy: () => {},
      onReloadDetail: async () => {},
      onRefresh: async () => {},
      onToast: vi.fn(),
    };

    // 1) 初回要求で応答喪失（500）
    reqSpy.mockRejectedValueOnce(new ApiError(500, 'timeout'));
    act(() => render(h(FactionPointsPanel, baseProps), root));
    const sel = findAll(root as unknown as FakeEl, (n) => String(n.tagName ?? '').toUpperCase() === 'SELECT')[0];
    const inp = findAll(root as unknown as FakeEl, (n) => String(n.tagName ?? '').toUpperCase() === 'INPUT')[0];
    act(() => {
      emit(sel, 'change', '2');
      emit(inp, 'input', '100');
    });
    const reqBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '要求する'
    )[0];
    await act(async () => {
      emit(reqBtn, 'click');
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    const firstReqOpId = reqSpy.mock.calls[0][3]?.idempotencyKey;
    expect(firstReqOpId).toBeTruthy();
    expect(reqBtn.disabled).toBe(true);
    act(() => emit(reqBtn, 'click'));
    expect(reqSpy).toHaveBeenCalledTimes(1);

    clearStoredPendingSendOpsForTests();
    // 2) アンマウント→再マウント後も未確定要求の確認ボタンが残る（直接送金と混同しない）
    act(() => render(null, root));
    act(() => render(h(FactionPointsPanel, { ...baseProps, isPhaseLocked: true }), root));
    const checkBtn = findAll(
      root as unknown as FakeEl,
      (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '前回の要求結果を確認'
    )[0];
    expect(checkBtn).toBeDefined();
    expect(checkBtn.disabled).toBe(false);
    expect(
      findAll(
        root as unknown as FakeEl,
        (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '前回の送金結果を確認'
      )
    ).toHaveLength(0);

    // 3) 照会で checkOnly: true が元IDのまま送信され、確定済み再生で保留UIが消える
    reqSpy.mockResolvedValueOnce({ ok: true, id: 42 });
    await act(async () => {
      emit(checkBtn, 'click');
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(reqSpy).toHaveBeenNthCalledWith(
      2,
      2,
      100,
      baseProps.actor,
      expect.objectContaining({ idempotencyKey: firstReqOpId, checkOnly: true })
    );
    expect(
      findAll(
        root as unknown as FakeEl,
        (n) => String(n.tagName ?? '').toUpperCase() === 'BUTTON' && (n.textContent ?? '') === '前回の要求結果を確認'
      )
    ).toHaveLength(0);
  });

  it('モーダル表示中は detail の旧スナップショットよりライブの次回決算カウントと間隔を優先する', ({
    onTestFinished,
  }) => {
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
      points: 500,
      settlement_income: 100,
      settlement_upkeep: 20,
      settlement_tribute_delta: 0,
      settlement_net: 80,
      ap_refill_halved: false,
      point_settlement_interval_ticks: 10,
      next_point_settlement_in_ticks: 9,
      point_ap_distribution_cost: 10_000,
      point_ap_distribution_ticks: 100,
      point_ap_grant_cooldown_ticks: 10,
      ap_grant_cooldown_ticks: 0,
      members: [
        { user_id: 10, username: 'L1', is_leader: true, is_vice_leader: false, joined_gen: 1 },
      ],
    };
    const baseProps = {
      actor: { id: 10, faction_id: 1, logout_id: 'tok' },
      detail,
      factions: [
        {
          id: 1,
          name: '赤国',
          color_id: 1,
          leader_user_id: 10,
          leader_name: 'L1',
          initial_core_used: 1,
          territory_count: 10,
          core_count: 2,
          member_count: 1,
          points: 500,
        },
      ],
      diplomacy: { points_generation: '7', wars: [], ceasefire_proposals: [], truces: [] } as DiplomacyState,
      myFactionId: 1,
      canManage: true,
      pointUnit: 'G',
      isPhaseLocked: false,
      busy: false,
      busyRef: { current: false },
      mountedRef: { current: true },
      setBusy: vi.fn(),
      onReloadDetail: vi.fn(async () => {}),
      onRefresh: vi.fn(async () => {}),
      onToast: vi.fn(),
    };

    act(() =>
      render(
        h(FactionPointsPanel, {
          ...baseProps,
          pointSettlementIntervalTicks: 10,
          nextPointSettlementInTicks: 7,
        }),
        root
      )
    );
    expect(root.textContent ?? '').toContain('10Tごと / 残7T');

    act(() =>
      render(
        h(FactionPointsPanel, {
          ...baseProps,
          pointSettlementIntervalTicks: 12,
          nextPointSettlementInTicks: 6,
        }),
        root
      )
    );
    expect(root.textContent ?? '').toContain('12Tごと / 残6T');
  });
});

it.each(['send', 'ap', 'request'] as const)('旧%sは永続世代と本人・勢力が一致するときだけ照会する', async kind => {
  onTestFinished(() => { vi.unstubAllGlobals(); });
  const scopeKey = '10:1:2:4:s2-b0123456789abcdef-m4-e7';
  await reserveOperation(kind, { scopeKey, opId: 'original' }, () => true);
  expect(pendingOperations(kind, '10:1:2:board:7')).toEqual([{ scopeKey, opId: 'original' }]);
  for (const key of ['11:1:2:board:7', '10:2:2:board:7', '10:1:3:board:7', '10:1:2:board:8']) {
    expect(pendingOperations(kind, key)).toEqual([]);
  }
  await expect(reserveOperation(kind, { scopeKey: '10:1:2:board:7', opId: 'new' },
    ops => ops.length === 0)).rejects.toThrow('照会');
});

it('別タブの同じ送金意図を拒否し保存失敗時には送信に進まない', async ({ onTestFinished }) => {
  onTestFinished(() => { vi.unstubAllGlobals(); });
  const op = { scopeKey: '1:2:3:4', opId: 'first', amount: 100, targetFactionId: 2 };
  const allowed = (ops: typeof op[]) => !ops.some(x => x.amount === op.amount && x.targetFactionId === 2);
  await reserveOperation('send', op, allowed);
  await expect(reserveOperation('send', { ...op, opId: 'second' }, allowed)).rejects.toThrow('照会');
  vi.stubGlobal('localStorage', { length: 0, setItem() { throw new Error('quota'); } });
  await expect(reserveOperation('send', op, allowed)).rejects.toThrow('送信を中止');
});

it.each(['lost', 'invalid'])('AP確定後の %s から親モーダルを再生成し同一IDだけを照会する', async (failure) => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  onTestFinished(() => { render(null, root); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
  vi.spyOn(api, 'getFactionDetail').mockResolvedValue({
    id: 1, name: '自国', color_id: 1, leader_user_id: 10, initial_core_used: 0, territory_count: 1,
    core_count: 1, allow_auto_paint: true, points: 300, point_ap_distribution_cost: 100,
    point_ap_distribution_ticks: 1, point_ap_grant_cooldown_ticks: 0, ap_grant_cooldown_ticks: 0,
    members: [{ user_id: 10, username: 'L', is_leader: true, is_vice_leader: false, joined_gen: 1 }],
  });
  let id = '';
  let writes = 0;
  let reads = 0;
  const result = { ok: true, distributed: true, spent_points: 100, remaining_points: 200,
    drawn_total_ap: 10, member_count: 1, per_member_ap: 10, actual_total_ap: 10, effective_max_ap: 100,
    cooldown_ticks: 0, min_total_ap: 10, max_total_ap: 10, distribution_ticks: 1 };
  vi.stubGlobal('fetch', vi.fn(async (_url: string, opts: RequestInit) => {
    const headers = new Headers(opts.headers);
    const key = headers.get('x-idempotency-key')!;
    if (headers.has('x-point-op-check-only')) {
      if (!id || key !== id) throw new Error('ID不一致');
      return Response.json(++reads === 1 ? { ...result, actual_total_ap: 11 } : result);
    }
    writes++;
    id = key;
    if (failure === 'lost') throw new Error('応答喪失');
    return Response.json({});
  }));
  const toast = vi.fn();
  const open = () => act(async () => render(h(FactionModal, {
    user: { id: 10, logout_id: 'tok', faction_id: 1, permissions: { is_leader: true } },
    diplomacy: { points_generation: '7', wars: [], truces: [], ceasefire_proposals: [], map_generation: 2 },
    factions: [], initialTab: 'points', seasonId: 1, phase: 'active', initialCoreQuota: 0,
    apRefillMin: 10, apRefillMax: 10, onToast: toast, onRefresh: async () => {},
  } as unknown as FactionModalProps), root));
  const click = async (label: string) => {
    const button = () => findAll(root as unknown as FakeEl, n => n.tagName === 'BUTTON' && n.textContent === label)[0];
    await vi.waitFor(() => expect(button()?.disabled, label).toBe(false));
    await act(async () => { emit(button(), 'click'); });
  };
  await open();
  await click('APチャージ');
  await click('実行する');
  await vi.waitFor(() => expect(toast).toHaveBeenCalled());
  expect(localStorage.length).toBe(1);
  act(() => render(null, root));
  await open();
  await click('前回の結果を確認');
  await vi.waitFor(() => expect(toast).toHaveBeenCalledTimes(2));
  expect(localStorage.length).toBe(1);
  await click('前回の結果を確認');
  await vi.waitFor(() => expect(localStorage.length).toBe(0));
  expect([writes, reads]).toEqual([1, 2]);
});

it.each(['承認（支払）', '却下', '取り下げ'])('%sの不明応答と404は履歴・一覧・詳細を再取得する', async (label) => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  onTestFinished(() => { render(null, root); vi.unstubAllGlobals(); });
  const refresh = vi.fn(async () => {});
  const toast = vi.fn();
  const outgoing = label === '取り下げ';
  const fetch = vi.fn().mockRejectedValueOnce(new Error('不達'))
    .mockResolvedValueOnce(Response.json({ error: '消滅' }, { status: 404 }))
    .mockResolvedValueOnce(Response.json({ error: '権限不足' }, { status: 403 }));
  vi.stubGlobal('fetch', fetch);
  act(() => render(h(FactionPointsPanel, {
    actor: { id: 10, logout_id: 'tok', faction_id: 1 },
    detail: { id: 1, points: 300, members: [] } as unknown as FactionDetail, factions: [],
    diplomacy: { points_generation: '7', wars: [], truces: [], ceasefire_proposals: [], point_proposals: [
      { id: 7, from_faction_id: outgoing ? 2 : 1, to_faction_id: outgoing ? 1 : 2,
        amount: 100, from_faction_name: '甲', to_faction_name: '乙', created_at: '2026' },
    ] }, myFactionId: 1, canManage: true, isPhaseLocked: false, busy: false,
    mountedRef: { current: true }, busyRef: { current: false }, setBusy: vi.fn(),
    onRefreshHistory: refresh, onRefresh: refresh, onReloadDetail: refresh, onToast: toast,
  }), root));
  const button = findAll(root as unknown as FakeEl, n => n.tagName === 'BUTTON' && n.textContent === label)[0];
  for (const count of [1, 2, 3]) {
    await act(async () => { emit(button, 'click'); });
    await vi.waitFor(() => expect(toast).toHaveBeenCalledTimes(count));
    expect(toast.mock.lastCall![0]).not.toContain('操作ID');
    if (count < 3) {
      expect(toast.mock.lastCall![0]).toContain('未確認');
      expect(refresh).toHaveBeenCalledTimes(count * 3);
    } else expect(toast.mock.lastCall![0]).toContain('権限不足');
  }
});

it('自動発動の温存額を検証し、発動に必要な残高を表示して勢力設定を保存する', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  const save = vi.spyOn(api, 'setAutoApCharge').mockResolvedValue({ ok: true });
  onTestFinished(() => {
    render(null, root);
    save.mockRestore();
    vi.unstubAllGlobals();
  });
  const actor = { id: 10, faction_id: 1, logout_id: 'tok' };
  const props = {
    actor, myFactionId: 1, factions: [], pointUnit: 'G',
    detail: {
      id: 1, name: '赤国', color_id: 1, leader_user_id: 10, initial_core_used: 1,
      territory_count: 10, core_count: 2, allow_auto_paint: true, members: [],
      point_ap_distribution_cost: 300000, auto_ap_version: '12', auto_ap_charge: false, auto_ap_reserve: 50000,
    },
    diplomacy: { points_generation: '7', wars: [], ceasefire_proposals: [], truces: [] } as DiplomacyState,
    isPhaseLocked: false, busy: false, busyRef: { current: false }, mountedRef: { current: true },
    setBusy: vi.fn(), onReloadDetail: vi.fn(async () => {}), onRefresh: vi.fn(async () => {}), onToast: vi.fn(),
  };
  const button = (label: string) => findAll(root as unknown as FakeEl,
    n => n.tagName === 'BUTTON' && n.textContent === label)[0];
  act(() => render(h(FactionPointsPanel, { ...props, canManage: false }), root));
  expect(button('自動発動を設定')).toBeUndefined();
  act(() => render(h(FactionPointsPanel, { ...props, canManage: true }), root));
  act(() => emit(button('自動発動を設定'), 'click'));
  expect(root.textContent).toContain('350,000G');
  const [check, input] = findAll(root as unknown as FakeEl, n => n.tagName === 'INPUT');
  Object.assign(check, { checked: true });
  act(() => emit(check, 'change'));
  act(() => emit(input, 'input', '-1'));
  expect(button('自動発動設定を保存').disabled).toBe(true);
  act(() => emit(input, 'input', '100000'));
  expect(root.textContent).toContain('400,000G');
  const receive = (version: string, myFactionId = 1) => act(() => render(h(FactionPointsPanel, {
    ...props, canManage: true, myFactionId,
    detail: { ...props.detail, id: myFactionId, auto_ap_version: version, auto_ap_reserve: 70000 },
  }), root));
  receive('13');
  expect(input.value).toBe('100000');
  expect(button('自動発動設定を保存').disabled).toBe(true);
  expect(root.textContent).toContain('70,000G');
  act(() => emit(button('最新設定を確認して編集を続ける'), 'click'));
  save.mockRejectedValueOnce(new ApiError(409, '競合'));
  await act(async () => { emit(button('自動発動設定を保存'), 'click'); });
  expect(button('自動発動設定を保存').disabled).toBe(true);
  expect(props.onReloadDetail).toHaveBeenCalledWith(1, true);
  expect(button('最新設定を再取得')).toBeDefined();
  await vi.waitFor(() => expect(props.busyRef.current).toBe(false));
  receive('15');
  expect(button('自動発動設定を保存').disabled).toBe(true);
  act(() => emit(button('最新設定を確認して編集を続ける'), 'click'));
  await act(async () => { emit(button('自動発動設定を保存'), 'click'); });
  await vi.waitFor(() => expect(button('自動発動を設定')).toBeDefined());
  act(() => emit(button('自動発動を設定'), 'click'));
  receive('15', 2);
  expect(button('自動発動設定を保存')).toBeUndefined();
  expect(props.onRefresh).not.toHaveBeenCalled();
  expect(save).toHaveBeenLastCalledWith(1, actor, {
    enabled: true, reserve: 100000, generation: '7', expected_version: '15', expected_enabled: false, expected_reserve: 70000,
  });
  expect(props.onReloadDetail).toHaveBeenCalledWith(1, true);
});
