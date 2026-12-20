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

function replyGame(message: { type: string }, ports?: MessagePort[]) {
  if (message.type === 'check_notification_client') ports?.[0].postMessage('game');
}

async function clickRoot(clients: unknown[] | Error) {
  const { mockSelf, listeners } = await loadSwWithMocks();
  if (clients instanceof Error) mockSelf.clients.matchAll.mockRejectedValueOnce(clients);
  else mockSelf.clients.matchAll.mockResolvedValueOnce(clients);
  const waits: Promise<unknown>[] = [];
  listeners.get('notificationclick')?.({
    notification: { close: vi.fn(), data: { url: '/' } },
    waitUntil: (p: Promise<unknown>) => waits.push(p),
  });
  await Promise.all(waits);
  return mockSelf.clients;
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

  it('購読更新時は鍵を渡さず、閉じたタブがあっても他タブに再照合を促す', async () => {
    const { mockSelf, listeners } = await loadSwWithMocks();
    const postMessage = vi.fn();
    mockSelf.clients.matchAll.mockResolvedValueOnce([
      { postMessage() { throw new Error('closed'); } }, { postMessage },
    ]);
    const waits: Promise<unknown>[] = [];
    listeners.get('pushsubscriptionchange')?.({
      newSubscription: { endpoint: 'private' },
      waitUntil: (p: Promise<unknown>) => waits.push(p),
    });
    await Promise.all(waits);
    expect(postMessage).toHaveBeenCalledExactlyOnceWith({ type: 'push_subscription_changed' });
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

  it('起動中のゲームがない場合とタブ取得失敗時は通知一覧を指定して開く', async () => {
    for (const input of [[], new Error('unavailable')]) {
      const clients = await clickRoot(input);
      expect(clients.openWindow).toHaveBeenCalledExactlyOnceWith('/?tab=notifications');
    }
  });

  it('古いURLのまま管理画面に移ったタブを使わず、失敗したタブの次のゲームを開く', async () => {
    const url = 'https://seiryokuzu.example/';
    const admin = { url, focus: vi.fn(), postMessage: vi.fn() };
    const external = { url: 'https://other.example/', focus: vi.fn(), postMessage: vi.fn(replyGame) };
    const closing = { url, focus: vi.fn().mockRejectedValue(new Error('closed')), postMessage: vi.fn(replyGame) };
    const game = { url, focus: vi.fn().mockResolvedValue(undefined), postMessage: vi.fn(replyGame) };
    const clients = await clickRoot([admin, external, closing, game]);
    expect(admin.focus).not.toHaveBeenCalled();
    expect(external.postMessage).not.toHaveBeenCalled();
    expect(closing.focus).toHaveBeenCalledOnce();
    expect(game.focus).toHaveBeenCalledOnce();
    expect(game.postMessage).toHaveBeenCalledWith({ type: 'open_notifications' });
    expect(clients.openWindow).not.toHaveBeenCalled();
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
      postMessage: vi.fn(replyGame),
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
      postMessage: vi.fn(replyGame),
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
