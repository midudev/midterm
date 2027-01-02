import { afterAll, expect, test } from 'bun:test';
import { Session } from '../public/session.js';
import { ROOM, roleFor, withinBudget } from '../src/policy.js';
import { b64url, encryptPayload, MAX_PUSH_PAYLOAD, sendPush, validSub, vapidKeys } from '../src/push.js';
import '../public/crypto.js';

const { MTC } = self;
const origin = 'https://relay.example';
const key = 'AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8';
const room = 'miHtJthUSvysc1B0wH3Jcg';
const original = self.location;
self.location = new URL(origin);
afterAll(() => {
  self.location = original;
});

test('pairing only accepts the full canonical key or a link to this relay', () => {
  for (const text of [key, '#' + key, origin + '/#' + key]) expect(MTC.keyFromLink(text)).toBe(key);
  for (const text of [key + 'a', key.slice(1), 'text ' + key, origin + '/?' + key, 'https://other.example/#' + key]) {
    expect(MTC.keyFromLink(text)).toBeNull();
  }
});

test('the saved pairing is non-extractable and interoperates with the native room and direction', async () => {
  const pair = await MTC.pairing(key);
  expect(pair.room).toBe(room);
  expect(pair.key.extractable).toBe(false);
  const bytes = await MTC.seal(pair.key, 'p', { t: 'hi' });
  expect(await MTC.open(pair.key, 'p', bytes)).toEqual({ t: 'hi' });
  await expect(MTC.open(pair.key, 'h', bytes)).rejects.toThrow();
  await expect(MTC.open(pair.key, 'n', bytes)).rejects.toThrow();
  const push = await MTC.seal(pair.key, 'n', { t: 'push' });
  expect(await MTC.open(pair.key, 'n', push)).toEqual({ t: 'push' });
  await expect(MTC.open(pair.key, 'h', push)).rejects.toThrow();
});

test('each session binds both directions to the greeting and orders its messages', () => {
  const s = new Session('phone_01');
  const hi = s.message({ t: 'hi' });
  const reply = { t: 'state', hello: hi.n, session: 'a'.repeat(22), seq: 1 };
  // Rejects sessionless messages even before the first state (no downgrade to legacy format).
  expect(s.accept({ t: 'state' })).toBe(false);
  expect(s.accept({ ...reply, hello: 'different' })).toBe(false);
  expect(s.accept(reply)).toBe(true);
  expect(s.accept(reply)).toBe(false);
  expect(s.accept({ ...reply, session: 'b'.repeat(22), seq: 2 })).toBe(false);
  expect(s.accept({ t: 'state' })).toBe(false);
  expect(s.message({ t: 'view' })).toMatchObject({ phone: 'phone_01', session: reply.session, seq: 1 });
  expect(s.message({ t: 'more' }).seq).toBe(2);
  const next = new Session('phone_01');
  next.message({ t: 'hi' });
  expect(next.accept(reply)).toBe(false);
});

test('a message missing in the middle breaks the session', () => {
  const s = new Session('phone_01');
  const hi = s.message({ t: 'hi', strict: true });
  expect(hi.strict).toBe(true);
  expect(hi.seq).toBeUndefined();
  const reply = (seq) => ({ t: 'screen', hello: hi.n, session: 'a'.repeat(22), seq });
  expect(s.accept(reply(1))).toBe(true);
  expect(s.accept(reply(2))).toBe(true);
  // A duplicate or a message from another session does not break it.
  expect(s.accept(reply(2))).toBe(false);
  expect(s.accept({ ...reply(9), session: 'b'.repeat(22) })).toBe(false);
  expect(s.accept({ ...reply(9), hello: 'different' })).toBe(false);
  expect(s.broken).toBe(false);
  expect(s.accept(reply(4))).toBe(false);
  expect(s.broken).toBe(true);
  // Even if the missing message arrives later.
  expect(s.accept(reply(3))).toBe(false);
  // Also if the very first message is missing.
  const other = new Session('phone_01');
  const again = other.message({ t: 'hi' });
  expect(other.accept({ ...reply(2), hello: again.n })).toBe(false);
  expect(other.broken).toBe(true);
});

test('a phone with the wrong time greets again with the time of the computer', () => {
  const s = new Session('phone_01');
  const hi = s.message({ t: 'hi' });
  const now = Date.now() + 3_600_000;
  expect(s.accept({ t: 'clock', hello: 'different', now })).toBe(false);
  expect(s.late).toBeNull();
  expect(s.accept({ t: 'clock', hello: hi.n, now })).toBe(false);
  expect(Math.abs(s.late - 3_600_000)).toBeLessThan(1000);
  const next = new Session('phone_01', s.late);
  expect(Math.abs(next.message({ t: 'hi' }).ts - now)).toBeLessThan(1000);
  // Once the session is active, clock adjustments are ignored.
  expect(s.accept({ t: 'state', hello: hi.n, session: 'a'.repeat(22), seq: 1 })).toBe(true);
  s.late = null;
  expect(s.accept({ t: 'clock', hello: hi.n, now: 0 })).toBe(false);
  expect(s.late).toBeNull();
});

