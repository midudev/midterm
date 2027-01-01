// Reglas compartidas por el Worker y el relé de desarrollo.
export const ROOM = /^\/ws\/([A-Za-z0-9_-]{22})$/;
export const MAX_PHONES = 8;

export function roleFor(req, url) {
  if (req.method !== 'GET' || req.headers.get('Upgrade')?.toLowerCase() !== 'websocket') return null;
  const roles = url.searchParams.getAll('role');
  if (roles.length !== 1) return null;
  const origin = req.headers.get('Origin');
  // La PWA solo se conecta a su propio origen. El cliente nativo no es un navegador.
  if (roles[0] === 'phone' && origin === url.origin) return 'phone';
  if (roles[0] === 'host' && origin === null) return 'host';
  return null;
}

export function acceptsMessage(role, msg) {
  if (typeof msg === 'string') return msg.length <= (role === 'host' ? 10_240 : 2048);
  const bytes = msg.byteLength;
  // 12 bytes de nonce, 16 de etiqueta y, desde el Mac, 8 de destinatario.
  return role === 'host' ? bytes > 36 && bytes <= 8 * 1024 * 1024 : bytes > 28 && bytes <= 1024 * 1024 - 8;
}

export const DAY_MS = 86_400_000;

// Lo más que puede gastar una sala en un día (UTC), para que nadie agote la cuota de quien aloja el
// relé. Los mensajes son el coste (20 cuentan como una petición): tres móviles mirando a la vez un
// panel que no para, a 20 imágenes por segundo las 24 horas, son 5,2 millones. Los bytes no se
// pagan, y 64 GB son esas imágenes a 12 KB. Cada cambio de los avisos escribe hasta cuatro filas: un
// móvil hace uno al activarlos y otro al quitarlos.
export const DAY_LIMITS = { messages: 6_000_000, bytes: 64 * 1024 ** 3, changes: 40 };

/** Lo gastado hoy: `usage` si es de hoy o una cuenta nueva. */
export function today(usage, now = Date.now()) {
  const day = Math.floor(now / DAY_MS);
  return usage?.day === day ? usage : { day, messages: 0, bytes: 0, changes: 0 };
}

export const overToday = (usage) => usage.messages >= DAY_LIMITS.messages || usage.bytes >= DAY_LIMITS.bytes;

/**
 * A quién se le cuentan las conexiones y el tráfico: su IP o, en IPv6, su red /64 (cualquiera tiene
 * 2^64 direcciones en la suya).
 */
export function clientKey(ip) {
  if (!ip?.includes(':')) return ip || 'unknown';
  const [head, tail] = ip.split('::').map((part) => (part ? part.split(':') : []));
  const groups = tail ? [...head, ...Array(Math.max(0, 8 - head.length - tail.length)).fill('0'), ...tail] : head;
  return `${groups.slice(0, 4).map((g) => parseInt(g, 16).toString(16)).join(':')}::/64`;
}

/** Pregunta a un límite de Cloudflare. Sin configurar o si falla, deja pasar: el relé sigue en pie. */
export async function allowed(limiter, key, delta = 1) {
  try {
    return !limiter || (await limiter.limit({ key, delta })).success;
  } catch {
    return true;
  }
}

// Por conexión y segundo. El límite de bytes impide llenar la cola con mensajes grandes.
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
