import { useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import { TimelapseEvent, TimelapseFactionMeta } from '../shared/protocol';
import { formatTimelapseEventSummary } from '../shared/timelapse';

const MAX_FEED_ITEMS = 40;
const AUTO_FOLLOW_THRESHOLD_PX = 16;

type EventFeedFilter = 'all' | 'war' | 'faction' | 'alliance';

const WAR_KINDS = new Set(['war_declared', 'war_joined', 'war_ended', 'truce_expired']);
const FACTION_KINDS = new Set(['faction_created', 'faction_seceded', 'faction_extinct', 'faction_dissolved', 'cession']);
const ALLIANCE_KINDS = new Set([
  'alliance_formed',
  'alliance_joined',
  'alliance_left',
  'alliance_dissolved',
  'alliance_renamed',
]);

export interface TimelapseEventFeedProps {
  displayedFrameId: number | null;
  factionMap: ReadonlyMap<number, TimelapseFactionMeta>;
  frameEvents: readonly TimelapseEvent[];
  cumulativeEvents: readonly TimelapseEvent[];
  eventFrameIdMap?: ReadonlyMap<number, number>;
  hasAnyEvents?: boolean;
  standaloneMode?: boolean;
  onSeekToEvent?: (eventId: number) => void;
  onClose?: () => void;
}

/** タイムラプス再生中に画面左上へ半透明表示する、トグル可能な流れるイベントログ */
export function TimelapseEventFeed({
  displayedFrameId,
  factionMap,
  frameEvents,
  cumulativeEvents,
  eventFrameIdMap,
  hasAnyEvents = false,
  standaloneMode = false,
  onSeekToEvent,
  onClose,
}: TimelapseEventFeedProps) {
  const [filter, setFilter] = useState<EventFeedFilter>('all');
  const listRef = useRef<HTMLUListElement | null>(null);
  const isAtBottomRef = useRef<boolean>(true);
  const prevStateRef = useRef<{
    initialized: boolean;
    filter: EventFeedFilter;
    displayedFrameId: number | null;
    latestEventId: number | null;
  }>({
    initialized: false,
    filter: 'all',
    displayedFrameId: null,
    latestEventId: null,
  });

  const frameEventIdSet = useMemo(() => new Set(frameEvents.map((e) => e.id)), [frameEvents]);

  const visibleEvents = useMemo(() => {
    const matched: TimelapseEvent[] = [];
    for (let i = 0; i < cumulativeEvents.length; i++) {
      const ev = cumulativeEvents[i];
      if (filter === 'war' && !WAR_KINDS.has(ev.kind)) continue;
      if (filter === 'faction' && !FACTION_KINDS.has(ev.kind)) continue;
      if (filter === 'alliance' && !ALLIANCE_KINDS.has(ev.kind)) continue;
      matched.push(ev);
    }
    return matched.length > MAX_FEED_ITEMS ? matched.slice(-MAX_FEED_ITEMS) : matched;
  }, [cumulativeEvents, filter]);

  const latestEventId = visibleEvents.length > 0 ? visibleEvents[visibleEvents.length - 1].id : null;

  const handleListScroll = () => {
    const el = listRef.current;
    if (!el) return;
    isAtBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight <= AUTO_FOLLOW_THRESHOLD_PX;
  };

  // 最新行を追っている場合のみ通常再生の新着へ追従し、手で遡っている間はスクロール位置を保持する。
  // フィルター切替・巻き戻しシーク時は結果を見つけられる末尾へ調整する。
  useLayoutEffect(() => {
    const prev = prevStateRef.current;
    const filterChanged = prev.initialized && prev.filter !== filter;
    const soughtBackward =
      prev.initialized &&
      ((prev.displayedFrameId !== null &&
        displayedFrameId !== null &&
        displayedFrameId < prev.displayedFrameId) ||
        (prev.latestEventId !== null &&
          (latestEventId === null || latestEventId < prev.latestEventId)));
    const hasNewTailEvent =
      prev.initialized &&
      latestEventId !== null &&
      (prev.latestEventId === null || latestEventId > prev.latestEventId);

    const el = listRef.current;
    if (el) {
      if (!prev.initialized || filterChanged || soughtBackward) {
        el.scrollTop = el.scrollHeight;
        isAtBottomRef.current = true;
      } else if (hasNewTailEvent && isAtBottomRef.current) {
        el.scrollTop = el.scrollHeight;
      }
    }

    prevStateRef.current = {
      initialized: true,
      filter,
      displayedFrameId,
      latestEventId,
    };
  }, [latestEventId, displayedFrameId, filter]);

  if (displayedFrameId === null) return null;

  return (
    <aside
      class={`timelapse-event-feed ${standaloneMode ? 'is-standalone' : ''}`}
      aria-label="タイムラプス 流れるイベントログ"
      onPointerDown={(e) => e.stopPropagation()}
      onWheel={(e) => e.stopPropagation()}
    >
      <div class="tl-feed-header">
        <div class="tl-feed-title-group">
          <span class="tl-feed-title">イベントログ</span>
          <span class="tl-feed-count">{cumulativeEvents.length}件</span>
        </div>
        {onClose && (
          <button
            type="button"
            class="tl-lb-close"
            title="イベントログを閉じる (E)"
            aria-label="イベントログを閉じる"
            onClick={onClose}
          >
            ×
          </button>
        )}
      </div>

      <div class="tl-feed-filters" role="group" aria-label="ログ種別フィルタ">
        {([
          ['all', 'すべて'],
          ['faction', '勢力'],
          ['war', '戦争'],
          ['alliance', '同盟'],
        ] as const).map(([key, label]) => (
          <button
            key={key}
            type="button"
            class={`tl-events-filter-btn ${filter === key ? 'is-active' : ''}`}
            aria-pressed={filter === key}
            onClick={() => setFilter(key)}
          >
            {label}
          </button>
        ))}
      </div>

      {visibleEvents.length === 0 ? (
        <div class="tl-feed-empty">
          {!hasAnyEvents && cumulativeEvents.length === 0
            ? '記録されたイベントはありません'
            : cumulativeEvents.length === 0
              ? 'この時点までのイベントはありません'
              : '選択した種別のイベントはありません'}
        </div>
      ) : (
        <ul class="tl-feed-list" ref={listRef} onScroll={handleListScroll} aria-live="off">
          {visibleEvents.map((ev) => {
            const eventFrameId = eventFrameIdMap?.get(ev.id) ?? displayedFrameId;
            const formatted = formatTimelapseEventSummary(ev, factionMap, eventFrameId);
            const isCurrent = frameEventIdSet.has(ev.id);
            return (
              <li key={ev.id} class={`tl-feed-item ${isCurrent ? 'is-fresh' : ''}`}>
                <button
                  type="button"
                  class="tl-event-btn"
                  title="クリックしてこの出来事のフレームへ移動"
                  onClick={() => onSeekToEvent?.(ev.id)}
                >
                  <span class={`tl-event-badge tone-${formatted.tone}`}>{formatted.badge}</span>
                  <span class="tl-event-tick">T#{ev.tick_number}</span>
                  <span class="tl-event-text">{formatted.text}</span>
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </aside>
  );
}
