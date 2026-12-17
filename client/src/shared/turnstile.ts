// Cloudflare Turnstile スクリプトの遅延ロードと型定義

export interface TurnstileRenderOptions {
  sitekey: string;
  theme?: 'light' | 'dark' | 'auto';
  callback?: (token: string) => void;
  'expired-callback'?: () => void;
  'error-callback'?: (errorCode?: string) => void;
}

export interface TurnstileApi {
  render: (container: HTMLElement, options: TurnstileRenderOptions) => string;
  reset: (widgetId?: string) => void;
  remove: (widgetId?: string) => void;
}

declare global {
  interface Window {
    turnstile?: TurnstileApi;
  }
}

const TURNSTILE_LOAD_TIMEOUT_MS = 15_000;
const TURNSTILE_SCRIPT_SRC =
  'https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit';

let loadPromise: Promise<TurnstileApi> | null = null;

/**
 * Cloudflare Turnstile スクリプトを明示的レンダリングモードで遅延ロードする。
 * 失敗時はキャッシュをクリアして再試行可能にする。
 */
export function loadTurnstileApi(): Promise<TurnstileApi> {
  if (typeof window === 'undefined' || typeof document === 'undefined') {
    return Promise.reject(new Error('ブラウザ環境ではありません'));
  }
  if (window.turnstile) {
    return Promise.resolve(window.turnstile);
  }
  if (loadPromise) {
    return loadPromise;
  }

  loadPromise = new Promise<TurnstileApi>((resolve, reject) => {
    const existing = document.querySelector<HTMLScriptElement>(
      `script[src="${TURNSTILE_SCRIPT_SRC}"]`
    );
    const script = existing ?? document.createElement('script');

    const cleanupListeners = () => {
      clearTimeout(timer);
      script.removeEventListener('load', onLoad);
      script.removeEventListener('error', onError);
    };

    const removeFailedScript = () => {
      // 失敗した script 要素を取り除き、次回リトライ時に再取得できるようにする
      if (script.parentNode) {
        script.parentNode.removeChild(script);
      }
    };

    const onLoad = () => {
      cleanupListeners();
      if (window.turnstile) {
        resolve(window.turnstile);
      } else {
        removeFailedScript();
        loadPromise = null;
        reject(new Error('Turnstile API の初期化に失敗しました'));
      }
    };

    const onError = () => {
      cleanupListeners();
      removeFailedScript();
      loadPromise = null;
      reject(new Error('人間確認（Turnstile）スクリプトの読み込みに失敗しました'));
    };

    const timer = setTimeout(() => {
      cleanupListeners();
      removeFailedScript();
      loadPromise = null;
      reject(new Error('人間確認（Turnstile）の読み込みがタイムアウトしました'));
    }, TURNSTILE_LOAD_TIMEOUT_MS);

    script.addEventListener('load', onLoad);
    script.addEventListener('error', onError);

    if (!existing) {
      script.src = TURNSTILE_SCRIPT_SRC;
      script.async = true;
      script.defer = true;
      script.crossOrigin = 'anonymous';
      document.head.appendChild(script);
    }
  });

  return loadPromise;
}
