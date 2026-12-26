import { memo } from 'preact/compat';
import { useLayoutEffect, useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { TimelapseFrameMeta, TimelapseSeason } from '../shared/protocol';
import {
  getTimelapseShortcutGuide,
  StandaloneOverlayMode,
  TIMELAPSE_SPEEDS,
  TimelapseSeekbarEventMarker,
} from '../shared/timelapse';
import { OVERLAY_LABELS } from './appHelpers';
import { IconDownload, IconHelp, IconSliders, IconTrophy } from './Icons';
import { useCompactViewport } from './useCompactViewport';

// 再生位置・読み込み状態の更新から、目盛りの生成と差分比較を切り離す。
const EventMarkers = memo(function EventMarkers({
  eventMarkers,
  frameCount,
}: {
  eventMarkers: readonly TimelapseSeekbarEventMarker[];
  frameCount: number;
}) {
  return (
    <div class="timelapse-event-markers" aria-hidden="true">
      {eventMarkers.map((m) => (
        <span
          key={`${m.index}-${m.kind}`}
          class={`timelapse-event-marker kind-${m.kind}`}
          style={{ left: `${(m.index / (frameCount - 1)) * 100}%` }}
        />
      ))}
    </div>
  );
});

export interface TimelapseSeasonControls {
  seasons: TimelapseSeason[];
  selectedSeasonId?: number;
  switching: boolean;
  onSelectSeason: (id: number) => void;
}

function jstMonth(unix: number) {
  return new Date((unix + 9 * 3600) * 1000).toISOString().slice(0, 7).replace('-', '/');
}

export interface TimelapseBarProps extends Partial<TimelapseSeasonControls> {
  timelapseFrames: readonly TimelapseFrameMeta[];
  timelapseIndex: number;
  hasDisplayedFrame?: boolean;
  timelapsePlaying: boolean;
  timelapseSpeed: number;
  timelapseLoading: boolean;
  timelapseLoadFailed?: boolean;
  onRetryFrame?: () => void;
  openError?: { message: string; seasonId?: number } | null;
  onRetryOpen?: (seasonId?: number) => void;
  onDismissOpenError?: () => void;
  onClose?: () => void;
  onSeekIndex: (idx: number) => void;
  onPrev: () => void;
  onTogglePlay: () => void;
  onNext: () => void;
  onSelectSpeed: (speed: number) => void;
  // ローカル再生用HTMLダウンロード
  onDownload?: () => void;
  downloading?: boolean;
  downloadError?: string | null;
  downloadProgress?: number | null;
  onCancelDownload?: () => void;
  // リーダーボード表示トグル（アプリ内・スタンドアロン共通）
  showLeaderboard?: boolean;
  onToggleShowLeaderboard?: (checked: boolean) => void;
  // 交戦線表示トグル・出来事シークバーマーカー（外交データあり時）
  showWarLines?: boolean;
  hasDiplomacyData?: boolean;
  onToggleShowWarLines?: (checked: boolean) => void;
  eventMarkers?: readonly TimelapseSeekbarEventMarker[];
  // ショートカット一覧ポップオーバー（アプリ内・スタンドアロン共通）
  shortcutsOpen?: boolean;
  onToggleShortcuts?: (open: boolean) => void;
  // スタンドアロン HTML ビューア用
  standaloneMode?: boolean;
  seasonId?: number;
  overlayMode?: StandaloneOverlayMode;
  showFactionNames?: boolean;
  onSelectOverlayMode?: (mode: StandaloneOverlayMode) => void;
  onToggleShowFactionNames?: (checked: boolean) => void;
  onFitBoard?: () => void;
}

const STANDALONE_OVERLAY_OPTIONS = OVERLAY_LABELS.filter(
  (item): item is { mode: StandaloneOverlayMode; label: string; desc: string } =>
    item.mode === 0 || item.mode === 1 || item.mode === 2 || item.mode === 4 || item.mode === 6
);

/** タイムラプス再生用の下部コントロールバー */
export function TimelapseBar(props: TimelapseBarProps) {
  const {
    timelapseFrames,
    timelapseIndex,
    hasDisplayedFrame = true,
    timelapsePlaying,
    timelapseSpeed,
    timelapseLoading,
    timelapseLoadFailed = false,
    onRetryFrame,
    openError = null,
    onRetryOpen,
    onDismissOpenError,
    onClose,
    onSeekIndex,
    onPrev,
    onTogglePlay,
    onNext,
    onSelectSpeed,
    onDownload,
    downloading = false,
    downloadError,
    downloadProgress = null,
    onCancelDownload,
    standaloneMode = false,
    seasonId,
    overlayMode = 0,
    showFactionNames = true,
    showLeaderboard = false,
    onToggleShowLeaderboard,
    showWarLines = false,
    hasDiplomacyData = false,
    onToggleShowWarLines,
    eventMarkers = [],
    shortcutsOpen = false,
    onToggleShortcuts,
    onSelectOverlayMode,
    onToggleShowFactionNames,
    onFitBoard,
  } = props;

  const { isMobile, isTouchUi } = useCompactViewport();
  // 連続再生中の短い読込では表示と読み上げを繰り返さない。
  const delayLoading = timelapseLoading && timelapsePlaying && hasDisplayedFrame && !props.switching;
  const [waiting, setWaiting] = useState(false);
  useLayoutEffect(() => {
    if (!delayLoading) {
      setWaiting(false);
      return;
    }
    const timer = setTimeout(() => setWaiting(true), 250);
    return () => clearTimeout(timer);
  }, [delayLoading, timelapseIndex]);

  const [collapsed, setCollapsed] = useState<boolean>(isMobile);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const settingsRef = useRef<HTMLDivElement | null>(null);
  const shortcutsRef = useRef<HTMLDivElement | null>(null);
  const shortcutGuide = useMemo(() => getTimelapseShortcutGuide(standaloneMode), [standaloneMode]);

  useEffect(() => {
    setCollapsed(isMobile);
    if (isMobile) {
      setSettingsOpen(false);
    }
  }, [isMobile]);

  useEffect(() => {
    if (!shortcutsOpen) return;
    if (isTouchUi) {
      onToggleShortcuts?.(false);
    } else {
      setCollapsed(false);
    }
  }, [shortcutsOpen, isTouchUi, onToggleShortcuts]);

  const handleToggleCollapsed = () => {
    const next = !collapsed;
    setCollapsed(next);
    if (next) {
      setSettingsOpen(false);
      if (shortcutsOpen) {
        onToggleShortcuts?.(false);
      }
    }
  };

  useEffect(() => {
    if (!settingsOpen) return;
    const onDocPointerDown = (e: PointerEvent) => {
      if (settingsRef.current && !settingsRef.current.contains(e.target as Node)) {
        setSettingsOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setSettingsOpen(false);
      }
    };
    document.addEventListener('pointerdown', onDocPointerDown);
    window.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('pointerdown', onDocPointerDown);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [settingsOpen]);

  useEffect(() => {
    if (!shortcutsOpen || isTouchUi) return;
    setSettingsOpen(false);
    const onDocPointerDown = (e: PointerEvent) => {
      if (shortcutsRef.current && !shortcutsRef.current.contains(e.target as Node)) {
        onToggleShortcuts?.(false);
      }
    };
    document.addEventListener('pointerdown', onDocPointerDown);
    return () => {
      document.removeEventListener('pointerdown', onDocPointerDown);
    };
  }, [shortcutsOpen, isTouchUi, onToggleShortcuts]);

  const playPauseButton = (
    <button
      type="button"
      class="btn btn-primary btn-sm"
      disabled={timelapseFrames.length <= 1}
      title={
        timelapseFrames.length <= 1
          ? '再生可能な複数フレームがありません'
          : isTouchUi
            ? '再生 / 一時停止'
            : '再生 / 一時停止 (Space)'
      }
      onClick={onTogglePlay}
    >
      {timelapsePlaying ? '❚❚ 一時停止' : '▶ 再生'}
    </button>
  );

  const cancelDownloadButton = (
    <button
      type="button"
      class="btn btn-sm btn-gold btn-with-icon"
      title="クリックしてタイムラプスの保存をキャンセル"
      onClick={onCancelDownload}
    >
      <span>
        {downloadProgress !== null
          ? `保存中 ${downloadProgress}% (中断)`
          : '保存中... (中断)'}
      </span>
    </button>
  );

  return (
    <aside
      class={`timelapse-bar ${collapsed ? 'toolbar-collapsed' : ''}`}
      aria-label="タイムラプス操作バー"
    >
      <div class="timelapse-header">
        <div class="timelapse-header-info">
          {standaloneMode ? (
            <span class="debug-badge">タイムラプス{seasonId ? ` · Season #${seasonId}` : ''}</span>
          ) : (
            <select class="input" aria-label="再生するシーズン"
              style={{ width: 'auto', maxWidth: '100%', fontSize: '12px', padding: '4px 8px' }}
              value={props.selectedSeasonId} disabled={props.switching}
              onChange={(e) => {
                const id = Number(e.currentTarget.value);
                e.currentTarget.value = String(props.selectedSeasonId);
                props.onSelectSeason?.(id);
              }}>
              {props.seasons?.map((s, idx) => (
                <option key={s.season_id} value={s.season_id}>
                  シーズン #{s.season_number}（{idx === 0 ? '現在' : jstMonth(s.start_unix) + '〜' + jstMonth(s.end_unix)}）
                </option>
              ))}
            </select>
          )}
          <span style={{ fontSize: '12px', fontWeight: 700 }}>
            {hasDisplayedFrame ? `Tick #${timelapseFrames[timelapseIndex]?.tick_number ?? 0}` : '未表示'}
          </span>
          <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>
            ({hasDisplayedFrame ? timelapseIndex + 1 : 0} / {timelapseFrames.length})
            {hasDisplayedFrame && !collapsed &&
              timelapseFrames[timelapseIndex] &&
              ` · ${new Date(timelapseFrames[timelapseIndex].created_at).toLocaleString('ja-JP', {
                timeZone: 'Asia/Tokyo',
                month: 'numeric',
                day: 'numeric',
                hour: '2-digit',
                minute: '2-digit',
              })}`}
          </span>
          <span
            class="timelapse-loading-slot"
            aria-live="polite"
          >
            {timelapseLoading && (!delayLoading || waiting) ? (
              '読み込み中...'
            ) : timelapseLoadFailed && onRetryFrame ? (
              <button
                type="button"
                class="btn btn-sm btn-gold"
                title="読み込みに失敗したフレームを再試行します"
                onClick={onRetryFrame}
              >
                再読込
              </button>
            ) : null}
          </span>
        </div>
        <div class="timelapse-header-actions">
          {collapsed ? (
            <>
              {playPauseButton}
              {!standaloneMode && onDownload && downloading && cancelDownloadButton}
              {!standaloneMode && onClose && (
                <button
                  type="button"
                  class="btn btn-exit btn-sm"
                  title="ライブ盤面へ戻る"
                  onClick={onClose}
                >
                  戻る
                </button>
              )}
            </>
          ) : (
            <>
          {standaloneMode ? (
            <>
              <div class="map-settings-wrap" ref={settingsRef}>
                <button
                  type="button"
                  class={`btn btn-sm btn-with-icon ${settingsOpen ? 'btn-primary' : ''}`}
                  aria-expanded={settingsOpen}
                  aria-haspopup="menu"
                  onClick={() => {
                    const next = !settingsOpen;
                    if (next && shortcutsOpen) {
                      onToggleShortcuts?.(false);
                    }
                    setSettingsOpen(next);
                  }}
                >
                  <IconSliders />
                  <span>設定 ▾</span>
                </button>
                {settingsOpen && (
                  <div class="map-settings-menu timelapse-settings-menu">
                    <div class="map-settings-title">表示モード</div>
                    <div class="map-settings-modes">
                      {STANDALONE_OVERLAY_OPTIONS.map((item) => (
                        <button
                          key={item.mode}
                          type="button"
                          class={`map-settings-option ${overlayMode === item.mode ? 'active' : ''}`}
                          title={item.desc}
                          onClick={() => {
                            onSelectOverlayMode?.(item.mode);
                            setSettingsOpen(false);
                          }}
                        >
                          <div>{item.label}</div>
                          <div class="map-settings-option-desc">{item.desc}</div>
                        </button>
                      ))}
                    </div>
                    <div class="map-settings-divider" />
                    <label
                      class="map-settings-check"
                      title={isTouchUi ? '勢力名表示を切り替え' : '勢力名表示を切り替え (N)'}
                    >
                      <input
                        type="checkbox"
                        checked={showFactionNames}
                        onChange={(e) =>
                          onToggleShowFactionNames?.((e.target as HTMLInputElement).checked)
                        }
                      />
                      <span>
                        勢力名をマップに表示
                        {!isTouchUi && <span class="desktop-only-inline"> (N)</span>}
                      </span>
                    </label>
                    {onToggleShowLeaderboard && (
                      <label
                        class="map-settings-check"
                        title={
                          isTouchUi
                            ? 'リーダーボード・情勢表示を切り替え'
                            : 'リーダーボード・情勢表示を切り替え (L)'
                        }
                      >
                        <input
                          type="checkbox"
                          checked={showLeaderboard}
                          onChange={(e) =>
                            onToggleShowLeaderboard((e.target as HTMLInputElement).checked)
                          }
                        />
                        <span>
                          リーダーボードを表示
                          {!isTouchUi && <span class="desktop-only-inline"> (L)</span>}
                        </span>
                      </label>
                    )}
                    {hasDiplomacyData && onToggleShowWarLines && (
                      <label
                        class="map-settings-check"
                        title={isTouchUi ? '交戦線表示を切り替え' : '交戦線表示を切り替え (W)'}
                      >
                        <input
                          type="checkbox"
                          checked={showWarLines}
                          onChange={(e) =>
                            onToggleShowWarLines((e.target as HTMLInputElement).checked)
                          }
                        />
                        <span>
                          交戦線をマップに表示
                          {!isTouchUi && <span class="desktop-only-inline"> (W)</span>}
                        </span>
                      </label>
                    )}
                  </div>
                )}
              </div>
              <button
                type="button"
                class="btn btn-sm"
                title={isTouchUi ? '盤面全体を表示' : '盤面全体を表示 (F)'}
                onClick={() => onFitBoard?.()}
              >
                全体表示
              </button>
            </>
          ) : (
            <>
              {onToggleShowLeaderboard && (
                <button
                  type="button"
                  class={`btn btn-sm btn-with-icon ${showLeaderboard ? 'btn-primary' : ''}`}
                  aria-pressed={showLeaderboard}
                  title={
                    isTouchUi
                      ? '右上の勢力ランキング・情勢表示を切り替え'
                      : '右上の勢力ランキング・情勢表示を切り替え (L)'
                  }
                  onClick={() => onToggleShowLeaderboard(!showLeaderboard)}
                >
                  <IconTrophy />
                  <span>{hasDiplomacyData ? '情勢' : 'ランキング'}</span>
                </button>
              )}
              {hasDiplomacyData && onToggleShowWarLines && (
                <button
                  type="button"
                  class={`btn btn-sm ${showWarLines ? 'btn-primary' : ''}`}
                  aria-pressed={showWarLines}
                  title={isTouchUi ? 'マップ上の交戦線表示を切り替え' : 'マップ上の交戦線表示を切り替え (W)'}
                  onClick={() => onToggleShowWarLines(!showWarLines)}
                >
                  ⚔ 交戦線
                </button>
              )}
              {onDownload && (
                downloading ? (
                  cancelDownloadButton
                ) : (
                  <button
                    type="button"
                    class="btn btn-sm btn-with-icon"
                    disabled={props.switching || timelapseFrames.length === 0}
                    title="ローカルでも再生できるHTMLファイルとして保存"
                    onClick={onDownload}
                  >
                    <IconDownload />
                    <span>HTML保存</span>
                  </button>
                )
              )}
              <button class="btn btn-exit btn-sm" onClick={onClose}>
                ライブ盤面へ戻る
              </button>
            </>
          )}
          {!isTouchUi && (
          <div class="timelapse-shortcuts-wrap" ref={shortcutsRef}>
            <button
              type="button"
              class={`btn btn-sm timelapse-shortcuts-btn ${shortcutsOpen ? 'btn-primary' : ''}`}
              aria-label="ショートカットキー一覧"
              aria-expanded={shortcutsOpen}
              aria-haspopup="dialog"
              title="ショートカットキー一覧 (?)"
              onClick={() => onToggleShortcuts?.(!shortcutsOpen)}
            >
              <IconHelp />
            </button>
            {shortcutsOpen && (
              <div
                class="timelapse-shortcuts-popover"
                role="dialog"
                aria-label="タイムラプス ショートカットキー一覧"
                onPointerDown={(e) => e.stopPropagation()}
                onWheel={(e) => e.stopPropagation()}
              >
                <div class="timelapse-shortcuts-header">
                  <span class="timelapse-shortcuts-title">ショートカットキー</span>
                  <button
                    type="button"
                    class="timelapse-shortcuts-close"
                    aria-label="ショートカット一覧を閉じる"
                    onClick={() => onToggleShortcuts?.(false)}
                  >
                    ×
                  </button>
                </div>
                <ul class="timelapse-shortcuts-list">
                  {shortcutGuide.map((item) => (
                    <li key={item.label} class="timelapse-shortcuts-row">
                      <span class="timelapse-shortcuts-keys">
                        {item.keys.map((k) => (
                          <kbd key={k} class="tl-kbd">
                            {k}
                          </kbd>
                        ))}
                      </span>
                      <span class="timelapse-shortcuts-desc">{item.label}</span>
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </div>
          )}
            </>
          )}
          <button
            type="button"
            class="btn btn-sm"
            aria-expanded={!collapsed}
            title={collapsed ? '操作パネルを展開します' : '操作パネルを折りたたんでマップを広く表示します'}
            onClick={handleToggleCollapsed}
          >
            {collapsed ? '▲ 操作' : '▼ 畳む'}
          </button>
        </div>
      </div>

      {downloadError && (
        <div role="alert" style={{ width: '100%', color: '#fca5a5', fontSize: '12px', padding: '6px' }}>
          HTML保存　{downloadError}
        </div>
      )}
      {!collapsed && (
        <>
      <div class="timelapse-slider-wrap">
        {eventMarkers.length > 0 && timelapseFrames.length > 1 && (
          <EventMarkers eventMarkers={eventMarkers} frameCount={timelapseFrames.length} />
        )}
        <input
          type="range"
          class="slider"
          min={0}
          max={Math.max(0, timelapseFrames.length - 1)}
          value={timelapseIndex}
          onInput={(e) => onSeekIndex(Number((e.target as HTMLInputElement).value))}
        />
      </div>

      <div class="timelapse-controls">
        {openError && (
          <div
            role="alert"
            style={{
              width: '100%',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: '8px',
              flexWrap: 'wrap',
              fontSize: '12px',
              color: '#fca5a5',
              padding: '6px 8px',
              marginBottom: '6px',
              borderRadius: '6px',
              background: 'rgba(239, 68, 68, 0.16)',
              border: '1px solid rgba(239, 68, 68, 0.35)',
            }}
          >
            <span>{openError.message}</span>
            <span style={{ display: 'inline-flex', gap: '6px' }}>
              {onRetryOpen && (
                <button
                  type="button"
                  class="btn btn-sm btn-gold"
                  onClick={() => onRetryOpen(openError.seasonId)}
                >
                  再試行
                </button>
              )}
              {onDismissOpenError && (
                <button
                  type="button"
                  class="btn btn-sm"
                  onClick={onDismissOpenError}
                >
                  閉じる
                </button>
              )}
            </span>
          </div>
        )}
        <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap' }}>
          <button
            class="btn btn-sm"
            disabled={timelapseIndex <= 0}
            title={
              isTouchUi
                ? '1フレーム前へ'
                : '1フレーム前へ (← / Shift+← で10フレーム / Home で先頭)'
            }
            onClick={onPrev}
          >
            ◀ 前へ
          </button>
          {playPauseButton}
          <button
            class="btn btn-sm"
            disabled={timelapseIndex >= timelapseFrames.length - 1}
            title={
              isTouchUi
                ? '1フレーム次へ'
                : '1フレーム次へ (→ / Shift+→ で10フレーム / End で末尾)'
            }
            onClick={onNext}
          >
            次へ ▶
          </button>
        </div>

        <div style={{ display: 'flex', gap: '4px', alignItems: 'center' }}>
          <span
            style={{ fontSize: '11px', color: 'var(--text-muted)' }}
            title={isTouchUi ? '再生速度を変更' : '速度変更 ([ / ] または < / >)'}
          >
            速度:
          </span>
          {TIMELAPSE_SPEEDS.map((spd) => (
            <button
              key={spd}
              class={`btn btn-sm ${timelapseSpeed === spd ? 'btn-gold' : ''}`}
              title={
                isTouchUi
                  ? `再生速度 ${spd}x`
                  : `再生速度 ${spd}x ([ / ] または < / > で変更)`
              }
              onClick={() => onSelectSpeed(spd)}
            >
              {spd}x
            </button>
          ))}
        </div>
      </div>
        </>
      )}
    </aside>
  );
}
