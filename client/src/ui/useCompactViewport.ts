import { useEffect, useState } from 'preact/hooks';

const COMPACT_MEDIA_QUERY = '(max-width: 768px)';
const COARSE_POINTER_QUERY = '(pointer: coarse)';
const NO_HOVER_QUERY = '(hover: none)';
const MOBILE_UA_RE = /Android|iPhone|iPad|iPod|Mobile/i;

export interface TouchUiSignals {
  isCompactViewport: boolean;
  isCoarsePointer: boolean;
  isNoHover: boolean;
  isMobileTouchUa: boolean;
  lastPointerType?: string | null;
}

/** 各環境シグナルからタッチ主体 UI とみなすべきか判定する純粋関数 */
export function computeIsTouchUi(signals: TouchUiSignals): boolean {
  return (
    signals.isCompactViewport ||
    signals.isCoarsePointer ||
    signals.isNoHover ||
    signals.isMobileTouchUa ||
    signals.lastPointerType === 'touch'
  );
}

export function detectCompactViewport(): boolean {
  if (typeof window === 'undefined') return false;
  if (typeof window.matchMedia === 'function') {
    return window.matchMedia(COMPACT_MEDIA_QUERY).matches;
  }
  return typeof window.innerWidth === 'number' && window.innerWidth <= 768;
}

function detectCoarsePointer(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return false;
  }
  return window.matchMedia(COARSE_POINTER_QUERY).matches;
}

function detectNoHover(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return false;
  }
  return window.matchMedia(NO_HOVER_QUERY).matches;
}

/** モバイル端末 UA や iPadOS デスクトップモード（タッチ有効時）を判定する */
export function detectMobileTouchUa(): boolean {
  if (typeof window === 'undefined' || typeof navigator === 'undefined') {
    return false;
  }
  const maxTouchPoints = navigator.maxTouchPoints ?? 0;
  const hasTouch = maxTouchPoints > 0 || 'ontouchstart' in window;
  if (!hasTouch) return false;

  const ua = navigator.userAgent ?? '';
  if (MOBILE_UA_RE.test(ua)) return true;
  // iPadOS Safari の「デスクトップ用Webサイトを表示」時は Macintosh UA かつ複数タッチ点を持つ
  if (/Macintosh/i.test(ua) && maxTouchPoints > 1) return true;
  return false;
}

// 複数のコンポーネント間でグローバル pointerdown リスナーを共有する
let lastObservedPointerType: string | null = null;
const pointerTypeListeners = new Set<() => void>();
let pointerListenerAttached = false;

function handleGlobalPointerDown(e: PointerEvent): void {
  const nextType =
    e.pointerType === 'touch' ? 'touch' : e.pointerType === 'mouse' ? 'mouse' : null;
  if (!nextType || nextType === lastObservedPointerType) return;
  lastObservedPointerType = nextType;
  for (const listener of pointerTypeListeners) {
    listener();
  }
}

function subscribeLastPointerType(listener: () => void): () => void {
  pointerTypeListeners.add(listener);
  if (!pointerListenerAttached && typeof window !== 'undefined') {
    window.addEventListener('pointerdown', handleGlobalPointerDown, {
      passive: true,
      capture: true,
    });
    pointerListenerAttached = true;
  }
  return () => {
    pointerTypeListeners.delete(listener);
    if (pointerTypeListeners.size === 0 && pointerListenerAttached && typeof window !== 'undefined') {
      window.removeEventListener('pointerdown', handleGlobalPointerDown, { capture: true });
      pointerListenerAttached = false;
    }
  };
}

function readCurrentTouchUiState(): { isMobile: boolean; isTouchUi: boolean } {
  const isCompactViewport = detectCompactViewport();
  return {
    isMobile: isCompactViewport,
    isTouchUi: computeIsTouchUi({
      isCompactViewport,
      isCoarsePointer: detectCoarsePointer(),
      isNoHover: detectNoHover(),
      isMobileTouchUa: detectMobileTouchUa(),
      lastPointerType: lastObservedPointerType,
    }),
  };
}

/** モバイル画面幅 (<=768px) とタッチ主体のポインタ環境を追従するフック */
export function useCompactViewport(): { isMobile: boolean; isTouchUi: boolean } {
  const [state, setState] = useState<{ isMobile: boolean; isTouchUi: boolean }>(
    readCurrentTouchUiState
  );

  useEffect(() => {
    if (typeof window === 'undefined') return;
    const sync = () => {
      const next = readCurrentTouchUiState();
      setState((prev) =>
        prev.isMobile === next.isMobile && prev.isTouchUi === next.isTouchUi ? prev : next
      );
    };
    sync();

    const cleanups: Array<() => void> = [subscribeLastPointerType(sync)];

    if (typeof window.matchMedia === 'function') {
      const mqs = [
        window.matchMedia(COMPACT_MEDIA_QUERY),
        window.matchMedia(COARSE_POINTER_QUERY),
        window.matchMedia(NO_HOVER_QUERY),
      ];
      for (const mq of mqs) {
        if (typeof mq.addEventListener === 'function') {
          mq.addEventListener('change', sync);
          cleanups.push(() => mq.removeEventListener('change', sync));
        } else if (typeof mq.addListener === 'function') {
          mq.addListener(sync);
          cleanups.push(() => mq.removeListener?.(sync));
        }
      }
    } else {
      window.addEventListener('resize', sync);
      cleanups.push(() => window.removeEventListener('resize', sync));
    }

    return () => {
      for (const fn of cleanups) fn();
    };
  }, []);

  return state;
}
