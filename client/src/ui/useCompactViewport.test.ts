import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  computeIsTouchUi,
  detectCompactViewport,
  detectMobileTouchUa,
  TouchUiSignals,
} from './useCompactViewport';

function makeSignals(overrides: Partial<TouchUiSignals> = {}): TouchUiSignals {
  return {
    isCompactViewport: false,
    isCoarsePointer: false,
    isNoHover: false,
    isMobileTouchUa: false,
    lastPointerType: null,
    ...overrides,
  };
}

describe('useCompactViewport utilities', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('computeIsTouchUi はスマホ縦・横・ホバー不可・モバイルUAをタッチUIとして判定する', () => {
    // スマホ縦画面
    expect(computeIsTouchUi(makeSignals({ isCompactViewport: true }))).toBe(true);
    // スマホ横画面 (幅 > 768, pointer: coarse)
    expect(computeIsTouchUi(makeSignals({ isCoarsePointer: true }))).toBe(true);
    // スタイラス対応スマホ横画面 / PCサイト表示 (hover: none またはモバイルUA)
    expect(computeIsTouchUi(makeSignals({ isNoHover: true }))).toBe(true);
    expect(computeIsTouchUi(makeSignals({ isMobileTouchUa: true }))).toBe(true);
    // 通常 PC
    expect(computeIsTouchUi(makeSignals({ lastPointerType: 'mouse' }))).toBe(false);
    expect(computeIsTouchUi(makeSignals())).toBe(false);
  });

  it('computeIsTouchUi はタッチ対応ノートPCでは直近の操作種別に応じて切り替わり、モバイル端末ではmouseでもtrueを維持する', () => {
    // タッチ対応ノート PC: タッチ時は true、マウス操作に戻すと false
    expect(computeIsTouchUi(makeSignals({ lastPointerType: 'touch' }))).toBe(true);
    expect(computeIsTouchUi(makeSignals({ lastPointerType: 'mouse' }))).toBe(false);
    // モバイル端末 UA ではマウスイベントが来てもタッチUIを維持する
    expect(
      computeIsTouchUi(makeSignals({ isMobileTouchUa: true, lastPointerType: 'mouse' }))
    ).toBe(true);
  });

  it('detectMobileTouchUa はモバイルUA・iPadOSデスクトップモード・WindowsタッチPCを正しく判別する', () => {
    // Android スマホ（横画面やPC版サイト表示でも UA + タッチ点で true）
    vi.stubGlobal('window', {});
    vi.stubGlobal('navigator', {
      userAgent: 'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Mobile Safari/537.36',
      maxTouchPoints: 5,
    });
    expect(detectMobileTouchUa()).toBe(true);

    // iPhone
    vi.stubGlobal('navigator', {
      userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) Mobile/15E148',
      maxTouchPoints: 5,
    });
    expect(detectMobileTouchUa()).toBe(true);

    // iPadOS デスクトップ用Webサイト表示 (Macintosh UA + 複数タッチ点)
    vi.stubGlobal('navigator', {
      userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15',
      maxTouchPoints: 5,
    });
    expect(detectMobileTouchUa()).toBe(true);

    // タッチ対応 Windows ノート PC (Macintosh ではなくモバイル UA でもないため false)
    vi.stubGlobal('navigator', {
      userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
      maxTouchPoints: 10,
    });
    expect(detectMobileTouchUa()).toBe(false);

    // モバイル UA でもタッチ点も ontouchstart も無い場合は false
    vi.stubGlobal('navigator', {
      userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)',
      maxTouchPoints: 0,
    });
    expect(detectMobileTouchUa()).toBe(false);
  });

  it('detectCompactViewport は matchMedia または innerWidth で幅768px以下を判定する', () => {
    vi.stubGlobal('window', {
      matchMedia: (q: string) => ({ matches: q === '(max-width: 768px)' }),
    });
    expect(detectCompactViewport()).toBe(true);

    vi.stubGlobal('window', { innerWidth: 768 });
    expect(detectCompactViewport()).toBe(true);

    vi.stubGlobal('window', { innerWidth: 900 });
    expect(detectCompactViewport()).toBe(false);
  });
});
