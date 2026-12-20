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
let initializedScript: HTMLScriptElement | null = null;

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

  const pending: Promise<TurnstileApi> = new Promise<TurnstileApi>((resolve, reject) => {
    // 初期化済みの API が消えた場合、読み込み済みの要素から再び load は届かない。
    if (initializedScript) {
      initializedScript.parentNode?.removeChild(initializedScript);
      initializedScript = null;
    }
    const existing = document.querySelector<HTMLScriptElement>(
      `script[src="${TURNSTILE_SCRIPT_SRC}"]`
    );
    const script = existing ?? document.createElement('script');

    const cleanupListeners = () => {
      loadPromise = null;
      clearTimeout(timer);
      script.removeEventListener('load', onLoad);
      script.removeEventListener('error', onError);
    };

    const fail = (message: string) => {
      cleanupListeners();
      script.parentNode?.removeChild(script);
      reject(new Error(message));
    };

    const onLoad = () => {
      if (window.turnstile) {
        cleanupListeners();
        initializedScript = script;
        resolve(window.turnstile);
      } else {
        fail('Turnstile API の初期化に失敗しました');
      }
    };

    const onError = () => {
      fail('人間確認（Turnstile）スクリプトの読み込みに失敗しました');
    };

    const timer = setTimeout(() => {
      fail('人間確認（Turnstile）の読み込みがタイムアウトしました');
    }, TURNSTILE_LOAD_TIMEOUT_MS);

    try {
      script.addEventListener('load', onLoad);
      script.addEventListener('error', onError);
      if (!existing) {
        script.src = TURNSTILE_SCRIPT_SRC;
        script.async = true;
        script.defer = true;
        script.crossOrigin = 'anonymous';
        document.head.appendChild(script);
      }
    } catch {
      onError();
    }
  }).finally(() => {
    // 生成中の同期例外も代入後に解放する。既に始まった再試行には触れない。
    if (loadPromise === pending) loadPromise = null;
  });

  loadPromise = pending;
  return pending;
}
