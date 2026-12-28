import { createGeographySignal } from '../hooks/useProtectorateConnectivity';
import { api } from '../../shared/api';
import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { describe, expect, it, vi } from 'vitest';
import type { DiplomacyState, FactionSummary } from '../../shared/protocol';
import { FakeDocument } from '../testFakeDom';
import { CeasefireTermsModal } from './CeasefireTermsModal';
import type { CeasefireTermsModalDraft } from '../hooks/useCeasefireTermsController';

vi.mock('../useModalFocusTrap', () => ({
  useModalFocusTrap: () => {},
}));

describe('CeasefireTermsModal', () => {
  it('第三国・同一割譲案の再描画は照会せず、最新の割譲スパンで再確認する', async () => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    const signal = createGeographySignal();
    let finish!: (value: { connected: boolean; reason: string | null }) => void;
    const check = vi.spyOn(api, 'checkProtectorateConnectivity')
      .mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
      .mockResolvedValue({ connected: true, reason: null });
    const draw = (x: number) => act(() => {
      render(h(CeasefireTermsModal, {
        draft: {
          targetFactionId: 2, counterProposalId: null, returnModal: 'faction',
          offerCession: { spans: [[0, x, x]], cellCount: 1, coreCount: 0, bbox: null },
          requestCession: null, protectorateChoice: 'demand_target', releaseKeys: [],
          pointTransferChoice: 'none', pointTransferAmount: '', effectiveInTicks: 30,
        },
        myFactionId: 1, factionMap: new Map(), subscribeGeography: signal.subscribe,
        diplomacy: { wars: [], ceasefire_proposals: [], truces: [] },
        ceasefireProposalTicks: 20, ceasefireGraceTicks: 10, ceasefireDurationTicks: 20,
        busy: false, onUpdateDraft: vi.fn(), onPickCession: vi.fn(), onSubmit: vi.fn(), onClose: vi.fn(),
      }), root);
    });
    try {
      draw(1);
      draw(2);
      draw(3);
      expect(check).toHaveBeenCalledTimes(1);
      await act(async () => { finish({ connected: false, reason: '旧結果' }); });
      expect(check).toHaveBeenCalledTimes(2);
      expect(check.mock.calls[1][1]).toEqual([{ from_faction_id: 1, to_faction_id: 2, spans: [[0, 3, 3]] }]);
      expect(root.textContent).not.toContain('旧結果');
      draw(3);
      for (let i = 0; i < 15; i++) signal.notify([3, 4]);
      expect(check).toHaveBeenCalledTimes(2);
      await act(async () => { signal.notify([2]); });
      expect(check).toHaveBeenCalledTimes(3);
    } finally {
      render(null, root);
      check.mockRestore();
      vi.unstubAllGlobals();
    }
  });

  it('無条件・条件付き・逆提案のボタン文言と保護解除連動の保護国化判定が動く', ({ onTestFinished }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    onTestFinished(() => {
      render(null, root);
      vi.unstubAllGlobals();
    });

    const fMap = new Map<number, FactionSummary>([
      [
        1,
        {
          id: 1,
          name: '赤国',
          color_id: 1,
          leader_user_id: 1,
          leader_name: 'L1',
          initial_core_used: 0,
          member_count: 1,
          territory_count: 5,
          core_count: 1,
        },
      ],
      [
        2,
        {
          id: 2,
          name: '青国',
          color_id: 2,
          leader_user_id: 2,
          leader_name: 'L2',
          initial_core_used: 0,
          member_count: 1,
          territory_count: 5,
          core_count: 1,
        },
      ],
      [
        3,
        {
          id: 3,
          name: '緑国',
          color_id: 3,
          leader_user_id: 3,
          leader_name: 'L3',
          initial_core_used: 0,
          member_count: 1,
          territory_count: 5,
          core_count: 1,
        },
      ],
    ]);

    const diplomacy: DiplomacyState = {
      wars: [{ faction_a: 1, faction_b: 2, started_at: '2026' }],
      ceasefire_proposals: [],
      truces: [],
      protectorates: [
        { id: 1, suzerain_faction_id: 2, protectorate_faction_id: 3, created_at: '2026' },
      ],
    };

    const renderDraft = (draft: CeasefireTermsModalDraft) => {
      act(() =>
        render(
          h(CeasefireTermsModal, {
            draft,
            myFactionId: 1,
            factionMap: fMap,
            diplomacy,
            ceasefireProposalTicks: 20,
            ceasefireGraceTicks: 10,
            ceasefireDurationTicks: 20,
            busy: false,
            onUpdateDraft: vi.fn(),
            onPickCession: vi.fn(),
            onSubmit: vi.fn(),
            onClose: vi.fn(),
          }),
          root
        )
      );
      return root.textContent ?? '';
    };

    const emptyText = renderDraft({
      targetFactionId: 2,
      counterProposalId: null,
      returnModal: 'faction',
      offerCession: null,
      requestCession: null,
      protectorateChoice: 'none',
      releaseKeys: [],
      pointTransferChoice: 'none',
      pointTransferAmount: '',
      effectiveInTicks: 30,
    });
    expect(emptyText).toContain('無条件で停戦を提案');
    expect(emptyText).toContain('1つでも不成立');
    // 未選択かつ条件未達のオプションは表示されない
    expect(emptyText).not.toContain('を自勢力の保護国にする');
    expect(emptyText).not.toContain('の保護国になる');
    expect(emptyText).toContain('現在、選択可能な保護国化条件はありません。');

    expect(emptyText).toContain('青国 の同盟加入・設立を 100 Tick 禁止');
    diplomacy.alliances = [{ id: 4, name: '連盟', color_id: 3, members: [2, 1] }];
    diplomacy.ceasefire_alliance_ban_ticks = 25;
    const allianceDraft: CeasefireTermsModalDraft = {
      targetFactionId: 2, counterProposalId: null, returnModal: 'faction',
      offerCession: null, requestCession: null, protectorateChoice: 'none', releaseKeys: [],
      pointTransferChoice: 'none', pointTransferAmount: '', effectiveInTicks: 30,
      allianceTerms: [{ kind: 'disband_alliance', faction_id: 2, alliance_id: 4 },
        { kind: 'alliance_ban', faction_id: 2, ticks: 25 }],
    };
    const combined = { ...allianceDraft, releaseKeys: ['2:3'] };
    expect(renderDraft({ ...combined, allianceTerms: [] })).not.toContain('を自勢力の保護国にする');
    expect(renderDraft(combined)).toContain('を自勢力の保護国にする');
    const allianceText = renderDraft(allianceDraft);
    expect(allianceText).toContain('青国 が盟主の同盟「連盟」を解散');
    expect(allianceText).not.toContain('赤国 が盟主');
    expect(allianceText).toContain('青国 の同盟加入・設立を 25 Tick 禁止');
    expect(allianceText).toContain('条件付き停戦を提案');
    diplomacy.alliances = [];
    expect(renderDraft(allianceDraft)).toContain('同盟条件をクリア');
    diplomacy.ceasefire_alliance_ban_ticks = 0;
    expect(renderDraft(allianceDraft)).not.toContain('青国 の同盟加入・設立を');
    const selectedInvalidText = renderDraft({
      targetFactionId: 2,
      counterProposalId: null,
      returnModal: 'faction',
      offerCession: null,
      requestCession: null,
      protectorateChoice: 'demand_target',
      releaseKeys: [],
      pointTransferChoice: 'none',
      pointTransferAmount: '',
      effectiveInTicks: 30,
    });
    // 既に選択中の項目が不適格になった場合のみ、解除できるよう警告付きで表示される
    expect(selectedInvalidText).toContain('を自勢力の保護国にする');
    expect(selectedInvalidText).toContain('先に保護国解除条件を追加してください');

    const withReleaseText = renderDraft({
      targetFactionId: 2,
      counterProposalId: null,
      returnModal: 'faction',
      offerCession: null,
      requestCession: null,
      protectorateChoice: 'demand_target',
      releaseKeys: ['2:3'],
      pointTransferChoice: 'none',
      pointTransferAmount: '',
      effectiveInTicks: 30,
    });
    expect(withReleaseText).toContain('条件付き停戦を提案');
    expect(withReleaseText).toContain('を自勢力の保護国にする');
    expect(withReleaseText).not.toContain('先に保護国解除条件を追加してください');

    const counterText = renderDraft({
      targetFactionId: 2,
      counterProposalId: 55,
      returnModal: 'faction',
      offerCession: null,
      requestCession: null,
      protectorateChoice: 'none',
      releaseKeys: [],
      pointTransferChoice: 'demand',
      pointTransferAmount: '100',
      effectiveInTicks: 30,
    });
    expect(counterText).toContain('逆提案を送信');
  });

  it('通常提案・逆提案の双方で解除済み保護関係を表示して個別に外せ、他条件を残せる', ({ onTestFinished }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    onTestFinished(() => {
      render(null, root);
      vi.unstubAllGlobals();
    });

    const fMap = new Map<number, FactionSummary>([
      [1, { id: 1, name: '赤国', color_id: 1, leader_user_id: 1, leader_name: 'L1', initial_core_used: 0, member_count: 1, territory_count: 5, core_count: 1 }],
      [2, { id: 2, name: '青国', color_id: 2, leader_user_id: 2, leader_name: 'L2', initial_core_used: 0, member_count: 1, territory_count: 5, core_count: 1 }],
      [3, { id: 3, name: '緑国', color_id: 3, leader_user_id: 3, leader_name: 'L3', initial_core_used: 0, member_count: 1, territory_count: 5, core_count: 1 }],
      [4, { id: 4, name: '黄国', color_id: 4, leader_user_id: 4, leader_name: 'L4', initial_core_used: 0, member_count: 1, territory_count: 5, core_count: 1 }],
    ]);

    const diplomacy: DiplomacyState = {
      wars: [{ faction_a: 1, faction_b: 2, started_at: '2026' }],
      ceasefire_proposals: [],
      truces: [],
      protectorates: [
        { id: 1, suzerain_faction_id: 2, protectorate_faction_id: 3, created_at: '2026' },
      ],
    };

    for (const counterProposalId of [null, 88]) {
      let draft: CeasefireTermsModalDraft = {
        targetFactionId: 2,
        counterProposalId,
        returnModal: 'faction',
        offerCession: null,
        requestCession: null,
        protectorateChoice: 'none',
        releaseKeys: ['2:3', '2:4'], // 2:4 は既に解除済み
        pointTransferChoice: 'none',
        pointTransferAmount: '',
        effectiveInTicks: 30,
      };
      const onUpdateDraft = vi.fn((updater: (prev: CeasefireTermsModalDraft) => CeasefireTermsModalDraft) => {
        draft = updater(draft);
      });

      act(() =>
        render(
          h(CeasefireTermsModal, {
            draft,
            myFactionId: 1,
            factionMap: fMap,
            diplomacy,
            ceasefireProposalTicks: 20,
            ceasefireGraceTicks: 10,
            ceasefireDurationTicks: 20,
            busy: false,
            onUpdateDraft,
            onPickCession: vi.fn(),
            onSubmit: vi.fn(),
            onClose: vi.fn(),
          }),
          root
        )
      );

      expect(root.textContent).toContain('解除済み');
      expect(root.textContent).toContain('黄国');
      // まとめて外すボタンで 2:4 だけ外し、有効な 2:3 は残す
      type FakeNode = {
        tagName?: string;
        textContent?: string;
        childNodes?: FakeNode[];
        listeners?: Map<string, Array<(ev: unknown) => void>>;
      };
      const collectButtons = (node: FakeNode, out: FakeNode[] = []): FakeNode[] => {
        if (String(node.tagName ?? '').toUpperCase() === 'BUTTON') out.push(node);
        for (const c of node.childNodes ?? []) collectButtons(c, out);
        return out;
      };
      const buttons = collectButtons(root as unknown as FakeNode);
      const clearBtn = buttons.find((b) => (b.textContent ?? '').includes('解除済みをまとめて外す'));
      expect(clearBtn).toBeTruthy();
      act(() => {
        for (const cb of clearBtn?.listeners?.get('click') ?? []) {
          cb.call(clearBtn, { type: 'click', target: clearBtn, stopPropagation: () => {}, preventDefault: () => {} });
        }
      });
      expect(draft.releaseKeys).toEqual(['2:3']);
    }
  });

  it('順位上限・上位順位条件を満たさない保護国化オプションは表示しない', async ({ onTestFinished }) => {
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    onTestFinished(() => {
      render(null, root);
      vi.unstubAllGlobals();
    });

    const fMap = new Map<number, FactionSummary>([
      [1, { id: 1, name: '首位国', color_id: 1, leader_user_id: 1, leader_name: 'L1', initial_core_used: 0, member_count: 1, territory_count: 100, core_count: 1 }],
      [2, { id: 2, name: '中位国', color_id: 2, leader_user_id: 2, leader_name: 'L2', initial_core_used: 0, member_count: 1, territory_count: 50, core_count: 1 }],
      [3, { id: 3, name: '下位国', color_id: 3, leader_user_id: 3, leader_name: 'L3', initial_core_used: 0, member_count: 1, territory_count: 10, core_count: 1 }],
    ]);

    const onSubmit = vi.fn();
    const check = vi.spyOn(api, 'checkProtectorateConnectivity').mockResolvedValue({ connected: true, reason: null });
    onTestFinished(() => { check.mockRestore(); });
    let choice: CeasefireTermsModalDraft['protectorateChoice'] = 'none';
    const renderModal = (myFactionId: number, targetFactionId: number, rankLimit: number, cede = false, counter = false) => {
      const diplomacy: DiplomacyState = {
        wars: [{ faction_a: Math.min(myFactionId, targetFactionId), faction_b: Math.max(myFactionId, targetFactionId), started_at: '2026' }],
        ceasefire_proposals: [],
        truces: [],
        protectorates: [],
        protectorate_suzerain_rank_limit: rankLimit,
      };
      act(() =>
        render(
          h(CeasefireTermsModal, {
            draft: {
              targetFactionId,
              counterProposalId: counter ? 10 : null,
              returnModal: 'faction',
              offerCession: null,
              requestCession: cede ? { spans: [[0, 1, 2]], cellCount: 2, coreCount: 0, bbox: null } : null,
              protectorateChoice: choice,
              releaseKeys: [],
              pointTransferChoice: 'none',
              pointTransferAmount: '',
              effectiveInTicks: 30,
            },
            myFactionId,
            factionMap: fMap,
            diplomacy,
            ceasefireProposalTicks: 20,
            ceasefireGraceTicks: 10,
            ceasefireDurationTicks: 20,
            busy: false,
            onUpdateDraft: update => { choice = update({ protectorateChoice: choice } as CeasefireTermsModalDraft).protectorateChoice; },
            onPickCession: vi.fn(),
            onSubmit,
            onClose: vi.fn(),
          }),
          root
        )
      );
      return root.textContent ?? '';
    };

    // 首位国 → 中位国（上限1）: 要求のみ表示、提供は下位が宗主国になるので非表示
    const text1 = renderModal(1, 2, 1);
    expect(text1).toContain('を自勢力の保護国にする');
    expect(text1).not.toContain('の保護国になる');

    // 中位国 → 首位国（上限1）: 提供のみ表示、要求は下位が宗主国になるので非表示
    const text2 = renderModal(2, 1, 1);
    expect(text2).not.toContain('を自勢力の保護国にする');
    expect(text2).toContain('の保護国になる');

    // 中位国 → 下位国（上限1）: どちらも上限外のため両方非表示
    const text3 = renderModal(2, 3, 1);
    expect(text3).not.toContain('を自勢力の保護国にする');
    expect(text3).not.toContain('の保護国になる');
    expect(text3).toContain('現在、選択可能な保護国化条件はありません。');
    fMap.delete(3);
    fMap.get(1)!.territory_count = 6;
    fMap.get(2)!.territory_count = 5;
    for (const counter of [false, true]) {
      expect(renderModal(2, 1, 1, true, counter)).toContain('を自勢力の保護国にする');
      const input = doc.body.findAll(el => el.tagName === 'LABEL' && el.textContent.includes('を自勢力の保護国にする'))[0]
        .findAll(el => el.tagName === 'INPUT')[0];
      expect(input.disabled).toBeFalsy();
      input.triggerInput('on', 'change');
      expect(choice).toBe('demand_target');
      renderModal(2, 1, 1, true, counter);
      await act(async () => { await Promise.resolve(); });
      const submit = () => doc.body.findAll(el => el.tagName === 'BUTTON' &&
        el.textContent === (counter ? '逆提案を送信' : '条件付き停戦を提案'))[0];
      submit().click();
      expect(onSubmit).toHaveBeenCalledTimes(1);
      renderModal(2, 1, 1, false, counter);
      expect(submit().disabled).toBe(true);
      onSubmit.mockClear();
      choice = 'none';
      expect(renderModal(2, 1, 1, false, counter)).not.toContain('を自勢力の保護国にする');
    }
  });
});
