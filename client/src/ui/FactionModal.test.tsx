import { createGeographySignal } from './hooks/useProtectorateConnectivity';
import { handleSeasonRulesServerEvent } from './hooks/serverEvent/seasonRulesEvents';
import type { ServerEventDeps } from './hooks/serverEvent/types';
import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, expect, it, vi } from 'vitest';
import { JoinFactionConfirmModal, type JoinFactionConfirmModalProps } from './modals/JoinFactionConfirmModal';
import { AlliancePanel } from './modals/AlliancePanel';
import { api, ApiError } from '../shared/api';
import type { FactionDetail } from '../shared/protocol';
import { FakeDocument } from './testFakeDom';
import { FactionModal, type FactionModalProps } from './FactionModal';

vi.mock('./useModalFocusTrap', () => ({ useModalFocusTrap: () => {} }));
vi.mock('./modals/faction/FactionPolicyTab', () => ({ FactionPolicyTab: () => null }));

const detail = (id: number, name: string): FactionDetail => ({
  id, name, color_id: 1, leader_user_id: 1, initial_core_used: 0, territory_count: 10,
  core_count: 1, allow_auto_paint: true, members: [],
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it('取り下げ確認中に同じ勢力への申請が差し替わると、送信せず閉じて再取得する', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const onCancel = vi.fn();
  const onRefresh = vi.fn(async () => {});
  const cancel = vi.spyOn(api, 'cancelJoinRequest');
  const draw = (id: number) => act(async () => {
    render(h(JoinFactionConfirmModal, {
      faction: { id: 4, name: '勢力', color_id: 1, join_policy: 1, territory_count: 1, member_count: 1 },
      user: { id: 3, faction_id: 0, outgoing_join_request_faction_ids: [4], outgoing_join_request_ids: { 4: id } },
      onCancel, onRefresh, onToast: vi.fn(),
    } as unknown as JoinFactionConfirmModalProps), root);
  });
  try {
    await draw(11);
    expect(doc.body.textContent).toContain('申請を取り下げる');
    await draw(12);
    expect(onCancel).toHaveBeenCalledOnce();
    expect(onRefresh).toHaveBeenCalledOnce();
    expect(cancel).not.toHaveBeenCalled();
  } finally {
    act(() => render(null, root));
  }
});

it('同盟色の更新では入力中の名前だけを保存し、名前の競合時はキャンセルできる', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const confirm = vi.fn(() => false);
  vi.stubGlobal('window', { confirm });
  const root = doc.body as unknown as Element;
  const send = vi.spyOn(api, 'changeAlliance').mockResolvedValue({ ok: true });
  const draw = (name: string, color_id: number) => act(async () => {
    render(h(AlliancePanel, {
      diplomacy: { wars: [], truces: [], ceasefire_proposals: [],
        alliances: [{ id: 7, name, color_id, members: [1] }] },
      factions: [], fid: 1, logoutId: 'session', manage: true, locked: false,
      onRefresh: async () => {}, onToast: vi.fn(),
    }), root);
  });
  const input = () => doc.body.findAll(el => el.tagName === 'INPUT')[0];
  const save = () => act(async () => {
    doc.body.findButtons().find(b => b.textContent === '変更を保存')!.click();
  });
  try {
    await draw('元の名前', 1);
    act(() => input().triggerInput('下書き'));
    await draw('元の名前', 2);
    expect(input().value).toBe('下書き');
    await save();
    expect(send.mock.calls[0][0]).toEqual({
      action: 'update', alliance_id: 7, name: '下書き', expected_name: '元の名前',
    });
    await draw('別の名前', 2);
    await save();
    expect(confirm).toHaveBeenCalledOnce();
    expect(send).toHaveBeenCalledOnce();
  } finally {
    act(() => render(null, root));
  }
});

