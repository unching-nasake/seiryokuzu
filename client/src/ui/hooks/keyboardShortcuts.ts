import { OverlayMode } from '../../shared/protocol';
import { AppModal } from './useGameSessionActions';

export type ShortcutModalKind =
  | 'faction'
  | 'diplomacy'
  | 'ranking'
  | 'logs'
  | 'notifications'
  | 'autopaint'
  | 'help'
  | 'online';

export type MapDisplayOptionKey =
  | 'borders'
  | 'factionNames'
  | 'grid'
  | 'coreMarker'
  | 'minimap'
  | 'soundMuted';

export type LiveKeyAction =
  | { type: 'toggleModal'; modal: ShortcutModalKind }
  | { type: 'toggleMapOption'; option: MapDisplayOptionKey }
  | { type: 'toggleTimelapse' }
  | { type: 'selectOverlayMode'; mode: OverlayMode }
  | { type: 'toggleMultiSelect' }
  | { type: 'toggleActionMode' }
  | { type: 'toggleEyedropper' }
  | { type: 'toggleConfirmTapMode' }
  | { type: 'togglePaintPalette' }
  | { type: 'executeSelectedCell' }
  | { type: 'clearMultiSelect' }
  | { type: 'removeSkippedMultiSelect' }
  | { type: 'executeMultiSelect' }
  | { type: 'clearCessionSelection' }
  | { type: 'focusMyFaction' }
  | { type: 'fitBoard' }
  | { type: 'pan'; dx: number; dy: number }
  | { type: 'zoom'; factor: number };

export interface LiveKeyContext {
  modal: AppModal;
  hasConfirmDialog: boolean;
  isAutoPaintEdit: boolean;
  isCessionEdit: boolean;
  isCessionPreview: boolean;
  isAbandonEdit?: boolean;
  isAbandonPreview?: boolean;
  isAbandonBusy?: boolean;
  isMultiSelectActive: boolean;
  isMultiSelectRunning: boolean;
  isFactionSpawnPick: boolean;
  hasSelectedCell: boolean;
  confirmTapMode: boolean;
}

export const LIVE_PAN_STEP_PX = 56;
export const LIVE_FAST_PAN_STEP_PX = 224;

/** ライブ時の表示モード切替キー (1〜8) と内部 OverlayMode の対応 */
const OVERLAY_MODE_BY_KEY: Record<string, OverlayMode> = {
  '1': 0, // 標準
  '2': 1, // 勢力色
  '3': 2, // 重ね塗り層数
  '4': 7, // 開発度
  '5': 3, // 中核/同化
  '6': 4, // 同盟
  '7': 6, // 保護国
  '8': 5, // 外交
};

type KeyEventLike = Pick<KeyboardEvent, 'key' | 'shiftKey' | 'ctrlKey' | 'metaKey' | 'altKey'> & {
  repeat?: boolean;
};

/** キーイベントに対応するモーダル種別を解決する */
export function resolveModalShortcutKey(e: KeyEventLike): ShortcutModalKind | null {
  if (e.ctrlKey || e.metaKey || e.altKey) return null;
  if (e.key === '?') return 'help';

  const lower = e.key.toLowerCase();
  if (e.shiftKey) {
    if (lower === 'n') return 'notifications';
    return null;
  }

  switch (lower) {
    case 'e':
      return 'faction';
    case 'd':
      return 'diplomacy';
    case 'r':
      return 'ranking';
    case 'l':
      return 'logs';
    case 'a':
      return 'autopaint';
    case 'o':
      return 'online';
    default:
      return null;
  }
}

