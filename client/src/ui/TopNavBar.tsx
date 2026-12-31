import { useState } from 'preact/hooks';
import { level, levels, setEffectsEnabled, setLevel } from './mapEffects';
import { RefObject } from 'preact';
import { formatAp } from '../shared/apFormat';
import {
  DEFAULT_GAME_TITLE,
  DiplomacyState,
  FactionSummary,
  OverlayMode,
  PALETTE_HEX,
  SeasonStatus,
  UserProfile,
} from '../shared/protocol';
import {
  formatApRefillTooltip,
  lowApRefillTime,
  OVERLAY_LABELS,
} from './appHelpers';
import { PhaseBadge, TickCountdown } from './HudSubcomponents';
import {
  IconBell,
  IconFlag,
  IconHelp,
  IconHistory,
  IconScroll,
  IconSliders,
  IconSwords,
  IconTrophy,
  IconUser,
} from './Icons';

export interface TopNavBarProps {
  headerRef: RefObject<HTMLElement>;
  mapMenuRef: RefObject<HTMLDivElement>;
  season: SeasonStatus;
  tickIntervalMin: number;
  wsConnected: boolean;
  onlineUserCount: number | null;
  user: UserProfile | null;
  myFaction: FactionSummary | null | undefined;
  diplomacy?: DiplomacyState;
  factions?: FactionSummary[];
  diplomacyWarCount: number;
  incomingJoinRequestCount: number;
  ceasefireOfferCount: number;
  allianceActionCount: number;
  cessionOfferCount?: number;
  notificationBadgeCount: number;
  isAutoPaintRunning: boolean;
  multiSelectRunning: boolean;
  timelapseMode: boolean;
  soundMuted: boolean;
  logoutBusy: boolean;
  logoutUnconfirmed: boolean;
  isMobile?: boolean;
  mobileMenuOpen: boolean;
  onSaveMap?: () => void;
  savingMap?: boolean;
  mapSaveError?: string;
  onViewMap?: () => void;
  mapSettingsOpen: boolean;
  overlayMode: OverlayMode;
  showCoreMarker: boolean;
  showBorders: boolean;
  showFactionNames: boolean;
  showGrid: boolean;
  showMinimap: boolean;
  onOpenOnlineModal: () => void;
  onScheduleJitteredMetadataRefresh: () => void;
  onOpenAutoPaintModal: () => void;
  onOpenHelpModal: () => void;
  onToggleMobileMenu: () => void;
  onToggleMapSettings: () => void;
  onSelectOverlayMode: (mode: OverlayMode) => void;
  onToggleShowCoreMarker: (checked: boolean) => void;
  onToggleShowBorders: (checked: boolean) => void;
  onToggleShowFactionNames: (checked: boolean) => void;
  onToggleShowGrid: (checked: boolean) => void;
  onToggleShowMinimap: (checked: boolean) => void;
  onOpenFactionModal: () => void;
  onOpenDiplomacyModal: () => void;
  onOpenRankingModal: () => void;
  onOpenLogsModal: () => void;
  onOpenNotificationsModal: () => void;
  onToggleTimelapse: () => void;
  onToggleSoundMuted: () => void;
  onOpenAuthModal: () => void;
  onLogout: () => void;
}

function MapEffectSettings() {
  const [current, setCurrent] = useState(level);
  const enabled = current > 0;
  return (
    <>
      <button
        type="button"
        class={`map-settings-option map-settings-sound-toggle ${enabled ? 'active' : ''}`}
        aria-pressed={enabled}
        aria-label="盤面エフェクト"
        onClick={() => {
          setEffectsEnabled(!enabled);
          setCurrent(level);
        }}
      >
        <span>盤面エフェクト</span>
        <span class="map-settings-toggle-state">{enabled ? 'ON' : 'OFF'}</span>
      </button>
      {enabled && (
        <label class="map-settings-check">
          演出の強さ
          <select
            value={current}
            onChange={(e) => {
              setLevel(Number(e.currentTarget.value));
              setCurrent(level);
            }}
          >
            {levels.slice(1).map((name, i) => (
              <option key={name} value={i + 1}>{name}</option>
            ))}
          </select>
        </label>
      )}
    </>
  );
}

