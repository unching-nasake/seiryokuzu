import { useLayoutEffect, useRef, useState } from 'preact/hooks';
import { api } from '../../shared/api';

type Listener = (ids: readonly number[] | null) => void;
export type SubscribeGeography = (listener: Listener) => () => void;

export function createGeographySignal() {
  const listeners = new Set<Listener>();
  const subscribe: SubscribeGeography = listener => {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  };
  const notify: Listener = ids => {
    for (const listener of listeners) listener(ids);
  };
  return { subscribe, notify };
}

type Cessions = Parameters<typeof api.checkProtectorateConnectivity>[1];
type Check = { key: string; connected: boolean; reason: string | null };

/** 同じ画面からの地理照会を直列化し、処理中の失効は最後の条件だけ再照会する。 */
export function useProtectorateConnectivity(
  myId: number,
  targetId: number,
  key: string,
  subscribe?: SubscribeGeography,
  cessions?: Cessions
) {
  const [result, setResult] = useState<Check | null>(null);
  const running = useRef<AbortController | null>(null);
  const pending = useRef<(() => void) | null>(null);

  useLayoutEffect(() => () => {
    pending.current = null;
    running.current?.abort();
  }, []);

  useLayoutEffect(() => {
    setResult(null);
    if (!key || targetId <= 0) {
      running.current?.abort();
      return;
    }
    let active = true;
    const refresh = async () => {
      setResult(null);
      if (running.current) {
        pending.current = refresh;
        return;
      }
      const ac = new AbortController();
      running.current = ac;
      try {
        const { connected, reason } = await api.checkProtectorateConnectivity(
          targetId, cessions ?? [], ac.signal
        );
        if (active && !pending.current) setResult({ key, connected, reason });
      } catch {
        // 通信失敗時は旧結果を表示せず、確定時のサーバー再検証に委ねる。
      } finally {
        running.current = null;
        const next = pending.current;
        pending.current = null;
        next?.();
      }
    };
    const unsubscribe = subscribe?.(ids => {
      if (!ids || ids.includes(myId) || ids.includes(targetId)) refresh();
    });
    refresh();
    return () => {
      active = false;
      pending.current = null;
      unsubscribe?.();
    };
    // 割譲内容は key に含む。配列参照だけが変わっても再照会しない。
  }, [myId, targetId, key, subscribe]);

  return result?.key === key ? result : null;
}