it('同盟招待と一括停戦の要対応バッジは操作できるフェーズだけ表示する', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  vi.spyOn(api, 'getFactionDetail').mockResolvedValue(detail(1, '自勢力'));
  const diplomacy = {
    wars: [{ faction_a: 1, faction_b: 4, war_id: 8 }], truces: [], ceasefire_proposals: [],
    alliances: [{ id: 2, members: [2, 3] }, { id: 4, members: [4] }],
    alliance_invites: [{ id: 7, faction_id: 1, alliance_id: 2 }],
    campaigns: [{
      id: 8, offers: [{ from: 4, to: 1 }], waiting: [],
      members: [
        { id: 1, leader: 1, attacking: 1, joined: 1, alive: 1, captured: 0, lost: 0 },
        { id: 4, leader: 4, alliance_id: 4, attacking: 0, joined: 1, alive: 1, captured: 0, lost: 0 },
      ],
    }],
  };
  const draw = (phase: FactionModalProps['phase']) => act(async () => {
    render(h(FactionModal, {
      user: { id: 1, faction_id: 1, permissions: { is_leader: true, can_ceasefire: true } },
      refreshSeq: 1, factions: [], diplomacy, initialCoreQuota: 1, phase,
    } as unknown as FactionModalProps), root);
  });
  const tabs = () => doc.body.findButtons().map((b) => b.textContent.trim())
    .filter((text) => /^(同盟|戦争・停戦)/.test(text));
  try {
    await draw('active');
    await vi.waitFor(() => expect(tabs()).toEqual(['同盟1', '戦争・停戦1']));
    await draw('frozen');
    expect(tabs()).toEqual(['同盟', '戦争・停戦']);
    await draw('preparation');
    expect(tabs()).toEqual(['同盟', '戦争・停戦']);
    await draw('active');
    expect(tabs()).toEqual(['同盟1', '戦争・停戦1']);
  } finally {
    act(() => render(null, root));
  }
});

it('勢力詳細の自動更新は409を2回まで再試行し、古い表示を明示して別勢力への遅着を無視する', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const show = (fid: number, refreshSeq: number) => act(async () => {
    render(h(FactionModal, {
      user: { faction_id: fid, permissions: {} }, refreshSeq, factions: [],
      diplomacy: { wars: [], ceasefire_proposals: [] }, initialCoreQuota: 1, phase: 'active',
    } as unknown as FactionModalProps), root);
  });
  const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
  const conflict = new ApiError(409, '盤面更新');
  const get = vi.spyOn(api, 'getFactionDetail').mockResolvedValueOnce(detail(1, '旧勢力'))
    .mockRejectedValue(conflict);
  try {
    await show(1, 1);
    await advance(0);
    expect(doc.body.textContent).toContain('旧勢力');
    await show(1, 2);
    await advance(2000);
    expect(get).toHaveBeenCalledTimes(4);
    expect(doc.body.textContent).toContain('旧勢力');
    expect(doc.body.textContent).toContain('前回取得');
    get.mockRejectedValueOnce(conflict).mockResolvedValueOnce(detail(1, '更新済み'));
    await show(1, 3);
    await advance(250);
    expect(doc.body.textContent).toContain('更新済み');
    expect(doc.body.textContent).not.toContain('前回取得');
    let finish!: (d: FactionDetail) => void;
    get.mockRejectedValueOnce(conflict).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
      .mockResolvedValueOnce(detail(2, '新勢力'));
    await show(1, 4);
    await advance(250);
    await show(2, 5);
    await advance(0);
    await act(async () => { finish(detail(1, '遅着')); });
    expect(doc.body.textContent).toContain('新勢力');
    expect(doc.body.textContent).not.toContain('遅着');
    expect(get).toHaveBeenLastCalledWith(2);
  } finally {
    act(() => render(null, root));
  }
});

