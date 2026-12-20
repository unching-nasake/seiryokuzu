/** マウス操作時のパン開始移動量閾値（CSS px） */
export const MOUSE_DRAG_THRESHOLD_PX = 6;
/** タッチ・ペン操作時のパン開始移動量閾値（CSS px） */
export const TOUCH_DRAG_THRESHOLD_PX = 9;

/** 慣性スクロールを開始する最小速度（px/ms） */
const INERTIA_MIN_START_SPEED = 0.2;
/** 慣性スクロールを停止する下限速度（px/ms） */
const INERTIA_STOP_SPEED = 0.04;
/** 慣性スクロールの最大初速クランプ（px/ms） */
export const INERTIA_MAX_SPEED = 3.5;
/** 最終移動から指を離すまでの許容遅延（ms） */
const INERTIA_MAX_IDLE_MS = 80;
/** 慣性減衰の時定数（ms） */
const INERTIA_DECAY_TAU_MS = 140;

/** ポインタ種別に応じたパン開始閾値（CSS px）を返す */
export function getDragStartThresholdPx(pointerType: string): number {
  return pointerType === 'touch' || pointerType === 'pen'
    ? TOUCH_DRAG_THRESHOLD_PX
    : MOUSE_DRAG_THRESHOLD_PX;
}

/** パン移動サンプルから指数平滑した速度（px/ms）を更新する */
export function updatePanVelocity(
  prevVx: number,
  prevVy: number,
  dx: number,
  dy: number,
  dtMs: number
): { vx: number; vy: number } {
  if (!Number.isFinite(dtMs) || dtMs <= 0) {
    return { vx: prevVx, vy: prevVy };
  }
  const clampedDt = Math.max(4, Math.min(120, dtMs));
  const instVx = dx / clampedDt;
  const instVy = dy / clampedDt;
  const alpha = 0.45;
  let vx = prevVx * (1 - alpha) + instVx * alpha;
  let vy = prevVy * (1 - alpha) + instVy * alpha;
  const speed = Math.hypot(vx, vy);
  if (speed > INERTIA_MAX_SPEED) {
    const scale = INERTIA_MAX_SPEED / speed;
    vx *= scale;
    vy *= scale;
  }
  return { vx, vy };
}

/** 指を離した時点で慣性スクロールを開始すべきか判定する */
export function shouldStartPanInertia(vx: number, vy: number, idleMs: number): boolean {
  if (!Number.isFinite(idleMs) || idleMs < 0 || idleMs > INERTIA_MAX_IDLE_MS) {
    return false;
  }
  return Math.hypot(vx, vy) >= INERTIA_MIN_START_SPEED;
}

/** これ以上のフレーム間隔が空いたらタブ非表示等による中断とみなし慣性を破棄する (ms) */
export const INERTIA_MAX_FRAME_GAP_MS = 250;

/** 慣性スクロールの1フレーム分の変位と減衰後速度を計算する */
export function stepPanInertia(
  vx: number,
  vy: number,
  dtMs: number
): { dx: number; dy: number; vx: number; vy: number; done: boolean } {
  if (!Number.isFinite(dtMs) || dtMs > INERTIA_MAX_FRAME_GAP_MS) {
    return { dx: 0, dy: 0, vx: 0, vy: 0, done: true };
  }
  const safeDt = Math.max(0, Math.min(64, dtMs));
  if (safeDt <= 0) {
    return { dx: 0, dy: 0, vx, vy, done: Math.hypot(vx, vy) < INERTIA_STOP_SPEED };
  }
  const decay = Math.exp(-safeDt / INERTIA_DECAY_TAU_MS);
  const nextVx = vx * decay;
  const nextVy = vy * decay;
  // 区間平均速度（指数減衰の解析積分: v0 * tau * (1 - decay)）
  const integral = INERTIA_DECAY_TAU_MS * (1 - decay);
  const dx = vx * integral;
  const dy = vy * integral;
  const done = Math.hypot(nextVx, nextVy) < INERTIA_STOP_SPEED;
  return {
    dx,
    dy,
    vx: done ? 0 : nextVx,
    vy: done ? 0 : nextVy,
    done,
  };
}
