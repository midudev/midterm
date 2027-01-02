// Service worker: the web app opens instantly even on a poor network, and alerts from your
// computer arrive when the app is closed. Alert content is end-to-end encrypted and decrypted
// here using the key saved during pairing.

importScripts('crypto.js');
const { MTC } = self;

const CACHE = 'midterm-v5';
const PUSH_FRESH_MS = 3_900_000; // 1 h TTL + 5 min clock skew margin.
const seenPushes = new Map();
const SHELL = [
  './',
  'index.html',
  'app.js',
  'preferences.js',
  'session.js',
  'style.css',
  'crypto.js',
  'manifest.webmanifest',
  'icon-180.png',
  'icon-192.png',
  'icon-512.png',
];

self.addEventListener('install', (e) => {
  e.waitUntil(
    Promise.resolve()
      .then(() => caches.open(CACHE))
      .then((c) => c.addAll(SHELL))
      .catch((err) => {
        // Without storage it can still boot online. Keep the previous worker if fetching fails.
        if (err.name !== 'SecurityError' && err.name !== 'QuotaExceededError') throw err;
      })
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener('activate', (e) => {
  e.waitUntil(
    Promise.resolve()
      .then(() => caches.keys())
      .then((keys) => Promise.all(keys.filter((k) => k.startsWith('midterm-') && k !== CACHE).map((k) => caches.delete(k))))
      .catch(() => {}) // The browser may have revoked storage access.
      .then(() => self.clients.claim()),
  );
});

// Prefer network if it arrives quickly (always the latest version); if slow or offline, serve the
// cached copy for instant startup. Late responses are cached for the next visit.
const PATIENCE = 1200;
self.addEventListener('fetch', (e) => {
  const url = new URL(e.request.url);
  if (e.request.method !== 'GET' || url.origin !== location.origin || url.pathname.startsWith('/ws/')) return;
  const key = url.pathname === '/' || url.pathname === '/index.html' ? './' : url.pathname;
  if (key !== './' && (!SHELL.includes(key.slice(1)) || url.search)) return;
  const cache = Promise.resolve().then(() => caches.open(CACHE)).catch(() => null);
  const cached = cache.then((c) => c?.match(key, { ignoreSearch: true })).catch(() => null);
  const fresh = fetch(e.request);
  // Keep the worker alive until the late response is cached. If out of quota, the network still works.
  e.waitUntil(
    fresh.then((res) => {
      if (!res.ok || res.type !== 'basic' || res.redirected || url.search) return;
      const copy = res.clone();
      return cache.then((c) => c?.put(key, copy));
    }).catch(() => {}),
  );
  const response = fresh.then(
    async (res) => res.status >= 500 ? (await cached) || res : res,
    async (err) => {
      const hit = await cached;
      if (hit) return hit;
      throw err;
    },
  );
  const slow = new Promise((resolve) => setTimeout(resolve, PATIENCE));
  e.respondWith(Promise.race([response, slow.then(() => cached).then((hit) => hit || response)]));
});

/**
 * Midterm 0.2.0 encrypts alerts like regular messages to the phone, without a timestamp or ID.
 * They are accepted until the first new-format alert arrives: after that, any legacy alert can
 * only be an old replay.
 */
async function oldPush(key, sealed, now) {
  if (await MTC.idbGet('dated')) return null;
  const d = await MTC.open(key, 'h', sealed);
  // Screens and session state also use this direction, but they include a `t` field.
  if (!d || 't' in d) return null;
  return { ...d, old: true, t: 'push', ts: now, n: MTC.b64url(crypto.getRandomValues(new Uint8Array(9))) };
}

self.addEventListener('push', (e) => {
  e.waitUntil(
    (async () => {
      let n;
      try {
        const msg = e.data.json();
        if (typeof msg?.d !== 'string') return;
        const stored = await MTC.idbGet('key');
        const pair = typeof stored === 'string' ? await MTC.pairing(stored) : stored;
        if (!pair?.key) return;
        const sealed = MTC.unb64url(msg.d);
        const now = Date.now();
        const d = (await MTC.open(pair.key, 'n', sealed).catch(() => null)) ?? (await oldPush(pair.key, sealed, now));
        // The alert timestamp comes from the host. The page records how far off the phone's clock is.
        const skew = Number(await MTC.idbGet('skew')) || 0;
        const fresh = (at) => Math.abs(at - d.ts) <= PUSH_FRESH_MS;
        if (
          !d ||
          d.t !== 'push' ||
          typeof d.title !== 'string' ||
          typeof d.body !== 'string' ||
          typeof d.tag !== 'string' ||
          !Number.isSafeInteger(d.pane) ||
          d.pane < 0 ||
          typeof d.ts !== 'number' ||
          !(fresh(now) || fresh(now + skew)) ||
          typeof d.n !== 'string' ||
          !/^[A-Za-z0-9_-]{12}$/.test(d.n)
        ) {
          return;
        }
        for (const [k, until] of seenPushes) if (now > until) seenPushes.delete(k);
        if (seenPushes.has(d.n) || seenPushes.size >= 512) return;
        seenPushes.set(d.n, now + 2 * PUSH_FRESH_MS);
        if (!d.old) await MTC.idbSet('dated', true).catch(() => {});
        n = d;
      } catch {
        return;
      }
      // Skip if the app is in the foreground (the relay already avoids this, but may learn late).
      const wins = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
      const front = wins.some((w) => w.visibilityState === 'visible' && w.focused);
      if (front) return;
      await self.registration.showNotification(n.title, {
        body: n.body,
        tag: n.tag || 'midterm',
        renotify: true,
        icon: 'icon-192.png',
        badge: 'icon-192.png',
        data: { pane: n.pane },
      });
    })(),
  );
});

self.addEventListener('notificationclick', (e) => {
  e.notification.close();
  const raw = e.notification.data?.pane;
  const pane = Number.isSafeInteger(raw) && raw >= 0 ? raw : null;
  e.waitUntil(
    (async () => {
      const wins = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
      for (const w of wins) {
        if (pane != null) w.postMessage({ open: pane });
        return w.focus();
      }
      return self.clients.openWindow(pane != null ? `./?pane=${pane}` : './');
    })(),
  );
});
