const TOAST_DISABLED_KEY = 'seiryokuzu_toast_disabled';

let disabledCache: boolean | null = null;
const disabledListeners = new Set<(disabled: boolean) => void>();

function onToastStorage(ev: StorageEvent): void {
  if (ev.key !== TOAST_DISABLED_KEY && ev.key !== null) return;
  let next = ev.newValue === '1';
  try {
    if (ev.storageArea && ev.storageArea !== localStorage) return;
    // 通知が届くまでに自タブや別タブで再設定されている場合は最新値を優先する。
    next = localStorage.getItem(TOAST_DISABLED_KEY) === '1';
  } catch {
    // 取得できない場合はイベントの値を使う。
  }
  if (disabledCache === next) return;
  disabledCache = next;
  for (const cb of disabledListeners) cb(next);
}

/** トースト通知の無効状態を取得する */
export function isToastDisabled(): boolean {
  if (disabledCache !== null) return disabledCache;
  try {
    disabledCache = localStorage.getItem(TOAST_DISABLED_KEY) === '1';
  } catch {
    disabledCache = false;
  }
  return disabledCache;
}

/** トースト通知の無効状態を設定し保存する。保存成否を返す */
export function setToastDisabled(disabled: boolean): boolean {
  const changed = disabledCache !== disabled;
  disabledCache = disabled;
  let saved = true;
  try {
    if (disabled) {
      localStorage.setItem(TOAST_DISABLED_KEY, '1');
    } else {
      localStorage.removeItem(TOAST_DISABLED_KEY);
    }
  } catch {
    // ストレージアクセス不可環境でもこのタブ内では設定を維持し、失敗を返す
    saved = false;
  }
  if (changed) {
    for (const cb of disabledListeners) {
      cb(disabled);
    }
  }
  return saved;
}

/** 他タブを含むトースト通知の無効状態の変化を購読する */
export function subscribeToastDisabled(cb: (disabled: boolean) => void): () => void {
  const hadListeners = disabledListeners.size > 0;
  if (
    !hadListeners &&
    typeof window !== 'undefined' &&
    typeof window.addEventListener === 'function'
  ) {
    window.addEventListener('storage', onToastStorage);
  }
  disabledListeners.add(cb);
  // 初回登録時はストレージから最新状態を取り直し、直前の別タブ変更を取りこぼさない。
  if (!hadListeners) {
    try {
      const latest = localStorage.getItem(TOAST_DISABLED_KEY) === '1';
      if (disabledCache !== latest) {
        disabledCache = latest;
        cb(latest);
      }
    } catch {
      // ストレージアクセス不可環境では現行キャッシュを維持
    }
  }
  return () => {
    if (!disabledListeners.delete(cb) || disabledListeners.size) return;
    if (typeof window !== 'undefined' && typeof window.removeEventListener === 'function') {
      window.removeEventListener('storage', onToastStorage);
    }
    disabledCache = null;
  };
}
