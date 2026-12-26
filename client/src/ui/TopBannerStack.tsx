import { AutoPaintEditTool } from '../shared/autoPaint';
import { getDevHeatmapLegendItems, getLayerHeatmapLegendItems } from '../shared/layerHeatmap';
import {
  ActionMode,
  CessionSpan,
  FactionSummary,
  MAX_LAYERS,
  PALETTE_HEX,
  SeasonStatus,
  UserProfile,
} from '../shared/protocol';
import { formatJstShortDateTime } from './appHelpers';

export type HighlightedLogTone = 'default' | 'danger';

export interface HighlightedLogArea {
  cells?: Array<[number, number]>;
  spans?: CessionSpan[];
  label: string;
  tone?: HighlightedLogTone;
}

export interface TopBannerStackProps {
  isTouchUi: boolean;
  timelapseMode: boolean;
  season: SeasonStatus;
  user: UserProfile | null;
  actionMode: ActionMode;
  canRecolor: boolean;
  overlayMode: number;
  maxLayers?: number;
  alliances?: import('../shared/protocol').Alliance[];
  eyedropperActive: boolean;
  autoPaintEditActive: boolean;
  autoPaintEditTool: AutoPaintEditTool;
  factionSpawnPickActive: boolean;
  onboardingDismissed: boolean;
  pinnedFaction: FactionSummary | undefined;
  highlightedLogArea: HighlightedLogArea | null;
  onDisableEyedropper: () => void;
  onDisableAutoPaintEyedropper: () => void;
  onBackToFactionModalFromSpawnPick: () => void;
  onCancelSpawnPick: () => void;
  onFocusPinnedFaction: (fid: number) => void;
  onClearPinnedFaction: () => void;
  onFocusLogArea: (area: HighlightedLogArea) => void;
  onClearLogArea: () => void;
  onOpenRankingModal: () => void;
  onOpenHelpModal: () => void;
  onOpenFactionModal: () => void;
  onDismissOnboarding: () => void;
}

