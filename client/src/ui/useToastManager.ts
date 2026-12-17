import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
import { playErrorSound, playNoticeSound } from '../shared/sound';
import { ToastItem } from './appHelpers';

interface ToastTimerEntry {
  timerId: number | null;
  remainingMs: number;
  startedAt: number;
  hovered: boolean;
  focused: boolean;
  hidden: boolean;
}

/** 画面上部のトースト通知スタックと自動消去・一時停止タイマーを管理するフック */
export function useToastManager(unmountedRef?: { current: boolean }) {
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const toastTimersRef = useRef<Map<number, ToastTimerEntry>>(new Map());
  const nextToastIdRef = useRef(0);

  useEffect(() => {
    const timers = toastTimersRef.current;
    return () => {
      for (const entry of timers.values()) {
        if (entry.timerId !== null) {
          window.clearTimeout(entry.timerId);
        }
      }
      timers.clear();
    };
  }, []);

  const scheduleToastDismiss = useCallback((id: number, durationMs: number) => {
    const existing = toastTimersRef.current.get(id);
    if (existing && existing.timerId !== null) {
      window.clearTimeout(existing.timerId);
    }
    const delay = Math.max(0, durationMs);
    const isHidden = typeof document !== 'undefined' && document.hidden;
    if (isHidden) {
      toastTimersRef.current.set(id, {
        timerId: null,
        remainingMs: delay,
        startedAt: Date.now(),
        hovered: existing?.hovered ?? false,
        focused: existing?.focused ?? false,
        hidden: true,
      });
      return;
    }
    const timerId = window.setTimeout(() => {
      toastTimersRef.current.delete(id);
      setToasts((prev) => prev.filter((t) => t.id !== id));
    }, delay);
    toastTimersRef.current.set(id, {
      timerId,
      remainingMs: delay,
      startedAt: Date.now(),
      hovered: existing?.hovered ?? false,
      focused: existing?.focused ?? false,
      hidden: false,
    });
  }, []);

  const pauseAllToastTimersForHidden = useCallback(() => {
    const now = Date.now();
    for (const entry of toastTimersRef.current.values()) {
      entry.hidden = true;
      if (entry.timerId === null) continue;
      window.clearTimeout(entry.timerId);
      const elapsed = now - entry.startedAt;
      entry.remainingMs = Math.max(1500, entry.remainingMs - elapsed);
      entry.timerId = null;
    }
  }, []);

  const resumeAllToastTimersFromHidden = useCallback(() => {
    for (const [id, entry] of toastTimersRef.current) {
      entry.hidden = false;
      if (entry.hovered || entry.focused || entry.timerId !== null) continue;
      scheduleToastDismiss(id, entry.remainingMs);
    }
  }, [scheduleToastDismiss]);

  const pauseToastTimer = useCallback((id: number, reason: 'hover' | 'focus') => {
    const entry = toastTimersRef.current.get(id);
    if (!entry) return;
    if (reason === 'hover') {
      entry.hovered = true;
    } else {
      entry.focused = true;
    }
    if (entry.timerId === null) return;
    window.clearTimeout(entry.timerId);
    const elapsed = Date.now() - entry.startedAt;
    entry.remainingMs = Math.max(500, entry.remainingMs - elapsed);
    entry.timerId = null;
  }, []);

  const resumeToastTimer = useCallback(
    (id: number, reason: 'hover' | 'focus') => {
      const entry = toastTimersRef.current.get(id);
      if (!entry) return;
      if (reason === 'hover') {
        entry.hovered = false;
      } else {
        entry.focused = false;
      }
      if (entry.hovered || entry.focused || entry.hidden || entry.timerId !== null) return;
      scheduleToastDismiss(id, entry.remainingMs);
    },
    [scheduleToastDismiss]
  );

  const addToast = useCallback(
    (
      text: string,
      kind: 'info' | 'success' | 'error' | 'war' = 'info',
      opts?: { title?: string; clickable?: boolean; sound?: boolean }
    ) => {
      if (unmountedRef?.current) return;
      const isHidden = typeof document !== 'undefined' && document.hidden;
      if (opts?.sound !== false && !isHidden) {
        if (kind === 'error') {
          playErrorSound();
        } else if (kind === 'war' || kind === 'success' || opts?.sound) {
          playNoticeSound();
        }
      }
      const id = ++nextToastIdRef.current;
      setToasts((prev) => {
        // 表示上限(5件)を超えて押し出されるトーストのタイマーを先に解除する
        if (prev.length >= 5) {
          for (const dropped of prev.slice(0, prev.length - 4)) {
            const droppedTimer = toastTimersRef.current.get(dropped.id);
            if (droppedTimer) {
              if (droppedTimer.timerId !== null) {
                window.clearTimeout(droppedTimer.timerId);
              }
              toastTimersRef.current.delete(dropped.id);
            }
          }
        }
        return [
          ...prev.slice(-4),
          { id, text, kind, title: opts?.title, clickable: opts?.clickable },
        ];
      });
      scheduleToastDismiss(id, kind === 'error' || kind === 'war' ? 7000 : 5000);
    },
    [scheduleToastDismiss, unmountedRef]
  );

  const dismissToast = useCallback((id: number) => {
    const entry = toastTimersRef.current.get(id);
    if (entry) {
      if (entry.timerId !== null) {
        window.clearTimeout(entry.timerId);
      }
      toastTimersRef.current.delete(id);
    }
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const clearToasts = useCallback(() => {
    for (const entry of toastTimersRef.current.values()) {
      if (entry.timerId !== null) {
        window.clearTimeout(entry.timerId);
      }
    }
    toastTimersRef.current.clear();
    setToasts([]);
  }, []);

  return {
    toasts,
    addToast,
    dismissToast,
    clearToasts,
    pauseToastTimer,
    resumeToastTimer,
    pauseAllToastTimersForHidden,
    resumeAllToastTimersFromHidden,
  };
}
