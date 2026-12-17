import { afterEach, describe, expect, it, vi } from 'vitest';

function createMemoryStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear: () => map.clear(),
    getItem: (key: string) => (map.has(key) ? (map.get(key) ?? null) : null),
    key: (index: number) => Array.from(map.keys())[index] ?? null,
    removeItem: (key: string) => {
      map.delete(key);
    },
    setItem: (key: string, value: string) => {
      map.set(key, String(value));
    },
  };
}

describe('sound.ts', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  it('ミュート状態の永続化・購読通知・他タブ storage イベント同期が正しく動作する', async () => {
    const storage = createMemoryStorage();
    const storageHandlers: Array<(ev: StorageEvent) => void> = [];
    vi.stubGlobal('localStorage', storage);
    vi.stubGlobal('window', {
      addEventListener: (type: string, cb: (ev: StorageEvent) => void) => {
        if (type === 'storage') storageHandlers.push(cb);
      },
    });

    const sound = await import('./sound');
    expect(sound.isSoundMuted()).toBe(false);

    const events: boolean[] = [];
    const unsubscribe = sound.subscribeSoundMuted((muted) => events.push(muted));

    sound.setSoundMuted(true);
    expect(sound.isSoundMuted()).toBe(true);
    expect(storage.getItem('seiryokuzu_sound_muted')).toBe('1');
    expect(events).toEqual([true]);

    // 同じ値への再設定では重複通知しない
    sound.setSoundMuted(true);
    expect(events).toEqual([true]);

    // 他タブの storage 変更を反映する
    for (const handler of storageHandlers) {
      handler({ key: 'seiryokuzu_sound_muted', newValue: null } as StorageEvent);
    }
    expect(sound.isSoundMuted()).toBe(false);
    expect(events).toEqual([true, false]);

    unsubscribe();
    sound.setSoundMuted(true);
    expect(events).toEqual([true, false]);
  });

  it('playErrorSound / playNoticeSound はクールダウン (250ms) 中の連続呼び出しを間引く', async () => {
    const storage = createMemoryStorage();
    let now = 1000;
    const oscillatorStarts: number[] = [];

    class MockAudioContext {
      state: AudioContextState = 'running';
      currentTime = 0;
      destination = {};
      createOscillator() {
        return {
          type: 'sine',
          frequency: {
            setValueAtTime: vi.fn(),
            exponentialRampToValueAtTime: vi.fn(),
          },
          connect: vi.fn(),
          start: (t: number) => oscillatorStarts.push(t),
          stop: vi.fn(),
        };
      }
      createGain() {
        return {
          gain: {
            setValueAtTime: vi.fn(),
            linearRampToValueAtTime: vi.fn(),
            exponentialRampToValueAtTime: vi.fn(),
          },
          connect: vi.fn(),
        };
      }
    }

    vi.stubGlobal('localStorage', storage);
    vi.stubGlobal('performance', { now: () => now });
    vi.stubGlobal('window', {
      AudioContext: MockAudioContext,
      addEventListener: vi.fn(),
    });

    const sound = await import('./sound');
    sound.playErrorSound();
    expect(oscillatorStarts).toHaveLength(2);

    // 100ms 後の連続呼び出しはクールダウンで抑止
    now += 100;
    sound.playErrorSound();
    expect(oscillatorStarts).toHaveLength(2);

    // 250ms 以上経過すると再び発音する
    now += 200;
    sound.playErrorSound();
    expect(oscillatorStarts).toHaveLength(4);
  });
});
