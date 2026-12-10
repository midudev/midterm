// Relé local para desarrollar sin desplegar: lo mismo que el Durable Object (src/index.js) salvo
// los avisos push. `bun remote/dev.js` y en midterm `MIDTERM_REMOTE_RELAY=http://<ip>:8787`.

const ROOM = /^\/ws\/([A-Za-z0-9_-]{22,64})$/;
const ALL = '********';
const dir = new URL('./public/', import.meta.url).pathname;
const rooms = new Map();
const enc = new TextEncoder();

const roomOf = (name) => {
  if (!rooms.has(name)) rooms.set(name, { host: null, phones: new Map() });
  return rooms.get(name);
};
const phones = (r) => [...r.phones.values()].map((w) => ({ id: w.data.id, visible: w.data.visible, name: w.data.name }));
const newId = () => Buffer.from(crypto.getRandomValues(new Uint8Array(6))).toString('base64url');

const server = Bun.serve({
  port: Number(process.env.PORT) || 8787,
  hostname: '0.0.0.0',
  fetch(req, srv) {
    const url = new URL(req.url);
    const m = url.pathname.match(ROOM);
    if (m) {
      const role = url.searchParams.get('role') === 'host' ? 'host' : 'phone';
      const data = { room: m[1], role, id: role === 'host' ? 'host' : newId(), visible: true, name: url.searchParams.get('name') || '' };
      return srv.upgrade(req, { data }) ? undefined : new Response('WebSocket only', { status: 426 });
    }
    const path = url.pathname === '/' ? '/index.html' : url.pathname;
    const file = Bun.file(dir + path.replace(/\.\.+/g, ''));
    return file.exists().then((ok) => (ok ? new Response(file) : new Response(Bun.file(dir + 'index.html'))));
  },
  websocket: {
    open(ws) {
      const r = roomOf(ws.data.room);
      if (ws.data.role === 'host') {
        r.host?.close(4001, 'replaced');
        r.host = ws;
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
      if (typeof msg === 'string') {
        if (msg === 'ping') return ws.send('pong');
        let m;
        try {
          m = JSON.parse(msg);
        } catch {
          return;
        }
        if (ws.data.role === 'phone' && m.t === 'vis') {
          ws.data.visible = !!m.v;
          r.host?.send(JSON.stringify({ t: 'phones', list: phones(r) }));
        }
        if (ws.data.role === 'host' && m.t === 'push') console.log('[push]', m.topic, m.data.length, 'bytes');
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
    },
  },
});

console.log(`relé local en http://localhost:${server.port}`);
