import { afterEach, describe, expect, it, vi } from 'vitest';
import type { TurnstileApi } from './turnstile';

interface FakeScript {
  src: string;
  async: boolean;
  defer: boolean;
  crossOrigin: string;
  parentNode: FakeHead | null;
  listeners: Map<string, Set<() => void>>;
  addEventListener: (type: string, cb: () => void) => void;
  removeEventListener: (type: string, cb: () => void) => void;
  dispatch: (type: 'load' | 'error') => void;
}

interface FakeHead {
  scripts: FakeScript[];
  appendChild: (node: FakeScript) => FakeScript;
  removeChild: (node: FakeScript) => FakeScript;
}

function setupFakeDom() {
  const head: FakeHead = {
    scripts: [],
    appendChild(node: FakeScript) {
      node.parentNode = head;
      head.scripts.push(node);
      return node;
    },
    removeChild(node: FakeScript) {
      const idx = head.scripts.indexOf(node);
      if (idx >= 0) {
        head.scripts.splice(idx, 1);
      }
      node.parentNode = null;
      return node;
    },
  };

  const fakeWindow: { turnstile?: TurnstileApi } = {};
  const fakeDocument = {
    head,
    querySelector(selector: string) {
      const m = /^script\[src="(.+)"\]$/.exec(selector);
      if (!m) return null;
      return head.scripts.find((s) => s.src === m[1]) ?? null;
    },
    createElement(tag: string): FakeScript {
      if (tag !== 'script') {
        throw new Error(`unexpected tag: ${tag}`);
      }
      const listeners = new Map<string, Set<() => void>>();
      return {
        src: '',
        async: false,
        defer: false,
        crossOrigin: '',
        parentNode: null,
        listeners,
        addEventListener(type: string, cb: () => void) {
          let set = listeners.get(type);
          if (!set) {
            set = new Set();
            listeners.set(type, set);
          }
          set.add(cb);
        },
        removeEventListener(type: string, cb: () => void) {
          listeners.get(type)?.delete(cb);
        },
        dispatch(type: 'load' | 'error') {
          for (const cb of [...(listeners.get(type) ?? [])]) {
            cb();
          }
        },
      };
    },
  };

  vi.stubGlobal('window', fakeWindow);
  vi.stubGlobal('document', fakeDocument);
  return { head, fakeWindow, fakeDocument };
}

function makeFakeApi(): TurnstileApi {
  return {
    render: vi.fn(() => 'widget-1'),
    reset: vi.fn(),
    remove: vi.fn(),
  };
}

