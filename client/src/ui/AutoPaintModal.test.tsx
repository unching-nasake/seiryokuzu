import { buildAutoPaintDraftFromUser } from '../shared/autoPaint';
import { options, render } from 'preact';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError, AutoPaintConfigResponse } from '../shared/api';
import { AutoPaintDraft, DiplomacyState, FactionSummary, UserProfile } from '../shared/protocol';
import { AutoPaintModal, AutoPaintClearDraftOptions } from './AutoPaintModal';
import { FakeDocument, FakeHTMLElement, FakeNode } from './testFakeDom';

vi.mock('./useModalFocusTrap', () => ({
  useModalFocusTrap: () => {},
}));

function createDeferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function findButtonsByText(root: FakeNode, text: string): FakeHTMLElement[] {
  const out: FakeHTMLElement[] = [];
  const walk = (node: FakeNode) => {
    if (node instanceof FakeHTMLElement) {
      if (node.tagName === 'BUTTON' && node.textContent.includes(text)) {
        out.push(node);
      }
      for (const ch of node.childNodes) walk(ch);
    }
  };
  walk(root);
  return out;
}

function makeUser(overrides: Partial<UserProfile> = {}): UserProfile {
  return {
    id: 1,
    username: 'alice',
    ap: 50,
    max_ap: 100,
    faction_id: 1,
    faction_allow_auto_paint: true,
    faction_allow_member_declare_war: true,
    faction_allow_member_recolor: true,
    auto_paint_enabled: true,
    auto_paint_pct: 50,
    auto_paint_ap_mode: 'ratio',
    auto_paint_reserve_ap: 0,
    auto_paint_mode: 'all',
    auto_paint_target_layers: 2,
    auto_paint_targets: { rects: [], cells: [] },
    auto_paint_strategy: 'invade',
    auto_paint_strategy_faction_id: 2,
    auto_paint_version: 3,
    permissions: {
      is_leader: true,
      is_vice_leader: false,
      can_declare_war: true,
      can_ceasefire: true,
      can_manage_members: true,
      can_recolor: true,
    },
    incoming_join_requests: [],
    outgoing_join_request_faction_ids: [],
    ...overrides,
  };
}

const FACTIONS: FactionSummary[] = [
  {
    id: 1,
    name: '自勢力',
    color_id: 1,
    leader_user_id: 1,
    leader_name: 'alice',
    initial_core_used: 1,
    territory_count: 10,
    core_count: 1,
    member_count: 1,
  },
  {
    id: 2,
    name: '敵勢力',
    color_id: 2,
    leader_user_id: 2,
    leader_name: 'bob',
    initial_core_used: 1,
    territory_count: 10,
    core_count: 1,
    member_count: 1,
  },
];

const EMPTY_DIPLOMACY: DiplomacyState = {
  wars: [],
  alliances: [],
  truces: [],
  ceasefire_proposals: [],
  cession_proposals: [],
};

