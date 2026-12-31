import { OverlayMode } from '../protocol';

/** タイムラプス再生倍率の選択肢 */
export const TIMELAPSE_SPEEDS = [1, 2, 4, 8] as const;

/** Shift + 矢印キーによるフレームスキップ幅 */
export const TIMELAPSE_SKIP_STEP = 10;

export type TimelapseKeyAction =
  | { type: 'togglePlay' }
  | { type: 'stepFrame'; delta: number }
  | { type: 'jumpStart' }
  | { type: 'jumpEnd' }
  | { type: 'stepSpeed'; delta: -1 | 1 }
  | { type: 'toggleLeaderboard' }
  | { type: 'toggleFactionNames' }
  | { type: 'toggleBorders' }
  | { type: 'toggleWarLines' }
  | { type: 'toggleShortcuts' }
  | { type: 'closeTimelapse' }
  | { type: 'fitBoard' }
  | { type: 'zoom'; factor: number }
  | { type: 'selectOverlayMode'; mode: OverlayMode };

export function createTimelapseControls(
  frameCount: number,
  index: number,
  playing: boolean,
  loadFailed: boolean,
  setIndex: (value: number | ((prev: number) => number)) => void,
  setPlaying: (value: boolean | ((prev: boolean) => boolean)) => void,
  onRetryFrame: () => void,
  onInvalidatePlayback?: () => void
) {
  const last = Math.max(0, frameCount - 1);
  function onTogglePlay() {
    onInvalidatePlayback?.();
    if (!playing && loadFailed) onRetryFrame();
    if (frameCount <= 1) return;
    // 末尾から別の位置へシーク中なら、読込先から再生を始める。
    if (!playing && !loadFailed && index >= last) setIndex(prev => prev === last ? 0 : prev);
    setPlaying((prev) => !prev);
  }
  function moveTo(target: number) {
    const clamped = Math.max(0, Math.min(last, target));
    if (loadFailed) {
      setIndex((prev) => {
        if (prev === clamped) onRetryFrame();
        return clamped;
      });
    } else {
      setIndex(clamped);
    }
  }
  function onSeekIndex(target: number) {
    onInvalidatePlayback?.();
    setPlaying(false);
    moveTo(target);
  }
  function step(delta: number) {
    onInvalidatePlayback?.();
    setPlaying(false);
    // 前後ボタンの有効判定と同じ基準インデックスから移動先を算出する
    moveTo(index + delta);
  }
  return {
    bar: { onTogglePlay, onSeekIndex, onRetryFrame, onPrev: () => step(-1), onNext: () => step(1) },
    handleKey(action: TimelapseKeyAction) {
      switch (action.type) {
        case 'togglePlay': onTogglePlay(); break;
        case 'stepFrame': step(action.delta); break;
        case 'jumpStart': onSeekIndex(0); break;
        case 'jumpEnd': onSeekIndex(last); break;
        default: return false;
      }
      return true;
    },
  };
}

export type TimelapseControls = ReturnType<typeof createTimelapseControls>;

export interface TimelapseShortcutGuideItem {
  keys: readonly string[];
  label: string;
}

/** タイムラプス画面のショートカット一覧表示用データを返す */
export function getTimelapseShortcutGuide(standaloneMode: boolean): TimelapseShortcutGuideItem[] {
  return [
    { keys: ['Space'], label: '再生 / 一時停止' },
    { keys: ['←', '→'], label: '1フレーム戻る / 進む' },
    { keys: ['Shift+←', 'Shift+→'], label: `${TIMELAPSE_SKIP_STEP}フレーム戻る / 進む` },
    { keys: ['Home', 'End'], label: '先頭 / 末尾へ移動' },
    { keys: ['[', ']'], label: '再生速度ダウン / アップ（< / > も可）' },
    { keys: ['L'], label: 'リーダーボード・情勢表示切替' },
    { keys: ['N'], label: '勢力名表示切替' },
    ...(standaloneMode ? [] : [{ keys: ['Shift+B'], label: '国境色表示切替' }]),
    { keys: ['W'], label: '交戦線表示切替' },
    {
      keys: standaloneMode ? ['1〜3', '6'] : ['1〜4', '6'],
      label: standaloneMode
        ? '表示モード切替（標準 / 勢力色 / 重ね塗り層数 / 同盟）'
        : '表示モード切替（同盟は 6）',
    },
    { keys: ['F', '0'], label: '盤面全体を表示' },
    { keys: ['+', '-'], label: '拡大 / 縮小' },
    { keys: ['?'], label: 'このショートカット一覧を開閉' },
    ...(standaloneMode ? [] : [{ keys: ['T'], label: 'タイムラプス終了' }]),
    {
      keys: ['Esc'],
      label: standaloneMode ? '一覧・設定メニューを閉じる' : '一覧を閉じる / タイムラプス終了',
    },
  ];
}

