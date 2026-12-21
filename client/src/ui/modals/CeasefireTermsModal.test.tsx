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
    expect(emptyText).toContain('先に保護国解除条件を追加してください');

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
});
