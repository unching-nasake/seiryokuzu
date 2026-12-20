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
      removeEventListener: (type: string, cb: (ev: StorageEvent) => void) => {
        if (type === 'storage') storageHandlers.splice(storageHandlers.indexOf(cb), 1);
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

    // 別タブで先に行われた解除のイベントが遅れて届いても、自タブのミュートを優先する。
    storageHandlers[0]({ key: 'seiryokuzu_sound_muted', newValue: null } as StorageEvent);
    expect(sound.isSoundMuted()).toBe(true);
    // 他タブの storage 変更を反映する
    storage.removeItem('seiryokuzu_sound_muted');
    for (const handler of storageHandlers) {
      handler({ key: 'seiryokuzu_sound_muted', newValue: null } as StorageEvent);
    }
    expect(sound.isSoundMuted()).toBe(false);
    expect(events).toEqual([true, false]);

    const unsubscribeOther = sound.subscribeSoundMuted(vi.fn());
    expect(storageHandlers).toHaveLength(1);
    unsubscribe();
    expect(storageHandlers).toHaveLength(1);
    unsubscribeOther();
    expect(storageHandlers).toHaveLength(0);
    storage.setItem('seiryokuzu_sound_muted', '1');
    expect(sound.isSoundMuted()).toBe(true);
    sound.setSoundMuted(true);
    expect(events).toEqual([true, false]);
  });

  it('playErrorSound / playNoticeSound はクールダウン (250ms) 中の連続呼び出しを間引く', async () => {
    const storage = createMemoryStorage();
    let now = 0;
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
    // 初回はすぐに鳴り、同種の音だけを250ms未満の間抑止する。
    for (const [at, count] of [[0, 4], [249, 4], [250, 8]]) {
      now = at;
      sound.playErrorSound();
      sound.playNoticeSound();
      expect(oscillatorStarts).toHaveLength(count);
    }
  });

  it('画面終了時に音声を解放し、遅れて復帰した処理で鳴らさない', async () => {
    let resume!: () => void;
    const resumed = new Promise<void>(resolve => { resume = resolve; });
    const ctx = {
      state: 'suspended',
      close: vi.fn().mockResolvedValue(undefined),
      resume: () => resumed,
      createOscillator: vi.fn(),
    };
    vi.stubGlobal('localStorage', createMemoryStorage());
    vi.stubGlobal('window', { AudioContext: class { constructor() { return ctx; } } });
    const sound = await import('./sound');
    sound.playSelectSound();
    sound.releaseAudio();
    sound.releaseAudio();
    expect(ctx.close).toHaveBeenCalledOnce();
    ctx.state = 'running';
    resume();
    await resumed;
    expect(ctx.createOscillator).not.toHaveBeenCalled();
  });

  it('playEncirclementSound / playEncirclementCollapseSound は種別ごとに発音しクールダウンを効かせる', async () => {
    const storage = createMemoryStorage();
    let now = 2000;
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
    sound.playEncirclementSound();
    expect(oscillatorStarts).toHaveLength(2);
    // クールダウン中の連打は抑止
    now += 100;
    sound.playEncirclementSound();
    expect(oscillatorStarts).toHaveLength(2);

    // 陥落音（攻撃側4音）
    sound.playEncirclementCollapseSound(false);
    expect(oscillatorStarts).toHaveLength(6);
    // クールダウン中の連打は抑止
    now += 100;
    sound.playEncirclementCollapseSound(true);
    expect(oscillatorStarts).toHaveLength(6);

    // 250ms 以上経過後は被害側3音が発音する
    now += 200;
    sound.playEncirclementCollapseSound(true);
    expect(oscillatorStarts).toHaveLength(9);
  });

  it('playSharedEffectSound は同一イベントを1回だけ発音し、ミュート・非表示・再生不可の窓は発音権を奪わない', async () => {
    const storage = createMemoryStorage();
    const doc = { hidden: false };
    vi.stubGlobal('localStorage', storage);
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', {
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    });

    const sound = await import('./sound');
    const play = vi.fn();
    const fpTick1 = JSON.stringify(['encirclement', 'user-1', 1, 10, 'span:1']);
    const fpTick2 = JSON.stringify(['encirclement', 'user-1', 1, 11, 'span:1']);
    const fpSeason2 = JSON.stringify(['encirclement', 'user-1', 2, 10, 'span:1']);

    // ミュート・非表示・画面外(録画再生含む)の窓はスロットを奪わない
    sound.setSoundMuted(true);
    expect(await sound.playSharedEffectSound(fpTick1, play)).toBe(false);
    sound.setSoundMuted(false);

    doc.hidden = true;
    expect(await sound.playSharedEffectSound(fpTick1, play)).toBe(false);
    doc.hidden = false;

    expect(await sound.playSharedEffectSound(fpTick1, play, { canPlay: () => false })).toBe(false);
    expect(play).toHaveBeenCalledTimes(0);

    // 再生可能な最初の窓が1回だけ発音し、同じ利用者・盤面・Tickの2つ目の窓は発音しない
    expect(await sound.playSharedEffectSound(fpTick1, play)).toBe(true);
    expect(await sound.playSharedEffectSound(fpTick1, play)).toBe(false);
    expect(play).toHaveBeenCalledTimes(1);

    // 次Tickの別イベント・別盤面は別々に発音する
    expect(await sound.playSharedEffectSound(fpTick2, play)).toBe(true);
    expect(await sound.playSharedEffectSound(fpSeason2, play)).toBe(true);
    expect(play).toHaveBeenCalledTimes(3);
  });
});
