// End-to-end encryption with your Mac (shared by the page and the service worker).
//
// The key (32 bytes) comes from the midterm QR code and never passes through the relay. Each
// message is encoded as [12-byte nonce][AES-256-GCM], with a direction byte as associated data:
// "h" from Mac to phone and "p" from phone to Mac (so the relay cannot reflect messages back to
// the sender). The relay room is a digest of the key: anyone without it cannot even find the room.

(() => {
  const te = new TextEncoder();
  const td = new TextDecoder();

  const b64url = (bytes) => {
    let s = '';
    for (const b of new Uint8Array(bytes)) s += String.fromCharCode(b);
    return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  };

  const unb64url = (s) => {
    const b = atob(s.replace(/-/g, '+').replace(/_/g, '/') + '==='.slice((s.length + 3) % 4));
    const out = new Uint8Array(b.length);
    for (let i = 0; i < b.length; i++) out[i] = b.charCodeAt(i);
    return out;
  };

  /** The key from a link (`…#<key>`), or null if invalid. */
  const keyFromLink = (text) => {
    const input = String(text || '').trim();
    const prefix = self.location.origin + '/#';
    const value = input.startsWith(prefix) ? input.slice(prefix.length) : input.replace(/^#/, '');
    if (!/^[A-Za-z0-9_-]{43}$/.test(value)) return null;
    try {
      return b64url(unb64url(value)) === value ? value : null;
    } catch {
      return null;
    }
  };

  const room = async (raw) => {
    const h = await crypto.subtle.digest('SHA-256', new Uint8Array([...te.encode('midterm-remote/room'), ...raw]));
    return b64url(new Uint8Array(h).slice(0, 16));
  };

  const importKey = (raw) => crypto.subtle.importKey('raw', raw, 'AES-GCM', false, ['encrypt', 'decrypt']);

  const seal = async (key, dir, obj) => {
    const iv = crypto.getRandomValues(new Uint8Array(12));
    const data = te.encode(JSON.stringify(obj));
    const ct = new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv, additionalData: te.encode(dir) }, key, data));
    const out = new Uint8Array(12 + ct.length);
    out.set(iv, 0);
    out.set(ct, 12);
    return out;
  };

  const open = async (key, dir, bytes) => {
    const b = new Uint8Array(bytes);
    if (b.length < 29) throw new Error('short');
    const pt = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: b.subarray(0, 12), additionalData: te.encode(dir) }, key, b.subarray(12));
    return JSON.parse(td.decode(pt));
  };

  // Persists only the non-extractable CryptoKey, shared with the service worker.
  const pairing = async (value) => {
    const encoded = keyFromLink(value);
    if (!encoded) return null;
    const raw = unb64url(encoded);
    return { key: await importKey(raw), room: await room(raw) };
  };
  const db = () =>
    new Promise((res, rej) => {
      const r = indexedDB.open('midterm', 1);
      r.onupgradeneeded = () => r.result.createObjectStore('kv');
      r.onsuccess = () => res(r.result);
      r.onerror = () => rej(r.error);
    });

  const idbGet = async (k) => {
    const d = await db();
    try {
      return await new Promise((res, rej) => {
        const tx = d.transaction('kv');
        const r = tx.objectStore('kv').get(k);
        r.onsuccess = () => res(r.result);
        r.onerror = () => rej(r.error);
        tx.onabort = () => rej(tx.error);
      });
    } finally {
      d.close();
    }
  };

  const idbSet = async (k, v) => {
    const d = await db();
    try {
      await new Promise((res, rej) => {
        const tx = d.transaction('kv', 'readwrite');
        if (v === undefined) tx.objectStore('kv').delete(k);
        else tx.objectStore('kv').put(v, k);
        tx.oncomplete = () => res();
        tx.onerror = () => rej(tx.error);
        tx.onabort = () => rej(tx.error);
      });
    } finally {
      d.close();
    }
  };

  self.MTC = { b64url, unb64url, keyFromLink, pairing, room, importKey, seal, open, idbGet, idbSet };
})();
