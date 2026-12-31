// Service worker: la web abre al momento aunque la red vaya mal, y los avisos de tu Mac llegan
// con la app cerrada. El contenido del aviso viene cifrado de punta a punta; aquí se descifra con
// la clave guardada al vincular.

importScripts('crypto.js');
const { MTC } = self;

const CACHE = 'midterm-v2';
const SHELL = [
  './',
  'index.html',
  'app.js',
  'session.js',
  'style.css',
  'crypto.js',
  'manifest.webmanifest',
  'icon-180.png',
  'icon-192.png',
];

self.addEventListener('install', (e) => {
  e.waitUntil(
    caches
      .open(CACHE)
      .then((c) => c.addAll(SHELL))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener('activate', (e) => {
  e.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k.startsWith('midterm-') && k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

// Lo de la red si llega pronto (siempre la última versión); si tarda o no hay red, lo guardado,
// que abre al instante. Lo que llega tarde se guarda para la próxima vez.
const PATIENCE = 1200;
self.addEventListener('fetch', (e) => {
  const url = new URL(e.request.url);
  if (e.request.method !== 'GET' || url.origin !== location.origin || url.pathname.startsWith('/ws/')) return;
  const key = url.pathname === '/' || url.pathname === '/index.html' ? './' : url.pathname;
  if (key !== './' && (!SHELL.includes(key.slice(1)) || url.search)) return;
  e.respondWith(
    caches.open(CACHE).then(async (c) => {
      const fresh = fetch(e.request).then((res) => {
        if (res.ok && !res.redirected && !url.search) c.put(key, res.clone());
        return res;
      });
      const hit = await c.match(key, { ignoreSearch: true });
      if (!hit) return fresh;
      const slow = new Promise((r) => setTimeout(() => r(hit), PATIENCE));
      return Promise.race([fresh.catch(() => hit), slow]);
    }),
  );
});

self.addEventListener('push', (e) => {
  e.waitUntil(
    (async () => {
      let n = { title: 'midterm', body: '', pane: null, tag: 'midterm' };
      try {
        const msg = e.data.json();
        const stored = await MTC.idbGet('key');
        const { key } = typeof stored === 'string' ? await MTC.pairing(stored) : stored;
        n = { ...n, ...(await MTC.open(key, 'h', MTC.unb64url(msg.d))) };
        if (typeof n.title !== 'string' || typeof n.body !== 'string' || !Number.isSafeInteger(n.pane)) return;
      } catch {
        return;
      }
      // Con la app delante no hace falta (el relé ya lo evita, pero puede haberse enterado tarde).
      const wins = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
      const front = wins.some((w) => w.visibilityState === 'visible' && w.focused);
      if (front && !n.always) return;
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
  const pane = e.notification.data?.pane;
  e.waitUntil(
    (async () => {
      const wins = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
      for (const w of wins) {
        w.postMessage({ open: pane });
        return w.focus();
      }
      return self.clients.openWindow(pane != null ? `./?pane=${pane}` : './');
    })(),
  );
});