it.each([false, true])('勢力切替の初回描画に前のエラーと再試行を出さない (詳細あり=%s)', async loaded => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const draw = (fid: number, refreshSeq: number) => render(h(FactionModal, {
    user: { faction_id: fid, permissions: {} }, refreshSeq, factions: [],
    diplomacy: { wars: [], ceasefire_proposals: [] }, initialCoreQuota: 1, phase: 'active',
  } as unknown as FactionModalProps), root);
  const get = vi.spyOn(api, 'getFactionDetail');
  if (loaded) get.mockResolvedValueOnce(detail(1, '旧勢力'));
  get.mockRejectedValueOnce(new Error('旧勢力の取得失敗')).mockResolvedValueOnce(detail(2, '新勢力'));
  try {
    await act(async () => { draw(1, 1); });
    if (loaded) await act(async () => { draw(1, 2); });
    await vi.waitFor(() => expect(doc.body.textContent).toContain('旧勢力の取得失敗'));
    expect(doc.body.textContent).toContain('再試行');
    let first = '';
    await act(async () => {
      draw(2, 3);
      // useEffect が読み込み状態を更新する前の描画を記録する。
      first = doc.body.textContent;
    });
    expect(first).not.toContain('旧勢力の取得失敗');
    expect(first).not.toContain('再試行');
    expect(first).toContain('読み込み中');
    await vi.waitFor(() => expect(doc.body.textContent).toContain('新勢力'));
  } finally {
    act(() => render(null, root));
  }
});

it('同一勢力を開いたまま refreshSeq が進むと再取得し、再接続前の旧応答遅着を無視して副主・方針を更新する', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const draw = (refreshSeq: number) =>
    render(
      h(FactionModal, {
        user: { id: 1, faction_id: 1, permissions: { is_leader: true, can_manage_members: true } },
        refreshSeq,
        factions: [],
        diplomacy: { wars: [], ceasefire_proposals: [] },
        initialCoreQuota: 1,
        phase: 'active',
      } as unknown as FactionModalProps),
      root
    );

  let resolveOld!: (d: FactionDetail) => void;
  const oldDetail: FactionDetail = {
    ...detail(1, '自勢力'),
    join_policy: 0,
    members: [
      { user_id: 1, username: 'leader', is_leader: true, is_vice_leader: false, joined_gen: 1 },
      { user_id: 2, username: 'alice', is_leader: false, is_vice_leader: false, joined_gen: 2 },
    ],
  };
  const freshDetail: FactionDetail = {
    ...detail(1, '自勢力'),
    join_policy: 1,
    members: [
      { user_id: 1, username: 'leader', is_leader: true, is_vice_leader: false, joined_gen: 1 },
      { user_id: 2, username: 'alice', is_leader: false, is_vice_leader: true, joined_gen: 2 },
    ],
  };

  const get = vi
    .spyOn(api, 'getFactionDetail')
    .mockReturnValueOnce(new Promise((resolve) => { resolveOld = resolve; }))
    .mockResolvedValueOnce(freshDetail);

  try {
    // 1) 切断前に詳細取得が進行中
    await act(async () => { draw(1); });
    expect(get).toHaveBeenCalledTimes(1);

    // 2) 再接続・metadata_resync_required で同一勢力のまま refreshSeq が進む
    await act(async () => { draw(2); });
    await vi.waitFor(() => expect(doc.body.textContent).toContain('メンバー・役職 (2)'));
    expect(get).toHaveBeenCalledTimes(2);

    // メンバータブを開いて副主表示を確認
    const membersTabBtn = doc.body.findButtons().find((b) =>
      b.textContent.includes('メンバー・役職')
    );
    expect(membersTabBtn).toBeDefined();
    await act(async () => { membersTabBtn!.click(); });
    expect(doc.body.textContent).toContain('副主');
    expect(doc.body.textContent).toContain('alice');

    // 3) 再接続前の旧応答が遅着しても、新しい副主・方針状態が巻き戻らない
    await act(async () => { resolveOld(oldDetail); });
    expect(doc.body.textContent).toContain('副主');
    expect(doc.body.textContent).toContain('alice');
  } finally {
    act(() => render(null, root));
  }
});

