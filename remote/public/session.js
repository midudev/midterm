// Each WebSocket and each host reconnection starts with a random greeting.
// The first state reply echoes the greeting and the session ID chosen by the host.
export class Session {
  /** `skew`: offset needed for the phone's clock to match the host's clock, in milliseconds. */
  constructor(phone, skew = 0) {
    this.phone = phone;
    this.skew = skew;
    this.late = null;
    this.sent = 0;
    this.received = 0;
    this.hello = null;
    this.id = null;
    this.broken = false;
    this.outgoing = Promise.resolve();
  }

  message(m) {
    const n = self.MTC.b64url(crypto.getRandomValues(new Uint8Array(9)));
    const msg = { ...m, phone: this.phone, ts: Date.now() + this.skew, n };
    if (m.t === 'hi') this.hello = n;
    else if (this.id) {
      msg.session = this.id;
      msg.seq = ++this.sent;
    }
    return msg;
  }

  accept(m) {
    if (!m || typeof m !== 'object' || !this.hello) return false;
    // The host rejected the greeting because its clock differs, and reports its current time.
    if (m.t === 'clock' && m.hello === this.hello && !this.id) {
      if (Number.isSafeInteger(m.now)) this.late = m.now - Date.now();
      return false;
    }
    if (m.hello !== this.hello || typeof m.session !== 'string' || !/^[A-Za-z0-9_-]{22}$/.test(m.session)) return false;
    if (!Number.isSafeInteger(m.seq) || m.seq <= this.received) return false;
    if (this.id && this.id !== m.session) return false;
    // The host numbers sequentially without gaps: a message is missing, so the rest of this session is invalid.
    if (this.broken || m.seq !== this.received + 1) {
      this.broken = true;
      return false;
    }
    this.id = m.session;
    this.received = m.seq;
    return true;
  }
}
