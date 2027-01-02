// Tests the real Worker and Room (src/index.js) against a mock Durable Object that counts
// billable operations: storage writes and alarms.
import { afterAll, beforeEach, expect, mock, setSystemTime, test } from 'bun:test';
import { clientKey, DAY_LIMITS } from '../src/policy.js';
import { b64url } from '../src/push.js';

mock.module('cloudflare:workers', () => ({
  DurableObject: class {
    constructor(ctx, env) {
      Object.assign(this, { ctx, env });
    }
  },
}));

class Socket {
  readyState = 1;
  sent = [];
  send(data) {
    this.sent.push(data);
  }
  close(code) {
    this.readyState = 3;
    this.code = code;
  }
  serializeAttachment(value) {
    this.attachment = structuredClone(value);
  }
  deserializeAttachment() {
    return structuredClone(this.attachment);
  }
}

// Bun does not allow constructing a 101 Response (accepted WebSocket upgrade).
const NativeResponse = globalThis.Response;
globalThis.Response = class extends NativeResponse {
  constructor(body, init) {
    super(body, init?.status === 101 ? { status: 200 } : init);
    this.webSocket = init?.webSocket;
  }
};
globalThis.WebSocketRequestResponsePair = class {};
globalThis.WebSocketPair = class {
  0 = new Socket();
  1 = new Socket();
};
afterAll(() => {
  globalThis.Response = NativeResponse;
  setSystemTime();
});

const { default: worker, Room } = await import('../src/index.js');
const NOON = Date.UTC(2027, 0, 1, 12);
beforeEach(() => setSystemTime(new Date(NOON)));

const origin = 'https://relay.example';
const path = '/ws/' + 'A'.repeat(22);
const request = (role, headers = {}) =>
  new Request(`${origin}${path}?role=${role}`, {
    headers: { Upgrade: 'websocket', ...(role === 'phone' ? { Origin: origin } : {}), ...headers },
  });

class Relay {
  stored = new Map();
  sockets = [];
  writes = 0;
  traffic = [];
  overTraffic = false;
  constructor() {
    const { stored } = this;
    this.ctx = {
      storage: {
        get: async (key) =>
          structuredClone(Array.isArray(key) ? new Map([...stored].filter(([k]) => key.includes(k))) : stored.get(key)),
        put: async (key, value) => {
          const entries = typeof key === 'string' ? { [key]: value } : key;
          for (const [k, v] of Object.entries(entries)) stored.set(k, structuredClone(v));
          this.writes += Object.keys(entries).length;
        },
        delete: async (key) => stored.delete(key),
        deleteAll: async () => stored.clear(),
        getAlarm: async () => this.alarm ?? null,
        setAlarm: async (at) => {
          this.alarm = at;
          this.writes++;
        },
      },
      setWebSocketAutoResponse() {},
      acceptWebSocket: (ws, tags) => this.sockets.push({ ws, tags }),
      getWebSockets: (tag) =>
        this.sockets.filter((s) => s.ws.readyState === 1 && (!tag || s.tags.includes(tag))).map((s) => s.ws),
      blockConcurrencyWhile: (fn) => (this.ready = fn()),
      waitUntil: (promise) => (this.pending = promise),
    };
    this.env = {
      TRAFFIC: {
        limit: async (m) => {
          this.traffic.push(m);
          return { success: !this.overTraffic };
        },
      },
    };
    this.wake();
  }
  /** Simulates waking from hibernation: a new Room with the same WebSockets and storage. */
  async wake() {
    this.room = new Room(this.ctx, this.env);
    await this.ready;
  }
  async join(role, headers) {
    await this.ready;
    const res = await this.room.fetch(request(role, headers));
    return res.webSocket ? this.sockets.at(-1).ws : res.status;
  }
  /** Sends `n` messages at the rate allowed by the per-second budget. */
  async flood(ws, n) {
    for (let i = 0; i < n && ws.readyState === 1; i++) {
      if (i % 100 === 0) setSystemTime(new Date(Date.now() + 1000));
      await this.room.webSocketMessage(ws, new ArrayBuffer(64));
    }
  }
}

const device = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits']);
const keys = { p256dh: b64url(await crypto.subtle.exportKey('raw', device.publicKey)), auth: b64url(new Uint8Array(16)) };
const sub = (i = 0) => JSON.stringify({ t: 'sub', sub: { endpoint: 'https://web.push.apple.com/' + i, keys } });
const texts = (ws, type) => ws.sent.filter((m) => typeof m === 'string').map((m) => JSON.parse(m)).filter((m) => m.t === type);