it('タイムラプス再生中は設立地点のマップ選択ボタンを無効化し理由を表示して下書きを失わない', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const onStartPickSpawnCell = vi.fn();
  const draw = (timelapseMode: boolean) =>
    render(
      h(FactionModal, {
        user: { id: 1, faction_id: 0, ap: 100, permissions: {} },
        refreshSeq: 1,
        factions: [],
        diplomacy: { wars: [], ceasefire_proposals: [] },
        initialCoreQuota: 1,
        phase: 'active',
        timelapseMode,
        initialDraft: { name: '下書き帝国', colorId: 4 },
        onStartPickSpawnCell,
      } as unknown as FactionModalProps),
      root
    );

  try {
    await act(async () => { draw(true); });
    expect(doc.body.textContent).toContain('タイムラプス再生中はマップから設立地点を選択できません');
    const pickBtn = doc.body.findButtons().find((b) =>
      b.textContent.includes('マップから空き地を選択')
    );
    expect(pickBtn).toBeDefined();
    expect(pickBtn!.disabled).toBe(true);
    expect(onStartPickSpawnCell).not.toHaveBeenCalled();

    // 再生終了後はボタンが有効になり、勢力名・色の下書きを失わずに選択開始できる
    await act(async () => { draw(false); });
    const pickBtnAfter = doc.body.findButtons().find((b) =>
      b.textContent.includes('マップから空き地を選択')
    );
    expect(pickBtnAfter?.disabled).toBe(false);
    await act(async () => { pickBtnAfter!.click(); });
    expect(onStartPickSpawnCell).toHaveBeenCalledWith({ name: '下書き帝国', colorId: 4 });
  } finally {
    act(() => render(null, root));
  }
});

it('メンバーが21人から20人に減っても検索語が残る間は検索欄を維持し、絞り込み解除で残りメンバーを表示できる', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const makeMembers = (count: number) =>
    Array.from({ length: count }, (_, i) => ({
      user_id: i + 1,
      username: i === 20 ? 'target-member' : `member-${i + 1}`,
      is_leader: i === 0,
      is_vice_leader: false,
      joined_gen: i + 1,
    }));

  const get = vi
    .spyOn(api, 'getFactionDetail')
    .mockResolvedValueOnce({ ...detail(1, '大勢力'), members: makeMembers(21) })
    .mockResolvedValueOnce({ ...detail(1, '大勢力'), members: makeMembers(20) });

  const draw = (refreshSeq: number) =>
    render(
      h(FactionModal, {
        user: { id: 1, faction_id: 1, permissions: { is_leader: true, can_manage_members: true } },
        refreshSeq,
        factions: [],
        diplomacy: { wars: [], ceasefire_proposals: [] },
        initialCoreQuota: 1,
        phase: 'active',
      } as unknown as FactionModalProps),
      root
    );

  try {
    await act(async () => { draw(1); });
    await vi.waitFor(() => expect(doc.body.textContent).toContain('メンバー・役職 (21)'));
    const membersTabBtn = doc.body.findButtons().find((b) =>
      b.textContent.includes('メンバー・役職')
    );
    await act(async () => { membersTabBtn!.click(); });

    // 21人いるので検索欄が表示され、target-member で絞り込む
    const searchInput = doc.body.findAll((el) => el.tagName === 'INPUT')[0];
    expect(searchInput).toBeDefined();
    await act(async () => {
      searchInput.triggerInput('target-member');
    });
    expect(doc.body.textContent).toContain('target-member');
    expect(doc.body.textContent).not.toContain('member-1');

    // 追放・脱退で21人→20人へ減少
    await act(async () => { draw(2); });
    await vi.waitFor(() => expect(get).toHaveBeenCalledTimes(2));
    expect(doc.body.textContent).toContain('0件');

    // 検索欄と解除ボタンが残っており、解除すると残り20人が表示される
    const clearBtn = doc.body.findButtons().find((b) => b.textContent.trim() === '解除');
    expect(clearBtn).toBeDefined();
    await act(async () => { clearBtn!.click(); });
    expect(doc.body.textContent).toContain('member-1');
    // 20人以下かつ検索語が空になると検索欄は閉じる
    expect(doc.body.findAll((el) => el.tagName === 'INPUT' && el.getAttribute('type') === 'search')).toHaveLength(0);
  } finally {
    act(() => render(null, root));
  }
});

