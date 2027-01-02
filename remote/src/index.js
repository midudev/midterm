// Relay for midterm remote control: connects your Mac and phone in a "room" without opening ports.
//
// midterm (the "host") and the phone each open a WebSocket to the room. Everything they exchange
// is encrypted with a key only they know (shared via QR after `#`, which never reaches here):
// the relay only sees opaque bytes. Text messages belong to the relay (presence, push alerts);
// binary frames belong to the peers:
//   host  → relay: [8 bytes: phone id or "********" for all] + ciphertext
//   phone → relay: ciphertext                 relay → host: [8 bytes: phone id] + ciphertext
//
// Each room is a Durable Object with hibernatable WebSockets: idle rooms incur no cost.
//
// Anyone can open a room (the relay is anonymous), so every billable resource is capped:
// connections and traffic per IP, plus messages, bytes, and writes per room per day (see
// policy.js and README.md for the numbers and rationale).

import { DurableObject } from 'cloudflare:workers';
import { b64url, sendPush, vapidKeys, validSub } from './push.js';
import { allowed, clientKey, DAY_LIMITS, DAY_MS, MAX_PHONES, overToday, ROOM, roleFor, today, withinBudget } from './policy.js';

const ALL = '********';
const MAX_SUBS = 8;
const PUSH_PER_MINUTE = 30;
const ROOM_IDLE_TTL_MS = 30 * 24 * 3600 * 1000;
const MAX_PUSH_DATA = 3800;
const PUSH_DATA = /^[A-Za-z0-9_-]{39,3800}$/;
// Each connection tracks its spend on every message (in its `attachment`, which is free): the
// room can hibernate after any message. How often it bills its IP, and how often the room
// persists usage (which is billable: one row).
const ACCOUNT_EVERY = 128;
// How many units a notification change bills to its IP, since it writes multiple rows.
const CHANGE_UNITS = 128;
const SAVE_EVERY = 50_000;
// Closing a connection drops its `attachment`: flush to storage if at least this much is unsaved.
const SAVE_ON_CLOSE = 1000;
// A large message bills its IP as one unit per chunk of this size.
const UNIT_BYTES = 32 * 1024;
const enc = new TextEncoder();

export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    const m = url.pathname.match(ROOM);
    if (!m) return url.pathname.startsWith('/ws/') ? new Response(null, { status: 404 }) : env.ASSETS.fetch(req);
    if (url.protocol !== 'https:' && !['127.0.0.1', 'localhost'].includes(url.hostname)) return new Response(null, { status: 403 });
    if (!roleFor(req, url)) return new Response(null, { status: 403 });
    // Before waking the room: reconnect storms or random room probing stop here.
    if (!(await allowed(env.CONNECTS, clientKey(req.headers.get('CF-Connecting-IP'))))) return tooMany();
    return env.ROOMS.get(env.ROOMS.idFromName(m[1])).fetch(req);
  },
};

