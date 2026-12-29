import {
  ActionMode,
  DEFAULT_PAINT_BURST,
  DEFAULT_PAINT_MAX_PER_SEC,
  DEFAULT_RECOLOR_BURST,
  DEFAULT_RECOLOR_MAX_PER_SEC,
} from '../protocol';

export interface BatchDelayOptions {
  strictRecolor?: boolean;
  globalRecolorSlowdown?: boolean;
  paintMaxPerSec?: number;
  paintBurst?: number;
  recolorMaxPerSec?: number;
  recolorBurst?: number;
}

function normalizeRateLimitParam(value: number | undefined, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 1) {
    return fallback;
  }
  return Math.floor(value);
}

/** サーバー側レートリミットに適合するステップ間待機時間 (ms) を返す */
export function computeBatchStepDelayMs(
  mode: ActionMode,
  stepIndex: number,
  opts?: BatchDelayOptions
): number {
  const refill =
    mode === 1
      ? normalizeRateLimitParam(opts?.recolorMaxPerSec, DEFAULT_RECOLOR_MAX_PER_SEC)
      : normalizeRateLimitParam(opts?.paintMaxPerSec, DEFAULT_PAINT_MAX_PER_SEC);

  // 秒間補充レートに対して 15% の安全余裕を持たせる（例: 20 req/sec -> 58ms, 10 req/sec -> 115ms）
  const steadyDelayMs = Math.ceil((1000 / refill) * 1.15);

  if (mode === 1) {
    if (opts?.strictRecolor) {
      // 5分間強化モード (1 req/sec, burst 2) に安全余裕を持たせて適合させる（通常設定がさらに遅い場合はそちらを維持）
      return Math.max(1050, steadyDelayMs);
    }
    if (opts?.globalRecolorSlowdown) {
      // サーバー全体上限の混雑中は一時的に送信間隔を広げて衝突・失敗を抑える（通常設定より速めない）
      return Math.max(550, steadyDelayMs);
    }
  }

  // 序盤はバースト容量の 75% ステップ分まで短縮間隔で送信し、枯渇前に安定ペースへ落とす
  const burstSteps = batchBurstSteps(mode, opts);
  if (stepIndex < burstSteps) {
    return Math.min(steadyDelayMs, 60, Math.max(20, Math.floor(steadyDelayMs * 0.55)));
  }
  return steadyDelayMs;
}

function batchBurstSteps(mode: ActionMode, opts?: BatchDelayOptions): number {
  const burst = mode === 1
    ? normalizeRateLimitParam(opts?.recolorBurst, DEFAULT_RECOLOR_BURST)
    : normalizeRateLimitParam(opts?.paintBurst, DEFAULT_PAINT_BURST);
  return Math.floor(burst * 0.75);
}

/** 一括実行の概算所要時間 (秒、切り上げ) を算出する */
export function estimateBatchDurationSec(
  mode: ActionMode,
  count: number,
  opts?: BatchDelayOptions
): number {
  if (count <= 1) return 0;
  const intervals = Math.ceil(count - 1);
  const fast = Math.min(intervals, batchBurstSteps(mode, opts));
  const totalMs = fast * computeBatchStepDelayMs(mode, 0, opts)
    + (intervals - fast) * computeBatchStepDelayMs(mode, fast, opts);
  return Math.ceil(totalMs / 1000);
}

/** サーバーからの色変更グローバル上限（全体混雑）メッセージか判定する */
export function isGlobalRecolorRateLimitMessage(msg: string): boolean {
  return msg.includes('集中しているため');
}

/** サーバーからのレートリミット系エラーメッセージか判定する */
export function isRateLimitErrorMessage(msg: string): boolean {
  return (
    msg.includes('リクエスト制限') ||
    msg.includes('速すぎます') ||
    isGlobalRecolorRateLimitMessage(msg)
  );
}

/** サーバーからの色変更5分間レート強化メッセージか判定する */
export function isStrictRecolorRateLimitMessage(msg: string): boolean {
  return msg.includes('制限を強化');
}

export interface RateLimitBackoffOptions {
  strictRecolor?: boolean;
  globalCongested?: boolean;
  /** テスト用にジッター用乱数 [0, 1) を注入可能にする */
  jitterRand?: number;
}

/** レートリミット応答時のリトライ待機時間 (ms) を返す（retryAttempt は 1 始まり） */
export function computeRateLimitBackoffMs(
  mode: ActionMode,
  retryAttempt: number,
  opts?: RateLimitBackoffOptions
): number {
  if (mode === 1 && opts?.strictRecolor) {
    return 1150;
  }
  if (mode === 1 && opts?.globalCongested) {
    const base = retryAttempt <= 1 ? 550 : 1050;
    const r = opts.jitterRand ?? Math.random();
    const clamped = Number.isFinite(r) ? Math.min(0.999999, Math.max(0, r)) : 0;
    return base + Math.floor(clamped * 150);
  }
  return 350;
}

/** サーバーからの AP 不足エラーメッセージか判定する */
export function isApShortageErrorMessage(msg: string): boolean {
  return msg.includes('APが不足');
}

/** 旧サーバーによる一括操作バイナリ形式の非対応エラーか判定する */
export function isUnsupportedBatchProtocolErrorMessage(msg: string): boolean {
  return msg.includes('不正なバイナリ形式');
}

/** バッチを即時中断すべき致命的エラーメッセージか判定する */
export function isFatalBatchErrorMessage(msg: string): boolean {
  return (
    msg.includes('対象勢力が変わりました。再確認してください') ||
    msg.includes('所属勢力が変わりました') ||
    msg.includes('開戦確認にはページを再読み込みしてください') ||
    msg.includes('準備フェーズ') ||
    msg.includes('凍結') ||
    msg.includes('ログインが必要') ||
    msg.includes('セッション') ||
    msg.includes('停止処理中') ||
    msg.includes('所属勢力が見つかりません') ||
    msg.includes('設立または勢力へ参加') ||
    msg.includes('色変更権限がありません') ||
    msg.includes('ユーザー情報が見つかりません')
  );
}