test('the relay only upgrades the expected role, origin, method and room format', () => {
  const role = (query, source, method = 'GET') => {
    const url = new URL('/ws/' + room + '?' + query, origin);
    const headers = new Headers({ Upgrade: 'websocket' });
    if (source !== undefined) headers.set('Origin', source);
    return roleFor({ headers, method }, url);
  };
  expect(ROOM.test('/ws/' + room)).toBe(true);
  expect(ROOM.test('/ws/' + room + '/extra')).toBe(false);
  expect(role('role=host')).toBe('host');
  expect(role('role=phone', origin)).toBe('phone');
  expect(role('role=host', origin)).toBeNull();
  expect(role('role=phone')).toBeNull();
  expect(role('role=phone', 'https://other.example')).toBeNull();
  expect(role('role=phone&role=host', origin)).toBeNull();
  expect(role('role=unknown', origin)).toBeNull();
  expect(role('role=phone', origin, 'POST')).toBeNull();
});

test('relay budgets bound frame size, frequency and total bytes, then reset', () => {
  const budget = {};
  const data = new Uint8Array(100);
  expect(withinBudget(budget, 'phone', new Uint8Array(28), 0)).toBe(false);
  expect(withinBudget(budget, 'phone', new Uint8Array(1024 * 1024), 0)).toBe(false);
  for (let i = 0; i < 120; i++) expect(withinBudget(budget, 'phone', data, 0)).toBe(true);
  expect(withinBudget(budget, 'phone', data, 999)).toBe(false);
  expect(withinBudget(budget, 'phone', data, 1000)).toBe(true);
  const large = new Uint8Array(800_000);
  expect(withinBudget(budget, 'phone', large, 1000)).toBe(true);
  expect(withinBudget(budget, 'phone', large, 1000)).toBe(true);
  expect(withinBudget(budget, 'phone', large, 1000)).toBe(false);
});

test('push only accepts known HTTPS providers with valid subscription fields', () => {
  const rawPub = new Uint8Array(65);
  rawPub[0] = 0x04;
  const keys = { p256dh: b64url(rawPub), auth: b64url(new Uint8Array(16)) };
  for (const host of ['fcm.googleapis.com', 'web.push.apple.com', 'updates.push.services.mozilla.com']) {
    expect(validSub({ endpoint: 'https://' + host + '/subscription', keys })).toBe(true);
  }
  for (const endpoint of [
    'http://fcm.googleapis.com/send',
    'https://fcm.googleapis.com:444/send',
    'https://user@web.push.apple.com/send',
    'https://other.example/send',
    'https://web.push.apple.com/send#fragment',
  ]) {
    expect(validSub({ endpoint, keys })).toBe(false);
  }
  expect(validSub({ endpoint: 'https://web.push.apple.com/send', keys: { ...keys, p256dh: 'a'.repeat(87) } })).toBe(false);
  expect(validSub({ endpoint: 'https://web.push.apple.com/send', keys: { ...keys, auth: '' } })).toBe(false);
});

test('push enforces the RFC 8291 single-record payload limit', async () => {
  const device = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits']);
  const p256dh = b64url(await crypto.subtle.exportKey('raw', device.publicKey));
  const keys = { p256dh, auth: b64url(crypto.getRandomValues(new Uint8Array(16))) };
  const sub = { endpoint: 'https://web.push.apple.com/test', keys };
  await expect(encryptPayload(sub, new Uint8Array(MAX_PUSH_PAYLOAD + 1))).rejects.toThrow(RangeError);
  const encrypted = await encryptPayload(sub, new Uint8Array(MAX_PUSH_PAYLOAD));
  expect(encrypted.byteLength).toBe(4096);
});

test('push validates stored destinations again and never follows redirects', async () => {
  const device = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits']);
  const p256dh = b64url(await crypto.subtle.exportKey('raw', device.publicKey));
  const keys = { p256dh, auth: b64url(crypto.getRandomValues(new Uint8Array(16))) };
  const options = { vapid: await vapidKeys(), subject: origin };
  const payload = new TextEncoder().encode('test');
  const originalFetch = globalThis.fetch;
  let calls = 0;
  globalThis.fetch = async (target, init) => {
    calls++;
    expect(target).toBe('https://web.push.apple.com/test');
    // `error` only works in Bun: in Workers, `fetch` rejects it and no push is sent.
    expect(init).toMatchObject({ redirect: 'manual', method: 'POST' });
    expect(init.signal).toBeInstanceOf(AbortSignal);
    expect(init.body.length).toBeGreaterThan(payload.length);
    return new Response(null, { status: 201 });
  };
  try {
    await expect(sendPush({ endpoint: 'https://other.example/send', keys }, payload, options)).rejects.toThrow(TypeError);
    expect(calls).toBe(0);
    expect(await sendPush({ endpoint: 'https://web.push.apple.com/test', keys }, payload, options)).toBe(201);
    expect(calls).toBe(1);
  } finally {
    globalThis.fetch = originalFetch;
  }
});