it('保護国タブを開いたときに最新勢力取得を通知し、他タブ切替・閉鎖で表示中フラグを下ろす', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  vi.spyOn(api, 'getFactionDetail').mockResolvedValue(detail(1, '自勢力'));
  const protectorateTabOpenRef = { current: false };
  const onProtectorateTabOpen = vi.fn();

  const draw = (timelapseMode = false) =>
    render(
      h(FactionModal, {
        user: { id: 1, faction_id: 1, permissions: { is_leader: true } },
        refreshSeq: 1,
        factions: [],
        diplomacy: { wars: [], ceasefire_proposals: [], protectorates: [], protectorate_proposals: [] },
        initialCoreQuota: 1,
        phase: 'active',
        timelapseMode,
        protectorateTabOpenRef,
        onProtectorateTabOpen,
      } as unknown as FactionModalProps),
      root
    );

  try {
    await act(async () => { draw(false); });
    await vi.waitFor(() =>
      expect(doc.body.findButtons().some((b) => b.textContent.startsWith('保護国'))).toBe(true)
    );
    expect(protectorateTabOpenRef.current).toBe(false);
    expect(onProtectorateTabOpen).not.toHaveBeenCalled();

    const protTabBtn = doc.body.findButtons().find((b) => b.textContent.startsWith('保護国'));
    expect(protTabBtn).toBeDefined();
    await act(async () => { protTabBtn!.click(); });
    expect(protectorateTabOpenRef.current).toBe(true);
    expect(onProtectorateTabOpen).toHaveBeenCalledTimes(1);

    // タイムラプス中は保護国タブ表示扱いにならない
    await act(async () => { draw(true); });
    expect(protectorateTabOpenRef.current).toBe(false);
    expect(onProtectorateTabOpen).toHaveBeenCalledTimes(1);

    // タイムラプス終了で再び保護国タブ表示中になり再取得を通知
    await act(async () => { draw(false); });
    expect(protectorateTabOpenRef.current).toBe(true);
    expect(onProtectorateTabOpen).toHaveBeenCalledTimes(2);

    // 別タブへ切り替えるとフラグを下ろす
    const policyTabBtn = doc.body.findButtons().find((b) => b.textContent.includes('方針'));
    expect(policyTabBtn).toBeDefined();
    await act(async () => { policyTabBtn!.click(); });
    expect(protectorateTabOpenRef.current).toBe(false);
  } finally {
    act(() => render(null, root));
    expect(protectorateTabOpenRef.current).toBe(false);
  }
});

