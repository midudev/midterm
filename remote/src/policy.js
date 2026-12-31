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