test('a room stores nothing until a phone turns notifications on', async () => {
  const relay = new Relay();
  await relay.join('host');
  const phone = await relay.join('phone');
  const [{ vapid }] = texts(phone, 'hello');
  expect(vapid).toBeString();
  // Host reconnects and room hibernates: the VAPID keys stay the same.
  await relay.join('host');
  await relay.wake();
  await relay.join('host');
  expect(texts(phone, 'host').map((m) => m.vapid)).toEqual([vapid, vapid]);
  expect(relay.writes).toBe(0);
  await relay.room.webSocketMessage(phone, sub());
  expect(relay.stored.get('vapid').publicKey).toBe(vapid);
  // Keys, subscription list, usage, and alarm — and never again: the web app resends on connect.
  expect(relay.writes).toBe(4);
  for (let i = 0; i < 100; i++) await relay.room.webSocketMessage(phone, sub());
  expect(texts(phone, 'subbed')).toHaveLength(101);
  for (let i = 0; i < 5; i++) await relay.join('phone');
  expect(relay.writes).toBe(4);
  // The alarm moves at most once per day.
  setSystemTime(new Date(NOON + 25 * 3_600_000));
  for (let i = 0; i < 2; i++) await relay.join('phone');
  expect(relay.writes).toBe(5);
});

test('messages are counted without a write each, and hibernating does not reset the count', async () => {
  const relay = new Relay();
  const host = await relay.join('host', { 'CF-Connecting-IP': '203.0.113.7' });
  await relay.flood(host, 1280);
  expect(relay.writes).toBe(0);
  expect(relay.traffic).toHaveLength(10);
  expect(relay.traffic[0]).toEqual({ key: '203.0.113.7', delta: 128 });
  await relay.wake();
  expect(relay.room.usage.messages).toBe(1280);
  await relay.flood(host, 49_000);
  expect(relay.writes).toBe(2); // usage record and expiration alarm
  expect(relay.stored.get('usage').messages).toBeGreaterThanOrEqual(50_000);
  await relay.wake();
  expect(relay.room.usage.messages).toBe(50_280);
  // A large message counts as multiple units toward its IP.
  const before = relay.traffic.reduce((n, m) => n + m.delta, 0);
  setSystemTime(new Date(Date.now() + 1000));
  await relay.room.webSocketMessage(host, new ArrayBuffer(4 * 1024 * 1024 + 64));
  expect(relay.traffic.reduce((n, m) => n + m.delta, 0) - before).toBeGreaterThan(128);
  relay.overTraffic = true;
  await relay.flood(host, 200);
  await relay.pending;
  expect(host.code).toBe(1008);
});

test('going quiet before each count does not hide the traffic', async () => {
  const relay = new Relay();
  const host = await relay.join('host');
  for (let i = 0; i < 10; i++) {
    await relay.flood(host, 127);
    await relay.wake();
  }
  expect(relay.room.usage.messages).toBe(1270);
  expect(relay.traffic).toHaveLength(9);
});

test('starting a room over does not make its writes free', async () => {
  const relay = new Relay();
  const host = await relay.join('host');
  const phone = await relay.join('phone');
  for (let i = 0; i < 5; i++) {
    for (let j = 0; j < 4; j++) await relay.room.webSocketMessage(phone, sub(j));
    await relay.room.webSocketMessage(host, '{"t":"forget"}');
    await relay.wake();
  }
  expect(relay.traffic.reduce((n, m) => n + m.delta, 0)).toBeGreaterThanOrEqual(20 * 128);
  relay.overTraffic = true;
  await relay.room.webSocketMessage(phone, sub());
  await relay.pending;
  expect(phone.code).toBe(1008);
});

test('what a connection still owes its network is charged once when it closes', async () => {
  const relay = new Relay();
  const host = await relay.join('host', { 'CF-Connecting-IP': '203.0.113.7' });
  await relay.flood(host, 100);
  expect(relay.traffic).toEqual([]);
  await relay.wake();
  host.readyState = 3;
  await relay.room.webSocketError(host);
  await relay.room.webSocketClose(host);
  expect(relay.traffic).toEqual([{ key: '203.0.113.7', delta: 100 }]);
});