export class Room extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.sockets = new WeakMap();
    // Heartbeats are answered without waking the room.
    ctx.setWebSocketAutoResponse(new globalThis.WebSocketRequestResponsePair('ping', 'pong'));
    ctx.blockConcurrencyWhile(async () => {
      this.usage = today(await ctx.storage.get('usage'));
      // On wake from hibernation, recover unsaved usage recorded on each connection.
      for (const ws of ctx.getWebSockets()) {
        const me = this.me(ws);
        if (me?.day !== this.usage.day) continue;
        this.usage.messages += me.messages;
        this.usage.bytes += me.bytes;
      }
    });
  }

  /** Per-connection state. `save` persists it across hibernation. */
  me(ws) {
    let me = this.sockets.get(ws);
    if (!me) {
      const saved = ws.deserializeAttachment();
      if (!saved) return null;
      me = { day: 0, messages: 0, bytes: 0, units: 0, ...saved, budget: {} };
      this.sockets.set(ws, me);
    }
    return me;
  }

  save(ws, me) {
    const { budget: _, ...saved } = me;
    ws.serializeAttachment(saved);
  }

  /** Accounts for a message. Returns false if the room has exhausted today's budget. */
  async spend(ws, me, size) {
    this.usage = today(this.usage);
    this.usage.messages++;
    this.usage.bytes += size;
    if (me.day !== this.usage.day) Object.assign(me, { day: this.usage.day, messages: 0, bytes: 0 });
    me.messages++;
    me.bytes += size;
    me.units += 1 + Math.floor(size / UNIT_BYTES);
    const over = overToday(this.usage);
    const units = me.units >= ACCOUNT_EVERY || over ? me.units : 0;
    me.units -= units;
    this.save(ws, me);
    if (units) {
      this.charge(ws, me, units);
      if (over || me.messages >= SAVE_EVERY) await this.saveUsage();
    }
    return !over;
  }

  /** Reports usage to the client's IP without awaiting: the next message would otherwise overtake this one. */
  charge(ws, me, units) {
    this.ctx.waitUntil(allowed(this.env.TRAFFIC, me.ip, units).then((ok) => ok || ws.close(1008, 'limit')));
  }

  /**
   * Persists today's usage along with `more`. Runs at most once per `SAVE_EVERY` messages, never
   * per message. Unsaved per-connection counters are now folded in so waking won't double-count
   * them, while unbilled IP `units` remain intact.
   */
  async checkpoint(more) {
    const saved = this.ctx.storage.put({ ...more, usage: this.usage }, { allowUnconfirmed: !more });
    for (const ws of this.ctx.getWebSockets()) {
      const me = this.me(ws);
      if (!me?.messages) continue;
      me.messages = me.bytes = 0;
      this.save(ws, me);
    }
    await saved;
  }

  async saveUsage() {
    await this.checkpoint();
    await this.keep();
  }

  async fetch(req) {
    const url = new URL(req.url);
    const role = roleFor(req, url);
    if (!role) return new Response(null, { status: 403 });
    this.usage = today(this.usage);
    if (overToday(this.usage) || (role === 'phone' && this.phones().length >= MAX_PHONES)) return tooMany();
    const { 0: client, 1: server } = new globalThis.WebSocketPair();
    const existingIds = role === 'phone' ? new Set(this.phones().map((p) => p.id)) : null;
    const id = role === 'host' ? 'host' : uniqueId(existingIds);
    const me = { role, id, visible: true, ip: clientKey(req.headers.get('CF-Connecting-IP')) };
    if (role === 'host') {
      // Only one Mac per room: the newest connection (another midterm window or reconnect) wins.
      for (const old of this.ctx.getWebSockets('host')) {
        me.vapid ??= this.me(old)?.vapid;
        old.close(4001, 'replaced');
      }
    }
    this.ctx.acceptWebSocket(server, role === 'host' ? [role] : [role, id]);
    server.serializeAttachment(me);
    const stored = await this.ctx.storage.get('vapid');
    if (stored) await this.keep();
    if (role === 'host') {
      const list = this.phones();
      server.send(JSON.stringify({ t: 'phones', list }));
      const vapid = list.length ? await this.vapid() : null;
      this.toPhones(vapid ? { t: 'host', on: true, vapid: vapid.publicKey } : { t: 'host', on: true });
    } else {
      const hasHost = this.host() != null;
      const vapid = hasHost ? await this.vapid() : stored;
      server.send(JSON.stringify({ t: 'hello', id, host: hasHost, vapid: vapid?.publicKey ?? null }));
      this.toHost({ t: 'phones', list: this.phones() });
    }
    return new Response(null, { status: 101, webSocket: client });
  }

  async webSocketMessage(ws, msg) {
    const me = this.me(ws);
    if (!me || ws.readyState !== WebSocket.OPEN || (me.role === 'host' && this.host() !== ws)) return;
    if (!withinBudget(me.budget, me.role, msg)) return ws.close(1008, 'limit');
    if (!(await this.spend(ws, me, msg.length ?? msg.byteLength))) return ws.close(1008, 'limit');
    if (typeof msg !== 'string') {
      const data = new Uint8Array(msg);
      if (me.role === 'host') {
        if (data.length < 9) return;
        const to = new TextDecoder().decode(data.subarray(0, 8));
        const body = data.subarray(8);
        for (const p of this.ctx.getWebSockets('phone')) {
          if (p.readyState === WebSocket.OPEN && (to === ALL || this.me(p)?.id === to)) safeSend(p, body);
        }
      } else {
        const host = this.host();
        if (!host) return;
        const out = new Uint8Array(8 + data.length);
        out.set(enc.encode(me.id), 0);
        out.set(data, 8);
        safeSend(host, out);
      }
      return;
    }
    let m;
    try {
      m = JSON.parse(msg);
    } catch {
      return;
    }
    if (!m || typeof m.t !== 'string') return;
    if (me.role === 'phone') {
      if (m.t === 'vis' && typeof m.v === 'boolean' && me.visible !== m.v) {
        me.visible = m.v;
        this.save(ws, me);
        this.toHost({ t: 'phones', list: this.phones() });
      } else if (m.t === 'sub' && validSub(m.sub)) {
        const stored = await this.ctx.storage.get('vapid');
        if (this.host() == null && !stored) return;
        // Before reading the list: generating keys is not a storage op, and another phone could
        // mutate the list in the meantime.
        const vapid = stored ?? (await this.vapid());
        const subs = (await this.ctx.storage.get('subs')) ?? [];
        const { endpoint, keys } = m.sub;
        // The web app resends the subscription on every connect: skip writes if nothing changed.
        if (!subs.some((s) => s.endpoint === endpoint && s.keys.p256dh === keys.p256dh && s.keys.auth === keys.auth)) {
          if (this.usage.changes >= DAY_LIMITS.changes) return;
          this.usage.changes++;
          // `forget` and opening another room reset the room's counter, but not the IP's. Do not
          // await: another phone could modify the list in the meantime.
          this.charge(ws, me, CHANGE_UNITS);
          const rest = subs.filter((s) => s.endpoint !== endpoint);
          rest.unshift({ endpoint, keys: { p256dh: keys.p256dh, auth: keys.auth } });
          const next = { subs: rest.slice(0, MAX_SUBS) };
          await this.checkpoint(stored ? next : { ...next, vapid });
          await this.keep();
        }
        ws.send(JSON.stringify({ t: 'subbed' }));
      } else if (m.t === 'unsub' && typeof m.endpoint === 'string' && m.endpoint.length <= 1024) {
        const subs = await this.ctx.storage.get('subs');
        if (!subs?.length) return;
        const next = subs.filter((s) => s.endpoint !== m.endpoint);
        if (next.length === subs.length) return;
        this.charge(ws, me, CHANGE_UNITS);
        if (next.length) await this.ctx.storage.put('subs', next);
        else await this.ctx.storage.delete('subs');
      }
    } else if (me.role === 'host') {
      if (m.t === 'push' && typeof m.data === 'string' && m.data.length <= MAX_PUSH_DATA && PUSH_DATA.test(m.data) && this.pushAllowed())
        await this.push(m);
      else if (m.t === 'forget') await this.forget(ws, me);
    }
  }

  /** This room's key is no longer valid: wipe push subscriptions for its phones. */
  async forget(ws, me) {
    this.keys = null;
    me.vapid = undefined;
    this.save(ws, me);
    // Without subscriptions there is nothing to delete: daily usage reveals nothing about anyone.
    const stored = await this.ctx.storage.get(['vapid', 'subs']);
    if (!stored.size) return;
    // Billed to the IP, but never refused.
    this.charge(ws, me, CHANGE_UNITS);
    await this.ctx.storage.deleteAll();
    // Repeating `forget` does not reset the daily counter: if today's spend is significant, keep
    // the usage record (with no phone data) until the day ends.
    if (this.usage.changes < 5 && this.usage.messages < SAVE_EVERY) return;
    await this.checkpoint();
    await this.ctx.storage.setAlarm(Date.now() + DAY_MS);
  }

  async webSocketClose(ws) {
    const me = this.me(ws);
    // Flush any remaining unbilled IP units before the connection disappears.
    if (me?.units) this.ctx.waitUntil(allowed(this.env.TRAFFIC, me.ip, me.units));
    if (me) me.units = 0;
    if (me?.day === this.usage.day && me.messages >= SAVE_ON_CLOSE) await this.saveUsage();
    if (me?.role === 'host') {
      if (!this.host(ws)) this.toPhones({ t: 'host', on: false });
    } else {
      this.toHost({ t: 'phones', list: this.phones(ws) });
    }
  }

  async webSocketError(ws) {
    await this.webSocketClose(ws);
  }

  host(except) {
    return this.ctx.getWebSockets('host').find((w) => w !== except && w.readyState === WebSocket.OPEN) ?? null;
  }

  phones(except) {
    return this.ctx
      .getWebSockets('phone')
      .filter((w) => w !== except && w.readyState === WebSocket.OPEN)
      .map((w) => {
        const me = this.me(w);
        return me && { id: me.id, visible: me.visible };
      })
      .filter(Boolean);
  }

  toHost(m) {
    const h = this.host();
    if (h) safeSend(h, JSON.stringify(m));
  }

  toPhones(m) {
    const s = JSON.stringify(m);
    for (const p of this.ctx.getWebSockets('phone')) safeSend(p, s);
  }

  /**
   * Keys used to sign push notifications. Until a phone enables alerts (`sub`), they live only on
   * the host connection so transient or randomly probed rooms never write to storage.
   */
  vapid() {
    this.keys ??= this.findVapid().catch((err) => {
      this.keys = null;
      throw err;
    });
    return this.keys;
  }

  async findVapid() {
    const host = this.host();
    const known = (await this.ctx.storage.get('vapid')) ?? (host && this.me(host)?.vapid);
    if (known) return known;
    const keys = await vapidKeys();
    const now = this.host();
    const me = now && this.me(now);
    if (me) {
      me.vapid = keys;
      this.save(now, me);
    }
    return keys;
  }

  /**
   * Stored data is deleted after a month with no activity. Moving the alarm costs one write, so
   * update it at most once per day.
   */
  async keep() {
    const due = Date.now() + ROOM_IDLE_TTL_MS;
    const set = await this.ctx.storage.getAlarm();
    if (set == null || due - set >= DAY_MS) await this.ctx.storage.setAlarm(due);
  }

  async alarm() {
    if (this.ctx.getWebSockets().length === 0) {
      this.keys = null;
      await this.ctx.storage.deleteAll();
    } else {
      await this.ctx.storage.setAlarm(Date.now() + ROOM_IDLE_TTL_MS);
    }
  }

  /** Whether another push fits in this minute (tracked in memory: resets on hibernation). */
  pushAllowed() {
    const now = Date.now();
    this.pushes = (this.pushes ?? []).filter((t) => now - t < 60_000);
    if (this.pushes.length >= PUSH_PER_MINUTE) return false;
    this.pushes.push(now);
    return true;
  }

  /** Alert from the Mac for phones not currently viewing (payload is encrypted by midterm). */
  async push(m) {
    if (this.phones().some((p) => p.visible)) return;
    const subs = (await this.ctx.storage.get('subs')) ?? [];
    if (!subs.length) return;
    const vapid = await this.vapid();
    const payload = enc.encode(JSON.stringify({ d: m.data }));
    const dead = [];
    await Promise.all(
      subs.map(async (sub) => {
        try {
          const status = await sendPush(sub, payload, {
            vapid,
            subject: 'https://github.com/midudev/midterm',
            topic: typeof m.topic === 'string' ? m.topic : undefined,
            urgency: m.urgency === 'normal' ? 'normal' : 'high',
          });
          if (status === 404 || status === 410) dead.push(sub.endpoint);
        } catch {
          // A transient push provider error does not invalidate the subscription.
        }
      }),
    );
    if (dead.length) {
      // The subscription list may have changed (including via "forget") while pushes were in flight.
      const current = await this.ctx.storage.get('subs');
      if (current) {
        const next = current.filter((s) => !dead.includes(s.endpoint));
        if (next.length) await this.ctx.storage.put('subs', next);
        else await this.ctx.storage.delete('subs');
      }
    }
  }
}

function tooMany() {
  return new Response(null, { status: 429, headers: { 'Retry-After': '60' } });
}

function uniqueId(taken) {
  let id;
  do id = b64url(crypto.getRandomValues(new Uint8Array(6)));
  while (taken?.has(id));
  return id;
}

function safeSend(ws, data) {
  try {
    ws.send(data);
  } catch {
    // WebSocket is already closed.
  }
}