/** 再生倍率を TIMELAPSE_SPEEDS 内で1段階増減する（範囲外は最小/最大にクランプ） */
export function stepTimelapseSpeed(currentSpeed: number, delta: -1 | 1): number {
  let idx = TIMELAPSE_SPEEDS.indexOf(currentSpeed as (typeof TIMELAPSE_SPEEDS)[number]);
  if (idx < 0) {
    idx = 0;
    for (let i = 1; i < TIMELAPSE_SPEEDS.length; i++) {
      if (Math.abs(TIMELAPSE_SPEEDS[i] - currentSpeed) < Math.abs(TIMELAPSE_SPEEDS[idx] - currentSpeed)) {
        idx = i;
      }
    }
  }
  const nextIdx = Math.max(0, Math.min(TIMELAPSE_SPEEDS.length - 1, idx + delta));
  return TIMELAPSE_SPEEDS[nextIdx];
}

/** タイムラプス再生中のキーボードイベントを共通アクションへ解決する */
export function resolveTimelapseKeyAction(
  e: Pick<KeyboardEvent, 'key' | 'shiftKey' | 'ctrlKey' | 'metaKey' | 'altKey'> & {
    repeat?: boolean;
  },
  options: { standaloneMode: boolean }
): TimelapseKeyAction | null {
  if (e.ctrlKey || e.metaKey || e.altKey) return null;

  if (e.key === ' ') {
    return { type: 'togglePlay' };
  }
  if (e.key === 'ArrowLeft') {
    return { type: 'stepFrame', delta: e.shiftKey ? -TIMELAPSE_SKIP_STEP : -1 };
  }
  if (e.key === 'ArrowRight') {
    return { type: 'stepFrame', delta: e.shiftKey ? TIMELAPSE_SKIP_STEP : 1 };
  }
  if (e.key === 'Home') {
    return { type: 'jumpStart' };
  }
  if (e.key === 'End') {
    return { type: 'jumpEnd' };
  }
  if (e.key === '[' || e.key === '<') {
    return { type: 'stepSpeed', delta: -1 };
  }
  if (e.key === ']' || e.key === '>') {
    return { type: 'stepSpeed', delta: 1 };
  }
  if (e.key === '?') {
    return { type: 'toggleShortcuts' };
  }

  const lower = e.key.toLowerCase();
  if (lower === 'l') {
    return { type: 'toggleLeaderboard' };
  }
  if (lower === 'n') {
    return { type: 'toggleFactionNames' };
  }
  if (!options.standaloneMode && e.shiftKey && lower === 'b' && !e.repeat) {
    return { type: 'toggleBorders' };
  }
  if (lower === 'w') {
    return { type: 'toggleWarLines' };
  }
  if (!options.standaloneMode && !e.shiftKey && lower === 't') {
    return { type: 'closeTimelapse' };
  }
  if (lower === 'f' || (!e.shiftKey && e.key === '0')) {
    return { type: 'fitBoard' };
  }
  if (e.key === '+' || e.key === '=' || e.key === ';') {
    return { type: 'zoom', factor: 1.25 };
  }
  if (e.key === '-') {
    return { type: 'zoom', factor: 1 / 1.25 };
  }
  if (e.key >= '1' && e.key <= '4') {
    const mode = (Number(e.key) - 1) as OverlayMode;
    if (options.standaloneMode && mode > 2) return null;
    return { type: 'selectOverlayMode', mode };
  }
  if (e.key === '6') {
    return { type: 'selectOverlayMode', mode: 4 };
  }

  return null;
}

/** 指定位置より後ろにある次の全量フレーム (encoding === 0) のインデックスを返す（なければ null） */
export function findNextKeyframeIndex(
  frames: readonly { encoding?: number }[],
  fromIndex: number
): number | null {
  for (let i = Math.max(0, fromIndex + 1); i < frames.length; i++) {
    if (frames[i]?.encoding === 0) {
      return i;
    }
  }
  return null;
}

/** 再生倍率に応じたタイムラプスコマ送り間隔 (ms) を返す */
export function getTimelapseIntervalMs(speed: number): number {
  const safeSpeed = Number.isFinite(speed) && speed > 0 ? speed : 1;
  return 900 / Math.min(safeSpeed, 8);
}
