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

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const targetUrl = sanitizeNotificationUrl(event.notification.data && event.notification.data.url);
  event.waitUntil(
    self.clients
      .matchAll({ type: 'window', includeUncontrolled: true })
      .then((clients) => {
        for (const client of clients) {
          let pathname = '/';
          try {
            pathname = new URL(client.url).pathname;
          } catch {
            // URL パース失敗時は対象外として扱う
            continue;
          }
          if (pathname === '/admin' || pathname.startsWith('/admin/')) {
            continue;
          }
          if ('focus' in client) {
            return client
              .focus()
              .then((focused) => {
                try {
                  (focused || client).postMessage({ type: 'open_notifications' });
                } catch {
                  // ignore
                }
                return focused;
              })
              .catch(() => (self.clients.openWindow ? self.clients.openWindow(targetUrl) : undefined));
          }
        }
        if (self.clients.openWindow) {
          return self.clients.openWindow(targetUrl);
        }
        return undefined;
      })
  );
});

if (typeof module !== 'undefined' && module.exports) {
  module.exports = { sanitizeNotificationUrl };
}
