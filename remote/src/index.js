// Relé del control remoto de midterm: junta tu Mac y tu móvil en una «sala» sin abrir puertos.
//
// midterm (el «host») y el móvil abren un WebSocket hacia la sala. Todo lo que se dicen va
// cifrado con una clave que solo ellos conocen (viaja en el QR, tras el `#`, que nunca llega aquí):
// el relé solo ve bytes. Los mensajes de texto son del relé (quién está, avisos push); los
// binarios, de ellos dos:
//   host  → relé: [8 bytes: id del móvil o «********» para todos] + cifrado
//   móvil → relé: cifrado                     relé → host: [8 bytes: id del móvil] + cifrado
//
// La sala es un Durable Object con WebSockets que hibernan: mientras nadie habla, no gasta.

import { DurableObject } from 'cloudflare:workers';
import { b64url, sendPush, vapidKeys, validSub } from './push.js';
import { MAX_PHONES, ROOM, roleFor, withinBudget } from './policy.js';

const ALL = '********';
const MAX_SUBS = 8;
const PUSH_PER_MINUTE = 30;
const ROOM_IDLE_TTL_MS = 30 * 24 * 3600 * 1000;
const MAX_PUSH_DATA = 3800;
const PUSH_DATA = /^[A-Za-z0-9_-]{39,3800}$/;
const enc = new TextEncoder();

export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    const m = url.pathname.match(ROOM);
    if (!m) return url.pathname.startsWith('/ws/') ? new Response(null, { status: 404 }) : env.ASSETS.fetch(req);
    if (url.protocol !== 'https:' && !['127.0.0.1', 'localhost'].includes(url.hostname)) return new Response(null, { status: 403 });
    if (!roleFor(req, url)) return new Response(null, { status: 403 });
    return env.ROOMS.get(env.ROOMS.idFromName(m[1])).fetch(req);
  },
};

