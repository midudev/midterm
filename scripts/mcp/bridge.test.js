// Ejecuta la misma combinación de scripts que WKUserScript sin abrir ninguna ventana.
import { expect, test } from "bun:test";

const source = await Bun.file(
  new URL("../../src/web/macos.rs", import.meta.url),
).text();
const helper = await Bun.file(
  new URL("../../src/app/mcppage.js", import.meta.url),
).text();
const injection = source
  .split("const CONSOLE_JS: &str = concat!(")[1]
  .split("\n);")[0];
const parts = [...injection.matchAll(/r#"([\s\S]*?)"#/g)].map(
  (match) => match[1],
);
if (
  parts.length !== 2 ||
  !injection.includes('include_str!("../app/mcppage.js")')
)
  throw Error("Revisar el montaje del script de WebKit");
const install = new Function(
  "window",
  "webkit",
  "XMLHttpRequest",
  "location",
  "console",
  "addEventListener",
  parts.join(helper),
);

function bridge() {
  class Xhr extends EventTarget {
    readyState = 0;
    status = 0;
    open(method, path) {
      if (method === "BAD") throw Error("invalid method");
      this.readyState = 1;
      this.path = path;
      this.status = 0;
      this.sent = false;
    }
    send() {
      if (this.sent) throw Error("already sent");
      if (this.path === "/throw") throw Error("offline");
      this.sent = true;
    }
    finish(event = "load", status = 200) {
      this.readyState = 4;
      this.status = status;
      this.dispatchEvent(new Event(event));
      this.dispatchEvent(new Event("loadend"));
    }
  }
  const traffic = [],
    logs = [];
  const window = {
    XMLHttpRequest: Xhr,
    __midtermImgFallback: true,
    __midtermBg: true,
    webkit: {
      messageHandlers: {
        midtermConsole: {
          postMessage: (data) => {
            const [type, body] = JSON.parse(data);
            if (type === "__midterm_net") traffic.push(JSON.parse(body));
            else logs.push([type, body]);
          },
        },
      },
    },
    fetch: (path) => {
      if (path === "/throw") throw Error("offline");
      if (path === "/reject") return Promise.reject(Error("not available"));
      return Promise.resolve({ status: 404 });
    },
    console: { log() {}, warn() {}, info() {}, debug() {}, error() {} },
  };
  install(
    window,
    window.webkit,
    Xhr,
    { href: "https://example.org/" },
    window.console,
    () => {},
  );
  return { window, traffic, logs, net: window.__midtermNet, xhr: new Xhr() };
}

test("el ayudante se inicializa una sola vez y la consola recorta Unicode válido", () => {
  const { window, logs } = bridge();
  const m = window.__midtermPage;
  expect(Object.isFrozen(m)).toBe(true);
  expect(window.__midtermPage).toBe(m);
  expect(typeof m.snapshot).toBe("function");
  window.console.error("a".repeat(3999) + "🚀");
  expect(logs[0][0]).toBe("error");
  expect(logs[0][1].length).toBeLessThanOrEqual(4000);
  expect(logs[0][1].isWellFormed()).toBe(true);
});

test("reutilizar 100 veces el mismo XHR no duplica registros ni deja peticiones abiertas", () => {
  const { xhr, traffic, net } = bridge();
  for (let i = 0; i < 100; i++) {
    const kind = ["load", "error", "timeout", "abort", "throw"][i % 5];
    xhr.open("GET", "/" + kind);
    if (kind === "throw") expect(() => xhr.send()).toThrow("offline");
    else {
      xhr.send();
      xhr.finish(kind, kind === "load" ? 201 : 0);
    }
    const last = traffic.at(-1);
    expect(last.id).toBe(i + 1);
    expect(last.ev).toBe("end");
    expect(last.e).toBe(
      ["", "network error", "timeout", "aborted", "offline"][i % 5],
    );
    expect(last.s).toBe(kind === "load" ? 201 : 0);
    expect(net.inflight).toBe(0);
    expect(net.active.size).toBe(0);
  }
  expect(traffic).toHaveLength(200);
});

test("open reemplaza la petición en curso y protege la anterior si open o send fallan", () => {
  const { xhr, traffic, net } = bridge();
  xhr.open("GET", "/first");
  xhr.send();
  expect(() => xhr.send()).toThrow("already sent");
  expect(() => xhr.open("BAD", "/ignored")).toThrow("invalid method");
  expect(traffic).toHaveLength(1);
  expect(net.inflight).toBe(1);
  xhr.open("POST", "/second");
  expect(net.inflight).toBe(0);
  expect(traffic.at(-1).e).toBe("aborted");
  xhr.send();
  xhr.finish("load", 202);
  expect(traffic).toHaveLength(4);
  expect(traffic.at(-1)).toMatchObject({
    s: 202,
    m: "POST",
    u: "https://example.org/second",
  });
  expect(net.inflight).toBe(0);
});

test("una nueva petición dentro de load no se cierra con el loadend de la anterior", () => {
  const { xhr, traffic, net } = bridge();
  xhr.open("GET", "/first");
  xhr.send();
  xhr.addEventListener(
    "load",
    () => {
      xhr.open("GET", "/next");
      xhr.send();
    },
    { once: true },
  );
  xhr.finish("load", 204);
  expect(net.inflight).toBe(1);
  expect(traffic[1]).toMatchObject({ ev: "end", id: 1, s: 204 });
  xhr.finish("load", 200);
  expect(traffic).toHaveLength(4);
  expect(traffic[3]).toMatchObject({ ev: "end", id: 2, s: 200 });
  expect(net.inflight).toBe(0);
});

test("fetch mantiene su resultado o su error y actualiza la red en ambos casos", async () => {
  const { window, traffic, net } = bridge();
  expect((await window.fetch("/404")).status).toBe(404);
  expect(traffic.at(-1).s).toBe(404);
  await expect(window.fetch("/reject")).rejects.toThrow("not available");
  expect(traffic.at(-1).e).toBe("not available");
  expect(() => window.fetch("/throw")).toThrow("offline");
  expect(traffic.at(-1).e).toBe("offline");
  expect(traffic).toHaveLength(6);
  expect(net.inflight).toBe(0);
  expect(net.active.size).toBe(0);
});
