import { afterEach, describe, expect, it, vi } from 'vitest';

async function loadSwWithMocks(origin = 'https://seiryokuzu.example') {
  const fsMod = (await import(/* @vite-ignore */ `node:${'fs'}`)) as {
    readFileSync: (file: URL, encoding: string) => string;
  };
  const swSource = fsMod.readFileSync(new URL('../../public/sw.js', import.meta.url), 'utf8');

  const listeners = new Map<string, (event: unknown) => void>();
  const mockSelf = {
    location: { origin },
    skipWaiting: vi.fn(),
    clients: {
      claim: vi.fn(),
      matchAll: vi.fn(async (): Promise<unknown[]> => []),
      openWindow: vi.fn(async () => undefined),
    },
    registration: {
      showNotification: vi.fn(async () => undefined),
    },
    addEventListener: vi.fn((type: string, cb: (event: unknown) => void) => {
      listeners.set(type, cb);
    }),
  };
  vi.stubGlobal('self', mockSelf);
  const mod = { exports: {} as { sanitizeNotificationUrl?: (u: unknown, b?: string) => string } };
  const runner = new Function('self', 'module', swSource) as (
    selfArg: unknown,
    moduleArg: typeof mod
  ) => void;
  runner(mockSelf, mod);
  return {
    mockSelf,
    listeners,
    sanitizeNotificationUrl: mod.exports.sanitizeNotificationUrl!,
  };
}

describe('public/sw.js notification URL sanitization', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('同一オリジンの相対・絶対 http(s) URL のみ許可し、危険または外部 URL は / へフォールバックする', async () => {
    const { sanitizeNotificationUrl } = await loadSwWithMocks('https://seiryokuzu.example');

    expect(sanitizeNotificationUrl('/?x=12&y=34#cell')).toBe('/?x=12&y=34#cell');
    expect(sanitizeNotificationUrl('https://seiryokuzu.example/diplomacy?tab=war')).toBe(
      '/diplomacy?tab=war'
    );
    expect(sanitizeNotificationUrl('javascript:alert(1)')).toBe('/');
    expect(sanitizeNotificationUrl('data:text/html,<script>alert(1)</script>')).toBe('/');
    expect(sanitizeNotificationUrl('https://evil.example/phish')).toBe('/');
    expect(sanitizeNotificationUrl('//evil.example/phish')).toBe('/');
    expect(sanitizeNotificationUrl('https://seiryokuzu.example//evil.example/phish')).toBe('/');
    expect(sanitizeNotificationUrl('https://seiryokuzu.example/\\evil.example/phish')).toBe('/');
    expect(sanitizeNotificationUrl('/admin')).toBe('/');
    expect(sanitizeNotificationUrl('/admin/logs')).toBe('/');
    expect(sanitizeNotificationUrl(null)).toBe('/');
    expect(sanitizeNotificationUrl('')).toBe('/');
  });

  it('push と notificationclick でも遷移先 URL をサニタイズして扱う', async () => {
    const { mockSelf, listeners } = await loadSwWithMocks('https://seiryokuzu.example');

    const pushWaitPromises: Promise<unknown>[] = [];
    listeners.get('push')?.({
      data: {
        json: () => ({ title: 'テスト', body: '本文', url: 'https://evil.example/hijack' }),
      },
      waitUntil: (p: Promise<unknown>) => pushWaitPromises.push(p),
    });
    await Promise.all(pushWaitPromises);
    expect(mockSelf.registration.showNotification).toHaveBeenCalledWith(
      '勢力図 - テスト',
      expect.objectContaining({
        data: { url: '/' },
      })
    );

    const clickWaitPromises: Promise<unknown>[] = [];
    listeners.get('notificationclick')?.({
      notification: {
        close: vi.fn(),
        data: { url: 'javascript:alert(1)' },
      },
      waitUntil: (p: Promise<unknown>) => clickWaitPromises.push(p),
    });
    await Promise.all(clickWaitPromises);
    expect(mockSelf.clients.openWindow).toHaveBeenCalledWith('/');
  });

  it('notificationclick で /admin を除外し既存タブへの focus 失敗時は openWindow へフォールバックする', async () => {
    const { mockSelf, listeners } = await loadSwWithMocks('https://seiryokuzu.example');
    const adminClient = {
      url: 'https://seiryokuzu.example/admin',
      focus: vi.fn(async () => adminClient),
      postMessage: vi.fn(),
    };
    const gameClient = {
      url: 'https://seiryokuzu.example/',
      focus: vi.fn(async () => {
        throw new Error('focus denied');
      }),
      postMessage: vi.fn(),
    };
    mockSelf.clients.matchAll.mockResolvedValueOnce([adminClient, gameClient]);

    const clickWaitPromises: Promise<unknown>[] = [];
    listeners.get('notificationclick')?.({
      notification: {
        close: vi.fn(),
        data: { url: '/?tab=notifications' },
      },
      waitUntil: (p: Promise<unknown>) => clickWaitPromises.push(p),
    });
    await Promise.all(clickWaitPromises);
    expect(adminClient.focus).not.toHaveBeenCalled();
    expect(gameClient.focus).toHaveBeenCalledTimes(1);
    expect(mockSelf.clients.openWindow).toHaveBeenCalledWith('/?tab=notifications');
  });

  it('notificationclick で既存ゲームタブへの focus 成功時は open_notifications を送信し新規タブを開かない', async () => {
    const { mockSelf, listeners } = await loadSwWithMocks('https://seiryokuzu.example');
    const gameClient = {
      url: 'https://seiryokuzu.example/',
      focus: vi.fn(async () => gameClient),
      postMessage: vi.fn(),
    };
    mockSelf.clients.matchAll.mockResolvedValueOnce([gameClient]);

    const clickWaitPromises: Promise<unknown>[] = [];
    listeners.get('notificationclick')?.({
      notification: {
        close: vi.fn(),
        data: { url: '/?tab=notifications' },
      },
      waitUntil: (p: Promise<unknown>) => clickWaitPromises.push(p),
    });
    await Promise.all(clickWaitPromises);
    expect(gameClient.focus).toHaveBeenCalledTimes(1);
    expect(gameClient.postMessage).toHaveBeenCalledWith({ type: 'open_notifications' });
    expect(mockSelf.clients.openWindow).not.toHaveBeenCalled();
  });
});
