const PRELOAD_RELOAD_GUARD_KEY = 'seiryokuzu_preload_reload_guard_v1';
const MAX_AUTO_RELOADS_PER_CHUNK = 1;

interface PreloadReloadGuardState {
  buildId: string;
  attempts: Record<string, number>;
}

const activeBlockers = new Set<string>();

/** 自動ページ再読込を抑止する操作・画面状態を登録/解除する */
export function setPreloadReloadBlocker(id: string, blocked: boolean): void {
  if (blocked) {
    activeBlockers.add(id);
  } else {
    activeBlockers.delete(id);
  }
}

export function hasPreloadReloadBlocker(): boolean {
  return activeBlockers.size > 0;
}

export function clearPreloadReloadBlockersForTest(): void {
  activeBlockers.clear();
}

export function resolveCurrentBuildId(doc: Document | undefined = typeof document !== 'undefined' ? document : undefined): string {
  if (doc) {
    const scripts = doc.querySelectorAll?.('script[type="module"][src]');
    if (scripts && scripts.length > 0) {
      const src = scripts[0].getAttribute('src') ?? '';
      if (src) return src.split('?')[0].split('#')[0];
    }
  }
  return 'default';
}

export function extractPreloadChunkKey(payload: unknown, fallbackPath = ''): string {
  const msg =
    payload instanceof Error
      ? payload.message
      : typeof payload === 'string'
        ? payload
        : typeof (payload as { message?: unknown } | null)?.message === 'string'
          ? String((payload as { message: string }).message)
          : '';
  const match = msg.match(/[^\s"'()]+\.(?:m?js|css)(?:\?[^\s"'()]*)?/i);
  if (match) {
    return match[0].split('?')[0].split('#')[0];
  }
  return fallbackPath || 'unknown-chunk';
}

function readGuardState(storage: Storage, buildId: string): PreloadReloadGuardState {
  try {
    const raw = storage.getItem(PRELOAD_RELOAD_GUARD_KEY);
    if (!raw) return { buildId, attempts: {} };
    const parsed = JSON.parse(raw) as Partial<PreloadReloadGuardState>;
    if (parsed && parsed.buildId === buildId && parsed.attempts && typeof parsed.attempts === 'object') {
      return { buildId, attempts: { ...parsed.attempts } };
    }
  } catch {
    // 破損データは無視して初期化する
  }
  return { buildId, attempts: {} };
}

export interface HandlePreloadErrorOptions {
  event: { preventDefault: () => void; payload?: unknown };
  storage?: Storage;
  reload?: () => void;
  buildId?: string;
  pathname?: string;
}

/**
 * vite:preloadError 受信時に自動再読込すべきか判定して実行する。
 * - 操作中・未保存状態（ブロッカーあり）では自動再読込せず、各UIの再試行・戻るに委ねる。
 * - 安全な初回起動（例: /admin 直アクセス）のみ、同一ビルド・同一チャンクにつき1回だけ自動再読込する。
 */
export function handleVitePreloadError(opts: HandlePreloadErrorOptions): boolean {
  if (hasPreloadReloadBlocker()) {
    return false;
  }
  const storage = opts.storage ?? (typeof sessionStorage !== 'undefined' ? sessionStorage : undefined);
  const reload = opts.reload ?? (() => window.location.reload());
  if (!storage) return false;

  const buildId = opts.buildId ?? resolveCurrentBuildId();
  const pathname = opts.pathname ?? (typeof window !== 'undefined' ? window.location.pathname : '');
  const chunkKey = extractPreloadChunkKey(opts.event.payload, pathname);

  try {
    const state = readGuardState(storage, buildId);
    const count = Number(state.attempts[chunkKey] ?? 0);
    if (count >= MAX_AUTO_RELOADS_PER_CHUNK) {
      return false;
    }
    state.attempts[chunkKey] = count + 1;
    storage.setItem(PRELOAD_RELOAD_GUARD_KEY, JSON.stringify(state));
  } catch {
    return false;
  }

  opts.event.preventDefault();
  reload();
  return true;
}