test('changing subscriptions does not count the same messages twice', async () => {
  const relay = new Relay();
  const host = await relay.join('host');
  const phone = await relay.join('phone');
  await relay.flood(host, 100);
  await relay.room.webSocketMessage(phone, sub());
  await relay.wake();
  expect(relay.room.usage.messages).toBe(101);
  for (let i = 1; i < 6; i++) await relay.room.webSocketMessage(phone, sub(i));
  await relay.room.webSocketMessage(host, '{"t":"forget"}');
  await relay.wake();
  expect(relay.room.usage.messages).toBe(107);
});

test('revoking over and over writes nothing, and revoking something is charged', async () => {
  const relay = new Relay();
  const host = await relay.join('host');
  const phone = await relay.join('phone');
  for (let i = 0; i < 6; i++) await relay.room.webSocketMessage(phone, sub(i));
  const charged = relay.traffic.length;
  await relay.room.webSocketMessage(host, '{"t":"forget"}');
  expect(relay.traffic).toHaveLength(charged + 1);
  expect([...relay.stored.keys()]).toEqual(['usage']);
  const { writes } = relay;
  for (let i = 0; i < 20; i++) await relay.room.webSocketMessage(host, '{"t":"forget"}');
  expect(relay.writes).toBe(writes);
  expect(relay.traffic).toHaveLength(charged + 1);
});

test('a room that spends its day is closed until the next one', async () => {
  const relay = new Relay();
  const day = Math.floor(NOON / 86_400_000);
  relay.stored.set('usage', { day, messages: DAY_LIMITS.messages - 200, bytes: 0, changes: 0 });
  await relay.wake();
  const host = await relay.join('host');
  await relay.flood(host, 199);
  expect(host.readyState).toBe(1);
  await relay.flood(host, 1);
  expect(host.code).toBe(1008);
  await relay.wake();
  expect(await relay.join('host')).toBe(429);
  setSystemTime(new Date(NOON + 12 * 3_600_000));
  expect(await relay.join('host')).toBeInstanceOf(Socket);
});

test('the subscription list cannot be rewritten without end, nor by starting over', async () => {
  const relay = new Relay();
  const host = await relay.join('host');
  const phone = await relay.join('phone');
  for (let i = 0; i < 100; i++) await relay.room.webSocketMessage(phone, sub(i));
  expect(texts(phone, 'subbed')).toHaveLength(DAY_LIMITS.changes);
  expect(relay.stored.get('subs')).toHaveLength(8);
  await relay.room.webSocketMessage(host, '{"t":"forget"}');
  expect([...relay.stored.keys()]).toEqual(['usage']);
  await relay.wake();
  setSystemTime(new Date(NOON + 2000));
  await relay.room.webSocketMessage(phone, sub());
  expect(relay.stored.has('subs')).toBe(false);
});

test('revoking an ordinary room leaves nothing behind', async () => {
  const relay = new Relay();
  const host = await relay.join('host');
  const phone = await relay.join('phone');
  await relay.room.webSocketMessage(phone, sub());
  await relay.room.webSocketMessage(host, '{"t":"forget"}');
  expect(relay.stored.size).toBe(0);
});

test('the worker counts connections per network before waking a room', async () => {
  let woken = 0;
  const seen = [];
  const env = {
    ROOMS: { idFromName: (name) => name, get: () => (woken++, { fetch: async () => new Response('room') }) },
    CONNECTS: { limit: async (m) => (seen.push(m.key), { success: seen.length <= 2 }) },
  };
  const join = (ip) => worker.fetch(request('host', { 'CF-Connecting-IP': ip }), env);
  expect((await join('198.51.100.1')).status).toBe(200);
  expect((await join('2001:db8:1:2:3:4:5:6')).status).toBe(200);
  const refused = await join('2001:db8:1:2:ffff::1');
  expect([refused.status, refused.headers.get('Retry-After'), woken]).toEqual([429, '60', 2]);
  expect(seen[1]).toBe(seen[2]);
  // Without a configured rate limit, or if it fails, the relay keeps working.
  for (const CONNECTS of [undefined, { limit: async () => Promise.reject(new Error('down')) }]) {
    expect((await worker.fetch(request('host'), { ...env, CONNECTS })).status).toBe(200);
  }
});

test('an IPv6 client is its /64', () => {
  expect(clientKey('203.0.113.7')).toBe('203.0.113.7');
  expect(clientKey('2001:DB8:0:1::9')).toBe('2001:db8:0:1::/64');
  expect(clientKey('2001:db8::1:2:3:4:5')).toBe('2001:db8:0:1::/64');
  expect(clientKey('::1')).toBe('0:0:0:0::/64');
  expect(clientKey(null)).toBe('unknown');
});
