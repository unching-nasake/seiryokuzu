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
      effectiveInTicks: 30,
    });
    expect(counterText).toContain('逆提案を送信');
  });
});