/** 画面上部のナビゲーション・ステータスバー */
export function TopNavBar(props: TopNavBarProps) {
  const {
    headerRef,
    mapMenuRef,
    season,
    tickIntervalMin,
    wsConnected,
    onlineUserCount,
    user,
    myFaction,
    diplomacy,
    factions,
    diplomacyWarCount,
    incomingJoinRequestCount,
    ceasefireOfferCount,
    allianceActionCount,
    cessionOfferCount = 0,
    notificationBadgeCount,
    isAutoPaintRunning,
    multiSelectRunning,
    timelapseMode,
    soundMuted,
    logoutBusy,
    logoutUnconfirmed,
    isMobile = false,
    mobileMenuOpen,
    mapSettingsOpen,
    overlayMode,
    showCoreMarker,
    showBorders,
    showFactionNames,
    showGrid,
    showMinimap,
    onOpenOnlineModal,
    onScheduleJitteredMetadataRefresh,
    onOpenAutoPaintModal,
    onOpenHelpModal,
    onToggleMobileMenu,
    onToggleMapSettings,
    onSelectOverlayMode,
    onToggleShowCoreMarker,
    onToggleShowBorders,
    onToggleShowFactionNames,
    onToggleShowGrid,
    onToggleShowMinimap,
    onOpenFactionModal,
    onOpenDiplomacyModal,
    onOpenRankingModal,
    onOpenLogsModal,
    onOpenNotificationsModal,
    onToggleTimelapse,
    onToggleSoundMuted,
    onOpenAuthModal,
    onLogout,
  } = props;
  const refillTime = user && wsConnected
    ? lowApRefillTime(season, user.ap, user.max_ap, Date.now() / 1000)
    : null;
  const factionBadgeCount =
    incomingJoinRequestCount + ceasefireOfferCount + allianceActionCount + cessionOfferCount;
  const gameTitle = season.game_title?.trim() || DEFAULT_GAME_TITLE;
  const navMoreButtons = (
    <>
      <button
        class="btn nav-btn"
        title="勢力ランキング確認（勢力を選ぶとマップ上でハイライト） (R)"
        onClick={onOpenRankingModal}
      >
        <IconTrophy />
        <span>ランキング</span>
      </button>

      <button
        class="btn nav-btn"
        title="プレイヤーの領土塗り・外交・AP利用の行動履歴 (L)"
        onClick={onOpenLogsModal}
      >
        <IconScroll />
        <span>ログ</span>
      </button>

      <button
        class={`btn nav-btn ${timelapseMode ? 'btn-gold' : 'btn-subtle'}`}
        disabled={multiSelectRunning}
        title="各Tickの勢力図をタイムラプス再生します (T)"
        onClick={onToggleTimelapse}
      >
        <IconHistory />
        <span>タイムラプス</span>
      </button>

      <button
        class="btn nav-btn btn-subtle"
        title="遊び方・操作方法・ルールのマニュアルを開く (?)"
        aria-label="ヘルプ：遊び方・ゲームルールを開く"
        onClick={onOpenHelpModal}
      >
        <IconHelp />
        <span>ヘルプ</span>
      </button>
    </>
  );

  return (
    <header class="top-bar" ref={headerRef}>
      <div class="top-bar-main">
        <div class="brand-group">
          <span class="brand-title" title={gameTitle}>{gameTitle}</span>
          <PhaseBadge
            season={season}
            onResyncNeeded={onScheduleJitteredMetadataRefresh}
          />
          <button
            type="button"
            class={`online-users-pill ${wsConnected ? '' : 'reconnecting'}`}
            title={
              wsConnected
                ? '現在のオンライン人数（クリックでログイン中のプレイヤー一覧を表示） (O)'
                : 'サーバーと再接続中です（クリックでログイン中のプレイヤー一覧を表示） (O)'
            }
            aria-label={
              !wsConnected
                ? 'サーバーと接続中（一覧を表示）'
                : onlineUserCount !== null
                  ? `オンライン ${onlineUserCount} 人（一覧を表示）`
                  : 'オンライン人数を取得中（一覧を表示）'
            }
            onClick={onOpenOnlineModal}
          >
            <span class={`online-users-dot ${wsConnected ? 'online' : 'offline'}`} />
            <span>
              {!wsConnected
                ? '接続中'
                : onlineUserCount !== null
                  ? `${onlineUserCount}人`
                  : '--'}
            </span>
          </button>
          <span
            class="tick-info"
            title={`Tick は${tickIntervalMin === 60 ? '1時間' : `${tickIntervalMin}分`}ごとのターン進行です。次回Tick・AP付与までのカウントダウンを表示しています`}
          >
            #{season.season_number ?? season.season_id} · Tick {season.tick_number}/{season.max_ticks}
            <TickCountdown
              phase={season.phase}
              nextTickUnix={season.next_tick_unix}
              prefix=" / 次回AP付与 "
              onResyncNeeded={onScheduleJitteredMetadataRefresh}
            />
          </span>
        </div>

        <div class="mobile-quick-bar">
          {user && (
            <div
              class="ap-pill ap-pill-compact"
              title={formatApRefillTooltip(season, user.max_ap, user.ap, {
                diplomacy,
                factions,
                myFactionId: user.faction_id,
              })}
            >
              <span>AP {formatAp(user.ap)}/{formatAp(user.max_ap)}</span>
              {refillTime !== null && (
                <TickCountdown key={refillTime} phase={season.phase} nextTickUnix={refillTime} prefix="" compact />
              )}
              {isAutoPaintRunning && (
                <button
                  type="button"
                  class="ap-auto-tag ap-auto-tag-btn"
                  disabled={multiSelectRunning}
                  title="自動塗り設定を開く"
                  onClick={onOpenAutoPaintModal}
                >
                  自動
                </button>
              )}
            </div>
          )}
          <button
            class={`btn btn-sm ${mobileMenuOpen ? 'btn-exit' : ''}`}
            aria-label={mobileMenuOpen ? 'メニューを閉じる' : 'メニューを開く'}
            aria-expanded={mobileMenuOpen}
            onClick={onToggleMobileMenu}
          >
            {mobileMenuOpen ? '閉じる' : '☰ メニュー'}
            {!mobileMenuOpen && notificationBadgeCount > 0 && (
              <span class="nav-badge">{notificationBadgeCount}</span>
            )}
          </button>
        </div>
      </div>

      <div class={`top-bar-nav ${mobileMenuOpen ? 'open' : ''}`}>
        <div class="mobile-tick-row">
          #{season.season_number ?? season.season_id} · Tick {season.tick_number}/{season.max_ticks}
          <TickCountdown
            phase={season.phase}
            nextTickUnix={season.next_tick_unix}
            prefix=" / 次回AP付与 "
          />
        </div>

        <div class="map-settings-wrap" ref={mapMenuRef}>
          <button
            type="button"
            class={`btn nav-btn ${mapSettingsOpen ? 'btn-primary' : ''}`}
            title="マップの表示モード・表示項目や効果音の設定を切り替えます"
            aria-expanded={mapSettingsOpen}
            aria-haspopup="menu"
            onClick={onToggleMapSettings}
          >
            <IconSliders />
            <span>設定 ▾</span>
          </button>
          {mapSettingsOpen && (
            <div class="map-settings-menu">
              {!timelapseMode && props.onSaveMap && (
                <button
                  type="button"
                  class="map-settings-option map-save-image"
                  disabled={props.savingMap || !wsConnected}
                  onClick={props.onSaveMap}
                >
                  <div>{props.savingMap ? '画像を作成中…' : props.mapSaveError ? 'PNG保存を再試行' : '盤面全体をPNGで保存'}</div>
                  <div class="map-settings-option-desc">
                    {!wsConnected ? '再接続後に保存できます' : overlayMode === 5 ? '中立視点のため勢力色で保存します' : '現在のマップ設定を反映した中立視点'}
                  </div>
                </button>
              )}
              {!timelapseMode && props.mapSaveError && (
                <div class="map-save-error" role="alert">{props.mapSaveError}</div>
              )}
              <div class="map-settings-title">表示モード</div>
              <div class="map-settings-modes">
                {OVERLAY_LABELS.filter(
                  (item) =>
                    (item.mode !== 5 || Boolean(myFaction)) &&
                    !(timelapseMode && (item.mode === 5 || item.mode === 7))
                ).map((item) => (
                  <button
                    key={item.mode}
                    type="button"
                    class={`map-settings-option ${overlayMode === item.mode ? 'active' : ''}`}
                    title={item.desc}
                    onClick={() => {
                      onSelectOverlayMode(item.mode);
                    }}
                  >
                    <div>{item.label}</div>
                    <div class="map-settings-option-desc">{item.desc}</div>
                  </button>
                ))}
              </div>
              <div class="map-settings-divider" />
              <label class="map-settings-check" title="国境線と戦争中の敵対点滅を表示します (Shift+B)">
                <input
                  type="checkbox"
                  checked={showBorders}
                  onChange={(e) => onToggleShowBorders((e.target as HTMLInputElement).checked)}
                />
                <span>
                  国境色を表示<span class="desktop-only-inline"> (Shift+B)</span>
                </span>
              </label>
              <label class="map-settings-check" title="ズーム時に中核マスの右上へ金色の印を表示します (K)">
                <input
                  type="checkbox"
                  checked={showCoreMarker}
                  onChange={(e) => onToggleShowCoreMarker((e.target as HTMLInputElement).checked)}
                />
                <span>
                  中核マスの印を表示<span class="desktop-only-inline"> (K)</span>
                </span>
              </label>
              <label class="map-settings-check" title="各勢力のメイン領土および大きめの飛び地の中央に勢力名を表示します (N)">
                <input
                  type="checkbox"
                  checked={showFactionNames}
                  onChange={(e) => onToggleShowFactionNames((e.target as HTMLInputElement).checked)}
                />
                <span>
                  勢力名をマップに表示<span class="desktop-only-inline"> (N)</span>
                </span>
              </label>
              <label
                class="map-settings-check"
                title="拡大時に陸マスの1マス境界へ控えめなグリッド線を表示します（タイムラプス再生中は自動で非表示） (G)"
              >
                <input
                  type="checkbox"
                  checked={showGrid}
                  onChange={(e) => onToggleShowGrid((e.target as HTMLInputElement).checked)}
                />
                <span>
                  ズーム時にグリッド線を表示<span class="desktop-only-inline"> (G)</span>
                </span>
              </label>
              <label
                class="map-settings-check"
                title="画面右上にミニマップを表示します（タイムラプス再生中は自動で非表示） (Shift+M)"
              >
                <input
                  type="checkbox"
                  checked={showMinimap}
                  onChange={(e) => onToggleShowMinimap((e.target as HTMLInputElement).checked)}
                />
                <span>
                  ミニマップを表示<span class="desktop-only-inline"> (Shift+M)</span>
                </span>
              </label>
              <div class="map-settings-divider" />
              <div class="map-settings-title">演出・サウンド</div>
              <MapEffectSettings />
              <button
                type="button"
                class={`map-settings-option map-settings-sound-toggle ${!soundMuted ? 'active' : ''}`}
                aria-pressed={!soundMuted}
                title={soundMuted ? '効果音をオンにする (Shift+S)' : '効果音をミュートにする (Shift+S)'}
                aria-label={soundMuted ? '効果音をオンにする' : '効果音をミュートにする'}
                onClick={onToggleSoundMuted}
              >
                <span>
                  {soundMuted ? '🔇 効果音' : '🔊 効果音'}
                  <span class="desktop-only-inline"> (Shift+S)</span>
                </span>
                <span class="map-settings-toggle-state">{soundMuted ? 'OFF' : 'ON'}</span>
              </button>
            </div>
          )}
        </div>

        <div class="nav-actions">
          {props.onViewMap && <button class="btn nav-btn" onClick={props.onViewMap}>地図のみ</button>}
          {user && (
            <div
              class="ap-pill desktop-only-ap"
              title={formatApRefillTooltip(season, user.max_ap, user.ap, {
                diplomacy,
                factions,
                myFactionId: user.faction_id,
              })}
            >
              <span>
                AP {formatAp(user.ap)}/{formatAp(user.max_ap)}
              </span>
              {isAutoPaintRunning && (
                <button
                  type="button"
                  class="ap-auto-tag ap-auto-tag-btn"
                  disabled={multiSelectRunning}
                  title="自動塗り設定を開く"
                  onClick={onOpenAutoPaintModal}
                >
                  {user.auto_paint_mode === 'targeted' ? '自動(範囲)' : '自動'}
                </button>
              )}
              <div class="ap-bar-bg">
                <div
                  class="ap-bar-fill"
                  style={{ width: `${Math.min(100, (user.ap / user.max_ap) * 100)}%` }}
                />
              </div>
            </div>
          )}

          <button
            class="btn nav-btn"
            title={
              myFaction
                ? `勢力「${myFaction.name}」の情報・ポイント・方針・メンバー・戦争・領土割譲管理 (E)`
                : '勢力の設立・参加・方針・メンバー権限 (E)'
            }
            onClick={onOpenFactionModal}
          >
            {myFaction ? (
              <span class="nav-faction-label">
                <span
                  class="color-dot"
                  style={{ background: PALETTE_HEX[myFaction.color_id] }}
                />
                <span class="nav-faction-name">{myFaction.name}</span>
              </span>
            ) : (
              <>
                <IconFlag />
                <span>勢力</span>
              </>
            )}
            {factionBadgeCount > 0 && (
              <span class="nav-badge">{factionBadgeCount}</span>
            )}
          </button>

          <button
            class={`btn nav-btn ${diplomacyWarCount > 0 ? 'btn-war-active' : ''}`}
            title="全勢力の交戦状況・停戦状況・保護期間を確認 (D)"
            onClick={onOpenDiplomacyModal}
          >
            <IconSwords />
            <span>
              情勢 (<span class="nav-war-count">{diplomacyWarCount}</span>)
            </span>
          </button>

          <span class="nav-divider" aria-hidden="true" />

          <button
            class={`btn nav-btn ${notificationBadgeCount === 0 ? 'btn-subtle' : ''}`}
            title="開戦・停戦・割譲提案・参加申請の通知一覧を確認します (Shift+N)"
            aria-label="通知一覧を開く"
            onClick={onOpenNotificationsModal}
          >
            <IconBell />
            <span class="mobile-only-inline">通知</span>
            {notificationBadgeCount > 0 && (
              <span class="nav-badge">{notificationBadgeCount}</span>
            )}
          </button>

          {isMobile ? (
            navMoreButtons
          ) : (
            <details
              class="nav-more"
              onFocusOut={(e) => {
                if (e.relatedTarget && !e.currentTarget.contains(e.relatedTarget as Node)) e.currentTarget.open = false;
              }}
              onKeyDown={(e) => {
                if (e.key === 'Escape' && e.currentTarget.open) {
                  e.stopPropagation();
                  e.currentTarget.open = false;
                  e.currentTarget.querySelector('summary')?.focus();
                }
              }}
            >
              <summary class="btn nav-btn">その他 ▾</summary>
              <div class="nav-more-links" onClick={(e) => {
                if ((e.target as Element).closest('button')) e.currentTarget.closest('details')!.open = false;
              }}>
                {navMoreButtons}
              </div>
            </details>
          )}

          <span class="nav-divider" aria-hidden="true" />

          {!user && (
            <button
              class="btn btn-primary nav-btn"
              title="アカウント登録またはログインして参加します"
              disabled={logoutBusy}
              onClick={onOpenAuthModal}
            >
              ログイン / 登録
            </button>
          )}
          {(user || logoutUnconfirmed) && (
            <div class="nav-user-group">
              {user && (
                <span class="nav-user-name" title={`ログイン中: ${user.username}`}>
                  <IconUser class="ui-icon-sm" />
                  <span class="nav-user-name-text">{user.username}</span>
                </span>
              )}
              <button
                type="button"
                class="btn btn-sm btn-subtle"
                disabled={logoutBusy}
                title="ログアウトします"
                onClick={onLogout}
              >
                {logoutBusy ? 'ログアウト中…' : logoutUnconfirmed ? 'ログアウトを再試行' : 'ログアウト'}
              </button>
            </div>
          )}
        </div>
      </div>
    </header>
  );
}
