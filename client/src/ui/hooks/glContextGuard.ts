import { AddToastFn } from './useNotificationController';

export type GlContextStatus = 'ok' | 'lost' | 'failed';

/** WebGL コンテキスト喪失・復元失敗により新規の盤面変更を止めるべきか判定する */
export function isGlContextBlocked(status: GlContextStatus | undefined): boolean {
  return status === 'lost' || status === 'failed';
}

/** 描画喪失・復元失敗時の案内メッセージを返す（正常時は null） */
export function getGlContextBlockedMessage(status: GlContextStatus | undefined): string | null {
  if (status === 'lost') {
    return 'マップの描画が一時的に中断されているため操作できません。自動復旧をお待ちください';
  }
  if (status === 'failed') {
    return 'マップの描画を復元できなかったため操作できません。ページを再読み込みしてください';
  }
  return null;
}

/**
 * 盤面変更アクションの共通ガード。
 * 描画喪失・復元失敗中であれば必要に応じてトースト案内を出し true（ブロック）を返す。
 */
export function guardGlContextAction(
  status: GlContextStatus | undefined,
  addToast?: AddToastFn
): boolean {
  const message = getGlContextBlockedMessage(status);
  if (!message) return false;
  addToast?.(message, 'error');
  return true;
}
