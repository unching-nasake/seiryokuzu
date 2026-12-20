import { describe, expect, it } from 'vitest';
import {
  getDragStartThresholdPx,
  INERTIA_MAX_FRAME_GAP_MS,
  INERTIA_MAX_SPEED,
  MOUSE_DRAG_THRESHOLD_PX,
  shouldStartPanInertia,
  stepPanInertia,
  TOUCH_DRAG_THRESHOLD_PX,
  updatePanVelocity,
} from './panInertia';

describe('panInertia', () => {
  it('タッチ・ペン操作時はマウスより広いパン開始閾値を返す', () => {
    expect(getDragStartThresholdPx('mouse')).toBe(MOUSE_DRAG_THRESHOLD_PX);
    expect(getDragStartThresholdPx('touch')).toBe(TOUCH_DRAG_THRESHOLD_PX);
    expect(getDragStartThresholdPx('pen')).toBe(TOUCH_DRAG_THRESHOLD_PX);
    expect(TOUCH_DRAG_THRESHOLD_PX).toBeGreaterThan(MOUSE_DRAG_THRESHOLD_PX);
  });

  it('updatePanVelocity は移動サンプルを平滑化し最大速度でクランプする', () => {
    const v1 = updatePanVelocity(0, 0, 16, 0, 16); // inst = 1.0 px/ms
    expect(v1.vx).toBeCloseTo(0.45, 5);
    expect(v1.vy).toBe(0);

    const vClamped = updatePanVelocity(0, 0, 500, 0, 4);
    expect(Math.hypot(vClamped.vx, vClamped.vy)).toBeLessThanOrEqual(INERTIA_MAX_SPEED + 1e-6);
  });

  it('shouldStartPanInertia は直近移動かつ十分高速な場合のみ true を返す', () => {
    expect(shouldStartPanInertia(0.5, 0, 20)).toBe(true);
    expect(shouldStartPanInertia(0.05, 0.05, 20)).toBe(false);
    expect(shouldStartPanInertia(0.8, 0, 120)).toBe(false);
  });

  it('stepPanInertia はフレームごとに減衰して有限ステップで終了する', () => {
    let vx = 1.2;
    let vy = -0.6;
    let totalDx = 0;
    let totalDy = 0;
    let steps = 0;
    let done = false;
    while (!done && steps < 200) {
      const res = stepPanInertia(vx, vy, 16);
      totalDx += res.dx;
      totalDy += res.dy;
      vx = res.vx;
      vy = res.vy;
      done = res.done;
      steps++;
    }
    expect(done).toBe(true);
    expect(steps).toBeGreaterThan(5);
    expect(steps).toBeLessThan(80);
    expect(totalDx).toBeGreaterThan(100);
    expect(totalDy).toBeLessThan(-50);
  });

  it('stepPanInertia は長いフレーム中断時に移動せず即座に終了する', () => {
    expect(stepPanInertia(1.5, -1.0, INERTIA_MAX_FRAME_GAP_MS + 1)).toEqual({
      dx: 0,
      dy: 0,
      vx: 0,
      vy: 0,
      done: true,
    });
    expect(stepPanInertia(1.5, -1.0, 5000)).toEqual({
      dx: 0,
      dy: 0,
      vx: 0,
      vy: 0,
      done: true,
    });
    expect(stepPanInertia(1.5, -1.0, Number.NaN)).toEqual({
      dx: 0,
      dy: 0,
      vx: 0,
      vy: 0,
      done: true,
    });
  });
});
