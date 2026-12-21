import { render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError } from '../../shared/api';
import { DiplomacyState, FactionSummary } from '../../shared/protocol';
import { FakeDocument, FakeHTMLElement } from '../testFakeDom';
import { ProtectoratePanel } from './ProtectoratePanel';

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
      '勢力1（1位 / 1人 / 領土70）',
      '勢力2（2位 / 1人 / 領土60）',
      '勢力3（3位 / 1人 / 領土50）',
      '勢力4（4位 / 1人 / 領土40）',
      '勢力5（5位 / 1人 / 領土30）',
    ]);
  });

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
    expect(options).toEqual(['勢力7（7位 / 1人 / 領土10）']);
    const submitBtn = root
      .findAll((el) => el.tagName.toLowerCase() === 'button')
      .find((b) => b.textContent === '提案を送信');
    expect(submitBtn?.disabled).toBe(false);
  });
});
