import { expect, test } from "bun:test";

const root = new URL("../web/", import.meta.url);
const pages = [
  "index.html",
  "es.html",
  "manual.html",
  "manual.es.html",
  "tour/index.html",
];
const origin = "https://midterm.invalid/";

async function readPage(name) {
  const ids = new Set();
  const links = [];
  const systems = new Map();
  const html = await Bun.file(new URL(name, root)).text();
  new HTMLRewriter()
    .on("[id]", {
      element(el) {
        const id = el.getAttribute("id");
        if (ids.has(id)) throw Error(`${name}: duplicate id #${id}`);
        ids.add(id);
      },
    })
    .on("[href], [src]", {
      element(el) {
        const href = el.getAttribute("href") ?? el.getAttribute("src");
        links.push(new URL(href, origin + name));
        if (el.hasAttribute("data-os"))
          systems.set(el.getAttribute("data-os"), href);
      },
    })
    .transform(html);
  return { ids, links, systems };
}

test("the English and Spanish download pages link to each system and manual", async () => {
  for (const [home, manual] of [
    ["index.html", "manual.html"],
    ["es.html", "manual.es.html"],
  ]) {
    const { systems, links } = await readPage(home);
    for (const os of ["mac", "windows", "linux"]) {
      expect(systems.get(os)).toBe("#" + os);
    }
    for (const os of ["windows", "linux"]) {
      expect(
        links.some((link) => link.href === origin + manual + "#" + os),
      ).toBe(true);
    }
  }
});

test("all local assets and section links resolve in both languages", async () => {
  const docs = new Map();
  for (const name of pages) docs.set(name, await readPage(name));
  const broken = new Set();
  for (const [from, { links }] of docs) {
    expect(links.length).toBeGreaterThan(0);
    for (const url of links) {
      if (url.origin + "/" !== origin) continue;
      const target = decodeURIComponent(url.pathname.slice(1)) || "index.html";
      const id = decodeURIComponent(url.hash.slice(1));
      if (
        !(await Bun.file(new URL(target, root)).exists()) ||
        (id && !docs.get(target)?.ids.has(id))
      ) {
        broken.add(`${from} -> ${target}${url.hash}`);
      }
    }
  }
  expect([...broken]).toEqual([]);
});
