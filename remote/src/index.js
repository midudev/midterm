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
//
// Cualquiera puede abrir una sala (el relé no sabe quién es nadie), así que todo lo que cuesta
// tiene tope: conexiones y tráfico por IP, y mensajes, bytes y escrituras por sala y día (las
// cifras y su porqué, en policy.js y README.md).

import { DurableObject } from 'cloudflare:workers';
import { b64url, sendPush, vapidKeys, validSub } from './push.js';
import { allowed, clientKey, DAY_LIMITS, DAY_MS, MAX_PHONES, overToday, ROOM, roleFor, today, withinBudget } from './policy.js';

const ALL = '********';
const MAX_SUBS = 8;
const PUSH_PER_MINUTE = 30;
const ROOM_IDLE_TTL_MS = 30 * 24 * 3600 * 1000;
const MAX_PUSH_DATA = 3800;
const PUSH_DATA = /^[A-Za-z0-9_-]{39,3800}$/;
// Una conexión apunta lo que lleva gastado en cada mensaje (en su `attachment`, que no se paga): la
// sala puede hibernar después de cualquiera. Cada cuánto se lo cuenta a su IP, y cada cuánto lo
// guarda la sala (que sí se paga: una fila).
const ACCOUNT_EVERY = 128;
// Lo que cuenta a su IP un cambio de los avisos, que escribe varias filas.
const CHANGE_UNITS = 128;
const SAVE_EVERY = 50_000;
// Al cerrarse una conexión se pierde su `attachment`: si llevaba esto sin guardar, se guarda.
const SAVE_ON_CLOSE = 1000;
// Un mensaje grande cuenta a su IP como uno por cada trozo de este tamaño.
const UNIT_BYTES = 32 * 1024;
const enc = new TextEncoder();

export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    const m = url.pathname.match(ROOM);
    if (!m) return url.pathname.startsWith('/ws/') ? new Response(null, { status: 404 }) : env.ASSETS.fetch(req);
    if (url.protocol !== 'https:' && !['127.0.0.1', 'localhost'].includes(url.hostname)) return new Response(null, { status: 403 });
    if (!roleFor(req, url)) return new Response(null, { status: 403 });
    // Antes de despertar la sala: reconectar sin parar o abrir salas al azar se queda aquí.
    if (!(await allowed(env.CONNECTS, clientKey(req.headers.get('CF-Connecting-IP'))))) return tooMany();
    return env.ROOMS.get(env.ROOMS.idFromName(m[1])).fetch(req);
  },
};

export class Room extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.sockets = new WeakMap();
    // Los latidos se contestan sin despertar la sala.
    ctx.setWebSocketAutoResponse(new globalThis.WebSocketRequestResponsePair('ping', 'pong'));
    ctx.blockConcurrencyWhile(async () => {
      this.usage = today(await ctx.storage.get('usage'));
      // Al despertar de la hibernación, lo que cada conexión tenía apuntado sin guardar.
      for (const ws of ctx.getWebSockets()) {
        const me = this.me(ws);
        if (me?.day !== this.usage.day) continue;
        this.usage.messages += me.messages;
        this.usage.bytes += me.bytes;
      }
    });
  }

  /** Lo que se sabe de una conexión. `save` lo deja apuntado para después de hibernar. */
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

  /** Cuenta un mensaje. false si la sala ya ha gastado lo de hoy. */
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

  /** Se lo cuenta a su IP, sin esperar la respuesta: el mensaje siguiente adelantaría a este. */
  charge(ws, me, units) {
    this.ctx.waitUntil(allowed(this.env.TRAFFIC, me.ip, units).then((ok) => ok || ws.close(1008, 'limit')));
  }

  /**
   * Guarda lo gastado hoy, junto con `more`. Una vez cada `SAVE_EVERY` mensajes: nunca por mensaje.
   * Lo que llevaba apuntado cada conexión ya va en la cuenta: al despertar se sumaría otra vez. Lo
   * que falta por contar a su IP (`units`) sigue ahí.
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
      // Un solo Mac por sala: el nuevo (otra ventana de midterm, una reconexión) manda.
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
        // Antes de leer la lista: crear las claves no es una operación del almacenamiento, y otro
        // móvil podría cambiarla mientras tanto.
        const vapid = stored ?? (await this.vapid());
        const subs = (await this.ctx.storage.get('subs')) ?? [];
        const { endpoint, keys } = m.sub;
        // La web la repite en cada conexión: si no cambia nada, no se escribe nada.
        if (!subs.some((s) => s.endpoint === endpoint && s.keys.p256dh === keys.p256dh && s.keys.auth === keys.auth)) {
          if (this.usage.changes >= DAY_LIMITS.changes) return;
          this.usage.changes++;
          // `forget` y abrir otra sala ponen la cuenta de la sala a cero; la de su IP, no. Sin
          // esperar: otro móvil podría cambiar la lista mientras tanto.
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

  /** La clave de esta sala ya no vale: fuera los avisos de sus móviles. */
  async forget(ws, me) {
    this.keys = null;
    me.vapid = undefined;
    this.save(ws, me);
    // Sin avisos no hay nada que borrar: la cuenta del día no dice nada de nadie.
    const stored = await this.ctx.storage.get(['vapid', 'subs']);
    if (!stored.size) return;
    // Se cuenta a su IP, pero nunca se niega.
    this.charge(ws, me, CHANGE_UNITS);
    await this.ctx.storage.deleteAll();
    // Repetirlo no pone la cuenta a cero: si hoy ha gastado bastante, queda la cuenta (sin nada de
    // sus móviles) hasta que acabe el día.
    if (this.usage.changes < 5 && this.usage.messages < SAVE_EVERY) return;
    await this.checkpoint();
    await this.ctx.storage.setAlarm(Date.now() + DAY_MS);
  }

  async webSocketClose(ws) {
    const me = this.me(ws);
    // Lo que le faltaba por contar a su IP se iría con la conexión.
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
   * Las claves con que se firman los avisos. Hasta que un móvil los activa (`sub`) solo van en la
   * conexión del Mac: así las salas de paso, o las de quien prueba al azar, no escriben nada.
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
   * Lo guardado se borra tras un mes sin que entre nadie. Mover la alarma cuesta una escritura: como
   * mucho, una al día.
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
    // El WebSocket ya se cerró.
  }
}
