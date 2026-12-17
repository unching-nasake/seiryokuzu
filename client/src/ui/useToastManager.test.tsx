import { options, render } from 'preact';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useToastManager } from './useToastManager';

vi.mock('../shared/sound', () => ({
  playErrorSound: vi.fn(),
  playNoticeSound: vi.fn(),
}));

describe('useToastManager', () => {
  const origRaf = options.requestAnimationFrame;
  const origDebounce = options.debounceRendering;

  beforeEach(() => {
    vi.useFakeTimers();
    options.requestAnimationFrame = (cb) => cb();
    options.debounceRendering = (cb) => cb();
    vi.stubGlobal('window', {
      setTimeout: globalThis.setTimeout.bind(globalThis),
      clearTimeout: globalThis.clearTimeout.bind(globalThis),
    });
    vi.stubGlobal('document', { hidden: false });
  });

  afterEach(() => {
    options.requestAnimationFrame = origRaf;
    options.debounceRendering = origDebounce;
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('5件上限追い出し・ホバー一時停止/再開・タブ非表示停止/復帰・アンマウント解除を正しく処理する', () => {
    let api!: ReturnType<typeof useToastManager>;
    function Harness() {
      api = useToastManager();
      return null;
    }
    const host = {
      nodeType: 1,
      childNodes: [] as unknown[],
      firstChild: null,
      getAttributeNames: () => [] as string[],
      insertBefore() {},
      appendChild() {},
      removeChild() {},
    } as unknown as Element;

    render(<Harness />, host);

    // 6件追加 → 最新5件のみ保持される
    for (let i = 1; i <= 6; i++) {
      api.addToast(`msg-${i}`, 'info', { sound: false });
    }
    expect(api.toasts.map((t) => t.text)).toEqual(['msg-2', 'msg-3', 'msg-4', 'msg-5', 'msg-6']);

    // 先頭トースト (msg-2) を hover で一時停止
    const targetId = api.toasts[0].id;
    vi.advanceTimersByTime(2000);
    api.pauseToastTimer(targetId, 'hover');

    // 残り 3000ms + 余裕を進めても hover 中の msg-2 は消えない（他は消える）
    vi.advanceTimersByTime(4000);
    expect(api.toasts.map((t) => t.text)).toEqual(['msg-2']);

    // hover 解除後に残り時間で消える
    api.resumeToastTimer(targetId, 'hover');
    vi.advanceTimersByTime(3500);
    expect(api.toasts).toEqual([]);

    // タブ非表示時はタイマーが停止し、復帰後に消える
    api.addToast('hidden-test', 'info', { sound: false });
    expect(api.toasts.length).toBe(1);
    api.pauseAllToastTimersForHidden();
    vi.advanceTimersByTime(10000);
    expect(api.toasts.length).toBe(1);

    api.resumeAllToastTimersFromHidden();
    vi.advanceTimersByTime(6000);
    expect(api.toasts.length).toBe(0);

    // アンマウント時に残存タイマーがクリーンアップされる
    api.addToast('unmount-test', 'info', { sound: false });
    expect(vi.getTimerCount()).toBeGreaterThan(0);
    render(null, host);
    expect(vi.getTimerCount()).toBe(0);
  });
});
