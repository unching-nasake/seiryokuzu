import { render } from 'preact';
import { describe, expect, it, vi } from 'vitest';
import type { TimelapseEvent, TimelapseFactionMeta } from '../shared/protocol';
import { FakeDocument } from './testFakeDom';
import { TimelapseEventFeed } from './TimelapseEventFeed';

const factionMap = new Map<number, TimelapseFactionMeta>([
  [1, { id: 1, name: '赤帝国', color_id: 1 }],
  [2, { id: 2, name: '青共和国', color_id: 2 }],
]);

const sampleEvents: TimelapseEvent[] = [
  {
    id: 1,
    tick_number: 1,
    kind: 'faction_created',
    faction_a: 1,
    payload: { faction_id: 1, name: '赤帝国' },
    created_at: '2026-01-01T00:00:00Z',
  },
  {
    id: 2,
    tick_number: 2,
    kind: 'war_declared',
    faction_a: 1,
    faction_b: 2,
    payload: { attacker: 1, defender: 2 },
    created_at: '2026-01-01T00:01:00Z',
  },
  {
    id: 3,
    tick_number: 3,
    kind: 'alliance_formed',
    faction_a: 1,
    payload: { founder_id: 1, name: '北方同盟' },
    created_at: '2026-01-01T00:02:00Z',
  },
];

describe('TimelapseEventFeed', () => {
  it('累積イベントを時系列順に表示し、現フレームのイベントをハイライトしてクリックでシーク・閉じることができる', () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const root = doc.body as unknown as Element;
    const onSeekToEvent = vi.fn();
    const onClose = vi.fn();
    try {
      render(
        <TimelapseEventFeed
          displayedFrameId={10}
          factionMap={factionMap}
          frameEvents={[sampleEvents[2]]}
          cumulativeEvents={sampleEvents}
          hasAnyEvents={true}
          onSeekToEvent={onSeekToEvent}
          onClose={onClose}
        />,
        root
      );

      const items = doc.body.findAll((el) => el.tagName === 'LI' && el.className.includes('tl-feed-item'));
      expect(items).toHaveLength(3);
      expect(items[0].textContent).toContain('建国');
      expect(items[0].textContent).toContain('赤帝国 が建国');
      expect(items[1].textContent).toContain('開戦');
      expect(items[2].className).toContain('is-fresh');
      expect(items[2].textContent).toContain('同盟設立');

      const eventBtns = doc.body.findAll((el) => el.tagName === 'BUTTON' && el.className.includes('tl-event-btn'));
      expect(eventBtns).toHaveLength(3);
      eventBtns[1].click();
      expect(onSeekToEvent).toHaveBeenCalledWith(2);

      const closeBtn = doc.body.findAll(
        (el) => el.tagName === 'BUTTON' && el.getAttribute('aria-label') === 'イベントログを閉じる'
      )[0];
      expect(closeBtn).toBeDefined();
      closeBtn.click();
      expect(onClose).toHaveBeenCalledTimes(1);
    } finally {
      render(null, root);
      vi.unstubAllGlobals();
    }
  });

  it('種別フィルタ（勢力・戦争・同盟）で表示イベントを絞り込める', () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const root = doc.body as unknown as Element;
    const props = {
      displayedFrameId: 10,
      factionMap,
      frameEvents: [] as TimelapseEvent[],
      cumulativeEvents: sampleEvents,
      hasAnyEvents: true,
    };
    try {
      render(<TimelapseEventFeed {...props} />, root);

      const filterBtns = doc.body.findAll(
        (el) => el.tagName === 'BUTTON' && el.className.includes('tl-events-filter-btn')
      );
      const warBtn = filterBtns.find((b) => b.textContent === '戦争')!;
      warBtn.click();
      render(<TimelapseEventFeed {...props} />, root);
      let items = doc.body.findAll((el) => el.tagName === 'LI' && el.className.includes('tl-feed-item'));
      expect(items).toHaveLength(1);
      expect(items[0].textContent).toContain('開戦');

      const allianceBtn = filterBtns.find((b) => b.textContent === '同盟')!;
      allianceBtn.click();
      render(<TimelapseEventFeed {...props} />, root);
      items = doc.body.findAll((el) => el.tagName === 'LI' && el.className.includes('tl-feed-item'));
      expect(items).toHaveLength(1);
      expect(items[0].textContent).toContain('同盟設立');
    } finally {
      render(null, root);
      vi.unstubAllGlobals();
    }
  });

  it('イベントが空の場合は適切なメッセージを表示する', () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const root = doc.body as unknown as Element;
    try {
      render(
        <TimelapseEventFeed
          displayedFrameId={1}
          factionMap={factionMap}
          frameEvents={[]}
          cumulativeEvents={[]}
          hasAnyEvents={false}
        />,
        root
      );
      expect(doc.body.textContent).toContain('記録されたイベントはありません');
    } finally {
      render(null, root);
      vi.unstubAllGlobals();
    }
  });
});
