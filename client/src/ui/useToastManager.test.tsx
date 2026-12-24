import { options, render } from 'preact';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { setToastDisabled } from '../shared/toast';
import { playNoticeSound } from '../shared/sound';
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
    setToastDisabled(false);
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

    api.addToast('開戦', 'war');
    api.addToast('失敗', 'error');
    for (let i = 0; i < 10; i++) api.addToast(String(i));
    api.addToast('Tick', 'success', { periodic: true });
    api.addToast('自動塗り', 'success', { periodic: true });
    expect(api.toasts.map((t) => t.text)).toEqual(['開戦', '失敗', '8', '9', '自動塗り']);
    expect(api.toasts[4].periodicCount).toBe(2);
    for (let i = 0; i < 3; i++) api.addToast('重要', 'error');
    api.addToast('通常');
    expect(api.toasts.every((t) => t.kind === 'war' || t.kind === 'error')).toBe(true);
    expect(vi.getTimerCount()).toBe(5);
    vi.advanceTimersByTime(7000);
    expect(api.toasts).toEqual([]);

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

  it('トースト通知オフ時は既存トーストを消し新規表示を抑止するが効果音は鳴らす', () => {
    vi.mocked(playNoticeSound).mockClear();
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

    api.addToast('表示中', 'info', { sound: false });
    expect(api.toasts).toHaveLength(1);
    expect(vi.getTimerCount()).toBe(1);

    setToastDisabled(true);
    expect(api.toasts).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);

    api.addToast('抑止される', 'success');
    expect(api.toasts).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
    expect(playNoticeSound).toHaveBeenCalledOnce();

    setToastDisabled(false);
    api.addToast('再開後', 'info', { sound: false });
    expect(api.toasts.map((t) => t.text)).toEqual(['再開後']);

    render(null, host);
  });
});
