import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { expect, it, vi } from 'vitest';
import { FakeDocument } from './testFakeDom';
import { CessionConfirmModal, CessionEditorBar } from './CessionControls';
import type { DiplomacyState, FactionSummary } from '../shared/protocol';

vi.mock('./useModalFocusTrap', () => ({ useModalFocusTrap: () => {} }));

it('割譲先・要求先一覧で同盟相手を「同盟」と表示し、戦争中・有効停戦・中立・提案中/要求中を保つ', ({ onTestFinished }) => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  onTestFinished(() => {
    render(null, root);
    vi.unstubAllGlobals();
  });

  const faction = (id: number, name: string): FactionSummary => ({
    id,
    name,
    color_id: id,
    territory_count: 5,
    core_count: 1,
    member_count: 1,
    leader_user_id: id,
    leader_name: `L${id}`,
    protection_remaining_ticks: 0,
    initial_core_used: 0,
  });

  const myFaction = faction(1, '自国');
  const factions = [
    myFaction,
    faction(2, '同盟国'),
    faction(3, '敵国'),
    faction(4, '停戦国'),
    faction(5, '中立国'),
    faction(6, '期限切れ停戦国'),
  ];

  const baseDiplomacy: DiplomacyState = {
    wars: [{ faction_a: 1, faction_b: 3, started_at: '2026-01-01T00:00:00Z' }],
    truces: [
      { faction_a: 1, faction_b: 4, remaining_ticks: 3, started_at: '2026-01-01T00:00:00Z' },
      { faction_a: 1, faction_b: 6, remaining_ticks: 0, started_at: '2026-01-01T00:00:00Z' },
    ],
    ceasefire_proposals: [],
    alliances: [
      {
        id: 10,
        name: '北盟',
        color_id: 1,
        members: [1, 2],
      },
    ],
    cession_proposals: [
      {
        id: 1,
        from_faction_id: 1,
        to_faction_id: 2,
        direction: 'offer',
        mode: 'partial',
        cell_count: 1,
        core_count: 0,
        bbox: null,
        created_at: '2026-01-01T00:00:00Z',
      },
      {
        id: 2,
        from_faction_id: 2,
        to_faction_id: 1,
        direction: 'request',
        mode: 'partial',
        cell_count: 1,
        core_count: 0,
        bbox: null,
        created_at: '2026-01-01T00:00:00Z',
      },
    ],
  };

  const renderBar = (direction: 'offer' | 'request') => {
    act(() =>
      render(
        h(CessionEditorBar, {
          myFaction,
          factions,
          diplomacy: baseDiplomacy,
          direction,
          isLeader: true,
          annexationMembers: null,
          maxLayers: 5,
          targetFactionId: 2,
          requestAdjacentFactionIds: [2, 3, 4, 5, 6],
          tool: 'cell',
          spacePanning: false,
          spanCount: 1,
          maxSpans: 100,
          summary: {
            selectedCount: 1,
            selectedCoreCount: 0,
            totalTerritory: 5,
            totalCores: 1,
            isAnnexation: false,
            wouldLoseAllCoresOnPartial: false,
            bbox: null,
            adjacentFactionIds: [2, 3, 4, 5, 6],
          },
          busy: false,
          onChangeTargetFaction: vi.fn(),
          onChangeTool: vi.fn(),
          onSelectAllTerritory: vi.fn(),
          onClear: vi.fn(),
          onFocusSelection: vi.fn(),
          onBackToFaction: vi.fn(),
          onExit: vi.fn(),
          onSubmitClick: vi.fn(),
          onZoomIn: vi.fn(),
          onZoomOut: vi.fn(),
          subscribeInspect: () => () => {},
          getActiveInfo: () => null,
        }),
        root
      )
    );
    return root.textContent ?? '';
  };

  const offerText = renderBar('offer');
  expect(offerText).toContain('同盟国 (同盟・提案中)');
  expect(offerText).toContain('敵国 (戦争中)');
  expect(offerText).toContain('停戦国 (停戦中)');
  expect(offerText).toContain('中立国 (中立)');
  expect(offerText).toContain('期限切れ停戦国 (中立)');

  const requestText = renderBar('request');
  expect(requestText).toContain('同盟国 (同盟・要求中)');
  expect(requestText).toContain('敵国 (戦争中)');
  expect(requestText).toContain('停戦国 (停戦中)');
  expect(requestText).toContain('中立国 (中立)');
  expect(requestText).toContain('期限切れ停戦国 (中立)');
});

