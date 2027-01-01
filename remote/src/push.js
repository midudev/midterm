// Web Push sin dependencias: la firma VAPID (RFC 8292) y el cifrado aes128gcm (RFC 8291) con
// WebCrypto. Lo que se manda ya va cifrado de punta a punta por midterm: aquí solo se envuelve
// para el servicio de avisos del navegador (Apple, Google, Mozilla).

const enc = new TextEncoder();
// RFC 8291 / 8188 con un solo registro de 4096 bytes: 86 de cabecera + 1 delimitador + 16 etiqueta.
export const MAX_PUSH_PAYLOAD = 4096 - 86 - 17;

export function b64url(bytes) {
  let s = '';
  for (const b of new Uint8Array(bytes)) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

export function unb64url(s) {
  const b = atob(s.replace(/-/g, '+').replace(/_/g, '/') + '==='.slice((s.length + 3) % 4));
  const out = new Uint8Array(b.length);
  for (let i = 0; i < b.length; i++) out[i] = b.charCodeAt(i);
  return out;
}

function concat(...parts) {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let o = 0;
  for (const p of parts) {
    out.set(p, o);
    o += p.length;
  }
  return out;
}

async function hkdf(salt, ikm, info, len) {
  const key = await crypto.subtle.importKey('raw', ikm, 'HKDF', false, ['deriveBits']);
  return new Uint8Array(await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt, info }, key, len * 8));
}

/** Claves VAPID nuevas: `{ publicKey, privateJwk }` (la pública, en bruto y en base64url). */
export async function vapidKeys() {
  const pair = await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify']);
  const raw = new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey));
  return { publicKey: b64url(raw), privateJwk: await crypto.subtle.exportKey('jwk', pair.privateKey) };
}

async function vapidHeader(endpoint, vapid, subject) {
  const aud = new URL(endpoint).origin;
  const header = b64url(enc.encode(JSON.stringify({ typ: 'JWT', alg: 'ES256' })));
  const exp = Math.floor(Date.now() / 1000) + 12 * 3600;
  const claims = b64url(enc.encode(JSON.stringify({ aud, exp, sub: subject })));
  const key = await crypto.subtle.importKey('jwk', vapid.privateJwk, { name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign']);
  // WebCrypto firma en el formato r‖s de 64 bytes, que es justo el de JWS.
  const sig = await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, key, enc.encode(`${header}.${claims}`));
  return `vapid t=${header}.${claims}.${b64url(sig)}, k=${vapid.publicKey}`;
}

/**
 * Cifra `payload` para una suscripción (RFC 8291). `test` fija la sal y las claves del servidor
 * (solo para comprobarlo con los vectores del RFC).
 */
export async function encryptPayload(sub, payload, test) {
  if (payload.byteLength > MAX_PUSH_PAYLOAD) throw new RangeError('Push payload too large');
  const uaPublic = unb64url(sub.keys.p256dh);
  const auth = unb64url(sub.keys.auth);
  const local = test?.local ?? (await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits']));
  const asPublic = new Uint8Array(await crypto.subtle.exportKey('raw', local.publicKey));
  const uaKey = await crypto.subtle.importKey('raw', uaPublic, { name: 'ECDH', namedCurve: 'P-256' }, false, []);
  const shared = new Uint8Array(await crypto.subtle.deriveBits({ name: 'ECDH', public: uaKey }, local.privateKey, 256));
  const ikm = await hkdf(auth, shared, concat(enc.encode('WebPush: info\0'), uaPublic, asPublic), 32);
  const salt = test?.salt ?? crypto.getRandomValues(new Uint8Array(16));
  const cek = await hkdf(salt, ikm, enc.encode('Content-Encoding: aes128gcm\0'), 16);
  const nonce = await hkdf(salt, ikm, enc.encode('Content-Encoding: nonce\0'), 12);
  // Un solo registro: los datos y el delimitador 0x02 de último registro.
  const plain = concat(payload, new Uint8Array([2]));
  const key = await crypto.subtle.importKey('raw', cek, 'AES-GCM', false, ['encrypt']);
  const cipher = new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv: nonce }, key, plain));
  const rs = new Uint8Array([0, 0, 0x10, 0]); // 4096
  return concat(salt, rs, new Uint8Array([asPublic.length]), asPublic, cipher);
}

/**
 * Manda un aviso. Devuelve el código HTTP del servicio (404 y 410: la suscripción ya no vale).
 * `topic` sustituye al aviso pendiente del mismo tema (uno por sesión).
 */
export async function sendPush(sub, payload, { vapid, subject, topic, urgency = 'high', ttl = 3600 }) {
  if (!validSub(sub)) throw new TypeError('Invalid push subscription');
  const body = await encryptPayload(sub, payload);
  const headers = {
    Authorization: await vapidHeader(sub.endpoint, vapid, subject),
    'Content-Encoding': 'aes128gcm',
    'Content-Type': 'application/octet-stream',
    TTL: String(ttl),
    Urgency: urgency,
  };
  if (topic) headers.Topic = topic.replace(/[^A-Za-z0-9_-]/g, '').slice(0, 32);
  // «manual» y no «error», que Workers rechaza sin llegar a salir. Tampoco sigue la redirección: el
  // 3xx es un envío fallido más.
  const res = await fetch(sub.endpoint, { method: 'POST', headers, body, redirect: 'manual', signal: AbortSignal.timeout(10000) });
  return res.status;
}

// Se valida también al enviar, por si la suscripción procede de una versión anterior.
const PUSH_HOSTS = ['fcm.googleapis.com', 'android.googleapis.com', 'push.services.mozilla.com', 'push.apple.com', 'notify.windows.com'];

export function validSub(sub) {
  if (typeof sub?.endpoint !== 'string' || sub.endpoint.length > 1024) return false;
  const { p256dh, auth } = sub.keys ?? {};
  if (typeof p256dh !== 'string' || !/^[A-Za-z0-9_-]{87}$/.test(p256dh)) return false;
  if (typeof auth !== 'string' || !/^[A-Za-z0-9_-]{22}$/.test(auth)) return false;
  try {
    const pub = unb64url(p256dh);
    const secret = unb64url(auth);
    if (pub.length !== 65 || pub[0] !== 0x04 || secret.length !== 16) return false;
    const url = new URL(sub.endpoint);
    if (url.protocol !== 'https:' || url.port || url.username || url.password || url.hash || url.pathname === '/') return false;
    return PUSH_HOSTS.some((h) => url.hostname === h || url.hostname.endsWith('.' + h));
  } catch {
    return false;
  }
}
