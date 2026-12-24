import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
import { playErrorSound, playNoticeSound } from '../shared/sound';
import { isToastDisabled, subscribeToastDisabled } from '../shared/toast';
import type { AddToastFn } from './hooks/notification/notificationHelpers';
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

  const addToast = useCallback<AddToastFn>(
    (text, kind = 'info', opts) => {
      if (unmountedRef?.current) return;
      const isHidden = typeof document !== 'undefined' && document.hidden;
      if (opts?.sound !== false && !isHidden) {
        if (kind === 'error') {
          playErrorSound();
        } else if (kind === 'war' || kind === 'success' || opts?.sound) {
          playNoticeSound();
        }
      }
      if (isToastDisabled()) return;
      const id = ++nextToastIdRef.current;
      scheduleToastDismiss(id, kind === 'error' || kind === 'war' ? 7000 : 5000);
      setToasts((prev) => {
        const next = [...prev];
        const group = opts?.periodic ? next.find((t) => t.periodicCount) : undefined;
        const item: ToastItem = { id, text, kind, title: opts?.title, clickable: opts?.clickable };
        if (opts?.periodic) item.periodicCount = (group?.periodicCount ?? 0) + 1;
        next.push(item);

        // 全枠が重要通知なら、新着の通常通知自身を除外する。
        if (group || next.length > 5) {
          const dropped = group ?? next.find((t) => t.kind !== 'war' && t.kind !== 'error') ?? next[0];
          next.splice(next.indexOf(dropped), 1);
          const timer = toastTimersRef.current.get(dropped.id);
          if (timer?.timerId != null) window.clearTimeout(timer.timerId);
          toastTimersRef.current.delete(dropped.id);
        }
        return next;
      });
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

  useEffect(() => {
    const unsub = subscribeToastDisabled((disabled) => {
      if (disabled) clearToasts();
    });
    if (isToastDisabled()) clearToasts();
    return unsub;
  }, [clearToasts]);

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
