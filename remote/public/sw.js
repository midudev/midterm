// Service worker: la web abre al momento aunque la red vaya mal, y los avisos de tu equipo llegan
// con la app cerrada. El contenido del aviso viene cifrado de punta a punta; aquí se descifra con
// la clave guardada al vincular.

importScripts('crypto.js');
const { MTC } = self;

const CACHE = 'midterm-v5';
const PUSH_FRESH_MS = 3_900_000; // TTL de 1 h + margen de reloj de 5 min.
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
        // Sin almacenamiento se puede arrancar en línea. Conserva el worker anterior si falla la descarga.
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
      .catch(() => {}) // El navegador puede haber revocado el acceso al almacenamiento.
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
  const cache = Promise.resolve().then(() => caches.open(CACHE)).catch(() => null);
  const cached = cache.then((c) => c?.match(key, { ignoreSearch: true })).catch(() => null);
  const fresh = fetch(e.request);
  // Mantén vivo el worker hasta guardar la respuesta tardía. Si falta espacio, la red sigue funcionando.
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
 * Midterm 0.2.0 cifra los avisos como el resto de mensajes al móvil, sin hora ni identificador. Se
 * aceptan hasta que llega el primero de los de ahora: desde ahí, uno de esos solo puede ser antiguo
 * y repetido.
 */
async function oldPush(key, sealed, now) {
  if (await MTC.idbGet('dated')) return null;
  const d = await MTC.open(key, 'h', sealed);
  // Las pantallas y el estado de las sesiones también van así, pero llevan su tipo.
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
        // La hora del aviso es la del equipo. La página apunta cuánto se aparta el reloj del móvil.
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
      // Con la app delante no hace falta (el relé ya lo evita, pero puede haberse enterado tarde).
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
