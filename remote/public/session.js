// Cada WebSocket y cada reconexión del Mac empieza con un saludo aleatorio.
// El primer estado devuelve el saludo y el identificador de sesión elegido por el Mac.
export class Session {
  constructor(phone) {
    this.phone = phone;
    this.sent = 0;
    this.received = 0;
    this.hello = null;
    this.id = null;
    this.outgoing = Promise.resolve();
  }

  message(m) {
    const n = self.MTC.b64url(crypto.getRandomValues(new Uint8Array(9)));
    const msg = { ...m, phone: this.phone, ts: Date.now(), n };
    if (m.t === 'hi') this.hello = n;
    else if (this.id) {
      msg.session = this.id;
      msg.seq = ++this.sent;
    }
    return msg;
  }

  accept(m) {
    if (!m || typeof m !== 'object' || !this.hello) return false;
    // Mac anterior a la negociación de sesión. Nunca cambiar de formato a mitad del enlace.
    if (!('hello' in m || 'session' in m || 'seq' in m)) return !this.id;
    if (m.hello !== this.hello || typeof m.session !== 'string' || !/^[A-Za-z0-9_-]{22}$/.test(m.session)) return false;
    if (!Number.isSafeInteger(m.seq) || m.seq <= this.received) return false;
    if (this.id && this.id !== m.session) return false;
    this.id = m.session;
    this.received = m.seq;
    return true;
  }
}
