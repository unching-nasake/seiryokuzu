import { useMemo, useState } from 'preact/hooks';
import { PALETTE_HEX, TimelapseFactionMeta } from '../shared/protocol';
import {
  buildTimelapseLeaderboardRows,
  TimelapseLeaderboardState,
} from '../shared/timelapse';

const DEFAULT_VISIBLE_LIMIT = 10;

export interface TimelapseLeaderboardProps {
  state: TimelapseLeaderboardState | null;
  displayedFrameId: number | null;
  factionMap: ReadonlyMap<number, TimelapseFactionMeta>;
  standaloneMode?: boolean;
  onClose?: () => void;
}

/** タイムラプス再生中に画面右上へ半透明表示する勢力ランキングオーバーレイ */
export function TimelapseLeaderboard({
  state,
  displayedFrameId,
  factionMap,
  standaloneMode = false,
  onClose,
}: TimelapseLeaderboardProps) {
  const [showAll, setShowAll] = useState(false);

  // 初回の展開失敗時や再表示直後に、未集計の数値や別フレームの順位を出さない。
  const visible = state?.frameId === displayedFrameId ? state : null;
  const rows = useMemo(
    () => visible ? buildTimelapseLeaderboardRows(
      visible.current, visible.prev, factionMap, visible.frameId, showAll ? undefined : DEFAULT_VISIBLE_LIMIT
    ) : [],
    [visible, factionMap, showAll]
  );

  if (!visible) return null;
  const { current, tickNumber } = visible;
  const totalFactions = current.entries.length;
  const occupiedPct =
    current.totalLandCells > 0
      ? ((current.occupiedCells / current.totalLandCells) * 100).toFixed(1)
      : '0.0';

  return (
    <aside
      class={`timelapse-leaderboard ${standaloneMode ? 'is-standalone' : ''}`}
      aria-label="タイムラプス勢力ランキング"
      onPointerDown={(e) => e.stopPropagation()}
      onWheel={(e) => e.stopPropagation()}
    >
      <div class="tl-lb-header">
        <div class="tl-lb-title-group">
          <span class="tl-lb-title">勢力ランキング</span>
          <span class="tl-lb-tick">T#{tickNumber}</span>
        </div>
        {onClose && (
          <button
            type="button"
            class="tl-lb-close"
            title="リーダーボードを閉じる"
            aria-label="リーダーボードを閉じる"
            onClick={onClose}
          >
            ×
          </button>
        )}
      </div>

      {rows.length === 0 ? (
        <div class="tl-lb-empty">領土を持つ勢力がありません</div>
      ) : (
        <ol class="tl-lb-list">
          {rows.map((row) => {
            const color = PALETTE_HEX[row.colorId] ?? '#94a3b8';
            return (
              <li key={row.factionId} class="tl-lb-row">
                <div
                  class="tl-lb-bar"
                  style={{ width: `${Math.max(2, row.leaderRatioPct)}%`, background: color }}
                />
                <span class="tl-lb-rank">{row.rank}</span>
                <span class="tl-lb-rank-move" aria-hidden="true">
                  {row.isNew ? (
                    <span class="tl-lb-rank-new">NEW</span>
                  ) : row.rankDelta !== null && row.rankDelta > 0 ? (
                    <span class="tl-lb-rank-up">▲{row.rankDelta}</span>
                  ) : row.rankDelta !== null && row.rankDelta < 0 ? (
                    <span class="tl-lb-rank-down">▼{Math.abs(row.rankDelta)}</span>
                  ) : null}
                </span>
                <span class="tl-lb-dot" style={{ background: color }} />
                <span class="tl-lb-name" title={`${row.name} (${row.sharePct.toFixed(1)}%)`}>
                  {row.name}
                </span>
                <span class="tl-lb-count">{row.territoryCount.toLocaleString()}</span>
                <span class="tl-lb-delta">
                  {row.deltaCells !== null && row.deltaCells !== 0 ? (
                    <span class={row.deltaCells > 0 ? 'tl-lb-delta-up' : 'tl-lb-delta-down'}>
                      {row.deltaCells > 0 ? `+${row.deltaCells}` : `${row.deltaCells}`}
                    </span>
                  ) : null}
                </span>
              </li>
            );
          })}
        </ol>
      )}

      <div class="tl-lb-footer">
        <span class="tl-lb-summary">
          {totalFactions}勢力 · 支配 {occupiedPct}%
        </span>
        {totalFactions > DEFAULT_VISIBLE_LIMIT && (
          <button
            type="button"
            class="tl-lb-toggle-all"
            onClick={() => setShowAll((v) => !v)}
          >
            {showAll ? `上位${DEFAULT_VISIBLE_LIMIT}件` : `全${totalFactions}件`}
          </button>
        )}
      </div>
    </aside>
  );
}
