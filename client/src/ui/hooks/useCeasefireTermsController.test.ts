import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { CeasefireProposalDetail, DiplomacyState, UserProfile } from '../../shared/protocol';

type EffectEntry = { fn: () => void | (() => void); deps?: unknown[] };
const hookState: {
  states: unknown[];
  refs: Array<{ current: unknown }>;
  effects: EffectEntry[];
  stateIdx: number;
  refIdx: number;
  effectIdx: number;
} = {
  states: [],
  refs: [],
  effects: [],
  stateIdx: 0,
  refIdx: 0,
  effectIdx: 0,
};

vi.mock('preact/hooks', () => ({
  useState: <T,>(init: T | (() => T)) => {
    const i = hookState.stateIdx++;
    if (!(i in hookState.states)) {
      hookState.states[i] = typeof init === 'function' ? (init as () => T)() : init;
    }
    const setter = (val: T | ((prev: T) => T)) => {
      hookState.states[i] =
        typeof val === 'function'
          ? (val as (prev: T) => T)(hookState.states[i] as T)
          : val;
    };
    return [hookState.states[i] as T, setter];
  },
  useRef: <T,>(init: T) => {
    const i = hookState.refIdx++;
    if (!(i in hookState.refs)) {
      hookState.refs[i] = { current: init };
    }
    return hookState.refs[i] as { current: T };
  },
  useCallback: <T,>(fn: T) => fn,
  useEffect: (fn: () => void | (() => void), deps?: unknown[]) => {
    const i = hookState.effectIdx++;
    hookState.effects[i] = { fn, deps };
  },
}));

const apiMock = vi.hoisted(() => ({
  changeCampaign: vi.fn(),
  getJointCeasefire: vi.fn(),
  getCeasefireProposal: vi.fn(),
  getScheduledCeasefire: vi.fn(),
  proposeCeasefire: vi.fn(),
}));
vi.mock('../../shared/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../shared/api')>();
  return {
    ...actual,
    api: {
      ...actual.api,
      changeCampaign: apiMock.changeCampaign,
      getJointCeasefire: apiMock.getJointCeasefire,
      getCeasefireProposal: apiMock.getCeasefireProposal,
      getScheduledCeasefire: apiMock.getScheduledCeasefire,
      proposeCeasefire: apiMock.proposeCeasefire,
    },
  };
});

import { useCeasefireTermsController } from './useCeasefireTermsController';

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function flushMicrotasks() {
  return new Promise<void>((resolve) => queueMicrotask(() => queueMicrotask(resolve)));
}

function makeUser(): UserProfile {
  return {
    id: 1,
    username: 'u1',
    faction_id: 1,
    logout_id: 'sid1',
    ap: 100,
    max_ap: 100,
    permissions: {
      can_paint: true,
      can_attack: true,
      can_ceasefire: true,
      can_alliance: true,
      can_protectorate: true,
      can_cession: true,
      can_rename: true,
      can_kick: true,
      can_settings: true,
    },
  } as unknown as UserProfile;
}

function makeDiplomacy(overrides?: Partial<DiplomacyState>): DiplomacyState {
  return {
    wars: [2, 3, 4].map(faction_b => ({ faction_a: 1, faction_b, started_at: '2026' })),
    alliances: [],
    protectorates: [],
    ceasefire_proposals: [
      { id: 10, from_faction_id: 2, to_faction_id: 1, expires_in: 10, effective_in: 10, created_at: '2026' },
    ],
    ceasefire_schedules: [],
    truces: [],
    clock_ticks: 5,
    ...overrides,
  } as unknown as DiplomacyState;
}

function makeDetail(overrides?: Partial<CeasefireProposalDetail>): CeasefireProposalDetail {
  return {
    id: 10,
    from_faction_id: 2,
    to_faction_id: 1,
    expires_in: 10,
    effective_in: 10,
    created_at: '2026',
    is_scheduled: false,
    terms: [],
    terms_version: 'v1:aaaabbbbccccdddd',
    can_accept: true,
    accept_block_reasons: [],
    ...overrides,
  };
}

