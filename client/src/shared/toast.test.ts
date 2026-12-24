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

describe('toast.ts', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  it('トースト無効状態の永続化・購読通知・他タブ storage イベント同期が正しく動作する', async () => {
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

    const toast = await import('./toast');
    expect(toast.isToastDisabled()).toBe(false);

    const events: boolean[] = [];
    const unsubscribe = toast.subscribeToastDisabled((disabled) => events.push(disabled));

    toast.setToastDisabled(true);
    expect(toast.isToastDisabled()).toBe(true);
    expect(storage.getItem('seiryokuzu_toast_disabled')).toBe('1');
    expect(events).toEqual([true]);

    // 同じ値への再設定では重複通知しない
    toast.setToastDisabled(true);
    expect(events).toEqual([true]);

    // 別タブで先に行われた解除のイベントが遅れて届いても、自タブの無効状態を優先する
    storageHandlers[0]({ key: 'seiryokuzu_toast_disabled', newValue: null } as StorageEvent);
    expect(toast.isToastDisabled()).toBe(true);

    // 他タブの storage 変更を反映する
    storage.removeItem('seiryokuzu_toast_disabled');
    for (const handler of storageHandlers) {
      handler({ key: 'seiryokuzu_toast_disabled', newValue: null } as StorageEvent);
    }
    expect(toast.isToastDisabled()).toBe(false);
    expect(events).toEqual([true, false]);

    const unsubscribeOther = toast.subscribeToastDisabled(vi.fn());
    expect(storageHandlers).toHaveLength(1);
    unsubscribe();
    expect(storageHandlers).toHaveLength(1);
    unsubscribeOther();
    expect(storageHandlers).toHaveLength(0);
    storage.setItem('seiryokuzu_toast_disabled', '1');
    expect(toast.isToastDisabled()).toBe(true);
    toast.setToastDisabled(true);
    expect(events).toEqual([true, false]);
  });

  it('localStorage 書き込み・削除例外時は false を返し、このタブの設定は維持しつつ再読み込み・他タブには波及しない', async () => {
    const map = new Map<string, string>();
    let throwOnSet = false;
    let throwOnRemove = false;
    const storage: Storage = {
      get length() {
        return map.size;
      },
      clear: () => map.clear(),
      getItem: (key: string) => (map.has(key) ? (map.get(key) ?? null) : null),
      key: (index: number) => Array.from(map.keys())[index] ?? null,
      setItem: (key: string, value: string) => {
        if (throwOnSet) throw new Error('QuotaExceededError');
        map.set(key, String(value));
      },
      removeItem: (key: string) => {
        if (throwOnRemove) throw new Error('SecurityError');
        map.delete(key);
      },
    };
    vi.stubGlobal('localStorage', storage);

    // 1) ON -> OFF で setItem が例外
    const toastTab1 = await import('./toast');
    expect(toastTab1.isToastDisabled()).toBe(false);
    throwOnSet = true;
    expect(toastTab1.setToastDisabled(true)).toBe(false);
    expect(toastTab1.isToastDisabled()).toBe(true);
    // ストレージ（他タブが見る状態）は ON のまま
    expect(map.get('seiryokuzu_toast_disabled')).toBeUndefined();

    // 再読み込み相当 -> ストレージの元値 ON に戻る
    vi.resetModules();
    const toastReloaded1 = await import('./toast');
    expect(toastReloaded1.isToastDisabled()).toBe(false);

    // 2) OFF -> ON で removeItem が例外
    throwOnSet = false;
    expect(toastReloaded1.setToastDisabled(true)).toBe(true);
    expect(map.get('seiryokuzu_toast_disabled')).toBe('1');
    throwOnRemove = true;
    expect(toastReloaded1.setToastDisabled(false)).toBe(false);
    expect(toastReloaded1.isToastDisabled()).toBe(false);
    // ストレージ（他タブが見る状態）は OFF のまま
    expect(map.get('seiryokuzu_toast_disabled')).toBe('1');

    // 再読み込み相当 -> ストレージの元値 OFF に戻る
    vi.resetModules();
    const toastReloaded2 = await import('./toast');
    expect(toastReloaded2.isToastDisabled()).toBe(true);
  });
});
