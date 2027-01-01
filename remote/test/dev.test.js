import { expect, test } from "bun:test";

test("in the local relay a new computer takes the room over, like in the real one", async () => {
  const relay = Bun.spawn([process.execPath, new URL("../dev.js", import.meta.url).pathname], {
    env: { ...process.env, PORT: "0" },
    stdout: "pipe",
  });
  try {
    const { value } = await relay.stdout.getReader().read();
    const [origin] = new TextDecoder().decode(value).match(/http:\/\/\S+/);
    const join = async (role) => {
      const ws = new WebSocket(
        `${origin.replace("http", "ws")}/ws/${"A".repeat(22)}?role=${role}`,
        role === "phone" ? { headers: { Origin: origin } } : {},
      );
      const messages = [];
      const closed = new Promise((resolve) => ws.addEventListener("close", (e) => resolve(e.code)));
      const first = new Promise((resolve) => {
        ws.addEventListener("message", (e) => {
          messages.push(JSON.parse(e.data));
          resolve(messages[0]);
        });
      });
      await first;
      return { ws, messages, closed };
    };
    const old = await join("host");
    for (let i = 0; i < 2; i++) {
      const next = await join("host");
      expect(await old.closed).toBe(4001);
      const phone = await join("phone");
      // El móvil encuentra al equipo nuevo, y ese equipo se entera del móvil.
      expect(phone.messages[0]).toMatchObject({ t: "hello", host: true });
      while (next.messages.length < 2) await Bun.sleep(1);
      expect(next.messages.at(-1).list).toContainEqual({ id: phone.messages[0].id, visible: true });
      phone.ws.close();
      next.ws.close();
      await next.closed;
    }
  } finally {
    relay.kill();
  }
});
