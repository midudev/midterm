import { expect, test } from "bun:test";
import { runInNewContext } from "node:vm";
import "../public/crypto.js";

const source = await Bun.file(
  new URL("../public/sw.js", import.meta.url),
).text();
const { MTC } = self;
const origin = "https://relay.example";

function worker(cache, fetch, open = () => Promise.resolve(cache)) {
  const handlers = {};
  const saves = [];
  let response;
  let timeout;
  let active = false;
  runInNewContext(source, {
    self: {
      addEventListener(name, fn) {
        handlers[name] = fn;
      },
      skipWaiting() {
        active = true;
      },
    },
    importScripts() {},
    location: { origin },
    caches: { open },
    URL,
    fetch,
    setTimeout(cb) {
      timeout = cb;
    },
  });
  const event = {
    waitUntil(promise) {
      saves.push(promise);
    },
    respondWith(promise) {
      response = promise;
    },
  };
  return {
    async install() {
      handlers.install(event);
      await Promise.all(saves);
      return active;
    },
    request(path, method = "GET") {
      handlers.fetch({
        ...event,
        request: new Request(new URL(path, origin), { method }),
      });
      return response;
    },
    slow: () => timeout(),
    done: () => Promise.all(saves),
  };
}

function resource(text, status = 200) {
  const res = new Response(text, { status });
  Object.defineProperty(res, "type", { value: "basic" });
  return res;
}

test("the shell still works online if storage is denied, full or revoked", async () => {
  const denied = () => {
    throw new DOMException("Denied", "SecurityError");
  };
  const full = async () => {
    throw new DOMException("Full", "QuotaExceededError");
  };
  const network = async () => resource("live");
  for (const sw of [
    worker(null, network, denied),
    worker({ addAll: full, put: full, match: denied }, network),
  ]) {
    expect(await sw.install()).toBe(true);
    expect(await (await sw.request("/app.js")).text()).toBe("live");
    await sw.done();
  }
  const failed = worker(
    { addAll: () => Promise.reject(new Error("network")) },
    network,
  );
  await expect(failed.install()).rejects.toThrow("network");
});

test("cached shell survives a failed or slow network and a late response updates the next visit", async () => {
  const saved = new Map([["./", resource("saved")]]);
  const store = {
    match: (key) => saved.get(key)?.clone(),
    put: async (key, value) => saved.set(key, value),
  };
  for (const fetch of [
    async () => resource("bad gateway", 502),
    async () => Promise.reject(new Error("offline")),
  ]) {
    const sw = worker(store, fetch);
    expect(await (await sw.request("/?pane=2")).text()).toBe("saved");
    await sw.done();
  }
  const pending = Promise.withResolvers();
  const sw = worker(store, () => pending.promise);
  const visit = sw.request("/");
  sw.slow();
  expect(await (await visit).text()).toBe("saved");
  pending.resolve(resource("fresh"));
  await sw.done();
  expect(await saved.get("./").text()).toBe("fresh");
});

/** The service worker with a stored key: receives push alerts and records shown titles. */
async function pushWorker(stored) {
  const key = await MTC.importKey(crypto.getRandomValues(new Uint8Array(32)));
  const saved = { key: { key }, ...stored };
  const handlers = {};
  const shown = [];
  runInNewContext(source, {
    self: {
      addEventListener(name, fn) {
        handlers[name] = fn;
      },
      MTC: {
        ...MTC,
        idbGet: async (name) => saved[name],
        idbSet: async (name, value) => (saved[name] = value),
      },
      clients: { matchAll: async () => [] },
      registration: { showNotification: async (title) => shown.push(title) },
    },
    importScripts() {},
    crypto,
  });
  return async (domain, payload) => {
    const d = MTC.b64url(await MTC.seal(key, domain, payload));
    let done;
    handlers.push({
      data: { json: () => ({ d }) },
      waitUntil(promise) {
        done = promise;
      },
    });
    await done;
    return shown.splice(0);
  };
}

const alert = (at = Date.now()) => ({
  t: "push",
  title: "Claude",
  body: "Needs you",
  tag: "midterm-3",
  pane: 3,
  ts: at,
  n: MTC.b64url(crypto.getRandomValues(new Uint8Array(9))),
});

test("alerts are shown once, while fresh by the clock of the computer", async () => {
  const push = await pushWorker();
  const first = alert();
  expect(await push("n", first)).toEqual(["Claude"]);
  expect(await push("n", first)).toEqual([]);
  const hours = 3 * 3_600_000;
  expect(await push("n", alert(Date.now() - hours))).toEqual([]);
  // The phone's clock is three hours ahead and the page already recorded the skew.
  const late = await pushWorker({ skew: -hours });
  const shifted = alert(Date.now() - hours);
  expect(await late("n", shifted)).toEqual(["Claude"]);
  expect(await late("n", shifted)).toEqual([]);
  expect(await late("n", alert())).toEqual(["Claude"]);
});

test("alerts from Midterm 0.2.0 still arrive, but not once the newer ones do", async () => {
  const push = await pushWorker();
  const old = { title: "Codex", body: "Done", pane: 2, tag: "p2" };
  expect(await push("h", old)).toEqual(["Codex"]);
  // The relay cannot pass off another host message as a push alert.
  expect(await push("h", { ...old, t: "state" })).toEqual([]);
  expect(await push("h", { ...old, pane: "2" })).toEqual([]);
  expect(await push("h", null)).toEqual([]);
  expect(await push("n", alert())).toEqual(["Claude"]);
  expect(await push("h", old)).toEqual([]);
});

test("only static same-origin assets can populate the cache", async () => {
  const writes = [];
  const sw = worker({ match() {}, put: (key) => writes.push(key) }, async () =>
    resource("live"),
  );
  for (const path of [
    "/ws/room",
    "/app.js?token=example",
    "/unknown",
    "https://external.example/",
  ]) {
    expect(sw.request(path)).toBeUndefined();
  }
  expect(sw.request("/app.js", "POST")).toBeUndefined();
  await sw.request("/?pane=42");
  await sw.request("/preferences.js");
  await sw.done();
  expect(writes).toEqual(["/preferences.js"]);
});
