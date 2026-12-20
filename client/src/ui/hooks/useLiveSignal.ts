import { useCallback, useRef, useState, useLayoutEffect } from 'preact/hooks';

// 一覧の購読者だけを更新し、ゲーム画面の再描画を避ける。
export function useLiveSignal() {
  const listeners = useRef(new Set<() => void>());
  const subscribe = useCallback((listener: () => void) => {
    listeners.current.add(listener);
    return () => {
      listeners.current.delete(listener);
    };
  }, []);
  const notify = useCallback((_updater: number | ((prev: number) => number)) => {
    for (const listener of listeners.current) listener();
  }, []);
  return [subscribe, notify] as const;
}

export type SubscribeLive = (listener: () => void) => () => void;

export function useLiveVersion(subscribe?: SubscribeLive) {
  const [version, setVersion] = useState(0);
  useLayoutEffect(() => subscribe?.(() => setVersion(v => v + 1)), [subscribe]);
  return version;
}