describe('AutoPaintModal', () => {
  let fakeDoc: FakeDocument;
  let container: FakeHTMLElement;
  let rafQueue: Array<() => void>;
  let prevRaf: typeof options.requestAnimationFrame;

  const flushEffects = async () => {
    for (let i = 0; i < 6; i += 1) {
      await Promise.resolve();
    }
    while (rafQueue.length > 0) {
      const batch = rafQueue.splice(0, rafQueue.length);
      for (const cb of batch) cb();
      for (let i = 0; i < 6; i += 1) {
        await Promise.resolve();
      }
    }
  };

  beforeEach(() => {
    fakeDoc = new FakeDocument();
    container = fakeDoc.createElement('div');
    fakeDoc.body.appendChild(container);
    vi.stubGlobal('document', fakeDoc);
    vi.stubGlobal('window', {
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
      setInterval: globalThis.setInterval,
      clearInterval: globalThis.clearInterval,
    });
    rafQueue = [];
    prevRaf = options.requestAnimationFrame;
    options.requestAnimationFrame = (cb) => {
      rafQueue.push(cb);
    };
  });

  afterEach(() => {
    render(null, container as unknown as Element);
    options.requestAnimationFrame = prevRaf;
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  const click = async (text: string) => {
    findButtonsByText(container, text)[0].click();
    await flushEffects();
  };

  const input = async (key: string, value: string) => {
    const find = (node: FakeNode): FakeHTMLElement | undefined => {
      if (!(node instanceof FakeHTMLElement)) return;
      if (node.getAttribute('placeholder') === key) return node;
      for (const child of node.childNodes) {
        const result = find(child);
        if (result) return result;
      }
    };
    find(container)!.triggerInput(value);
    await flushEffects();
  };

  async function mountTargets(overrides: Partial<UserProfile> = {}) {
    const user = makeUser({ auto_paint_mode: 'targeted', ...overrides });
    const close = vi.fn(), sync = vi.fn(), refresh = vi.fn(async () => {});
    const escape = { current: null as (() => void) | null };
    render(
      <AutoPaintModal user={user} myFaction={FACTIONS[0]} factions={FACTIONS}
        diplomacy={EMPTY_DIPLOMACY} phase="active" boardWidth={50} boardHeight={40}
        maxLayers={10} showAutoPaintTargets={false} onToggleShowAutoPaintTargets={() => {}}
        onClose={close} closeHandlerRef={escape} onSyncDraftAutoPaint={sync}
        onRefresh={refresh} onToast={() => {}} />,
      container as unknown as Element
    );
    await flushEffects();
    return { close, sync, refresh, escape };
  }

  it('未完成・小数・盤外は登録せず、入力に戻ってから追加して下書きで閉じる', async () => {
    const update = vi.spyOn(api, 'updateAutoPaint').mockRejectedValue(new Error());
    const { close, sync, escape } = await mountTargets();
    await input('x', '0');
    for (const y of ['', '1.5', '40']) {
      await input('y', y);
      await click('設定保存');
      await click('追加して保存');
      expect(update).not.toHaveBeenCalled();
    }
    await input('y', '2');
    await click('通常');
    await click('入力に戻る');
    escape.current!();
    await flushEffects();
    expect(close).not.toHaveBeenCalled();
    await click('追加して閉じる');
    expect(close).toHaveBeenCalledOnce();
    expect(sync.mock.calls[0][0].targets.cells).toEqual([{ x: 0, y: 2 }]);
  });

  it('未追加の座標だけを破棄して通常に切り替えられる', async () => {
    await mountTargets();
    await input('x1', '5');
    await click('通常');
    await click('座標を破棄して通常に切替');
    expect(container.textContent).not.toContain('未追加');
    await click('指定範囲・マスだけ');
    expect(container.textContent).not.toContain('未追加');
  });

  it('範囲とマスを追加して409になっても再取得後に同じ対象を再送できる', async () => {
    const { refresh } = await mountTargets();
    const update = vi.spyOn(api, 'updateAutoPaint').mockRejectedValue(new ApiError(409, '競合'));
    for (const key of ['x1', 'y1', 'x2', 'y2', 'x', 'y']) await input(key, '3');
    await click('設定保存');
    expect(update).not.toHaveBeenCalled();
    await click('追加して保存');
    expect(refresh).toHaveBeenCalledOnce();
    expect(container.textContent).toContain('保存失敗');
    expect(update.mock.calls[0][0].targets).toEqual({
      rects: [{ x1: 3, y1: 3, x2: 3, y2: 3 }], cells: [{ x: 3, y: 3 }],
    });
    update.mockResolvedValueOnce({
      ok: true, auto_paint_enabled: true, auto_paint_target_layers: 2,
      auto_paint_pct: 50, auto_paint_ap_mode: 'ratio', auto_paint_reserve_ap: 0,
      auto_paint_mode: 'targeted', auto_paint_strategy: 'default', auto_paint_strategy_faction_id: 0,
      auto_paint_targets: update.mock.calls[0][0].targets!, auto_paint_version: 4,
    });
    await click('設定保存');
    expect(update.mock.calls[1][0]).toEqual(update.mock.calls[0][0]);
    expect(container.textContent).toContain('保存しました');
  });

  it('色の更新後は未追加扱いせず、一括削除だけを順序ごと戻す', async () => {
    const update = vi.spyOn(api, 'updateAutoPaint').mockRejectedValue(new Error());
    const rects = [{ x1: 0, y1: 0, x2: 2, y2: 2, color_id: 4 }];
    const cells = [{ x: 1, y: 2, color_id: 3 }, { x: 2, y: 1, color_id: 4 }];
    await mountTargets({ auto_paint_targets: { rects, cells } });
    await click('AP温存');
    await input('x', '1');
    await input('y', '2');
    await click('マス追加');
    expect(container.textContent).not.toContain('未追加');
    await click('#4 (1)');
    await click('この色のマスを一括削除');
    await click('元に戻す');
    await click('すべてクリア');
    await click('元に戻す');
    expect(update).not.toHaveBeenCalled();
    await click('設定保存');
    expect(update.mock.calls[0][0]).toMatchObject({
      ap_mode: 'reserve', targets: { rects, cells: [{ x: 1, y: 2 }, cells[1]] },
    });
    await click('すべてクリア');
    await input('x', '4');
    await input('y', '3');
    await click('マス追加');
    expect(container.textContent).not.toContain('元に戻す');
  });

  it('保存開始で一括削除の取り消しを無効にし、成功を表示する', async () => {
    const cells = [{ x: 1, y: 1, color_id: 4 }, { x: 2, y: 2 }];
    await mountTargets({ auto_paint_targets: { rects: [], cells } });
    const saved = createDeferred<AutoPaintConfigResponse>();
    vi.spyOn(api, 'updateAutoPaint').mockReturnValue(saved.promise);
    await click('#4 (1)');
    await click('この色のマスを一括削除');
    await click('設定保存');
    expect(container.textContent).toContain('保存中');
    expect(container.textContent).not.toContain('元に戻す');
    saved.resolve({
      ok: true, auto_paint_enabled: true, auto_paint_target_layers: 2,
      auto_paint_pct: 50, auto_paint_ap_mode: 'ratio',
      auto_paint_reserve_ap: 0, auto_paint_mode: 'targeted', auto_paint_strategy: 'default', auto_paint_strategy_faction_id: 0,
      auto_paint_targets: { rects: [], cells: [cells[1]] }, auto_paint_version: 4,
    });
    await flushEffects();
    expect(container.textContent).toContain('保存しました');
    expect(container.textContent).not.toContain('元に戻す');
  });

  it('上限まで温存しても色合わせが可能なことと停止方法を説明する', async () => {
    await mountTargets({ auto_paint_ap_mode: 'reserve', auto_paint_reserve_ap: 100 });
    expect(container.textContent).toContain('0 APの色合わせ');
    expect(container.textContent).toContain('OFFにして保存');
  });

  it('範囲編集を再開しても未編集のAP割合を送らず、編集開始時の版で競合を検知する', async () => {
    const update = vi.spyOn(api, 'updateAutoPaint').mockRejectedValue(new Error('競合'));
    const editBase = buildAutoPaintDraftFromUser(makeUser({ auto_paint_mode: 'targeted' }));
    const targets = { rects: [], cells: [{ x: 2, y: 3 }] };
    const draft = { ...editBase, editBase, baseVersion: 3, targets };
    const latest = makeUser({
      auto_paint_mode: 'targeted', auto_paint_pct: 75, auto_paint_version: 5,
      auto_paint_targets: { rects: [], cells: [{ x: 4, y: 5 }] },
    });
    render(
      <AutoPaintModal user={latest} draftAutoPaint={draft} myFaction={FACTIONS[0]}
        factions={FACTIONS} diplomacy={EMPTY_DIPLOMACY} phase="active"
        boardWidth={50} boardHeight={50} maxLayers={10} showAutoPaintTargets={false}
        onToggleShowAutoPaintTargets={() => {}} onClose={() => {}}
        onRefresh={async () => {}} onToast={() => {}} />,
      container as unknown as Element
    );
    await flushEffects();
    findButtonsByText(container, '設定保存')[0].click();
    await flushEffects();
    expect(update.mock.calls[0][0]).toEqual({ expected_faction_id: 1, targets, base_version: 3 });
  });

  it('外交情報未取得時に侵攻方針を巻き戻さず、変更した項目だけ部分保存する', async () => {
    const updateSpy = vi.spyOn(api, 'updateAutoPaint').mockResolvedValue({
      ok: true,
      auto_paint_enabled: true,
      auto_paint_pct: 75,
      auto_paint_ap_mode: 'ratio',
      auto_paint_reserve_ap: 0,
      auto_paint_mode: 'all',
      auto_paint_target_layers: 2,
      auto_paint_targets: { rects: [], cells: [] },
      auto_paint_strategy: 'invade',
      auto_paint_strategy_faction_id: 2,
      auto_paint_version: 4,
    });

    render(
      <AutoPaintModal
        user={makeUser()}
        myFaction={FACTIONS[0]}
        factions={FACTIONS}
        diplomacy={EMPTY_DIPLOMACY}
        diplomacyLoaded={false}
        phase="active"
        boardWidth={50}
        boardHeight={50}
        maxLayers={10}
        showAutoPaintTargets={false}
        onToggleShowAutoPaintTargets={() => {}}
        onClose={() => {}}
        onRefresh={async () => {}}
        onToast={() => {}}
      />,
      container as unknown as Element
    );
    await flushEffects();

    // 消費割合 75% だけ変更して保存
    const btn75 = findButtonsByText(container, '75%')[0];
    expect(btn75).toBeDefined();
    btn75.click();
    await flushEffects();

    const saveBtn = findButtonsByText(container, '設定保存')[0];
    expect(saveBtn).toBeDefined();
    saveBtn.click();
    await flushEffects();

    expect(updateSpy).toHaveBeenCalledTimes(1);
    const sentPayload = updateSpy.mock.calls[0][0];
    expect(sentPayload).toEqual({ expected_faction_id: 1, pct: 75, base_version: 3 });
    expect(sentPayload).not.toHaveProperty('strategy');
    expect(sentPayload).not.toHaveProperty('strategy_faction_id');
    expect(sentPayload).not.toHaveProperty('targets');
  });

  it('OFFのまま対象を保存したことを通知し、再表示でも保存対象を表示する', async () => {
    const user = makeUser({ auto_paint_enabled: false, auto_paint_mode: 'targeted' });
    const editBase = buildAutoPaintDraftFromUser(user);
    const targets = { rects: [], cells: [{ x: 2, y: 3 }] };
    const draft = { ...editBase, editBase, baseVersion: 3, targets };
    const toast = vi.fn();
    const saved = vi.fn();
    vi.spyOn(api, 'updateAutoPaint').mockImplementation(async (patch) => ({
      ok: true,
      auto_paint_enabled: false,
      auto_paint_pct: 50,
      auto_paint_ap_mode: 'ratio',
      auto_paint_reserve_ap: 0,
      auto_paint_mode: 'targeted',
      auto_paint_target_layers: 2,
      auto_paint_targets: patch.targets ?? { rects: [], cells: [] },
      auto_paint_strategy: 'invade',
      auto_paint_strategy_faction_id: 2,
      auto_paint_version: 4,
    }));
    const open = (profile: UserProfile, resume?: AutoPaintDraft) => render(
      <AutoPaintModal user={profile} draftAutoPaint={resume} myFaction={FACTIONS[0]}
        factions={FACTIONS} diplomacy={EMPTY_DIPLOMACY} phase="active"
        boardWidth={50} boardHeight={50} maxLayers={10} showAutoPaintTargets={false}
        onToggleShowAutoPaintTargets={() => {}} onClose={() => {}}
        onRefresh={async () => {}} onToast={toast} onAutoPaintSaved={saved} />,
      container as unknown as Element
    );
    open(user, draft);
    await flushEffects();
    findButtonsByText(container, '設定保存')[0].click();
    await flushEffects();
    expect(toast).toHaveBeenCalledWith('設定を保存しました（自動塗りはOFF）', 'success');
    render(null, container as unknown as Element);
    open({ ...user, ...saved.mock.calls[0][0] });
    await flushEffects();
    expect(findButtonsByText(container, '(2,3)')).toHaveLength(1);
  });

  it('勢力方針で自動塗り禁止中のOFF専用ボタンは 所属確認と enabled: false のみ送信する', async () => {
    const toast = vi.fn();
    const updateSpy = vi.spyOn(api, 'updateAutoPaint').mockResolvedValue({
      ok: true,
      auto_paint_enabled: false,
      auto_paint_pct: 50,
      auto_paint_ap_mode: 'ratio',
      auto_paint_reserve_ap: 0,
      auto_paint_mode: 'all',
      auto_paint_target_layers: 2,
      auto_paint_targets: { rects: [], cells: [] },
      auto_paint_strategy: 'invade',
      auto_paint_strategy_faction_id: 2,
      auto_paint_version: 4,
    });

    render(
      <AutoPaintModal
        user={makeUser({ faction_allow_auto_paint: false, auto_paint_enabled: true })}
        myFaction={FACTIONS[0]}
        factions={FACTIONS}
        diplomacy={EMPTY_DIPLOMACY}
        diplomacyLoaded={false}
        phase="active"
        boardWidth={50}
        boardHeight={50}
        maxLayers={10}
        showAutoPaintTargets={false}
        onToggleShowAutoPaintTargets={() => {}}
        onClose={() => {}}
        onRefresh={async () => {}}
        onToast={toast}
      />,
      container as unknown as Element
    );
    await flushEffects();

    const offBtn = findButtonsByText(container, '個人設定を OFF にする')[0];
    expect(offBtn).toBeDefined();
    offBtn.click();
    await flushEffects();

    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(toast).toHaveBeenCalledWith('自動塗りを OFF にしました', 'success');
    expect(updateSpy.mock.calls[0][0]).toEqual({ expected_faction_id: 1, enabled: false });
  });

  it('閉じた自動塗り画面の保存完了時、開始時の下書き・保存IDと異なる新しい下書きは消さない', async () => {
    const deferred = createDeferred<AutoPaintConfigResponse>();
    vi.spyOn(api, 'updateAutoPaint').mockReturnValue(deferred.promise);

    const draftRevRef = { current: 10 };
    const saveIdRef = { current: 0 };
    let currentDraft: AutoPaintDraft | null = {
      enabled: true,
      pct: 75,
      ap_mode: 'ratio',
      reserve_ap: 0,
      mode: 'all',
      target_layers: 2,
      targets: { rects: [], cells: [] },
      strategy: 'invade',
      strategy_faction_id: 2,
    };

    const onClearDraft = vi.fn((opts?: AutoPaintClearDraftOptions) => {
      if (opts) {
        if (opts.expectedDraftRev !== undefined && draftRevRef.current !== opts.expectedDraftRev) {
          return;
        }
        if (opts.expectedSaveId !== undefined && saveIdRef.current !== opts.expectedSaveId) {
          return;
        }
        if ('expectedDraft' in opts && currentDraft !== opts.expectedDraft) {
          return;
        }
      }
      currentDraft = null;
    });

    render(
      <AutoPaintModal
        user={makeUser()}
        myFaction={FACTIONS[0]}
        factions={FACTIONS}
        diplomacy={EMPTY_DIPLOMACY}
        diplomacyLoaded={false}
        phase="active"
        boardWidth={50}
        boardHeight={50}
        maxLayers={10}
        showAutoPaintTargets={false}
        onToggleShowAutoPaintTargets={() => {}}
        draftAutoPaint={currentDraft}
        autoPaintDraftRevRef={draftRevRef}
        autoPaintModalSaveIdRef={saveIdRef}
        onClearDraftAutoPaint={onClearDraft}
        onClose={() => {}}
        onRefresh={async () => {}}
        onToast={() => {}}
      />,
      container as unknown as Element
    );
    await flushEffects();

    const saveBtn = findButtonsByText(container, '設定保存')[0];
    saveBtn.click();
    await flushEffects();

    // 保存中にモーダルを閉じて新しい下書きを作成（rev が進み、参照も変わる）
    render(null, container as unknown as Element);
    const newerDraft: AutoPaintDraft = {
      ...currentDraft,
      pct: 100,
    };
    currentDraft = newerDraft;
    draftRevRef.current += 1;

    // 古い保存の応答が後から完了しても、新しい下書きは保持される
    deferred.resolve({
      ok: true,
      auto_paint_enabled: true,
      auto_paint_pct: 75,
      auto_paint_ap_mode: 'ratio',
      auto_paint_reserve_ap: 0,
      auto_paint_mode: 'all',
      auto_paint_target_layers: 2,
      auto_paint_targets: { rects: [], cells: [] },
      auto_paint_strategy: 'invade',
      auto_paint_strategy_faction_id: 2,
      auto_paint_version: 4,
    });
    await flushEffects();

    expect(onClearDraft).toHaveBeenCalledWith(
      expect.objectContaining({ expectedDraftRev: 10, expectedSaveId: 1 })
    );
    expect(currentDraft).toBe(newerDraft);
  });

  it('保存中に別セッション・別ユーザー・別所属へ切り替わったら応答を画面とコールバックへ反映しない', async () => {
    const deferred = createDeferred<AutoPaintConfigResponse>();
    vi.spyOn(api, 'updateAutoPaint').mockReturnValue(deferred.promise);

    const authGenRef = { current: 1 };
    let activeUser: UserProfile | null = makeUser({ id: 1, logout_id: 'sess-a', faction_id: 1 });
    const isAutoPaintSessionCurrent = vi.fn((expected: { userId: number; logoutId?: string; factionId: number; authGen?: number }) => {
      if (!activeUser) return false;
      if (activeUser.id !== expected.userId || activeUser.faction_id !== expected.factionId) return false;
      if (expected.logoutId !== undefined && activeUser.logout_id !== expected.logoutId) return false;
      if (expected.authGen !== undefined && authGenRef.current !== expected.authGen) return false;
      return true;
    });
    const onAutoPaintSaved = vi.fn();
    const onClearDraft = vi.fn();
    const onRefresh = vi.fn(async () => {});
    const onToast = vi.fn();

    render(
      <AutoPaintModal
        user={activeUser}
        myFaction={FACTIONS[0]}
        factions={FACTIONS}
        diplomacy={EMPTY_DIPLOMACY}
        diplomacyLoaded={false}
        phase="active"
        boardWidth={50}
        boardHeight={50}
        maxLayers={10}
        showAutoPaintTargets={false}
        onToggleShowAutoPaintTargets={() => {}}
        authGenRef={authGenRef}
        isAutoPaintSessionCurrent={isAutoPaintSessionCurrent}
        onAutoPaintSaved={onAutoPaintSaved}
        onClearDraftAutoPaint={onClearDraft}
        onClose={() => {}}
        onRefresh={onRefresh}
        onToast={onToast}
      />,
      container as unknown as Element
    );
    await flushEffects();

    findButtonsByText(container, '75%')[0].click();
    await flushEffects();
    findButtonsByText(container, '設定保存')[0].click();
    await flushEffects();

    // 保存中にモーダルを閉じ、別セッション（logout_id 変更）へ切り替わる
    render(null, container as unknown as Element);
    activeUser = makeUser({ id: 1, logout_id: 'sess-b', faction_id: 1 });
    authGenRef.current = 2;

    deferred.resolve({
      ok: true,
      auto_paint_enabled: true,
      auto_paint_pct: 75,
      auto_paint_ap_mode: 'ratio',
      auto_paint_reserve_ap: 0,
      auto_paint_mode: 'all',
      auto_paint_target_layers: 2,
      auto_paint_targets: { rects: [], cells: [] },
      auto_paint_strategy: 'invade',
      auto_paint_strategy_faction_id: 2,
      auto_paint_version: 4,
    });
    await flushEffects();

    expect(isAutoPaintSessionCurrent).toHaveBeenCalledWith({
      userId: 1,
      logoutId: 'sess-a',
      factionId: 1,
      authGen: 1,
    });
    expect(onAutoPaintSaved).not.toHaveBeenCalled();
    expect(onClearDraft).not.toHaveBeenCalled();
    expect(onRefresh).not.toHaveBeenCalled();
    expect(onToast).not.toHaveBeenCalled();
  });
});
