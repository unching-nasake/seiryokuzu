import { expect, it, vi } from 'vitest';
import { render } from 'preact';
import { FakeDocument } from './testFakeDom';
import { CeasefirePreviewBar } from './CeasefirePreviewBar';
import { ceasefireOverlay } from './hooks/gameWorkers/overlayBridge';
import { collectAllCeasefireDetailSpans, extractCeasefireDetailCessions } from '../shared/ceasefireTerms';
import type { CeasefireProposalDetail } from '../shared/protocol';

it('3か国の割譲をすべて描画して範囲確認後に承認できる', () => {
  const detail = { jointWarId: 8, from_faction_id: 1, to_faction_id: 2, can_accept: true,
    terms: [3,4,5].map(id => ({ kind: 'cession', from_faction_id: id, to_faction_id: id+3,
      active_spans: [[id,1,2]], lost_spans: [[id,3,3]], active_cell_count: 2,
      lost_cell_count: 1, active_core_count: 0, fulfillable: true })),
  } as unknown as CeasefireProposalDetail;
  const overlay = ceasefireOverlay(extractCeasefireDetailCessions(detail), id => id)!;
  expect([overlay.accentColor, overlay.regions![0].accentColor]).toEqual(['#fde047','#38bdf8']);
  expect(overlay.regions![1]).toMatchObject({ activeSpans: [[5,1,2]], lostSpans: [[5,3,3]], targetColorId: 8 });
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  try {
    const actions: string[] = [];
    const noop = () => {};
    render(<CeasefirePreviewBar detail={detail} myFactionId={2} canCeasefire isPhaseLocked={false}
      factionMap={new Map()} busy={false}
      onFocusRange={() => { expect(collectAllCeasefireDetailSpans(detail)).toHaveLength(3); actions.push('focus'); }}
      onAccept={() => actions.push('accept')} onCounter={noop} onReject={noop} onCancel={noop}
      onBackToFaction={noop} onClose={noop} />, doc.body as unknown as Element);
    for (const label of ['範囲へ移動','承認']) doc.body.findButtons().find(b => b.textContent === label)!.click();
    expect(actions).toEqual(['focus','accept']);
  } finally { vi.unstubAllGlobals(); }
});

it.each([undefined, 8])('予約競合は理由を表示して承認だけを無効にする（戦争 %s）', jointWarId => {
  const reason = jointWarId ? '対象戦線に個別停戦の発効待ちがあります' : 'この戦線は一括停戦の発効待ちです';
  const detail = { id: 1, jointWarId, from_faction_id: 1, to_faction_id: 2, can_accept: false,
    expires_in: 10, effective_in: 20, created_at: '2026',
    terms: [], is_scheduled: false, accept_block_reasons: [reason] } satisfies CeasefireProposalDetail;
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  try {
    const onAccept = vi.fn(), onReject = vi.fn(), onCancel = vi.fn();
    const show = (myFactionId: number) => render(
      <CeasefirePreviewBar detail={detail} myFactionId={myFactionId} canCeasefire isPhaseLocked={false}
        factionMap={new Map()} busy={false} onFocusRange={vi.fn()} onAccept={onAccept} onCounter={vi.fn()}
        onReject={onReject} onCancel={onCancel} onBackToFaction={vi.fn()} onClose={vi.fn()} />,
      doc.body as unknown as Element);
    const button = (label: string) => doc.body.findButtons().find(b => b.textContent === label)!;
    show(2);
    expect(doc.body.textContent).toContain(reason);
    expect(button('承認').disabled).toBe(true);
    button('却下').click();
    expect(onReject).toHaveBeenCalledOnce();
    show(1);
    button('取り下げ').click();
    expect(onCancel).toHaveBeenCalledOnce();
    expect(onAccept).not.toHaveBeenCalled();
  } finally { vi.unstubAllGlobals(); }
});
