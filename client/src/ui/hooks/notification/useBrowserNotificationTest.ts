import { useCallback } from 'preact/hooks';
import { isSoundMuted } from '../../../shared/sound';
import {
  type AddToastFn,
  type RefBox,
} from './notificationHelpers';

interface Params {
  unmountedRef: RefBox<boolean>;
  addToast: AddToastFn;
  browserNotifEnabledRef: RefBox<boolean>;
  browserNotifUnsupportedRef: RefBox<boolean>;
  cancelBrowserNotifTestRef: RefBox<(() => void) | null>;
  activeTestBrowserNotifRef: RefBox<Notification | null>;
  setBrowserNotifEnabled: (enabled: boolean) => void;
  setBrowserNotifUnsupported: (unsupported: boolean) => void;
}

export function useBrowserNotificationTest({
  unmountedRef,
  addToast,
  browserNotifEnabledRef,
  browserNotifUnsupportedRef,
  cancelBrowserNotifTestRef,
  activeTestBrowserNotifRef,
  setBrowserNotifEnabled,
  setBrowserNotifUnsupported,
}: Params) {
  return useCallback((current: () => boolean, confirm?: (pending: () => boolean) => Promise<boolean>): Promise<void> => {
    if (unmountedRef.current || !current()) return Promise.resolve();
    // Push の共有設定がすでに ON なら、代替表示の失敗後にも OFF 操作を残す。
    const wasEnabled = browserNotifEnabledRef.current;
    const reportFailure = (unsupported: boolean) => {
      if (unsupported) {
        browserNotifUnsupportedRef.current = true;
        setBrowserNotifUnsupported(true);
      }
      if (!wasEnabled) {
        browserNotifEnabledRef.current = false;
        setBrowserNotifEnabled(false);
      }
      const message = wasEnabled
        ? '通知設定は ON ですが、バックグラウンド通知の登録と表示テストに失敗しました'
        : unsupported
          ? 'このブラウザはデスクトップ通知に対応していません'
          : 'デスクトップ通知を表示できませんでした。OSやブラウザの通知設定を確認してください';
      addToast(message, 'error');
    };
    if (browserNotifUnsupportedRef.current || typeof Notification !== 'function') {
      reportFailure(true);
      return Promise.resolve();
    }
    try {
      cancelBrowserNotifTestRef.current?.();
      const prevTest = activeTestBrowserNotifRef.current;
      if (prevTest) {
        prevTest.onshow = null;
        prevTest.onclick = null;
        prevTest.onclose = null;
        prevTest.onerror = null;
        try {
          prevTest.close();
        } catch {
          // ignore
        }
        activeTestBrowserNotifRef.current = null;
      }
      const n = new Notification('勢力図', {
        body: 'ブラウザ通知の表示テストです',
        tag: 'seiryokuzu-browser-notif-test',
        silent: isSoundMuted(),
      });
      activeTestBrowserNotifRef.current = n;
      return new Promise<void>((resolve) => {
        let settled = false;
        let checking = false;
        let timerId = 0;
        const cleanupTimer = () => {
          if (timerId !== 0) {
            window.clearTimeout(timerId);
            timerId = 0;
          }
          if (cancelBrowserNotifTestRef.current === cancel) {
            cancelBrowserNotifTestRef.current = null;
          }
        };
        const cancel = () => {
          cleanupTimer();
          if (!settled) {
            settled = true;
            resolve();
          }
        };
        cancelBrowserNotifTestRef.current = cancel;

        const confirmEnabled = async () => {
          if (settled || checking) return;
          checking = true;
          const ok = !unmountedRef.current && current() && (!confirm || await confirm(() => !settled));
          if (settled) return;
          settled = true;
          cleanupTimer();
          if (ok && !unmountedRef.current && current()) {
            browserNotifEnabledRef.current = true;
            setBrowserNotifEnabled(true);
            addToast('ブラウザ通知を ON にしました（タブ非表示時に通知します）', 'success');
          }
          resolve();
        };

        n.onshow = () => {
          void confirmEnabled();
        };
        n.onclose = () => {
          if (activeTestBrowserNotifRef.current === n) {
            activeTestBrowserNotifRef.current = null;
          }
        };
        n.onerror = () => {
          if (activeTestBrowserNotifRef.current === n) {
            activeTestBrowserNotifRef.current = null;
          }
          const wasPending = !settled;
          if (!settled) {
            settled = true;
            cleanupTimer();
            resolve();
          }
          if (unmountedRef.current || !current()) return;
          if (wasPending || browserNotifEnabledRef.current) reportFailure(false);
        };
        n.onclick = () => {
          if (activeTestBrowserNotifRef.current === n) {
            activeTestBrowserNotifRef.current = null;
          }
          if (unmountedRef.current) {
            n.close();
            return;
          }
          window.focus();
          n.close();
        };
        // onshow を発火しないブラウザでも一定時間後に有効化を確定させる
        timerId = window.setTimeout(() => {
          void confirmEnabled();
        }, 300);
      });
    } catch {
      reportFailure(true);
      return Promise.resolve();
    }
  }, [
    unmountedRef,
    addToast,
    browserNotifEnabledRef,
    browserNotifUnsupportedRef,
    cancelBrowserNotifTestRef,
    activeTestBrowserNotifRef,
    setBrowserNotifEnabled,
    setBrowserNotifUnsupported,
  ]);
}
