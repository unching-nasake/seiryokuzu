import { render } from 'preact';
import { expect, it, vi } from 'vitest';
import { FakeDocument } from './testFakeDom';
import { TimelapseLeaderboard } from './TimelapseLeaderboard';

it('未表示や再集計待ちでは順位を出さず、表示中のフレームの集計だけを表示する', () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const first = {
    frameId: 1, tickNumber: 0, prev: null,
    current: { totalLandCells: 8, occupiedCells: 0, entries: [] },
  };
  const second = {
    frameId: 2, tickNumber: 10, prev: first.current,
    current: { totalLandCells: 8, occupiedCells: 2, entries: [{ factionId: 7, territoryCount: 2 }] },
  };
  const factionMap = new Map([[7, { id: 7, name: '北部', color_id: 3 }]]);
  try {
    render(<TimelapseLeaderboard displayedFrameId={null} state={null} factionMap={factionMap} />, root);
    expect(doc.body.textContent).toBe('');
    render(<TimelapseLeaderboard displayedFrameId={1} state={first} factionMap={factionMap} />, root);
    expect(doc.body.textContent).toContain('T#0');
    expect(doc.body.textContent).toContain('領土を持つ勢力がありません');
    render(<TimelapseLeaderboard displayedFrameId={2} state={first} factionMap={factionMap} />, root);
    expect(doc.body.textContent).toBe('');
    render(<TimelapseLeaderboard displayedFrameId={2} state={second} factionMap={factionMap} />, root);
    expect(doc.body.textContent).toContain('T#10');
    expect(doc.body.textContent).toContain('北部');
    expect(doc.body.textContent).toContain('1勢力 · 支配 25.0%');
  } finally {
    render(null, root);
    vi.unstubAllGlobals();
  }
});