export class Room extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.budgets = new WeakMap();
    // Los latidos se contestan sin despertar la sala.
    ctx.setWebSocketAutoResponse(new globalThis.WebSocketRequestResponsePair('ping', 'pong'));
  }

  async fetch(req) {
    const url = new URL(req.url);
    const role = roleFor(req, url);
    if (!role) return new Response(null, { status: 403 });
    if (role === 'phone' && this.phones().length >= MAX_PHONES) return new Response(null, { status: 429 });
    const { 0: client, 1: server } = new globalThis.WebSocketPair();
    const existingIds = role === 'phone' ? new Set(this.phones().map((p) => p.id)) : null;
    const id = role === 'host' ? 'host' : uniqueId(existingIds);
    if (role === 'host') {
      // Un solo Mac por sala: el nuevo (otra ventana de midterm, una reconexión) manda.
      for (const old of this.ctx.getWebSockets('host')) old.close(4001, 'replaced');
    }
    this.ctx.acceptWebSocket(server, role === 'host' ? [role] : [role, id]);
    server.serializeAttachment({ role, id, visible: true });
    if (role === 'host') {
      const list = this.phones();
      server.send(JSON.stringify({ t: 'phones', list }));
      const vapid = list.length ? await this.vapid() : null;
      this.toPhones(vapid ? { t: 'host', on: true, vapid: vapid.publicKey } : { t: 'host', on: true });
    } else {
      const hasHost = this.host() != null;
      // No crear almacenamiento persistente para salas aleatorias donde nunca ha entrado un Mac.
      const vapid = hasHost ? await this.vapid() : await this.ctx.storage.get('vapid');
      server.send(JSON.stringify({ t: 'hello', id, host: hasHost, vapid: vapid?.publicKey ?? null }));
      this.toHost({ t: 'phones', list: this.phones() });
    }
    return new Response(null, { status: 101, webSocket: client });
  }

  async webSocketMessage(ws, msg) {
    const me = ws.deserializeAttachment();
    if (!me || ws.readyState !== WebSocket.OPEN || (me.role === 'host' && this.host() !== ws)) return;
    let budget = this.budgets.get(ws);
    if (!budget) this.budgets.set(ws, (budget = {}));
    if (!withinBudget(budget, me.role, msg)) return ws.close(1008, 'limit');
    if (typeof msg !== 'string') {
      const data = new Uint8Array(msg);
      if (me.role === 'host') {
        if (data.length < 9) return;
        const to = new TextDecoder().decode(data.subarray(0, 8));
        const body = data.subarray(8);
        for (const p of this.ctx.getWebSockets('phone')) {
          if (p.readyState === WebSocket.OPEN && (to === ALL || p.deserializeAttachment()?.id === to)) safeSend(p, body);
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
        ws.serializeAttachment(me);
        this.toHost({ t: 'phones', list: this.phones() });
      } else if (m.t === 'sub' && validSub(m.sub)) {
        if (this.host() == null && (await this.ctx.storage.get('vapid')) == null) return;
        const subs = (await this.ctx.storage.get('subs')) ?? [];
        const rest = subs.filter((s) => s.endpoint !== m.sub.endpoint);
        rest.unshift({ endpoint: m.sub.endpoint, keys: { p256dh: m.sub.keys.p256dh, auth: m.sub.keys.auth } });
        await this.ctx.storage.put('subs', rest.slice(0, MAX_SUBS));
        ws.send(JSON.stringify({ t: 'subbed' }));
      } else if (m.t === 'unsub' && typeof m.endpoint === 'string' && m.endpoint.length <= 1024) {
        const subs = await this.ctx.storage.get('subs');
        if (!subs?.length) return;
        const next = subs.filter((s) => s.endpoint !== m.endpoint);
        if (next.length === subs.length) return;
        if (next.length) await this.ctx.storage.put('subs', next);
        else await this.ctx.storage.delete('subs');
      }
    } else if (me.role === 'host') {
      if (m.t === 'push' && typeof m.data === 'string' && m.data.length <= MAX_PUSH_DATA && PUSH_DATA.test(m.data) && this.pushAllowed())
        await this.push(m);
      else if (m.t === 'forget') await this.ctx.storage.deleteAll();
    }
  }

  async webSocketClose(ws) {
    const me = ws.deserializeAttachment();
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
        const a = w.deserializeAttachment();
        return a ? { id: a.id, visible: a.visible } : null;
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

  async vapid() {
    let v = await this.ctx.storage.get('vapid');
    if (!v) {
      v = await vapidKeys();
      await this.ctx.storage.put('vapid', v);
    }
    await this.ctx.storage.setAlarm(Date.now() + ROOM_IDLE_TTL_MS);
    return v;
  }

  async alarm() {
    if (this.ctx.getWebSockets().length === 0) {
      await this.ctx.storage.deleteAll();
    } else {
      await this.ctx.storage.setAlarm(Date.now() + ROOM_IDLE_TTL_MS);
    }
  }

  /** Si cabe otro aviso este minuto (la cuenta vive en memoria: al hibernar empieza de cero). */
  pushAllowed() {
    const now = Date.now();
    this.pushes = (this.pushes ?? []).filter((t) => now - t < 60_000);
    if (this.pushes.length >= PUSH_PER_MINUTE) return false;
    this.pushes.push(now);
    return true;
  }

  /** Aviso del Mac para los móviles que no están mirando (el contenido va cifrado por midterm). */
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
          // Un fallo transitorio del proveedor no invalida la suscripción.
        }
      }),
    );
    if (dead.length) {
      // Puede haber cambiado la lista (incluso un "forget") mientras se enviaban los avisos.
      const current = await this.ctx.storage.get('subs');
      if (current) {
        const next = current.filter((s) => !dead.includes(s.endpoint));
        if (next.length) await this.ctx.storage.put('subs', next);
        else await this.ctx.storage.delete('subs');
      }
    }
  }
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
    // El WebSocket ya se cerró.
  }
}
