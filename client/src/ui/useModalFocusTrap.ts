import { RefObject } from 'preact';
import { useEffect } from 'preact/hooks';

const FOCUSABLE_SELECTOR = [
  'a[href]',
  'button:not(:disabled)',
  'input:not(:disabled):not([type="hidden"])',
  'select:not(:disabled)',
  'summary',
  'textarea:not(:disabled)',
  '[tabindex]:not([tabindex="-1"])',
].join(', ');

function isPrimaryDetailsSummary(el: HTMLElement): boolean {
  if (el.tagName !== 'SUMMARY') return false;
  const parent = el.parentElement;
  if (!parent || parent.tagName !== 'DETAILS') return false;
  for (let i = 0; i < parent.children.length; i++) {
    const child = parent.children[i];
    if (child.tagName === 'SUMMARY') return child === el;
  }
  return false;
}

function isInsideClosedDetails(el: HTMLElement): boolean {
  let current: HTMLElement | null = el;
  while (current) {
    const parent: HTMLElement | null = current.parentElement;
    const details: HTMLDetailsElement | null = parent ? parent.closest('details') : null;
    if (!details) return false;
    const isOwnSummary = current.parentElement === details && isPrimaryDetailsSummary(current);
    if (!details.open && !isOwnSummary) return true;
    current = details;
  }
  return false;
}

function getFocusableElements(container: HTMLElement): HTMLElement[] {
  const nodes = Array.from(container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR));
  return nodes.filter((el) => {
    if (el.tabIndex < 0 || el.getAttribute('aria-hidden') === 'true') return false;
    if (el.tagName === 'SUMMARY' && !isPrimaryDetailsSummary(el)) return false;
    if (isInsideClosedDetails(el)) return false;
    const style = window.getComputedStyle(el);
    if (style.display === 'none' || style.visibility === 'hidden') return false;
    return el.getClientRects().length > 0;
  });
}

/** 現在アクティブなフォーカストラップの重なり順スタック（末尾が最前面） */
const activeTrapStack: HTMLElement[] = [];

/** モーダル表示中の Tab キー移動をカード内に閉じ込め、閉鎖時に元要素へフォーカスを復帰する */
export function useModalFocusTrap(
  containerRef: RefObject<HTMLElement | null>,
  active = true
): void {
  useEffect(() => {
    if (!active) return;
    const container = containerRef.current;
    if (!container) return;

    activeTrapStack.push(container);
    const prevFocused =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;

    if (!container.contains(document.activeElement)) {
      const initialFocusable = getFocusableElements(container)[0];
      if (initialFocusable) {
        initialFocusable.focus({ preventScroll: true });
      } else {
        container.focus({ preventScroll: true });
      }
    }

    const onKeyDown = (e: KeyboardEvent) => {
      if (activeTrapStack[activeTrapStack.length - 1] !== container) return;
      if (e.key !== 'Tab' || e.ctrlKey || e.metaKey || e.altKey) return;
      const focusables = getFocusableElements(container);
      if (focusables.length === 0) {
        e.preventDefault();
        container.focus({ preventScroll: true });
        return;
      }
      const first = focusables[0];
      const last = focusables[focusables.length - 1];
      const activeEl = document.activeElement;

      if (e.shiftKey) {
        if (activeEl === first || activeEl === container || !container.contains(activeEl)) {
          e.preventDefault();
          last.focus();
        }
      } else if (activeEl === last || !container.contains(activeEl)) {
        e.preventDefault();
        first.focus();
      }
    };

    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('keydown', onKeyDown, true);
      const stackIdx = activeTrapStack.lastIndexOf(container);
      if (stackIdx >= 0) {
        activeTrapStack.splice(stackIdx, 1);
      }
      if (prevFocused && prevFocused.isConnected) {
        prevFocused.focus({ preventScroll: true });
      }
    };
  }, [containerRef, active]);
}