/** ライブ盤面・モーダル表示中のキーボードイベントをアクションへ解決する純粋関数 */
export function resolveLiveKeyAction(
  e: KeyEventLike,
  ctx: LiveKeyContext
): LiveKeyAction | null {
  if (e.ctrlKey || e.metaKey || e.altKey) return null;
  if (ctx.hasConfirmDialog || ctx.isAbandonPreview || ctx.isAbandonBusy) return null;

  // モーダル表示中は同じモーダルのショートカットキーのみトグル閉鎖として許可する
  if (ctx.modal !== null) {
    const targetModal = resolveModalShortcutKey(e);
    if (targetModal && targetModal === ctx.modal) {
      return { type: 'toggleModal', modal: targetModal };
    }
    return null;
  }

  const isEditing =
    ctx.isAutoPaintEdit ||
    ctx.isCessionEdit ||
    ctx.isCessionPreview ||
    Boolean(ctx.isAbandonEdit) ||
    ctx.isMultiSelectActive ||
    ctx.isMultiSelectRunning ||
    ctx.isFactionSpawnPick;

  const lower = e.key.toLowerCase();

  // マップ表示オプション・効果音トグル（編集中も視認性調整に使えるよう許可。K は複数選択・割譲編集の塊選択を優先）
  if (!e.shiftKey) {
    if (lower === 'n') return { type: 'toggleMapOption', option: 'factionNames' };
    if (lower === 'g') return { type: 'toggleMapOption', option: 'grid' };
    if (lower === 'k' && !ctx.isCessionEdit && !ctx.isMultiSelectActive) {
      return { type: 'toggleMapOption', option: 'coreMarker' };
    }
  } else {
    if (lower === 'b' && !e.repeat) return { type: 'toggleMapOption', option: 'borders' };
    if (lower === 'm') return { type: 'toggleMapOption', option: 'minimap' };
    if (lower === 's') return { type: 'toggleMapOption', option: 'soundMuted' };
  }

  // モーダル起動・タイムラプス切替（各種編集中は誤遷移を防ぐため無効）
  if (!isEditing) {
    const modalTarget = resolveModalShortcutKey(e);
    if (modalTarget) {
      return { type: 'toggleModal', modal: modalTarget };
    }
    if (!e.shiftKey && lower === 't') {
      return { type: 'toggleTimelapse' };
    }
  }

  // 表示モード切替 (1〜8)
  if (!e.shiftKey && Object.prototype.hasOwnProperty.call(OVERLAY_MODE_BY_KEY, e.key)) {
    return { type: 'selectOverlayMode', mode: OVERLAY_MODE_BY_KEY[e.key] };
  }

  const canUsePaintTools =
    !ctx.isAutoPaintEdit &&
    !ctx.isCessionEdit &&
    !ctx.isCessionPreview &&
    !ctx.isAbandonEdit &&
    !ctx.isMultiSelectRunning;

  if (!e.shiftKey && lower === 'b' && !e.repeat && canUsePaintTools) {
    return { type: 'toggleMultiSelect' };
  }
  if (!e.shiftKey && lower === 'm' && canUsePaintTools) {
    return { type: 'toggleActionMode' };
  }
  if (!e.shiftKey && lower === 'i' && canUsePaintTools) {
    return { type: 'toggleEyedropper' };
  }
  if (!e.shiftKey && lower === 'c' && canUsePaintTools && !ctx.isMultiSelectActive) {
    return { type: 'toggleConfirmTapMode' };
  }
  if (!e.shiftKey && lower === 'p' && canUsePaintTools && !ctx.isFactionSpawnPick) {
    return { type: 'togglePaintPalette' };
  }
  if (!e.shiftKey && ctx.isMultiSelectActive && !ctx.isMultiSelectRunning) {
    if (e.key === 'Delete' || e.key === 'Backspace') {
      return { type: 'clearMultiSelect' };
    }
    if (lower === 'x') {
      return { type: 'removeSkippedMultiSelect' };
    }
    if (e.key === 'Enter' && !e.repeat) {
      return { type: 'executeMultiSelect' };
    }
  }
  if (!e.shiftKey && ctx.isCessionEdit && (e.key === 'Delete' || e.key === 'Backspace')) {
    return { type: 'clearCessionSelection' };
  }
  if (
    !e.shiftKey &&
    e.key === 'Enter' &&
    !e.repeat &&
    !isEditing &&
    ctx.confirmTapMode &&
    ctx.hasSelectedCell
  ) {
    return { type: 'executeSelectedCell' };
  }

  // カメラ操作
  if (!e.shiftKey && lower === 'h') {
    return { type: 'focusMyFaction' };
  }
  if (!e.shiftKey && (lower === 'f' || e.key === '0')) {
    return { type: 'fitBoard' };
  }

  const panStep = e.shiftKey ? LIVE_FAST_PAN_STEP_PX : LIVE_PAN_STEP_PX;
  if (e.key === 'ArrowLeft') return { type: 'pan', dx: panStep, dy: 0 };
  if (e.key === 'ArrowRight') return { type: 'pan', dx: -panStep, dy: 0 };
  if (e.key === 'ArrowUp') return { type: 'pan', dx: 0, dy: panStep };
  if (e.key === 'ArrowDown') return { type: 'pan', dx: 0, dy: -panStep };

  if (e.key === '+' || e.key === '=' || e.key === ';') {
    return { type: 'zoom', factor: 1.25 };
  }
  if (e.key === '-') {
    return { type: 'zoom', factor: 1 / 1.25 };
  }

  return null;
}
