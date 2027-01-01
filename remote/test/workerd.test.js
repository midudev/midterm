// El relé en el runtime de verdad de Workers (workerd, el que trae wrangler): Bun acepta cosas que
// allí fallan. Nada sale de esta máquina: las peticiones del Worker se quedan en `outbound`.
import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join as path } from "node:path";
import { fileURLToPath } from "node:url";
import { b64url } from "../src/push.js";

const src = fileURLToPath(new URL("../src/", import.meta.url));
const { compatibility_date: compatibilityDate } = JSON.parse(
  readFileSync(new URL("../wrangler.jsonc", import.meta.url), "utf8").replace(
    /^\s*\/\/.*$/gm,
    "",
  ),
);

test("a push leaves the relay when no phone is looking", async () => {
  const { Miniflare, convertV4MiniflareOptions, Response } =
    await import("miniflare");
  const sent = Promise.withResolvers();
  const relay = new Miniflare(
    convertV4MiniflareOptions({
      cf: false,
      host: "127.0.0.1",
      port: 0,
      modulesRoot: src,
      modules: ["index.js", "push.js", "policy.js"].map((f) => ({
        type: "ESModule",
        path: path(src, f),
        contents: readFileSync(path(src, f), "utf8"),
      })),
      compatibilityDate,
      durableObjects: { ROOMS: { className: "Room", useSQLite: true } },
      outboundService: (req) => (
        sent.resolve(`${req.method} ${req.url}`),
        new Response(null, { status: 201 })
      ),
    }),
  );
  try {
    const { port } = await relay.ready;
    const join = (role, headers) =>
      new Promise((resolve, reject) => {
        const ws = new WebSocket(
          `ws://127.0.0.1:${port}/ws/${"A".repeat(22)}?role=${role}`,
          { headers },
        );
        ws.waiters = [];
        ws.next = (ok) => new Promise((done) => ws.waiters.push({ ok, done }));
        ws.onmessage = ({ data }) => {
          const m = JSON.parse(data);
          for (const w of ws.waiters) if (w.ok(m)) w.done(m);
        };
        ws.onopen = () => resolve(ws);
        ws.onerror = reject;
      });
    const host = await join("host");
    const phone = await join("phone", { Origin: `http://127.0.0.1:${port}` });
    const device = await crypto.subtle.generateKey(
      { name: "ECDH", namedCurve: "P-256" },
      true,
      ["deriveBits"],
    );
    const keys = {
      p256dh: b64url(await crypto.subtle.exportKey("raw", device.publicKey)),
      auth: b64url(new Uint8Array(16)),
    };
    const subbed = phone.next((m) => m.t === "subbed");
    const hidden = host.next(
      (m) => m.t === "phones" && m.list.some((p) => !p.visible),
    );
    phone.send(
      JSON.stringify({
        t: "sub",
        sub: { endpoint: "https://web.push.apple.com/x", keys },
      }),
    );
    phone.send(JSON.stringify({ t: "vis", v: false }));
    await Promise.all([subbed, hidden]);
    host.send(
      JSON.stringify({ t: "push", data: "A".repeat(100), topic: "p1" }),
    );
    expect(await sent.promise).toBe("POST https://web.push.apple.com/x");
  } finally {
    await relay.dispose();
  }
}, 20_000);