it('ceasefirePickMode では対象勢力を固定し全領土併合ボタンを非表示にして停戦条件ボタンを表示する', ({ onTestFinished }) => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  onTestFinished(() => {
    render(null, root);
    vi.unstubAllGlobals();
  });
  const faction = (id: number, name: string): FactionSummary => ({
    id,
    name,
    color_id: id,
    territory_count: 5,
    core_count: 1,
    member_count: 1,
    leader_user_id: id,
    leader_name: `L${id}`,
    protection_remaining_ticks: 0,
    initial_core_used: 0,
  });
  const myFaction = faction(1, '自国');
  const enemy = faction(3, '敵国');
  act(() =>
    render(
      h(CessionEditorBar, {
        myFaction,
        factions: [myFaction, enemy],
        diplomacy: {
          wars: [{ faction_a: 1, faction_b: 3, started_at: '2026-01-01T00:00:00Z' }],
          truces: [],
          ceasefire_proposals: [],
          cession_proposals: [
            {
              id: 1,
              from_faction_id: 1,
              to_faction_id: 3,
              direction: 'offer',
              mode: 'partial',
              cell_count: 1,
              core_count: 0,
              bbox: null,
              created_at: '2026-01-01T00:00:00Z',
            },
          ],
        },
        direction: 'offer',
        isLeader: true,
        annexationMembers: null,
        maxLayers: 5,
        targetFactionId: 3,
        tool: 'cell',
        spacePanning: false,
        spanCount: 1,
        maxSpans: 100,
        ceasefirePickMode: {
          targetFactionId: 3,
          maxSpans: 100,
          onConfirmPick: vi.fn(),
          onCancelPick: vi.fn(),
        },
        summary: {
          selectedCount: 1,
          selectedCoreCount: 0,
          totalTerritory: 5,
          totalCores: 1,
          isAnnexation: false,
          wouldLoseAllCoresOnPartial: false,
          bbox: null,
          adjacentFactionIds: [3],
        },
        busy: false,
        onChangeTargetFaction: vi.fn(),
        onChangeTool: vi.fn(),
        onSelectAllTerritory: vi.fn(),
        onClear: vi.fn(),
        onFocusSelection: vi.fn(),
        onBackToFaction: vi.fn(),
        onExit: vi.fn(),
        onSubmitClick: vi.fn(),
        onZoomIn: vi.fn(),
        onZoomOut: vi.fn(),
        subscribeInspect: () => () => {},
        getActiveInfo: () => null,
      }),
      root
    )
  );
  const text = root.textContent ?? '';
  expect(text).toContain('敵国（固定）');
  expect(text).toContain('この範囲を停戦条件に設定');
  expect(text).not.toContain('全領土を選択');
  expect(text).not.toContain('既に割譲を提案中');
});

it('併合の承諾確認モーダルで負債を引き継ぐ場合に警告を表示し、0以上では表示しない', ({ onTestFinished }) => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  onTestFinished(() => {
    render(null, root);
    vi.unstubAllGlobals();
  });

  act(() =>
    render(
      h(CessionConfirmModal, {
        kind: 'accept',
        direction: 'offer',
        mode: 'all',
        fromFactionName: '赤字国',
        fromColorId: 1,
        toFactionName: '吸収国',
        toColorId: 2,
        cellCount: 5,
        coreCount: 1,
        annexationMembers: '受取1人＋移籍2人＝3人／上限10人',
        absorbedDebt: -1234,
        pointUnit: 'G',
        busy: false,
        onCancel: vi.fn(),
        onConfirm: vi.fn(),
      }),
      root
    )
  );
  const debtText = root.textContent ?? '';
  expect(debtText).toContain('負債の引き継ぎ警告');
  expect(debtText).toContain('-1,234 G');
  expect(debtText).toContain('吸収国');

  act(() =>
    render(
      h(CessionConfirmModal, {
        kind: 'accept',
        direction: 'offer',
        mode: 'all',
        fromFactionName: '黒字国',
        fromColorId: 1,
        toFactionName: '吸収国',
        toColorId: 2,
        cellCount: 5,
        coreCount: 1,
        annexationMembers: '受取1人＋移籍2人＝3人／上限10人',
        absorbedDebt: null,
        pointUnit: 'G',
        busy: false,
        onCancel: vi.fn(),
        onConfirm: vi.fn(),
      }),
      root
    )
  );
  expect(root.textContent ?? '').not.toContain('負債の引き継ぎ警告');
});
