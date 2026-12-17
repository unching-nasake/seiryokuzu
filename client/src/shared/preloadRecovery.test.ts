import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  clearPreloadReloadBlockersForTest,
  extractPreloadChunkKey,
  handleVitePreloadError,
  setPreloadReloadBlocker,
} from './preloadRecovery';

function createMemoryStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear: () => map.clear(),
    getItem: (key: string) => map.get(key) ?? null,
    key: (index: number) => Array.from(map.keys())[index] ?? null,
    removeItem: (key: string) => {
      map.delete(key);
    },
    setItem: (key: string, value: string) => {
      map.set(key, value);
    },
  };
}

describe('preloadRecovery', () => {
  afterEach(() => {
    clearPreloadReloadBlockersForTest();
    vi.useRealTimers();
  });

  it('自動塗り下書き・ゲーム画面操作中の編集バー取得失敗では自動再読込せず、各UIの再試行・戻るへ委ねる', () => {
    const storage = createMemoryStorage();
    const reload = vi.fn();
    const preventDefault = vi.fn();

    setPreloadReloadBlocker('game-view', true);
    const reloaded = handleVitePreloadError({
      event: {
        preventDefault,
        payload: new Error('Failed to fetch dynamically imported module: /assets/AutoPaintEditorBar-abc123.js'),
      },
      storage,
      reload,
      buildId: '/assets/index-build1.js',
      pathname: '/',
    });

    expect(reloaded).toBe(false);
    expect(reload).not.toHaveBeenCalled();
    expect(preventDefault).not.toHaveBeenCalled();
  });

  it('管理画面の初回起動で31秒以上かけて連続失敗しても、同一ビルド・チャンクでは1回しか自動再読込しない', () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-01-01T00:00:00Z'));
    const storage = createMemoryStorage();
    const reload = vi.fn();

    const trigger = (buildId: string) => {
      const preventDefault = vi.fn();
      const reloaded = handleVitePreloadError({
        event: {
          preventDefault,
          payload: new Error('Failed to fetch dynamically imported module: /assets/AdminPage-oldhash.js'),
        },
        storage,
        reload,
        buildId,
        pathname: '/admin',
      });
      return { reloaded, preventDefault };
    };

    // 1回目: 初回起動の安全復旧として1回だけ自動再読込する
    const first = trigger('/assets/index-build1.js');
    expect(first.reloaded).toBe(true);
    expect(first.preventDefault).toHaveBeenCalledTimes(1);
    expect(reload).toHaveBeenCalledTimes(1);

    // 31秒以上経過した後の2回目: 同一ビルド・チャンクのため自動再読込しない
    vi.advanceTimersByTime(35_000);
    const second = trigger('/assets/index-build1.js');
    expect(second.reloaded).toBe(false);
    expect(second.preventDefault).not.toHaveBeenCalled();
    expect(reload).toHaveBeenCalledTimes(1);

    // さらに60秒経過した3回目も再読込ループしない
    vi.advanceTimersByTime(60_000);
    const third = trigger('/assets/index-build1.js');
    expect(third.reloaded).toBe(false);
    expect(reload).toHaveBeenCalledTimes(1);

    // 新しいビルドへ切り替わった場合だけ改めて1回許可する
    const nextBuild = trigger('/assets/index-build2.js');
    expect(nextBuild.reloaded).toBe(true);
    expect(reload).toHaveBeenCalledTimes(2);
  });

  it('extractPreloadChunkKey はクエリ文字列を除いたチャンクパスを抽出する', () => {
    expect(
      extractPreloadChunkKey(
        new Error('Unable to preload CSS for /assets/AdminPage-xyz.css?v=1'),
        '/admin'
      )
    ).toBe('/assets/AdminPage-xyz.css');
    expect(extractPreloadChunkKey(null, '/admin')).toBe('/admin');
  });
});
