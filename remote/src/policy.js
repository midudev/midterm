// Shared rules for the Worker and the local dev relay.
export const ROOM = /^\/ws\/([A-Za-z0-9_-]{22})$/;
export const MAX_PHONES = 8;

export function roleFor(req, url) {
  if (req.method !== 'GET' || req.headers.get('Upgrade')?.toLowerCase() !== 'websocket') return null;
  const roles = url.searchParams.getAll('role');
  if (roles.length !== 1) return null;
  const origin = req.headers.get('Origin');
  // The PWA only connects to its own origin. The native host client is not a browser.
  if (roles[0] === 'phone' && origin === url.origin) return 'phone';
  if (roles[0] === 'host' && origin === null) return 'host';
  return null;
}

export function acceptsMessage(role, msg) {
  if (typeof msg === 'string') return msg.length <= (role === 'host' ? 10_240 : 2048);
  const bytes = msg.byteLength;
  // 12-byte nonce, 16-byte tag, and (from the Mac) 8-byte recipient ID.
  return role === 'host' ? bytes > 36 && bytes <= 8 * 1024 * 1024 : bytes > 28 && bytes <= 1024 * 1024 - 8;
}

export const DAY_MS = 86_400_000;

// Maximum a room can spend in a UTC day so no one can exhaust the relay host's quota. Messages are
// the billed cost (20 count as one request): three phones watching a nonstop pane at 20 frames/s
// for 24 hours is 5.2 million. Bytes are unbilled, and 64 GB covers those frames at 12 KB each.
// Each notification change writes up to four rows: a phone does one on enable and one on disable.
export const DAY_LIMITS = { messages: 6_000_000, bytes: 64 * 1024 ** 3, changes: 40 };

/** Today's usage: returns `usage` if it's from today, or a fresh counter. */
export function today(usage, now = Date.now()) {
  const day = Math.floor(now / DAY_MS);
  return usage?.day === day ? usage : { day, messages: 0, bytes: 0, changes: 0 };
}

export const overToday = (usage) => usage.messages >= DAY_LIMITS.messages || usage.bytes >= DAY_LIMITS.bytes;

/**
 * Rate-limit key for connections and traffic: the client IP, or its /64 prefix for IPv6 (anyone
 * controls 2^64 addresses in their /64).
 */
export function clientKey(ip) {
  if (!ip?.includes(':')) return ip || 'unknown';
  const [head, tail] = ip.split('::').map((part) => (part ? part.split(':') : []));
  const groups = tail ? [...head, ...Array(Math.max(0, 8 - head.length - tail.length)).fill('0'), ...tail] : head;
  return `${groups.slice(0, 4).map((g) => parseInt(g, 16).toString(16)).join(':')}::/64`;
}

/** Checks a Cloudflare rate limiter. If unconfigured or failing, fail open so the relay stays up. */
export async function allowed(limiter, key, delta = 1) {
  try {
    return !limiter || (await limiter.limit({ key, delta })).success;
  } catch {
    return true;
  }
}

// Per connection and per second. The byte cap prevents filling the queue with large messages.
export function withinBudget(budget, role, msg, now = Date.now()) {
  if (!acceptsMessage(role, msg)) return false;
  if (budget.until == null || now >= budget.until) {
    budget.until = now + 1000;
    budget.count = budget.bytes = 0;
  }
  budget.count++;
  budget.bytes += typeof msg === 'string' ? msg.length : msg.byteLength;
  return role === 'host' ? budget.count <= 512 && budget.bytes <= 32 * 1024 * 1024 : budget.count <= 120 && budget.bytes <= 2 * 1024 * 1024;
}
