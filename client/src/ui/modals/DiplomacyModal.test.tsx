import { render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { DiplomacyState, FactionSummary } from '../../shared/protocol';
import { FakeDocument, FakeHTMLElement } from '../testFakeDom';
import { DiplomacyModal } from './DiplomacyModal';

vi.mock('../useModalFocusTrap', () => ({ useModalFocusTrap: () => {} }));

let root: FakeHTMLElement;

beforeEach(() => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  root = doc.createElement('div');
});

afterEach(() => {
  render(null, root as unknown as Element);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const factions: FactionSummary[] = [
  {
    id: 1,
    name: '赤勢力',
    color_id: 1,
    leader_user_id: 1,
    leader_name: '主1',
    initial_core_used: 0,
    territory_count: 10,
    core_count: 1,
    member_count: 2,
    protection_remaining_ticks: 0,
  },
  {
    id: 2,
    name: '青勢力',
    color_id: 2,
    leader_user_id: 2,
    leader_name: '主2',
    initial_core_used: 0,
    territory_count: 8,
    core_count: 1,
    member_count: 1,
    protection_remaining_ticks: 12,
  },
  {
    id: 3,
    name: '緑勢力',
    color_id: 3,
    leader_user_id: 3,
    leader_name: '主3',
    initial_core_used: 0,
    territory_count: 5,
    core_count: 1,
    member_count: 1,
    protection_remaining_ticks: 0,
  },
];

const sampleDiplomacy: DiplomacyState = {
  wars: [
    {
      faction_a: 1,
      faction_b: 3,
      started_at: '2026-12-01T12:00:00Z',
      attacker_faction_id: 1,
      defender_faction_id: 3,
      faction_a_captures: 4,
      faction_b_captures: 2,
    },
  ],
  truces: [
    {
      faction_a: 1,
      faction_b: 2,
      remaining_ticks: 7,
      started_at: '2026-12-01T12:00:00Z',
    },
  ],
  alliances: [
    {
      id: 10,
      name: '北部同盟',
      color_id: 4,
      members: [2, 3],
    },
  ],
  ceasefire_proposals: [],
};

function findTabs() {
  return root.findAll((el) => el.getAttribute('role') === 'tab');
}

function clickTab(id: string) {
  const tab = root.findAll((el) => el.getAttribute('id') === `diplomacy-tab-${id}`)[0];
  expect(tab).toBeDefined();
  act(() => {
    tab.click();
  });
}

it('5つのタブと件数を表示し、初期状態では戦争タブのみ表示する', () => {
  render(
    <DiplomacyModal factions={factions} diplomacy={sampleDiplomacy} onClose={vi.fn()} />,
    root as unknown as Element,
  );

  const tabs = findTabs();
  expect(tabs.map((t) => t.textContent)).toEqual([
    '戦争(1)',
    '停戦(1)',
    '同盟(1)',
    '保護国(0)',
    '保護期間(1)',
  ]);
  expect(tabs.map((t) => t.getAttribute('aria-selected'))).toEqual([
    'true',
    'false',
    'false',
    'false',
    'false',
  ]);

  expect(root.textContent).toContain('全勢力の交戦状況');
  expect(root.textContent).not.toContain('全勢力の停戦状況');
  expect(root.textContent).not.toContain('全勢力の同盟');
  expect(root.textContent).not.toContain('設立後保護期間中の勢力');
});

it('停戦・同盟・保護期間の各タブに切り替えて該当内容のみ表示できる', () => {
  render(
    <DiplomacyModal factions={factions} diplomacy={sampleDiplomacy} onClose={vi.fn()} />,
    root as unknown as Element,
  );

  clickTab('truces');
  expect(root.textContent).toContain('全勢力の停戦状況');
  expect(root.textContent).toContain('残り 7 Tick');
  expect(root.textContent).not.toContain('全勢力の交戦状況');

  clickTab('alliances');
  expect(root.textContent).toContain('全勢力の同盟');
  expect(root.textContent).toContain('北部同盟');
  expect(root.textContent).toContain('2 勢力');
  expect(root.textContent).toContain('青勢力');
  expect(root.textContent).toContain('緑勢力');
  expect(root.textContent).not.toContain('全勢力の停戦状況');

  clickTab('protection');
  expect(root.textContent).toContain('設立後保護期間中の勢力');
  expect(root.textContent).toContain('青勢力');
  expect(root.textContent).toContain('残り 12 Tick');
  expect(root.textContent).not.toContain('赤勢力');
  expect(root.textContent).not.toContain('全勢力の同盟');
});

it('各カテゴリが空の場合は件数0と空状態メッセージを表示する', () => {
  const emptyDiplomacy: DiplomacyState = {
    wars: [],
    truces: [],
    alliances: [],
    ceasefire_proposals: [],
  };
  const unprotectedFactions = factions.map((f) => ({ ...f, protection_remaining_ticks: 0 }));

  render(
    <DiplomacyModal
      factions={unprotectedFactions}
      diplomacy={emptyDiplomacy}
      onClose={vi.fn()}
    />,
    root as unknown as Element,
  );

  expect(findTabs().map((t) => t.textContent)).toEqual([
    '戦争(0)',
    '停戦(0)',
    '同盟(0)',
    '保護国(0)',
    '保護期間(0)',
  ]);
  expect(root.textContent).toContain('現在、盤面全体で発生している戦争はありません。');

  clickTab('truces');
  expect(root.textContent).toContain('現在、停戦期間中の勢力はありません。');

  clickTab('alliances');
  expect(root.textContent).toContain('現在、結成されている同盟はありません。');

  clickTab('protectorates');
  expect(root.textContent).toContain('現在、成立している保護国関係はありません。');

  clickTab('protection');
  expect(root.textContent).toContain('現在、保護期間中の勢力はありません。');
});

it('戦争タブを開いたまま途中加盟・防衛参戦・候補の脱退を反映する', () => {
  const member = (id: number, attacking: number, joined: number) => ({
    id, name: '国' + id, attacking, joined, leader: attacking ? 1 : 2,
    alliance_id: attacking ? 10 : 20, alive: 1, captured: 0, lost: 0,
  });
  const show = (joined: boolean) => {
    const diplomacy: DiplomacyState = {
      ...sampleDiplomacy, truces: [],
      wars: [{ war_id: 1, faction_a: 1, faction_b: 2, started_at: '2026-12-01T12:00:00Z' },
        ...(joined ? [{ war_id: 1, faction_a: 1, faction_b: 4, started_at: '2026-12-02T12:00:00Z' }] : [])],
      alliances: [
        { id: 10, name: '甲', color_id: 1, members: joined ? [1, 3] : [1] },
        { id: 20, name: '乙', color_id: 2, members: joined ? [2, 4] : [2] },
      ],
      campaigns: [{
        id: 1, attacker: 1, defender: 2, started_at: '1', attack_name: '甲', defense_name: '乙',
        members: [member(1, 1, 1), member(2, 0, 1), member(3, 1, 0), ...(joined ? [member(4, 0, 1)] : [])],
        waiting: [], offers: [],
      }],
    };
    render(<DiplomacyModal factions={factions} diplomacy={diplomacy} onClose={vi.fn()} />, root as unknown as Element);
  };
  show(false);
  expect(root.textContent).not.toContain('任意参戦候補');
  show(true);
  expect(root.textContent).toContain('任意参戦候補（1か国）');
  expect(root.textContent).toContain('国3未参戦');
  expect(root.textContent).toContain('国4自動参戦');
  expect(root.textContent).not.toContain('2001');
  show(false);
  expect(root.textContent).not.toContain('参戦可能性国');
});

it('未取得・失敗・有効な空一覧・前回値を区別する', () => {
  const retry = vi.fn();
  for (const status of ['waiting', 'failed', 'ready', 'stale'] as const) {
    const diplomacy = status === 'ready' ? { ...sampleDiplomacy, wars: [], campaigns: [] } : sampleDiplomacy;
    act(() => render(<DiplomacyModal diplomacyState={status} factions={factions} diplomacy={diplomacy}
      onRetry={retry} onClose={vi.fn()} />, root as unknown as Element));
    expect(root.textContent.includes('戦争はありません')).toBe(status === 'ready');
    if (status === 'failed') {
      expect(root.textContent).toContain('取得できません');
      root.findButtons().find(b => b.textContent === '再試行')!.click();
      expect(retry).toHaveBeenCalledOnce();
    }
    if (status === 'stale') expect(root.textContent).toContain('前回取得');
  }
});