/** マップ上部に重ならないよう縦積みで表示する通知・状態バナー群 */
export function TopBannerStack({
  isTouchUi,
  timelapseMode,
  season,
  user,
  actionMode,
  canRecolor,
  overlayMode,
  maxLayers = MAX_LAYERS,
  alliances = [],
  eyedropperActive,
  autoPaintEditActive,
  autoPaintEditTool,
  factionSpawnPickActive,
  onboardingDismissed,
  pinnedFaction,
  highlightedLogArea,
  onDisableEyedropper,
  onDisableAutoPaintEyedropper,
  onBackToFactionModalFromSpawnPick,
  onCancelSpawnPick,
  onFocusPinnedFaction,
  onClearPinnedFaction,
  onFocusLogArea,
  onClearLogArea,
  onOpenRankingModal,
  onOpenHelpModal,
  onOpenFactionModal,
  onDismissOnboarding,
}: TopBannerStackProps) {
  const showNormalEyedropper =
    eyedropperActive &&
    (actionMode === 1 || (actionMode === 0 && canRecolor)) &&
    !timelapseMode &&
    !autoPaintEditActive;
  const showAutoPaintEyedropper =
    autoPaintEditActive && autoPaintEditTool === 'eyedropper' && !timelapseMode;
  const showSpawnPick = factionSpawnPickActive && !timelapseMode;
  const showLogArea = Boolean(highlightedLogArea && !timelapseMode);
  const showFrozenBanner = season.phase === 'frozen' && !timelapseMode;
  const showOnboarding =
    !timelapseMode &&
    season.phase !== 'frozen' &&
    !onboardingDismissed &&
    !factionSpawnPickActive &&
    user && user.faction_id <= 0;
  const showOverlayLegend = overlayMode !== 0;

  if (
    !pinnedFaction &&
    !showLogArea &&
    !showFrozenBanner &&
    !showOverlayLegend &&
    !showNormalEyedropper &&
    !showAutoPaintEyedropper &&
    !showSpawnPick &&
    !showOnboarding
  ) {
    return null;
  }

  return (
    <div class="top-banner-stack">
      {showNormalEyedropper && (
        <div class="eyedropper-banner">
          <span>
            💧 スポイトモード中: マスを{isTouchUi ? 'タップ' : 'クリック'}して
            {actionMode === 0 ? '塗る色' : '色'}を取得
          </span>
          <button class="btn btn-sm" onClick={onDisableEyedropper}>
            解除
          </button>
        </div>
      )}
      {showAutoPaintEyedropper && (
        <div class="eyedropper-banner">
          <span>
            💧 スポイトモード中: マスや範囲を{isTouchUi ? 'タップ' : 'クリック'}してブラシ色を取得
          </span>
          <button type="button" class="btn btn-sm" onClick={onDisableAutoPaintEyedropper}>
            解除
          </button>
        </div>
      )}
      {showSpawnPick && (
        <div class="eyedropper-banner spawn-pick-banner">
          <span>
            📍 勢力の設立地点を選択中: マップ上の空き地（陸地）を
            {isTouchUi ? 'タップ' : 'クリック'}
          </span>
          <div style={{ display: 'flex', gap: '6px', flexShrink: 0, flexWrap: 'wrap' }}>
            <button
              type="button"
              class="btn btn-sm btn-primary"
              onClick={onBackToFactionModalFromSpawnPick}
            >
              勢力画面へ戻る
            </button>
            <button type="button" class="btn btn-sm" onClick={onCancelSpawnPick}>
              キャンセル
            </button>
          </div>
        </div>
      )}
      {pinnedFaction && (
        <div class="highlight-banner">
          <span>
            <button
              type="button"
              class="faction-link-btn highlight-faction-btn"
              title={`${pinnedFaction.name}（${isTouchUi ? 'タップ' : 'クリック'}で領土へカメラ移動）`}
              onClick={() => onFocusPinnedFaction(pinnedFaction.id)}
            >
              <span
                class="color-dot"
                style={{ background: PALETTE_HEX[pinnedFaction.color_id] }}
              />
              <strong class="faction-link-btn-name">{pinnedFaction.name}</strong>
            </button>{' '}
            <span class="highlight-banner-suffix">を点滅ハイライト中</span>
          </span>
          <button class="btn btn-sm" onClick={onClearPinnedFaction}>
            解除
          </button>
        </div>
      )}
      {highlightedLogArea && !timelapseMode && (
        <div class="highlight-banner">
          <span>
            <button
              type="button"
              class="faction-link-btn highlight-faction-btn"
              title={`${isTouchUi ? 'タップ' : 'クリック'}でハイライト範囲へカメラ移動`}
              onClick={() => onFocusLogArea(highlightedLogArea)}
            >
              <strong class="faction-link-btn-name">{highlightedLogArea.label}</strong>
            </button>{' '}
            <span class="highlight-banner-suffix">をハイライト中</span>
          </span>
          <button class="btn btn-sm" onClick={onClearLogArea}>
            解除
          </button>
        </div>
      )}
      {showFrozenBanner && (
        <div class="frozen-banner">
          <span>
            シーズン #{season.season_number ?? season.season_id} 盤面凍結中
            {season.next_season_start_unix
              ? ` — 次回開催: ${formatJstShortDateTime(season.next_season_start_unix)}`
              : ''}
          </span>
          <div style={{ display: 'inline-flex', gap: '6px', alignItems: 'center' }}>
            <button
              type="button"
              class="btn btn-sm"
              style={{
                background: 'rgba(15, 23, 42, 0.5)',
                color: '#fff',
                borderColor: 'rgba(255, 255, 255, 0.35)',
              }}
              onClick={onOpenRankingModal}
            >
              最終結果を見る
            </button>
            <button
              type="button"
              class="btn btn-sm"
              style={{
                background: 'rgba(15, 23, 42, 0.35)',
                color: '#fff',
                borderColor: 'rgba(255, 255, 255, 0.3)',
              }}
              onClick={onOpenHelpModal}
            >
              遊び方
            </button>
          </div>
        </div>
      )}
      {showOnboarding && (
        <div class="onboarding-banner">
          <span>既存の勢力に参加するか、新しい勢力を設立して領土を塗ろう</span>
          <div style={{ display: 'flex', gap: '6px', alignItems: 'center' }}>
            <button type="button" class="btn btn-primary btn-sm" onClick={onOpenFactionModal}>
              勢力を選ぶ / 設立
            </button>
            <button
              type="button"
              class="btn btn-sm"
              title="ガイドを閉じる"
              onClick={onDismissOnboarding}
            >
              ×
            </button>
          </div>
        </div>
      )}
      {showOverlayLegend && (
        <div class={`overlay-legend${overlayMode === 4 ? ' alliance-legend' : ''}`}>
          {overlayMode === 1 && (
            <>
              <span class="legend-title">勢力色モード:</span>
              <span>各勢力の代表色で領土を表示</span>
            </>
          )}
          {overlayMode === 2 && (
            <>
              <span class="legend-title">層数:</span>
              <span>
                {getLayerHeatmapLegendItems(maxLayers).map((item, idx) => (
                  <span key={item.label}>
                    {idx > 0 ? ' → ' : ''}
                    <span class="color-dot" style={{ background: item.color }} /> {item.label}
                  </span>
                ))}
              </span>
            </>
          )}
          {overlayMode === 7 && (
            <>
              <span class="legend-title">開発度:</span>
              <span>
                {getDevHeatmapLegendItems(timelapseMode ? undefined : season.game_rules?.max_development).map((item, idx) => (
                  <span key={item.label}>
                    {idx > 0 ? ' ' : ''}
                    <span class="color-dot" style={{ background: item.color }} /> {item.label}
                  </span>
                ))}
              </span>
            </>
          )}
          {overlayMode === 3 && (
            <>
              <span class="legend-title">中核/同化:</span>
              <span>
                <span class="color-dot" style={{ background: '#facc15' }} /> 中核
              </span>
              <span>
                <span class="color-dot" style={{ background: '#22d3ee' }} /> 同化中
              </span>
              <span>
                <span class="color-dot" style={{ background: '#64748b' }} /> 占領地
              </span>
              <span>
                <span class="color-dot" style={{ background: '#c084fc' }} /> 旧中核
              </span>
            </>
          )}
          {overlayMode === 4 && (
            <>
              <span class="legend-title">同盟</span>
              {alliances.map(a => <span key={a.id}><span class="color-dot" style={{background: PALETTE_HEX[a.color_id]}} /> {a.name}（{a.members.length}）</span>)}
              <span>未加盟は灰色</span>
            </>
          )}
          {overlayMode === 5 && (
            <>
              <span class="legend-title">外交</span>
              <span>
                <span class="color-dot" style={{ background: '#22c55e' }} /> 自勢力
              </span>
              <span><span class="color-dot" style={{background:'#3b8cff'}} /> 同盟国</span>
              <span>
                <span class="color-dot" style={{ background: '#a855f7' }} /> 宗主国
              </span>
              <span>
                <span class="color-dot" style={{ background: '#1fd1e0' }} /> 保護国
              </span>
              <span>
                <span class="color-dot" style={{ background: '#eab308' }} /> 停戦中
              </span>
              <span>
                <span class="color-dot" style={{ background: '#ef4444' }} /> 戦争中
              </span>
              <span>
                <span class="color-dot" style={{ background: '#94a3b8' }} /> その他
              </span>
            </>
          )}
          {overlayMode === 6 && (
            <>
              <span class="legend-title">保護国</span>
              <span>宗主国＝実色</span>
              <span>保護国＝宗主国色の斜線＋接続線</span>
              <span>無関係な勢力＝暗色</span>
            </>
          )}
        </div>
      )}
    </div>
  );
}