it('開発・送金は当事者だけ詳細を更新し、連続通知を末尾に集約する', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  let seq = 0;
  const list = vi.fn();
  const draw = () => act(async () => {
    render(h(FactionModal, {
      user: { faction_id: 2, permissions: {} }, refreshSeq: 0, pointRefreshSeq: seq, factions: [],
      diplomacy: { wars: [], ceasefire_proposals: [] }, initialCoreQuota: 1, phase: 'active',
    } as unknown as FactionModalProps), root);
  });
  const notify = async (ids?: number[], fid?: number) => {
    handleSeasonRulesServerEvent({
      type: 'faction_points_updated', faction_id: fid, affected_faction_ids: ids,
    }, {
      stateRef: { current: { user: { faction_id: 2 } } },
      setPointRefreshSeq: () => { seq++; }, scheduleListFactions: list,
    } as unknown as ServerEventDeps);
    await draw();
  };
  const get = vi.spyOn(api, 'getFactionDetail').mockResolvedValue(detail(2, '最新'));
  try {
    let release!: (d: FactionDetail) => void;
    for (let i = 0; i < 4; i++) get.mockImplementationOnce(() => new Promise(resolve => { release = resolve; }));
    await draw();
    for (let i = 0; i < 3; i++) {
      await notify([2], 2);
      await notify([2], 2);
      expect(get).toHaveBeenCalledTimes(i + 1);
      await act(async () => { release({ ...detail(2, '管理対象'), points: 777 }); });
      if (i < 2) {
        expect(doc.body.textContent).toContain('管理対象');
        expect(doc.body.textContent).toContain('ポイント残高を更新中');
        expect(doc.body.textContent).not.toContain('777');
      }
    }
    expect(get).toHaveBeenCalledTimes(4);
    await act(async () => { release({ ...detail(2, '最新'), points: 123 }); });
    expect(doc.body.textContent).toContain('最新');
    expect(doc.body.textContent).toContain('123');
    expect(doc.body.textContent).not.toContain('ポイント残高を更新中');
    get.mockClear();
    for (let i = 0; i < 15; i++) await notify([1], 1);
    expect(list).toHaveBeenCalledTimes(21);
    expect(get).not.toHaveBeenCalled();
    let finish!: (d: FactionDetail) => void;
    get.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    await notify([1, 2], 1);
    for (let i = 0; i < 14; i++) await notify([2], 2);
    expect(get).toHaveBeenCalledTimes(1);
    await act(async () => { finish(detail(2, '古い')); });
    expect(get).toHaveBeenCalledTimes(2);
    expect(doc.body.textContent).not.toContain('古い');
    await notify();
    await notify(undefined, 1);
    await notify([], 1);
    expect(get).toHaveBeenCalledTimes(5);
  } finally {
    act(() => render(null, root));
  }
});

it('ポイント表示中は領有・中核の変化を自国と保護国に限定して集約する', async () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const signal = createGeographySignal();
  const get = vi.spyOn(api, 'getFactionDetail').mockResolvedValue(detail(2, '自国'));
  try {
    await act(async () => render(h(FactionModal, {
      user: { id: 1, faction_id: 2, permissions: {} }, refreshSeq: 0, factions: [],
      initialTab: 'points', subscribeGeography: signal.subscribe,
      diplomacy: { wars: [], ceasefire_proposals: [], protectorates: [
        { id: 1, suzerain_faction_id: 2, protectorate_faction_id: 3 },
      ] }, initialCoreQuota: 0, phase: 'active',
    } as unknown as FactionModalProps), root));
    vi.useFakeTimers();
    get.mockClear();
    signal.notify([4]);
    signal.notify([]);
    expect(get).not.toHaveBeenCalled();
    let finish!: (d: FactionDetail) => void;
    get.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
      .mockResolvedValue({ ...detail(2, '最新'), settlement_upkeep: 123, settlement_net: -123 });
    signal.notify([2]);
    for (let i = 0; i < 20; i++) signal.notify([3]);
    expect(get).toHaveBeenCalledOnce();
    await act(async () => { finish({ ...detail(2, '更新前'), settlement_upkeep: 77 }); });
    expect(doc.body.textContent).toContain('収支を更新中');
    expect(doc.body.textContent).toContain('占領地維持費-77');
    await act(async () => { await vi.advanceTimersByTimeAsync(999); });
    expect(get).toHaveBeenCalledOnce();
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(get).toHaveBeenCalledTimes(2);
    expect(doc.body.textContent).toContain('占領地維持費-123');
    expect(doc.body.textContent).toContain('純増減-123');
  } finally { vi.useRealTimers(); act(() => render(null, root)); }
});
