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

  it('イベントが空の場合は3状態（0件・現フレーム以前なし・フィルタ不一致）を区別して案内する', () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const root = doc.body as unknown as Element;
    try {
      // 1) 録画全体でイベントが0件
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

      // 2) 録画にはあるが現在のフレーム以前にはない
      render(
        <TimelapseEventFeed
          displayedFrameId={1}
          factionMap={factionMap}
          frameEvents={[]}
          cumulativeEvents={[]}
          hasAnyEvents={true}
        />,
        root
      );
      expect(doc.body.textContent).toContain('この時点までのイベントはありません');

      // 3) 累積イベントはあるがフィルターに該当しない
      const onlyFactionEvent = [sampleEvents[0]];
      render(
        <TimelapseEventFeed
          displayedFrameId={2}
          factionMap={factionMap}
          frameEvents={onlyFactionEvent}
          cumulativeEvents={onlyFactionEvent}
          hasAnyEvents={true}
        />,
        root
      );
      const allianceBtn = doc.body
        .findAll((el) => el.tagName === 'BUTTON' && el.className.includes('tl-events-filter-btn'))
        .find((b) => b.textContent === '同盟')!;
      allianceBtn.click();
      render(
        <TimelapseEventFeed
          displayedFrameId={2}
          factionMap={factionMap}
          frameEvents={onlyFactionEvent}
          cumulativeEvents={onlyFactionEvent}
          hasAnyEvents={true}
        />,
        root
      );
      expect(doc.body.textContent).toContain('選択した種別のイベントはありません');
    } finally {
      render(null, root);
      vi.unstubAllGlobals();
    }
  });

  it('改名前後をまたいで再生・シークしても過去イベントの勢力名がイベント時点に固定される', () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const root = doc.body as unknown as Element;
    const renamedFactionMap = new Map<number, TimelapseFactionMeta>([
      [
        1,
        {
          id: 1,
          name: '新赤帝国',
          color_id: 1,
          name_history: [
            { from_frame_id: 10, name: '旧赤帝国' },
            { from_frame_id: 20, name: '新赤帝国' },
          ],
        },
      ],
      [2, { id: 2, name: '青共和国', color_id: 2 }],
    ]);
    const events: TimelapseEvent[] = [
      {
        id: 1,
        tick_number: 1,
        kind: 'faction_created',
        faction_a: 1,
        payload: { faction_id: 1, name: '建国時赤国' },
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
        tick_number: 5,
        kind: 'war_ended',
        faction_a: 1,
        faction_b: 2,
        payload: { a: 1, b: 2, a_captures: 4, b_captures: 1, reason: 'ceasefire' },
        created_at: '2026-01-01T00:05:00Z',
      },
    ];
    const eventFrameIdMap = new Map<number, number>([
      [1, 10],
      [2, 10],
      [3, 20],
    ]);

    try {
      // 改名後のフレーム (20) で描画しても、過去の建国・開戦イベントは当時名のまま
      render(
        <TimelapseEventFeed
          displayedFrameId={20}
          factionMap={renamedFactionMap}
          frameEvents={[events[2]]}
          cumulativeEvents={events}
          eventFrameIdMap={eventFrameIdMap}
          hasAnyEvents={true}
        />,
        root
      );
      const items = doc.body.findAll((el) => el.tagName === 'LI' && el.className.includes('tl-feed-item'));
      expect(items).toHaveLength(3);
      expect(items[0].textContent).toContain('建国時赤国 が建国');
      expect(items[1].textContent).toContain('旧赤帝国 が 青共和国 へ宣戦布告');
      expect(items[2].textContent).toContain('新赤帝国 vs 青共和国');
    } finally {
      render(null, root);
      vi.unstubAllGlobals();
    }
  });

  it('最新行を追っている時だけ新着へ追従し、手で遡っている間はスクロール位置を保持し、シーク・フィルタ切替時は末尾へ調整する', async () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const root = doc.body as unknown as Element;
    const flushEffects = () => new Promise((r) => setTimeout(r, 0));

    const ev4: TimelapseEvent = {
      id: 4,
      tick_number: 4,
      kind: 'war_ended',
      faction_a: 1,
      faction_b: 2,
      payload: { a: 1, b: 2, a_captures: 2, b_captures: 1, reason: 'ceasefire' },
      created_at: '2026-01-01T00:03:00Z',
    };
    const ev5: TimelapseEvent = {
      id: 5,
      tick_number: 5,
      kind: 'alliance_dissolved',
      faction_a: 1,
      payload: { name: '北方同盟' },
      created_at: '2026-01-01T00:04:00Z',
    };

    try {
      // 1) 初回マウント後、末尾にいる状態で通常再生の新着 (sampleEvents[2]) が来ると末尾へ追従
      render(
        <TimelapseEventFeed
          displayedFrameId={9}
          factionMap={factionMap}
          frameEvents={[sampleEvents[1]]}
          cumulativeEvents={sampleEvents.slice(0, 2)}
          hasAnyEvents={true}
        />,
        root
      );
      const listEl = doc.body.findAll((el) => el.tagName === 'UL' && el.className.includes('tl-feed-list'))[0];
      listEl.scrollHeight = 500;
      listEl.clientHeight = 100;
      listEl.scrollTop = 400;
      listEl.dispatchScroll();

      listEl.scrollHeight = 550;
      render(
        <TimelapseEventFeed
          displayedFrameId={10}
          factionMap={factionMap}
          frameEvents={[sampleEvents[2]]}
          cumulativeEvents={sampleEvents}
          hasAnyEvents={true}
        />,
        root
      );
      await flushEffects();
      expect(listEl.scrollTop).toBe(550);

      // 2) 手で上へスクロールして過去ログを閲覧開始
      listEl.scrollTop = 40;
      listEl.dispatchScroll();

      // 2a) 新着なしのフレーム進行でもスクロール位置を保持
      render(
        <TimelapseEventFeed
          displayedFrameId={11}
          factionMap={factionMap}
          frameEvents={[]}
          cumulativeEvents={sampleEvents}
          hasAnyEvents={true}
        />,
        root
      );
      await flushEffects();
      expect(listEl.scrollTop).toBe(40);

      // 2b) 通常再生で新着イベント (ev4) が追加されても、手動遡り中はスクロール位置を保持
      listEl.scrollHeight = 600;
      render(
        <TimelapseEventFeed
          displayedFrameId={12}
          factionMap={factionMap}
          frameEvents={[ev4]}
          cumulativeEvents={[...sampleEvents, ev4]}
          hasAnyEvents={true}
        />,
        root
      );
      await flushEffects();
      expect(listEl.scrollTop).toBe(40);

      // 3) ユーザーが手動で末尾へ戻した後の新着 (ev5) では末尾へ追従
      listEl.scrollTop = 500; // 600 - 500 - 100 === 0 <= 16
      listEl.dispatchScroll();
      listEl.scrollHeight = 700;
      render(
        <TimelapseEventFeed
          displayedFrameId={13}
          factionMap={factionMap}
          frameEvents={[ev5]}
          cumulativeEvents={[...sampleEvents, ev4, ev5]}
          hasAnyEvents={true}
        />,
        root
      );
      await flushEffects();
      expect(listEl.scrollTop).toBe(700);

      // 4) 再度手動で上へスクロールした状態でフィルター切り替え → 末尾へ調整
      listEl.scrollTop = 30;
      listEl.dispatchScroll();
      listEl.scrollHeight = 300;
      const warBtn = doc.body
        .findAll((el) => el.tagName === 'BUTTON' && el.className.includes('tl-events-filter-btn'))
        .find((b) => b.textContent === '戦争')!;
      warBtn.click();
      render(
        <TimelapseEventFeed
          displayedFrameId={13}
          factionMap={factionMap}
          frameEvents={[ev5]}
          cumulativeEvents={[...sampleEvents, ev4, ev5]}
          hasAnyEvents={true}
        />,
        root
      );
      await flushEffects();
      expect(listEl.scrollTop).toBe(300);

      // 5) 手動で上へスクロールした状態で過去フレームへシーク（巻き戻し） → 末尾へ調整
      listEl.scrollTop = 10;
      listEl.dispatchScroll();
      listEl.scrollHeight = 200;
      render(
        <TimelapseEventFeed
          displayedFrameId={5}
          factionMap={factionMap}
          frameEvents={[sampleEvents[1]]}
          cumulativeEvents={sampleEvents.slice(0, 2)}
          hasAnyEvents={true}
        />,
        root
      );
      await flushEffects();
      expect(listEl.scrollTop).toBe(200);
    } finally {
      render(null, root);
      vi.unstubAllGlobals();
    }
  });
});
