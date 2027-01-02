// Zero-dependency Web Push: VAPID signing (RFC 8292) and aes128gcm encryption (RFC 8291) using
// WebCrypto. Payloads are already end-to-end encrypted by midterm; this only wraps them for the
// browser push service (Apple, Google, Mozilla).

const enc = new TextEncoder();
// RFC 8291 / 8188 single 4096-byte record: 86-byte header + 1-byte delimiter + 16-byte tag.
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

/** Fresh VAPID key pair: `{ publicKey, privateJwk }` (public key as raw base64url). */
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
  // WebCrypto signs in 64-byte raw r||s format, which is what JWS expects.
  const sig = await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, key, enc.encode(`${header}.${claims}`));
  return `vapid t=${header}.${claims}.${b64url(sig)}, k=${vapid.publicKey}`;
}

/**
 * Encrypts `payload` for a push subscription (RFC 8291). `test` pins the salt and server keys
 * (only for verifying against RFC test vectors).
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
  // Single record: payload followed by the 0x02 final-record delimiter.
  const plain = concat(payload, new Uint8Array([2]));
  const key = await crypto.subtle.importKey('raw', cek, 'AES-GCM', false, ['encrypt']);
  const cipher = new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv: nonce }, key, plain));
  const rs = new Uint8Array([0, 0, 0x10, 0]); // 4096
  return concat(salt, rs, new Uint8Array([asPublic.length]), asPublic, cipher);
}

/**
 * Sends a push notification. Returns the push service HTTP status (404/410: subscription expired).
 * `topic` replaces any pending notification with the same topic (one per session).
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
  // Use "manual" rather than "error", which Workers rejects before sending. Redirects are still
  // not followed: a 3xx is treated as another failed delivery.
  const res = await fetch(sub.endpoint, { method: 'POST', headers, body, redirect: 'manual', signal: AbortSignal.timeout(10000) });
  return res.status;
}

// Re-validated on send as well, in case the subscription came from an older version.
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
