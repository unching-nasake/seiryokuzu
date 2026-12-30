import { createGeographySignal } from '../hooks/useProtectorateConnectivity';
import { createNetWorkerMessageHandler } from '../hooks/gameWorkers/netWorkerHandler';
import { makeDeps } from '../hooks/gameWorkers/netWorkerHandler.testHelpers';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError } from '../../shared/api';
import { DiplomacyState, FactionSummary } from '../../shared/protocol';
import { FakeDocument, FakeHTMLElement } from '../testFakeDom';
import { ProtectoratePanel } from './ProtectoratePanel';
import { AlliancePanel } from './AlliancePanel';
import { createMockDeps } from '../hooks/processServerEvent.testHelpers';
import { processServerEvent } from '../hooks/processServerEvent';

let root: FakeHTMLElement;
let confirmMock: ReturnType<typeof vi.fn>;

beforeEach(() => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  confirmMock = vi.fn().mockReturnValue(true);
  vi.stubGlobal('window', { confirm: confirmMock });
  root = doc.createElement('div');
});

afterEach(() => {
  render(null, root as unknown as Element);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const factions: FactionSummary[] = [
  { id: 1, name: '宗主国A', color_id: 1, leader_user_id: 1, leader_name: 'u1', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 2 },
  { id: 2, name: '保護国B', color_id: 2, leader_user_id: 2, leader_name: 'u2', initial_core_used: 0, territory_count: 5, core_count: 1, member_count: 1 },
];

it('外交画面を開いたまま他勢力の自動購入Tickで同盟と保護国の待機が解除される', () => {
  const deps = createMockDeps({ modalRef: { current: 'diplomacy' } });
  let diplomacy: DiplomacyState = {
    wars: [], truces: [], ceasefire_proposals: [], season_id: 2, map_generation: 1, clock_ticks: 9,
    alliances: [{ id: 1, name: 'X', members: [3, 4], color_id: 0 }],
    alliance_invites: [{ id: 1, alliance_id: 1, faction_id: 1 }],
    alliance_rejoin_remaining_ticks: 1, protectorate_rejoin_remaining_ticks: 1,
  };
  const show = () => render(<>
    <AlliancePanel fid={1} manage locked={false} factions={factions} diplomacy={diplomacy}
      onRefresh={async () => {}} onToast={vi.fn()} />
    <ProtectoratePanel myFactionId={1} canManage locked={false} factions={factions}
      actor={{ faction_id: 1, logout_id: 'l1' }} diplomacy={diplomacy}
      onRefresh={async () => {}} onToast={vi.fn()} />
  </>, root as unknown as Element);
  deps.stateRef.current.diplomacy = diplomacy;
  deps.setDiplomacy = update => {
    diplomacy = typeof update === 'function' ? update(diplomacy) : update;
    show();
  };
  act(show);
  const join = root.findButtons().find(el => el.textContent === '加盟する')!;
  const target = root.findAll(el => el.tagName === 'SELECT' && el.textContent.includes('対象勢力を選択'))[0];
  expect(join.disabled).toBe(true);
  expect(target.disabled).toBe(true);
  act(() => {
    processServerEvent({ type: 'hourly_tick', settled: false, auto_ap_charge_only: true,
      season_id: 2, map_generation: 1, clock_ticks: 10, tick_number: 6 }, deps);
  });
  expect(join.disabled).toBe(false);
  expect(target.disabled).toBe(false);
  expect(root.textContent).not.toContain('あと1 Tick');
});

describe('ProtectoratePanel release payload', () => {
  it('宗主国からの解除は protectorate_id と role="suzerain" を送信する', async () => {
    const spy = vi.spyOn(api, 'changeProtectorate').mockResolvedValue({ ok: true });
    const onRefresh = vi.fn().mockResolvedValue(undefined);
    const diplomacy: DiplomacyState = {
      wars: [],
      ceasefire_proposals: [],
      truces: [],
      protectorates: [{ id: 42, suzerain_faction_id: 1, protectorate_faction_id: 2, created_at: '' }],
    };

    act(() => {
      render(
        <ProtectoratePanel
          diplomacy={diplomacy}
          factions={factions}
          myFactionId={1}
          canManage
          locked={false}
          actor={{ faction_id: 1, logout_id: 'l1' }}
          onRefresh={onRefresh}
          onToast={vi.fn()}
        />,
        root as unknown as Element
      );
    });

    const btn = root.findAll((el) => el.tagName.toLowerCase() === 'button').find((b) => b.textContent === '保護解除');
    expect(btn).toBeTruthy();
    await act(async () => {
      btn!.click();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(confirmMock).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith(
      { action: 'release', target_faction_id: 2, protectorate_id: 42, role: 'suzerain' },
      { faction_id: 1, logout_id: 'l1' }
    );
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  it('保護国からの解除は protectorate_id と role="protectorate" を送信し、409時は再取得する', async () => {
    const spy = vi
      .spyOn(api, 'changeProtectorate')
      .mockRejectedValue(new ApiError(409, '関係が更新されました'));
    const onRefresh = vi.fn().mockResolvedValue(undefined);
    const onToast = vi.fn();
    const diplomacy: DiplomacyState = {
      wars: [],
      ceasefire_proposals: [],
      truces: [],
      protectorates: [{ id: 99, suzerain_faction_id: 1, protectorate_faction_id: 2, created_at: '' }],
    };

    act(() => {
      render(
        <ProtectoratePanel
          diplomacy={diplomacy}
          factions={factions}
          myFactionId={2}
          canManage
          locked={false}
          actor={{ faction_id: 2, logout_id: 'l2' }}
          onRefresh={onRefresh}
          onToast={onToast}
        />,
        root as unknown as Element
      );
    });

    const btn = root
      .findAll((el) => el.tagName.toLowerCase() === 'button')
      .find((b) => b.textContent === '保護解除（独立戦争）');
    expect(btn).toBeTruthy();
    await act(async () => {
      btn!.click();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(confirmMock).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith(
      { action: 'release', target_faction_id: 1, protectorate_id: 99, role: 'protectorate' },
      { faction_id: 2, logout_id: 'l2' }
    );
    expect(onToast).toHaveBeenCalledWith('関係が更新されました', 'error');
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });
});

describe('ProtectoratePanel rank limit and hierarchy filtering', () => {
  const makeFaction = (id: number, name: string, territory_count: number, core_count = 1): FactionSummary => ({
    id,
    name,
    color_id: id,
    leader_user_id: id,
    leader_name: `u${id}`,
    initial_core_used: 0,
    territory_count,
    core_count,
    member_count: 1,
  });

  // 未ソート順で渡してもサーバーと同一基準（領土数 DESC -> 中核数 DESC -> ID ASC）で順位付けされる
  const unsortedSeven: FactionSummary[] = [
    { ...makeFaction(8, '滅亡', 90), is_extinct: true },
    makeFaction(7, '勢力7', 10),
    makeFaction(3, '勢力3', 50),
    makeFaction(1, '勢力1', 70),
    makeFaction(6, '勢力6', 20),
    makeFaction(5, '勢力5', 30),
    makeFaction(4, '勢力4', 40),
    makeFaction(2, '勢力2', 60),
  ];

  const baseDiplomacy: DiplomacyState = {
    wars: [],
    ceasefire_proposals: [],
    truces: [],
    protectorates: [],
    protectorate_proposals: [],
    protectorate_suzerain_rank_limit: 5,
  };

  it('6位の勢力は宗主国提案が無効化され順位制限の案内が表示される', () => {
    act(() => {
      render(
        <ProtectoratePanel
          diplomacy={baseDiplomacy}
          factions={unsortedSeven}
          myFactionId={6}
          canManage
          locked={false}
          actor={{ faction_id: 6, logout_id: 'l6' }}
          onRefresh={vi.fn().mockResolvedValue(undefined)}
          onToast={vi.fn()}
        />,
        root as unknown as Element
      );
    });

    expect(root.textContent).toContain('保護国を持てるのはランキング上位 5 勢力のみです（現在 6 位）。');
    const submitBtn = root
      .findAll((el) => el.tagName.toLowerCase() === 'button')
      .find((b) => b.textContent === '提案を送信');
    expect(submitBtn?.disabled).toBe(true);
  });

  it('宗主国提案は下位のみ、保護要請は上位かつ順位上限以内のみを候補に表示する', async () => {
    act(() => {
      render(
        <ProtectoratePanel
          diplomacy={baseDiplomacy}
          factions={unsortedSeven}
          myFactionId={3}
          canManage
          locked={false}
          actor={{ faction_id: 3, logout_id: 'l3' }}
          onRefresh={vi.fn().mockResolvedValue(undefined)}
          onToast={vi.fn()}
        />,
        root as unknown as Element
      );
    });

    let options = root.findAll((el) => el.tagName.toLowerCase() === 'option').map((el) => el.textContent);
    expect(options).toEqual([
      '対象勢力を選択してください',
      '勢力4（4位 / 1人 / 領土40）',
      '勢力5（5位 / 1人 / 領土30）',
      '勢力6（6位 / 1人 / 領土20）',
      '勢力7（7位 / 1人 / 領土10）',
    ]);

    const protRoleBtn = root
      .findAll((el) => el.tagName.toLowerCase() === 'button')
      .find((b) => b.textContent === '保護国として要請（保護を求める）');
    await act(async () => {
      protRoleBtn!.click();
    });
    options = root.findAll((el) => el.tagName.toLowerCase() === 'option').map((el) => el.textContent);
    expect(options).toEqual([
      '対象勢力を選択してください',
      '勢力1（1位 / 1人 / 領土70）',
      '勢力2（2位 / 1人 / 領土60）',
    ]);
  });

  it('7位からの保護要請では上限5の圏外である6位を候補から除外する', async () => {
    act(() => {
      render(
        <ProtectoratePanel
          diplomacy={baseDiplomacy}
          factions={unsortedSeven}
          myFactionId={7}
          canManage
          locked={false}
          actor={{ faction_id: 7, logout_id: 'l7' }}
          onRefresh={vi.fn().mockResolvedValue(undefined)}
          onToast={vi.fn()}
        />,
        root as unknown as Element
      );
    });

    const protRoleBtn = root
      .findAll((el) => el.tagName.toLowerCase() === 'button')
      .find((b) => b.textContent === '保護国として要請（保護を求める）');
    await act(async () => {
      protRoleBtn!.click();
    });
    const options = root.findAll((el) => el.tagName.toLowerCase() === 'option').map((el) => el.textContent);
    expect(options).toEqual([
      '対象勢力を選択してください',
      '勢力1（1位 / 1人 / 領土70）',
      '勢力2（2位 / 1人 / 領土60）',
      '勢力3（3位 / 1人 / 領土50）',
      '勢力4（4位 / 1人 / 領土40）',
      '勢力5（5位 / 1人 / 領土30）',
    ]);
  });

  const fireSelectChange = (select: FakeHTMLElement, nextValue: string) => {
    select.value = nextValue;
    const raw = select as unknown as {
      listeners?: Map<string, Array<(e: unknown) => void>>;
      onchange?: (e: unknown) => void;
    };
    for (const type of ['change', 'Change']) {
      const ev = {
        type,
        bubbles: true,
        target: select,
        currentTarget: select,
        defaultPrevented: false,
        propagationStopped: false,
        preventDefault() {
          ev.defaultPrevented = true;
        },
        stopPropagation() {
          ev.propagationStopped = true;
        },
      };
      for (const cb of [...(raw.listeners?.get(type) ?? [])]) {
        cb.call(select, ev);
      }
      if (type === 'change' && typeof raw.onchange === 'function') {
        raw.onchange(ev);
      }
    }
  };

  it('順位上限0のときは6位からも7位へ宗主国提案できる（上位制約は維持）', async () => {
    act(() => {
      render(
        <ProtectoratePanel
          diplomacy={{ ...baseDiplomacy, protectorate_suzerain_rank_limit: 0 }}
          factions={unsortedSeven}
          myFactionId={6}
          canManage
          locked={false}
          actor={{ faction_id: 6, logout_id: 'l6' }}
          onRefresh={vi.fn().mockResolvedValue(undefined)}
          onToast={vi.fn()}
        />,
        root as unknown as Element
      );
    });

    const options = root.findAll((el) => el.tagName.toLowerCase() === 'option').map((el) => el.textContent);
    expect(options).toEqual([
      '対象勢力を選択してください',
      '勢力7（7位 / 1人 / 領土10）',
    ]);
    // 初期状態は未選択のため送信不可
    let submitBtn = root
      .findAll((el) => el.tagName.toLowerCase() === 'button')
      .find((b) => b.textContent === '提案を送信');
    expect(submitBtn?.disabled).toBe(true);

    // 明示選択後に送信可能になる
    const select = root.findAll((el) => el.tagName.toLowerCase() === 'select')[0]!;
    await act(async () => {
      fireSelectChange(select, '7');
    });
    submitBtn = root
      .findAll((el) => el.tagName.toLowerCase() === 'button')
      .find((b) => b.textContent === '提案を送信');
    expect(submitBtn?.disabled).toBe(false);
  });

  it('選択したBが候補外になったら未選択へ戻り送信0件となり、C明示選択時のみCへ1件送る', async () => {
    const spy = vi.spyOn(api, 'changeProtectorate').mockResolvedValue({ ok: true });
    const renderWith = (list: FactionSummary[]) => {
      act(() => {
        render(
          <ProtectoratePanel
            diplomacy={baseDiplomacy}
            factions={list}
            myFactionId={1}
            canManage
            locked={false}
            actor={{ faction_id: 1, logout_id: 'l1' }}
            onRefresh={vi.fn().mockResolvedValue(undefined)}
            onToast={vi.fn()}
          />,
          root as unknown as Element
        );
      });
    };

    // 初期: A(1:50), B(2:30), C(3:10) → Bを選択
    const initial: FactionSummary[] = [
      makeFaction(1, 'A', 50),
      makeFaction(2, 'B', 30),
      makeFaction(3, 'C', 10),
    ];
    renderWith(initial);
    const getSelect = () => root.findAll((el) => el.tagName.toLowerCase() === 'select')[0]!;
    const getSubmit = () =>
      root.findAll((el) => el.tagName.toLowerCase() === 'button').find((b) => b.textContent === '提案を送信')!;

    await act(async () => {
      fireSelectChange(getSelect(), '2');
    });
    expect(String(getSelect().value)).toBe('2');
    expect(getSubmit().disabled).toBe(false);

    // Bの領土変動後も候補内なら選択は維持される
    renderWith([
      makeFaction(1, 'A', 50),
      makeFaction(2, 'B', 40),
      makeFaction(3, 'C', 10),
    ]);
    expect(String(getSelect().value)).toBe('2');
    expect(getSubmit().disabled).toBe(false);

    // BがAを逆転して候補外になったら未選択へ戻り、送信不可＆送信0件
    renderWith([
      makeFaction(1, 'A', 50),
      makeFaction(2, 'B', 60),
      makeFaction(3, 'C', 10),
    ]);
    expect(String(getSelect().value)).toBe('0');
    expect(getSubmit().disabled).toBe(true);
    await act(async () => {
      getSubmit().click();
      await Promise.resolve();
    });
    expect(spy).not.toHaveBeenCalled();

    // Bが再び候補内に戻っても勝手に再選択されない
    renderWith(initial);
    expect(String(getSelect().value)).toBe('0');
    expect(getSubmit().disabled).toBe(true);

    // Cを明示選択した場合のみC宛てに1件送信される
    await act(async () => {
      fireSelectChange(getSelect(), '3');
    });
    expect(getSubmit().disabled).toBe(false);
    await act(async () => {
      getSubmit().click();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith(
      { action: 'propose', target_faction_id: 3, role: 'suzerain' },
      { faction_id: 1, logout_id: 'l1' }
    );
  });

  it('第三国同士の塗りで順位が6位→5位になると即提案でき、5位→6位で無効化される', () => {
    const base: FactionSummary[] = [
      makeFaction(1, '1位', 100),
      makeFaction(2, '2位', 90),
      makeFaction(3, '3位', 80),
      makeFaction(4, '4位', 70),
      makeFaction(5, '5位', 60),
      makeFaction(6, '自国', 50),
      makeFaction(7, '7位', 10),
    ];
    const renderWith = (list: FactionSummary[]) => {
      act(() => {
        render(
          <ProtectoratePanel
            diplomacy={baseDiplomacy}
            factions={list}
            myFactionId={6}
            canManage
            locked={false}
            actor={{ faction_id: 6, logout_id: 'l6' }}
            onRefresh={vi.fn().mockResolvedValue(undefined)}
            onToast={vi.fn()}
          />,
          root as unknown as Element
        );
      });
    };
    const getSubmit = () =>
      root.findAll((el) => el.tagName.toLowerCase() === 'button').find((b) => b.textContent === '提案を送信')!;

    renderWith(base);
    expect(root.textContent).toContain('現在 6 位');
    expect(getSubmit().disabled).toBe(true);

    // 第三国(5位)の領土減少で自国(6)が6位→5位に上昇
    renderWith(base.map((f) => (f.id === 5 ? { ...f, territory_count: 40 } : f)));
    expect(root.textContent).not.toContain('現在 6 位');

    // 再び第三国(5位)が領土回復して自国(6)が5位→6位に転落
    renderWith(base);
    expect(root.textContent).toContain('現在 6 位');
    expect(getSubmit().disabled).toBe(true);
  });

  it('第三国の差分を除外し、同領土数の港・境界の変化を末尾にまとめて古い応答を破棄する', async () => {
    const signal = createGeographySignal();
    const { deps } = makeDeps({ notifyGeography: signal.notify });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    const diff = (ids: number[] | null, owner = true, terrain = false) => handler({
      data: { type: 'dirtyRect', wsGen: 3, minX: 0, minY: 0, maxX: 0, maxY: 0,
        hasFactionChange: owner, changedFactionIds: ids, hasTerrainChange: terrain },
    } as MessageEvent);
    let resolveFirst!: (v: { ok: boolean; connected: boolean; reason: string | null }) => void;
    let resolveSecond!: (v: { ok: boolean; connected: boolean; reason: string | null }) => void;
    const firstPromise = new Promise<{ ok: boolean; connected: boolean; reason: string | null }>((r) => {
      resolveFirst = r;
    });
    const secondPromise = new Promise<{ ok: boolean; connected: boolean; reason: string | null }>((r) => {
      resolveSecond = r;
    });
    const checkSpy = vi
      .spyOn(api, 'checkProtectorateConnectivity')
      .mockReturnValueOnce(firstPromise)
      .mockReturnValueOnce(secondPromise);
    try {
      const list: FactionSummary[] = [
        makeFaction(1, '自国', 100),
        makeFaction(2, '隣国', 50),
      ];
      const renderSeq = (boardSyncSeq: number) => {
        act(() => {
          render(
            <ProtectoratePanel
              diplomacy={baseDiplomacy}
              factions={list}
              myFactionId={1}
              canManage
              locked={false}
              actor={{ faction_id: 1, logout_id: 'l1' }}
              boardSyncSeq={boardSyncSeq}
              subscribeGeography={signal.subscribe}
              onRefresh={vi.fn().mockResolvedValue(undefined)}
              onToast={vi.fn()}
            />,
            root as unknown as Element
          );
        });
      };
      renderSeq(1);
      const select = root.findAll((el) => el.tagName.toLowerCase() === 'select')[0];
      await act(async () => {
        fireSelectChange(select, '2');
        await Promise.resolve();
      });
      expect(checkSpy).toHaveBeenCalledTimes(1);

      for (let i = 0; i < 15; i++) act(() => diff([3, 4]));
      expect(checkSpy).toHaveBeenCalledTimes(1);
      const submit = () =>
        root.findAll(el => el.tagName.toLowerCase() === 'button').find(b => b.textContent === '提案を送信')!;
      // 同じ領有者の中核喪失と国境変更が続いても、処理中のリクエストは増やさない。
      act(() => diff([2], false));
      for (let i = 0; i < 14; i++) act(() => diff([1, 3]));
      expect(checkSpy).toHaveBeenCalledTimes(1);
      await act(async () => {
        resolveFirst({ ok: true, connected: false, reason: '旧結果' });
        await firstPromise;
      });
      expect(checkSpy).toHaveBeenCalledTimes(2);
      expect(submit().disabled).toBe(false);
      await act(async () => {
        resolveSecond({ ok: true, connected: false, reason: '隣接していません' });
        await secondPromise;
      });
      expect(submit().disabled).toBe(true);
      checkSpy.mockResolvedValue({ connected: true, reason: null });
      for (let i = 0; i < 15; i++) await act(async () => { diff([3, 4]); });
      expect(checkSpy).toHaveBeenCalledTimes(2);
      await act(async () => { diff([2], false); });
      expect(checkSpy).toHaveBeenCalledTimes(3);
      expect(submit().disabled).toBe(false);
      await act(async () => { diff([1, 4]); });
      await act(async () => { diff([3], true, true); });
      await act(async () => { diff(null); });
      await act(async () => { signal.notify(null); });
      expect(checkSpy).toHaveBeenCalledTimes(7);
      renderSeq(2);
      expect(checkSpy).toHaveBeenCalledTimes(8);
    } finally {
      checkSpy.mockRestore();
    }
  });
});
