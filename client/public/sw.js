/** 通知クリック先の遷移URLを同一オリジンの安全なパスへ正規化する */
function sanitizeNotificationUrl(rawUrl, baseOrigin) {
  if (typeof rawUrl !== 'string') return '/';
  const trimmed = rawUrl.trim();
  if (!trimmed) return '/';
  const origin =
    typeof baseOrigin === 'string' && baseOrigin
      ? baseOrigin
      : self && self.location && self.location.origin
        ? self.location.origin
        : '';
  if (!origin) return '/';
  try {
    const parsed = new URL(trimmed, origin);
    if (
      parsed.origin === origin &&
      (parsed.protocol === 'http:' || parsed.protocol === 'https:') &&
      parsed.pathname.startsWith('/') &&
      !parsed.pathname.startsWith('//') &&
      !parsed.pathname.includes('\\') &&
      parsed.pathname !== '/admin' &&
      !parsed.pathname.startsWith('/admin/')
    ) {
      const normalized = `${parsed.pathname}${parsed.search}${parsed.hash}`;
      if (normalized.startsWith('/') && !normalized.startsWith('//')) {
        return normalized;
      }
    }
  } catch {
    // パース不能なURLは安全のためルートへフォールバックする
  }
  return '/';
}

self.addEventListener('install', () => {
  self.skipWaiting();
});

self.addEventListener('activate', (event) => {
  event.waitUntil(self.clients.claim());
});

// 鍵や配信先は渡さず、ログインと通知設定を確認できる画面側で購読を再照合する。
self.addEventListener('pushsubscriptionchange', (event) => {
  event.waitUntil(self.clients.matchAll({ type: 'window', includeUncontrolled: true }).then((clients) => {
    for (const client of clients) {
      try {
        client.postMessage({ type: 'push_subscription_changed' });
      } catch {
        // 閉じたタブは次回起動時に同期する。
      }
    }
  }));
});

self.addEventListener('push', (event) => {
  let data = {
    title: '勢力図',
    body: '新しい通知があります',
    tag: 'seiryokuzu-push-default',
    url: '/',
  };
  if (event.data) {
    try {
      const parsed = event.data.json();
      if (parsed && typeof parsed === 'object') {
        if (typeof parsed.title === 'string' && parsed.title) data.title = parsed.title;
        if (typeof parsed.body === 'string' && parsed.body) data.body = parsed.body;
        if (typeof parsed.tag === 'string' && parsed.tag) data.tag = parsed.tag;
        if (typeof parsed.url === 'string' && parsed.url) data.url = sanitizeNotificationUrl(parsed.url);
      }
    } catch {
      try {
        const text = event.data.text();
        if (text) data.body = text;
      } catch {
        // ignore
      }
    }
  }

  event.waitUntil(
    self.registration.showNotification(`勢力図 - ${data.title}`, {
      body: data.body,
      tag: data.tag,
      icon: '/icon-192.png',
      badge: '/icon-192.png',
      data: { url: sanitizeNotificationUrl(data.url) },
    })
  );
});

// 履歴 API で管理画面に切り替わっても Client.url は元のままの場合がある。
// ゲーム画面の受信準備を確かめ、応答のないタブは短時間で候補から外す。
function checkGameClient(client) {
  if (typeof MessageChannel !== 'function') return Promise.resolve(false);
  return new Promise((resolve) => {
    const { port1, port2 } = new MessageChannel();
    const finish = (ready) => {
      clearTimeout(timeout);
      port1.close();
      resolve(ready);
    };
    const timeout = setTimeout(() => finish(false), 500);
    port1.onmessage = (event) => finish(event.data === 'game');
    port1.onmessageerror = () => finish(false);
    try {
      client.postMessage({ type: 'check_notification_client' }, [port2]);
    } catch {
      port2.close();
      finish(false);
    }
  });
}

async function openNotifications(targetUrl) {
  try {
    const clients = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    const candidates = clients.filter((client) => {
      try {
        const url = new URL(client.url);
        return (url.protocol === 'http:' || url.protocol === 'https:') &&
          url.origin === self.location.origin && url.pathname !== '/admin' &&
          !url.pathname.startsWith('/admin/') && typeof client.focus === 'function';
      } catch {
        return false;
      }
    });
    const ready = candidates.map(checkGameClient);
    for (const [i, client] of candidates.entries()) {
      if (!(await ready[i])) continue;
      try {
        const focused = await client.focus();
        (focused || client).postMessage({ type: 'open_notifications' });
        return;
      } catch {
        // 確認後に閉じた場合は次のゲームタブを試す。
      }
    }
  } catch {
    // タブ一覧が取得できない場合も新しい画面で開く。
  }
  if (self.clients.openWindow) await self.clients.openWindow(targetUrl);
}

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const url = event.notification.data?.url;
  const targetUrl = url === '/' || !url ? '/?tab=notifications' : sanitizeNotificationUrl(url);
  event.waitUntil(openNotifications(targetUrl));
});

if (typeof module !== 'undefined' && module.exports) {
  module.exports = { sanitizeNotificationUrl };
}