describe('useCeasefireTermsController preview refresh & close', () => {
  beforeEach(() => {
    hookState.states = [];
    hookState.refs = [];
    hookState.effects = [];
    hookState.stateIdx = 0;
    hookState.refIdx = 0;
    hookState.effectIdx = 0;
    apiMock.getCeasefireProposal.mockReset();
    apiMock.getScheduledCeasefire.mockReset();
    apiMock.proposeCeasefire.mockReset();
    apiMock.changeCampaign.mockReset();
    apiMock.getJointCeasefire.mockReset();
  });

  function renderHook(user: UserProfile | null, diplomacy: DiplomacyState, boardSyncSeq: number) {
    hookState.stateIdx = 0;
    hookState.refIdx = 0;
    hookState.effectIdx = 0;
    const stateRef = { current: { user, diplomacy } };
    const result = useCeasefireTermsController({
      stateRef,
      user,
      diplomacy,
      boardSyncSeq,
      factionMapRef: { current: new Map() },
      seasonPhase: 'active',
      ceasefireProposalTicks: 20,
      ceasefireGraceTicks: 10,
      unmountedRef: { current: false },
      timelapseModeRef: { current: false },
      autoPaintEditActiveRef: { current: false },
      exitAutoPaintEditMode: vi.fn(),
      exitMultiSelectModeRef: { current: vi.fn() },
      resetCessionState: vi.fn(),
      startCeasefireCessionPick: vi.fn(),
      focusLogAreaSpansRef: { current: vi.fn(() => true) },
      focusFactionRef: { current: vi.fn() },
      forceRefreshMetadataRef: { current: vi.fn(async () => {}) },
      setModal: vi.fn(),
      setPinnedFactionId: vi.fn(),
      setSelectedCell: vi.fn(),
      selectedInfoRef: { current: null },
      notifyInspectListeners: vi.fn(),
      requestOverlayRedraw: vi.fn(),
      addToast: vi.fn(),
    });
    for (const eff of hookState.effects) {
      eff.fn();
    }
    return result;
  }

  it('講和要求は一括停戦の正式提案と区別して送る', async () => {
    const user = makeUser();
    const h = renderHook(user, makeDiplomacy({ wars: [] }), 1);
    h.openProposeModal(4, 'faction', 77, true);
    h.updateDraft(d => ({ ...d, pointTransferChoice: 'demand', pointTransferAmount: '35' }));
    await h.submitDraft();
    expect(apiMock.changeCampaign).toHaveBeenCalledWith(77, {
      action: 'demand', recipient: 4,
      terms: [{ kind: 'point_transfer', from_faction_id: 4, to_faction_id: 1, amount: 35 }],
    }, user);
  });

  it('直接交戦していない代表でも一括停戦の相手と賠償方向を維持する', async () => {
    const user = makeUser();
    const h = renderHook(user, makeDiplomacy({ wars: [] }), 1);
    h.openProposeModal(2, 'faction', 77);
    h.updateDraft(d => ({ ...d, pointTransferChoice: 'demand', pointTransferAmount: '35' }));
    await h.submitDraft();
    expect(apiMock.changeCampaign).toHaveBeenCalledWith(77, {
      action: 'propose_with_terms', recipient: 2,
      terms: [{ kind: 'point_transfer', from_faction_id: 2, to_faction_id: 1, amount: 35 }],
    }, user);
    expect(apiMock.proposeCeasefire).not.toHaveBeenCalled();
  });

  it('個別停戦と同じ提案番号でも一括停戦の消滅に合わせてプレビューを閉じる', async () => {
    const d = makeDiplomacy({ campaigns: [{ id: 77, offers: [{ id: 10, from: 2, to: 1 }] }] as DiplomacyState['campaigns'] });
    const h = renderHook(makeUser(), d, 1);
    apiMock.getJointCeasefire.mockResolvedValueOnce(makeDetail({ jointWarId: 77 }));
    await h.inspectJointCeasefire(77, 2, 10);
    expect(h.ceasefirePreviewRef.current?.jointWarId).toBe(77);
    renderHook(makeUser(), { ...d, campaigns: [] }, 1);
    expect(h.ceasefirePreviewRef.current).toBeNull();
  });

  it('同一Tickで代表組が分裂したとき、元代表の予約プレビューも再照会する', async () => {
    const user = makeUser();
    const snapshot = (changed: number) => makeDiplomacy({ campaigns: [
      { id: 77, schedules: [{ from: 2, to: 1, changed }] },
    ] as unknown as DiplomacyState['campaigns'] });
    const h = renderHook(user, snapshot(0), 1);
    const detail = makeDetail({ id: null, is_scheduled: true, jointWarId: 77 });
    apiMock.getJointCeasefire.mockResolvedValueOnce(detail).mockResolvedValueOnce({
      ...detail, can_accept: false, accept_block_reasons: ['陣営分裂'],
    });
    await h.inspectJointCeasefire(77, 2);
    renderHook(user, snapshot(0), 1);
    renderHook(user, snapshot(1), 1);
    await flushMicrotasks();
    expect(h.ceasefirePreviewRef.current?.accept_block_reasons).toEqual(['陣営分裂']);
  });

  it.each([true, false])('同一Tickで別形式の予約が増減すると再評価する（一括提案 %s）', async joint => {
    const user = makeUser();
    const snapshot = (scheduled: boolean) => makeDiplomacy({
      wars: [{ faction_a: 1, faction_b: 2, started_at: '2026', war_id: 77,
        effective_in: joint && scheduled ? 20 : null }],
      campaigns: [{ id: 77, offers: [{ id: 10, from: 2, to: 1 }],
        schedules: !joint && scheduled ? [{ from: 2, to: 1, effective_in: 20 }] : [] }] as DiplomacyState['campaigns'],
    });
    const h = renderHook(user, snapshot(false), 1);
    const ok = makeDetail({ jointWarId: joint ? 77 : undefined });
    const apiCall = joint ? apiMock.getJointCeasefire : apiMock.getCeasefireProposal;
    apiCall.mockResolvedValueOnce(ok).mockResolvedValueOnce({ ...ok, can_accept: false,
      accept_block_reasons: ['予約競合'] }).mockResolvedValueOnce(ok);
    if (joint) await h.inspectJointCeasefire(77, 2, 10);
    else await h.inspectCeasefireProposal(10, 2);
    renderHook(user, snapshot(false), 1);
    renderHook(user, snapshot(true), 1);
    await flushMicrotasks();
    expect(h.ceasefirePreviewRef.current?.accept_block_reasons).toEqual(['予約競合']);
    renderHook(user, snapshot(false), 1);
    await flushMicrotasks();
    expect(h.ceasefirePreviewRef.current?.can_accept).toBe(true);
  });

  it('同一Tickの上限変更を双方向に反映し、409再照会の旧応答を無視する', async () => {
    const user = makeUser();
    const snapshot = (max: number) => makeDiplomacy({
      protectorate_max_subjects: max,
      protectorates: [{ id: 1, suzerain_faction_id: 2, protectorate_faction_id: 3, created_at: '2026' }],
      campaigns: [{ id: 77, offers: [{ id: 10, from: 2, to: 1 }] }] as DiplomacyState['campaigns'],
    });
    const h = renderHook(user, snapshot(2), 1);
    const ok = makeDetail({ jointWarId: 77, can_accept: true });
    const blocked = { ...ok, can_accept: false, accept_block_reasons: ['上限'] };
    apiMock.getJointCeasefire.mockResolvedValueOnce(ok).mockResolvedValueOnce(blocked).mockResolvedValueOnce(ok);
    await h.inspectJointCeasefire(77, 2, 10);
    renderHook(user, snapshot(2), 1);
    renderHook(user, snapshot(1), 1);
    await flushMicrotasks();
    expect(h.ceasefirePreviewRef.current?.can_accept).toBe(false);
    renderHook(user, snapshot(2), 1);
    await flushMicrotasks();
    expect(h.ceasefirePreviewRef.current?.can_accept).toBe(true);
    renderHook(user, { ...snapshot(2), ceasefire_proposals: [] }, 1);
    expect(apiMock.getJointCeasefire).toHaveBeenCalledTimes(3);
    apiMock.getJointCeasefire.mockResolvedValueOnce(blocked);
    await h.capturePreviewAction(10).reloadJoint();
    expect(h.ceasefirePreviewRef.current?.accept_block_reasons).toEqual(['上限']);
    const late = deferred<CeasefireProposalDetail>();
    apiMock.getJointCeasefire.mockReturnValueOnce(late.promise).mockResolvedValueOnce(ok);
    const pending = h.capturePreviewAction(10).reloadJoint();
    h.closeCeasefirePreview();
    await h.inspectJointCeasefire(77, 2, 10);
    late.resolve(blocked);
    await pending;
    expect(h.ceasefirePreviewRef.current?.can_accept).toBe(true);
  });

  it('起草後の終戦・同じ相手との再戦に草稿を送信しない', async () => {
    const d = makeDiplomacy();
    const h = renderHook(makeUser(), d, 1);
    h.openProposeModal(2);
    d.wars = [];
    await h.submitDraft();
    d.wars = [{ faction_a: 1, faction_b: 2, started_at: '2026', war_id: 22 }];
    await h.submitDraft();
    expect(apiMock.proposeCeasefire).not.toHaveBeenCalled();
    h.openProposeModal(2);
    await h.submitDraft();
    expect(apiMock.proposeCeasefire.mock.calls[0][2].expected_war).toEqual([22, '2026']);
  });

  it.each([10, 11, null])('遅着した完了・競合は閲覧操作を跨がない（再表示 %s）', async id => {
    const d = makeDiplomacy();
    d.ceasefire_proposals.push({ ...d.ceasefire_proposals[0], id: 11 });
    const h = renderHook(makeUser(), d, 1);
    apiMock.getCeasefireProposal.mockResolvedValueOnce(makeDetail());
    await h.inspectCeasefireProposal(10, 2);
    const action = h.capturePreviewAction(10);
    action.busyRef.current = true;
    const gate = deferred<void>();
    const done = gate.promise.then(() => {
      action.refresh(makeDetail({ effective_in: 88 }));
      action.close();
    });
    if (id) {
      h.closeCeasefirePreview();
      apiMock.getCeasefireProposal.mockResolvedValueOnce(makeDetail({ id }));
      await h.inspectCeasefireProposal(id, 2);
      expect(h.capturePreviewAction(id).busyRef.current).toBe(false);
    }
    gate.resolve();
    await done;
    if (id) expect(h.ceasefirePreviewRef.current).toMatchObject({ id, effective_in: 10 });
    else expect(h.ceasefirePreviewRef.current).toBeNull();
  });

  it.each([0, 1, 2])('逆提案は両方向のうち有効な割譲だけを使う（残り%d）', async active => {
    const h = renderHook(makeUser(), makeDiplomacy(), 1);
    const spans = [[0, 1, 1], [0, 3, 3]];
    const terms = [1, 2].map(from => {
      const count = from === 1 ? active : 2;
      return { kind: 'cession', from_faction_id: from, to_faction_id: 3 - from,
        spans, proposed_cell_count: 2, proposed_core_count: 1, active_spans: spans.slice(0, count),
        active_cell_count: count, active_core_count: count === 2 ? 1 : 0, lost_cell_count: 2 - count };
    });
    apiMock.getCeasefireProposal.mockResolvedValueOnce(makeDetail({ terms: terms as never }));
    await h.openCounterModal(makeDiplomacy().ceasefire_proposals[0]);
    expect(h.ceasefireModalDraftRef.current?.offerCession).toMatchObject({
      spans: spans.slice(0, active), cellCount: active, lostCount: 2 - active, coreCount: active === 2 ? 1 : 0,
    });
    expect(h.ceasefireModalDraftRef.current?.requestCession?.cellCount).toBe(2);
    apiMock.proposeCeasefire.mockResolvedValueOnce({ ok: true });
    await h.submitDraft();
    if (!active) {
      expect(apiMock.proposeCeasefire).not.toHaveBeenCalled();
      h.updateDraft(prev => ({ ...prev, offerCession: null }));
      await h.submitDraft();
    }
    expect(apiMock.proposeCeasefire.mock.calls[0][2].terms).toHaveLength(active ? 2 : 1);
  });

  it.each([true, false])('旧案の失効で別提案の詳細取得を止めない（逆方向 %s）', async reverse => {
    const direction = reverse ? { from_faction_id: 1, to_faction_id: 2 } : {};
    const diplomacy = makeDiplomacy();
    Object.assign(diplomacy.ceasefire_proposals[0], direction);
    const h = renderHook(makeUser(), diplomacy, 1);
    const d = deferred<CeasefireProposalDetail>();
    apiMock.getCeasefireProposal.mockReturnValueOnce(d.promise);
    const pending = h.inspectCeasefireProposal(10, 2);
    h.cancelPendingDetail(9);
    d.resolve(makeDetail(direction));
    await pending;
    expect(h.ceasefirePreviewRef.current?.id).toBe(10);
  });

  it('未表示の提案が消えた場合や画面を離れた場合は遅延応答を破棄する', async () => {
    const user = makeUser();
    const d = deferred<CeasefireProposalDetail>();
    apiMock.getCeasefireProposal.mockReturnValueOnce(d.promise);
    const h = renderHook(user, makeDiplomacy(), 1);
    const first = h.inspectCeasefireProposal(10, 2);
    h.cancelPendingDetail(10);
    renderHook(user, makeDiplomacy({ ceasefire_proposals: [] }), 1);
    d.resolve(makeDetail());
    await first;
    expect(h.ceasefirePreviewRef.current).toBeNull();
    const late = deferred<CeasefireProposalDetail>();
    apiMock.getCeasefireProposal.mockReturnValueOnce(late.promise);
    const second = h.inspectCeasefireProposal(10, 2);
    h.cancelPendingDetail();
    late.reject(new Error('遅延失敗'));
    await second;
    expect(h.ceasefireTermsBusyRef.current).toBe(false);
  });

  it('盤面変化で詳細を再取得し（隣接回復・領土喪失）、古い応答で上書きしない', async () => {
    const user = makeUser();
    const dip = makeDiplomacy();
    apiMock.getCeasefireProposal.mockResolvedValueOnce(
      makeDetail({ can_accept: false, accept_block_reasons: ['非隣接'] })
    );
    let h = renderHook(user, dip, 1);
    await h.inspectCeasefireProposal(10, 2);
    expect(h.ceasefirePreviewRef.current?.can_accept).toBe(false);

    // 初回同期（キー登録のみ）
    h = renderHook(user, dip, 1);
    expect(apiMock.getCeasefireProposal).toHaveBeenCalledTimes(1);

    // 1回目の盤面変化（隣接回復想定だが応答が遅延する）
    const d1 = deferred<CeasefireProposalDetail>();
    apiMock.getCeasefireProposal.mockReturnValueOnce(d1.promise);
    h = renderHook(user, dip, 2);
    expect(apiMock.getCeasefireProposal).toHaveBeenCalledTimes(2);

    // 2回目の盤面変化（先に新しい応答が確定: 領土喪失反映）
    const d2 = deferred<CeasefireProposalDetail>();
    apiMock.getCeasefireProposal.mockReturnValueOnce(d2.promise);
    h = renderHook(user, dip, 3);
    expect(apiMock.getCeasefireProposal).toHaveBeenCalledTimes(3);

    d2.resolve(makeDetail({ can_accept: true, accept_block_reasons: [] }));
    await flushMicrotasks();
    expect(h.ceasefirePreviewRef.current?.can_accept).toBe(true);

    // 古い応答 d1 が後から解決されても上書きしない
    d1.resolve(makeDetail({ can_accept: false, accept_block_reasons: ['古い非隣接'] }));
    await flushMicrotasks();
    expect(h.ceasefirePreviewRef.current?.can_accept).toBe(true);
    expect(h.ceasefirePreviewRef.current?.accept_block_reasons).toEqual([]);
  });

  it('同一Tickの同盟員交代で再判定し旧応答を破棄する', async () => {
    const user = makeUser();
    const dip = (member: number) => makeDiplomacy({
      alliances: [{ id: 5, members: [1, member] }] as DiplomacyState['alliances'],
    });
    apiMock.getCeasefireProposal.mockResolvedValueOnce(makeDetail({ can_accept: true }));
    const h = renderHook(user, dip(4), 1);
    await h.inspectCeasefireProposal(10, 2);
    renderHook(user, dip(4), 1);
    const old = deferred<CeasefireProposalDetail>();
    apiMock.getCeasefireProposal.mockReturnValueOnce(old.promise)
      .mockResolvedValueOnce(makeDetail({ can_accept: true }));
    renderHook(user, dip(3), 1);
    renderHook(user, dip(4), 1);
    await flushMicrotasks();
    old.resolve(makeDetail({ can_accept: false }));
    await flushMicrotasks();
    expect(apiMock.getCeasefireProposal).toHaveBeenCalledTimes(3);
    expect(h.ceasefirePreviewRef.current?.can_accept).toBe(true);
  });

  it('条件不成立で予定が消えた場合、交戦継続中でもプレビューを終了する', async () => {
    const user = makeUser();
    const dipWithSchedule = makeDiplomacy({
      ceasefire_schedules: [{ sender: 2, recipient: 1, effective_in: 1, terms: [] }],
    });
    apiMock.getScheduledCeasefire.mockResolvedValueOnce(
      makeDetail({ id: null, is_scheduled: true, expires_in: null, effective_in: 1 })
    );
    let h = renderHook(user, dipWithSchedule, 1);
    await h.inspectScheduledCeasefire(2);
    expect(h.ceasefirePreviewRef.current?.is_scheduled).toBe(true);

    // 条件不成立通知後: 予定は消えているが戦争は継続中
    const dipAfterFail = makeDiplomacy({
      wars: [2, 3, 4].map(faction_b => ({ faction_a: 1, faction_b, started_at: '2026' })),
      ceasefire_schedules: [],
    });
    h = renderHook(user, dipAfterFail, 2);
    expect(h.ceasefirePreviewRef.current).toBeNull();
  });

  it('送信完了後に再送でき、リセット前の応答は新しい送信を解除しない', async () => {
    const h = renderHook(makeUser(), makeDiplomacy(), 1);
    apiMock.proposeCeasefire.mockResolvedValueOnce({ ok: true, id: 1 });
    h.openProposeModal(2);
    await h.submitDraft();
    expect(h.ceasefireTermsBusyRef.current).toBe(false);
    apiMock.getCeasefireProposal.mockResolvedValueOnce(makeDetail());
    await h.inspectCeasefireProposal(10, 2);
    expect(h.ceasefirePreviewRef.current?.id).toBe(10);
    h.closeCeasefirePreview();
    await h.openCounterModal({ ...makeDiplomacy().ceasefire_proposals[0], terms: [] });
    expect(h.ceasefireModalDraftRef.current?.counterProposalId).toBe(10);
    h.closeCeasefireModal();
    const old = deferred<{ ok: boolean; id: number }>();
    const next = deferred<{ ok: boolean; id: number }>();
    apiMock.proposeCeasefire.mockReturnValueOnce(old.promise).mockReturnValueOnce(next.promise);
    h.openProposeModal(2);
    const first = h.submitDraft();
    h.resetCeasefireTermsState();
    h.openProposeModal(3);
    const second = h.submitDraft();
    await h.submitDraft();
    expect(apiMock.proposeCeasefire).toHaveBeenCalledTimes(3);
    old.resolve({ ok: true, id: 2 });
    await first;
    expect(h.ceasefireTermsBusyRef.current).toBe(true);
    expect(h.ceasefireModalDraftRef.current?.targetFactionId).toBe(3);
    next.reject(new Error('通信失敗'));
    await second;
    expect(h.ceasefireTermsBusyRef.current).toBe(false);
    h.closeCeasefireModal();
    expect(h.ceasefireModalDraftRef.current).toBeNull();
  });

  it('送信応答は送信した下書きの世代にだけ反映し、別下書きを閉じたり消したりしない（成功・失敗）', async () => {
    const user = makeUser();
    const dip = makeDiplomacy();

    // ケース1: 遅延成功
    const dOk = deferred<{ ok: boolean; id: number }>();
    apiMock.proposeCeasefire.mockReturnValueOnce(dOk.promise);
    let h = renderHook(user, dip, 1);
    h.openProposeModal(2);
    const submit1 = h.submitDraft();
    expect(h.ceasefireTermsBusyRef.current).toBe(true);

    // 別の下書きを開いて世代を進める
    h.openProposeModal(3);
    expect(h.ceasefireModalDraftRef.current?.targetFactionId).toBe(3);

    dOk.resolve({ ok: true, id: 100 });
    await submit1;
    // 古い送信の成功応答で新しい下書き(target=3)が閉じられない
    expect(h.ceasefireModalDraftRef.current?.targetFactionId).toBe(3);

    // ケース2: 遅延失敗
    hookState.states = [];
    hookState.refs = [];
    hookState.effects = [];
    const dErr = deferred<{ ok: boolean; id: number }>();
    apiMock.proposeCeasefire.mockReturnValueOnce(dErr.promise);
    h = renderHook(user, dip, 1);
    h.openProposeModal(2);
    const submit2 = h.submitDraft();

    h.openProposeModal(4);
    expect(h.ceasefireModalDraftRef.current?.targetFactionId).toBe(4);

    dErr.reject(new Error('network error'));
    await submit2;
    // 古い送信の失敗応答でも新しい下書き(target=4)はそのまま残る
    expect(h.ceasefireModalDraftRef.current?.targetFactionId).toBe(4);
  });
});
