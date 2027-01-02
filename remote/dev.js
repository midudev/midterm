// Local relay for developing without deploying: mirrors the Durable Object (src/index.js) except
// for push notifications and per-IP / daily rate limits. Run `bun remote/dev.js` and start midterm
// with `MIDTERM_REMOTE_RELAY=http://127.0.0.1:8787`. Set `PORT=0` for an ephemeral port.

import { MAX_PHONES, ROOM, roleFor, withinBudget } from './src/policy.js';
const ALL = '********';
const dir = new URL('./public/', import.meta.url).pathname;
const rooms = new Map();
const enc = new TextEncoder();

const roomOf = (name) => {
  if (!rooms.has(name)) rooms.set(name, { host: null, phones: new Map() });
  return rooms.get(name);
};
const phones = (r) => [...r.phones.values()].map((w) => ({ id: w.data.id, visible: w.data.visible }));
const uniqueId = (r) => {
  let id;
  do id = Buffer.from(crypto.getRandomValues(new Uint8Array(6))).toString('base64url');
  while (r?.phones.has(id));
  return id;
};

const server = Bun.serve({
  port: Number(process.env.PORT ?? 8787),
  hostname: '127.0.0.1',
  fetch(req, srv) {
    const url = new URL(req.url);
    if (!['localhost', '127.0.0.1'].includes(url.hostname)) return new Response(null, { status: 403 });
    const m = url.pathname.match(ROOM);
    if (m) {
      const role = roleFor(req, url);
      if (!role) return new Response(null, { status: 403 });
      if (role === 'phone' && rooms.get(m[1])?.phones.size >= MAX_PHONES) return new Response(null, { status: 429 });
      const data = {
        room: m[1],
        role,
        id: role === 'host' ? 'host' : uniqueId(rooms.get(m[1])),
        visible: true,
        budget: {},
      };
      return srv.upgrade(req, { data }) ? undefined : new Response('WebSocket only', { status: 426 });
    }
    if (url.pathname.startsWith('/ws/')) return new Response(null, { status: 404 });
    const path = url.pathname === '/' ? 'index.html' : url.pathname.slice(1);
    if (!/^[\w-]+\.(?:html|css|js|webmanifest|png)$/.test(path)) return new Response(null, { status: 404 });
    const file = Bun.file(dir + path);
    const headers = {
      'X-Frame-Options': 'DENY',
      'X-Content-Type-Options': 'nosniff',
      'Content-Security-Policy': "frame-ancestors 'none'",
      'Referrer-Policy': 'no-referrer',
    };
    return file.exists().then((ok) => (ok ? new Response(file, { headers }) : new Response(null, { status: 404 })));
  },
  websocket: {
    maxPayloadLength: 8 * 1024 * 1024,
    open(ws) {
      const r = roomOf(ws.data.room);
      if (ws.data.role === 'host') {
        // Assign the new host first: `close` fires synchronously, and with the previous host still
        // set the room would look empty and get deleted with the new host inside.
        const old = r.host;
        r.host = ws;
        old?.close(4001, 'replaced');
        ws.send(JSON.stringify({ t: 'phones', list: phones(r) }));
        for (const p of r.phones.values()) p.send(JSON.stringify({ t: 'host', on: true }));
      } else {
        r.phones.set(ws.data.id, ws);
        ws.send(JSON.stringify({ t: 'hello', id: ws.data.id, host: !!r.host, vapid: null }));
        r.host?.send(JSON.stringify({ t: 'phones', list: phones(r) }));
      }
    },
    message(ws, msg) {
      const r = roomOf(ws.data.room);
      if (!withinBudget(ws.data.budget, ws.data.role, msg)) return ws.close(1008, 'limit');
      if (ws.data.role === 'host' && r.host !== ws) return;
      if (typeof msg === 'string') {
        if (msg === 'ping') return ws.send('pong');
        let m;
        try {
          m = JSON.parse(msg);
        } catch {
          return;
        }
        if (ws.data.role === 'phone' && m?.t === 'vis' && typeof m.v === 'boolean') {
          ws.data.visible = !!m.v;
          r.host?.send(JSON.stringify({ t: 'phones', list: phones(r) }));
        }
        return;
      }
      const data = new Uint8Array(msg);
      if (ws.data.role === 'host') {
        const to = new TextDecoder().decode(data.subarray(0, 8));
        for (const p of r.phones.values()) if (to === ALL || p.data.id === to) p.send(data.subarray(8));
      } else if (r.host) {
        const out = new Uint8Array(8 + data.length);
        out.set(enc.encode(ws.data.id), 0);
        out.set(data, 8);
        r.host.send(out);
      }
    },
    close(ws) {
      const r = roomOf(ws.data.room);
      if (ws.data.role === 'host') {
        if (r.host === ws) {
          r.host = null;
          for (const p of r.phones.values()) p.send(JSON.stringify({ t: 'host', on: false }));
        }
      } else {
        r.phones.delete(ws.data.id);
        r.host?.send(JSON.stringify({ t: 'phones', list: phones(r) }));
      }
      if (!r.host && !r.phones.size) rooms.delete(ws.data.room);
    },
  },
});

console.log(`relé local en http://127.0.0.1:${server.port}`);
