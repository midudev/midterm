import { expect, test } from "bun:test";
import { setupPage } from "./page-fixture.js";

const page = setupPage();

test("las vistas parciales de un formulario gigante cubren el mismo tramo aunque cambie el formato", () => {
  const fields = Array.from(
    { length: 5000 },
    (_, i) =>
      `<input value="privado ${i}" placeholder="Nombre de una persona en un formulario de ejemplo realmente muy largo, campo ${i}">`,
  ).join("");
  const { m, document } = page(fields);
  const first = m.snapshot({ mode: "auto", max: 2400 });
  expect(first.n).toBeLessThan(5000);
  expect(first.text).toContain("partial");
  expect(first.text).not.toContain("privado");
  const same = m.snapshot({ mode: "auto", max: 1500 });
  expect(same.n).toBe(first.n);
  expect(same.text).toBe("");
  const full = m.snapshot({ mode: "full", max: 1500 });
  expect(full.n).toBe(first.n);
  expect(full.text).toContain("privado");
  const diff = m.snapshot({ mode: "diff", max: 1500 });
  expect(diff.n).toBe(first.n);
  expect(diff.text).toBe("No changes in partial view.");
  const last = document.querySelector("input:last-child");
  last.id = "ultimo";
  expect(m.snapshot({ selector: "#ultimo", mode: "full" }).text).toContain(
    "privado 4999",
  );
});