describe('loadTurnstileApi', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  it('無応答ならタイムアウトし、旧スクリプトの遅延イベントが再試行に影響しない', async () => {
    vi.useFakeTimers();
    const { head, fakeWindow } = setupFakeDom();
    const { loadTurnstileApi } = await import('./turnstile');
    const first = loadTurnstileApi();
    const stale = head.scripts[0];
    const rejected = expect(first).rejects.toThrow('タイムアウト');
    await vi.advanceTimersByTimeAsync(15_000);
    await rejected;
    expect(head.scripts).toHaveLength(0);

    const retry = loadTurnstileApi();
    stale.dispatch('error');
    stale.dispatch('load');
    expect(loadTurnstileApi()).toBe(retry);
    fakeWindow.turnstile = makeFakeApi();
    head.scripts[0].dispatch('load');
    await expect(retry).resolves.toBe(fakeWindow.turnstile);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('初回ロードで script を1つだけ挿入し、並行呼び出しは同じ Promise を共有する', async () => {
    const { head, fakeWindow } = setupFakeDom();
    const { loadTurnstileApi } = await import('./turnstile');

    const p1 = loadTurnstileApi();
    const p2 = loadTurnstileApi();
    expect(p1).toBe(p2);
    expect(head.scripts).toHaveLength(1);

    const api = makeFakeApi();
    fakeWindow.turnstile = api;
    head.scripts[0].dispatch('load');

    await expect(p1).resolves.toBe(api);
    await expect(loadTurnstileApi()).resolves.toBe(api);
  });

  it('DOM 操作が同期的に失敗しても待機状態を片付けてすぐ再試行できる', async () => {
    vi.useFakeTimers();
    const { head, fakeWindow, fakeDocument } = setupFakeDom();
    const { loadTurnstileApi } = await import('./turnstile');
    vi.spyOn(fakeDocument, 'createElement').mockImplementationOnce(() => {
      throw new Error('作成失敗');
    });
    await expect(loadTurnstileApi()).rejects.toThrow();
    const append = head.appendChild;
    vi.spyOn(head, 'appendChild').mockImplementationOnce((node) => {
      append(node);
      throw new Error('挿入失敗');
    });
    await expect(loadTurnstileApi()).rejects.toThrow('スクリプトの読み込みに失敗');
    expect(head.scripts).toHaveLength(0);
    expect(vi.getTimerCount()).toBe(0);

    const retry = loadTurnstileApi();
    expect(loadTurnstileApi()).toBe(retry);
    expect(head.scripts).toHaveLength(1);
    fakeWindow.turnstile = makeFakeApi();
    head.scripts[0].dispatch('load');
    await expect(retry).resolves.toBe(fakeWindow.turnstile);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('一度成功した API が失われたら以前のインスタンスを返さず再ロードする', async () => {
    vi.useFakeTimers();
    const { head, fakeWindow } = setupFakeDom();
    const { loadTurnstileApi } = await import('./turnstile');
    const first = loadTurnstileApi();
    const stale = head.scripts[0];
    fakeWindow.turnstile = makeFakeApi();
    stale.dispatch('load');
    await first;

    delete fakeWindow.turnstile;
    const retry = loadTurnstileApi();
    expect(head.scripts).toHaveLength(1);
    expect(head.scripts[0]).not.toBe(stale);
    fakeWindow.turnstile = makeFakeApi();
    head.scripts[0].dispatch('load');
    await expect(retry).resolves.toBe(fakeWindow.turnstile);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('load 後に window.turnstile が未初期化なら失敗 script を除去して再試行できる', async () => {
    const { head, fakeWindow } = setupFakeDom();
    const { loadTurnstileApi } = await import('./turnstile');

    const p1 = loadTurnstileApi();
    expect(head.scripts).toHaveLength(1);
    head.scripts[0].dispatch('load');
    await expect(p1).rejects.toThrow('Turnstile API の初期化に失敗しました');
    // 失敗した script タグが DOM から取り除かれていること
    expect(head.scripts).toHaveLength(0);

    // 再試行で新しい script が挿入され、成功する
    const p2 = loadTurnstileApi();
    expect(head.scripts).toHaveLength(1);
    const api = makeFakeApi();
    fakeWindow.turnstile = api;
    head.scripts[0].dispatch('load');
    await expect(p2).resolves.toBe(api);
  });

  it('script の読み込みエラー後に script を除去して再試行できる', async () => {
    const { head, fakeWindow } = setupFakeDom();
    const { loadTurnstileApi } = await import('./turnstile');

    const p1 = loadTurnstileApi();
    expect(head.scripts).toHaveLength(1);
    const rejected = expect(p1).rejects.toThrow('人間確認（Turnstile）スクリプトの読み込みに失敗しました');
    head.scripts[0].dispatch('error');
    expect(head.scripts).toHaveLength(0);

    // 失敗通知と同じ処理内でも再開でき、以前の後処理が新しい試行を消さない。
    const p2 = loadTurnstileApi();
    await rejected;
    expect(p2).not.toBe(p1);
    expect(loadTurnstileApi()).toBe(p2);
    expect(head.scripts).toHaveLength(1);
    const api = makeFakeApi();
    fakeWindow.turnstile = api;
    head.scripts[0].dispatch('load');
    await expect(p2).resolves.toBe(api);
  });
});
