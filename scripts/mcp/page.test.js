// cd scripts/mcp && bun install --frozen-lockfile && bun test. Solo las pruebas usan Happy DOM.
import { afterEach, expect, test } from "bun:test";
import { Window } from "happy-dom";

const source = await Bun.file(
  new URL("../../src/app/mcppage.js", import.meta.url),
).text();
const load = new Function(
  "window",
  "document",
  "NodeFilter",
  "MutationObserver",
  "performance",
  "return (" + source + ")",
);
let window;

function page(html) {
  window = new Window({
    settings: {
      disableJavaScriptEvaluation: true,
      disableJavaScriptFileLoading: true,
      disableCSSFileLoading: true,
    },
  });
  const { document, NodeFilter, MutationObserver, performance } = window;
  document.body.innerHTML = html;
  const m = load(window, document, NodeFilter, MutationObserver, performance);
  return { m, document, snapshot: (options = {}) => m.snapshot(options).text };
}

afterEach(async () => {
  await window.happyDOM.close();
});

test("la vista automática conserva los controles y evita repetir URL y etiquetas", () => {
  const links = Array.from(
    { length: 35 },
    (_, i) =>
      `<a href="/category/category-${i}?q=shop&amp;sort=desc">Categoría ${i}</a>`,
  ).join(" ");
  const { snapshot } =
    page(`<nav aria-label="Menú">${links}</nav><main><h1>Tienda</h1>
   <form><label for="u">Nombre</label><input id="u" placeholder="Nombre">
   <label>Correo <input type="email" placeholder="Correo"></label><button>Guardar</button></form>
   <button>Probar</button><button>Final</button></main>`);
  const auto = snapshot({ mode: "auto", max: 3000 });
  const full = snapshot();
  expect(auto.match(/@e\d+/g)).toEqual(full.match(/@e\d+/g));
  expect(auto.match(/@e\d+/g)).toHaveLength(40);
  expect(auto).not.toContain("/category/");
  expect(full).toContain("/category/category-34");
  expect(auto.match(/Nombre/g)).toHaveLength(1);
  expect(auto.length).toBeLessThan(full.length * 0.6);
  expect(snapshot({ mode: "auto" })).toBe("");
});

test("cada conexión y cada selector reciben sus propios cambios", () => {
  const { snapshot, document } = page(
    "<main><button>Go</button><p>Uno</p></main><aside>Otro</aside>",
  );
  const a = { mode: "auto", client: 1 };
  const b = { mode: "auto", client: 2 };
  const part = { mode: "diff", client: 1, selector: "main" };
  expect(snapshot(a)).toContain("@e1");
  expect(snapshot(b)).toContain("@e1");
  expect(snapshot(part)).toContain("Uno");
  document.querySelector("p").textContent = "Dos";
  document.querySelector("aside").textContent = "Tres";
  const diff = snapshot(part);
  expect(diff).toContain("Dos");
  expect(diff).not.toContain("Tres");
  expect(snapshot(a)).toContain("Tres");
  expect(snapshot(a)).toBe("");
  expect(snapshot(b)).toContain("Dos");
  expect(snapshot(part)).toBe("");
});

test("añadir y retirar texto repetido también cuenta como cambio", () => {
  const { snapshot, document } = page("<p>Dato</p>");
  const diff = () => snapshot({ mode: "diff" });
  snapshot();
  document.body.append(document.querySelector("p").cloneNode(true));
  expect(diff()).toBe("Dato");
  document.querySelector("p").remove();
  expect(diff()).toContain("Gone: 1 line");
  expect(diff()).toBe("");
});

test("tecla y scroll por texto actúan sobre el destino y no sobre el foco anterior", async () => {
  const { m, document } = page(
    '<button>Guardar</button><label>Nombre<input></label><button id="end">Final</button>',
  );
  document.querySelector("button").focus();
  await m.press({
    text: "Nombre",
    key: { key: "X", code: "KeyX", keyCode: 88 },
  });
  expect(document.querySelector("input").value).toBe("X");
  let scrolled = false;
  document.querySelector("#end").scrollIntoView = () => {
    scrolled = true;
  };
  m.scroll({ text: "Final" });
  expect(scrolled).toBe(true);
});

test("el resultado de fill no repite los datos y el esquema oculta la contraseña", async () => {
  const { m, snapshot } = page(
    '<input type="password" aria-label="Clave"><input aria-label="Correo">',
  );
  for (const text of ["Clave", "Correo"]) {
    const result = await m.fill({ text, field: true, value: "dato-" + text });
    expect(result).not.toContain("dato-");
  }
  expect(snapshot()).not.toContain("dato-Clave");
  expect(snapshot()).toContain("dato-Correo");
});

test("una referencia nunca se reasigna al reemplazar el elemento", async () => {
  const { m, snapshot, document } = page("<button>Ir</button>");
  expect(snapshot({ start: 9 })).toContain("@e10");
  document.body.innerHTML = "<button>Ir</button>";
  const delta = snapshot({ mode: "diff" });
  expect(delta).toContain("@e11");
  expect(delta).toContain("Gone: @e10");
  await expect(m.click({ ref: "e10" })).rejects.toThrow("browser_snapshot");
  expect(() => snapshot({ selector: "#missing" })).toThrow("No element");
});

test("el esquema y el HTML se pueden reconstruir por partes sin cortar emojis", () => {
  const { m, snapshot } = page(
    "<section><button>Guardar 📦</button><p>ñ🚀👓🌞</p><p>Último</p></section>",
  );
  for (const read of [
    snapshot,
    (options) => snapshot({ ...options, mode: "interactive" }),
    (options) => m.html(options),
  ]) {
    const expected = read({ max: 6000 });
    for (const max of [1, 7, 23, 41]) {
      let offset = 0,
        result = "";
      for (let i = 0; i < 200; i++) {
        const s = read({ offset, max });
        expect(s.isWellFormed()).toBe(true);
        const marker = s.match(/\n… browser_snapshot\(.*offset:(\d+)\)$/);
        if (!marker) {
          result += s;
          break;
        }
        result += s.slice(0, marker.index);
        const next = Number(marker[1]);
        expect(next).toBeGreaterThan(offset);
        offset = next;
      }
      expect(result).toBe(expected);
    }
  }
});

test("al paginar una vista parcial recuerda los filtros sin repetir su contenido", () => {
  const { snapshot, m } = page(
    '<main id="pedidos"><button>Pedido pendiente</button><button>Pedido completo</button></main>',
  );
  const part = snapshot({ selector: "#pedidos", filter: "Pedido", max: 10 });
  expect(part).toContain("keep selector and filter, browser_snapshot(offset:");
  expect(part).not.toContain("#pedidos");
  expect(m.html({ selector: "#pedidos", max: 10 })).toContain(
    "keep selector, browser_snapshot(html:true,offset:",
  );
  const filtered = snapshot({ filter: "pedido", max: 10, mode: "interactive" });
  expect(filtered).toContain(
    "keep filter, browser_snapshot(interactive:true,offset:",
  );
});

test("resuelve etiquetas dentro de shadow DOM y evita el control oculto de la página principal", async () => {
  const { m, document, snapshot } = page(
    '<input style="display:none" class="target"><div id="host"></div>',
  );
  const root = document.querySelector("#host").attachShadow({ mode: "open" });
  root.innerHTML =
    '<span id="label">Buscar</span><input aria-labelledby="label" class="target">';
  expect(snapshot()).toContain('text "Buscar"');
  await m.fill({ selector: ".target", value: "OK" });
  expect(root.querySelector("input").value).toBe("OK");
  expect(document.querySelector("input").value).toBe("");
});

test("filtrar un listado largo conserva el contexto sin consumir los cambios de la página", () => {
  const { snapshot, document } = page(
    "<main><h1>Facturas</h1>" +
      Array.from(
        { length: 200 },
        (_, i) => `<button>Factura ${i}</button>`,
      ).join("") +
      "</main>",
  );
  const first = snapshot({ mode: "auto", max: 100 });
  expect(first).toContain("interactive:true,offset:");
  document.querySelector("button").textContent = "Nueva";
  const match = snapshot({ filter: "factura 199", max: 100 });
  expect(match).toContain("Facturas");
  expect(match).toContain('@e200 button "Factura 199"');
  expect(match).not.toContain("Factura 198");
  expect(snapshot({ filter: "missing" })).toBe("(no matches)");
  expect(snapshot({ mode: "auto" })).toContain("Nueva");
});

test("los campos ocultos y de solo lectura no se modifican por accidente", async () => {
  const { m, document } = page(
    '<input readonly value="Fijo"><input id="hidden" style="display:none">',
  );
  await m.press({
    selector: "[readonly]",
    key: { key: "X", code: "KeyX", keyCode: 88 },
  });
  expect(document.querySelector("[readonly]").value).toBe("Fijo");
  await expect(m.fill({ selector: "#hidden", value: "X" })).rejects.toThrow(
    "hidden",
  );
  await expect(
    m.press({ selector: "#hidden", key: { key: "Enter" } }),
  ).rejects.toThrow("hidden");
  expect(document.querySelector("#hidden").value).toBe("");
});

test("la espera distingue presencia, desaparición y selectores inválidos", () => {
  const { m, snapshot, document } = page(
    "<main><button>Terminar</button></main>",
  );
  snapshot();
  const ready = (args) => JSON.parse(m.check(args)).ok;
  expect(ready({ ref: "e1", text: "Terminar" })).toBe(true);
  expect(ready({ selector: "button", gone: true })).toBe(false);
  document.querySelector("button").remove();
  expect(ready({ ref: "e1", text: "Terminar", gone: true })).toBe(true);
  expect(() => ready({ selector: "[bad" })).toThrow("valid CSS selector");
});

test("una acción por referencia emite un clic y solo devuelve el cambio", async () => {
  const { m, snapshot, document } = page(
    "<h1>Cuenta</h1><button>Enviar</button><button>Otro</button><output></output>",
  );
  snapshot();
  let calls = 0;
  document.querySelector("button").addEventListener("click", () => {
    calls++;
    document.querySelector("output").textContent = "Guardado";
  });
  await m.click({ ref: "e1" });
  expect(calls).toBe(1);
  const diff = snapshot({ mode: "auto" });
  expect(diff).toContain("Guardado");
  expect(diff).not.toContain("Otro");
  expect(snapshot({ mode: "auto" })).toBe("");
});

test("la etiqueta visible permite activar una casilla personalizada", async () => {
  const { m, document, snapshot } = page(
    '<input id="terms" type="checkbox" style="display:none"><label for="terms">Acepto</label>',
  );
  expect(snapshot()).toContain("unchecked");
  await m.fill({ text: "Acepto", field: true, value: "true" });
  expect(document.querySelector("input").checked).toBe(true);
  expect(snapshot({ mode: "diff" })).toContain("checked");
});

test("al retirar un campo, el resumen no copia su contenido anterior", () => {
  const { snapshot, document } = page(
    '<input aria-label="Correo" value="ada@example.org">',
  );
  expect(snapshot()).toContain("ada@example.org");
  document.querySelector("input").remove();
  const gone = snapshot({ mode: "diff" });
  expect(gone).toContain("@e1");
  expect(gone).not.toContain("ada@example.org");
});

test("un lote de formulario confirma los pasos y el resultado sin repetir los valores", async () => {
  const { m, document, snapshot } = page(`<main><form>
    <label>Nombre<input required></label><label>Correo<input type=email required></label>
    <button type=button>Guardar</button></form><output></output></main>`);
  let saves = 0;
  document.querySelector("button").onclick = () => {
    saves++;
    document.querySelector("output").textContent = "Cambios guardados";
  };
  for (const [text, value] of [
    ["Nombre", "Ada"],
    ["Correo", "ada@example.org"],
  ]) {
    expect(await m.fill({ batch: true, field: true, text, value })).toBe("");
  }
  expect(await m.click({ batch: true, text: "Guardar" })).toBe("");
  const result = snapshot({ mode: "auto" });
  expect(saves).toBe(1);
  expect(result).toContain("Cambios guardados");
  expect(result).not.toContain("Ada");
  expect(result).not.toContain("ada@example.org");
  expect(snapshot()).toContain("ada@example.org");
  expect(snapshot({ mode: "auto" })).toBe("");
});

test("los lotes conservan avisos, coincidencias parciales y errores de validación", async () => {
  const { m, document, snapshot } = page(
    '<button>Abrir</button><button>Abrir</button><form><input required aria-label="Correo"><button>Guardar cambios</button></form>',
  );
  snapshot();
  expect(await m.click({ batch: true, text: "Abrir" })).toContain("2 elements");
  expect(await m.click({ batch: true, text: "Guardar cambios" })).toContain(
    "invalid",
  );
  document.querySelector("input").value = "dato";
  document.querySelector("form").onsubmit = (e) => e.preventDefault();
  expect(await m.click({ batch: true, text: "Guardar" })).toContain(
    "Guardar cambios",
  );
  expect(await m.click({ ref: "e1" })).toBe("Clicked @e1.");
});

test("una consulta de cambios vuelve a mostrar los datos de página tras un cambio de título o URL", () => {
  const { m, document } = page(
    '<button>Guardar</button><aside role="status">Cargando</aside><div role="alert">Aviso</div>',
  );
  const first = m.snapshot({ mode: "auto" });
  expect(first.text).toContain("Cargando");
  expect(first.text).toContain("Aviso");
  const diff = () => m.snapshot({ mode: "diff" });
  expect(diff().samePage).toBe(true);
  document.title = "Otro título";
  expect(diff().samePage).toBe(false);
  expect(diff().samePage).toBe(true);
  window.happyDOM.setURL("https://example.org/nueva");
  expect(diff().samePage).toBe(false);
  document.querySelector("aside").textContent = "Listo";
  const updated = diff();
  expect(updated.samePage).toBe(true);
  expect(updated.text).toContain("Listo");
  expect(updated.text).not.toContain("Cargando");
  expect(updated.text).not.toContain("Gone:");
});

test("en una lista de artículos el título y el enlace comparten una sola etiqueta", () => {
  const { snapshot } = page(
    '<main><article><h2><a href="/abc">Mi artículo</a></h2></article><h2>Opciones <a href="/user">Cuenta</a></h2></main>',
  );
  const compact = snapshot({ mode: "auto" });
  expect(compact.match(/Mi artículo/g)).toHaveLength(1);
  expect(compact).toContain('h2 @e1 link "Mi artículo"');
  expect(compact).toContain("Opciones");
  expect(compact).toContain('@e2 link "Cuenta"');
  const full = snapshot();
  expect(full).toContain("heading 2: Mi artículo");
  expect(full).toContain("→ /abc");
  expect(snapshot({ mode: "diff" })).toBe("");
});

test("filtrar una factura conserva los controles de su fila y reordenarla mantiene sus referencias", async () => {
  const row = (n) =>
    `<tr><td>Factura ${n}</td><td>10 €</td><td><button>Editar</button></td><td><button>Quitar</button></td></tr>`;
  const { document, m, snapshot } = page(
    `<table><tbody>${row(1)}${row(2)}</tbody></table>`,
  );
  const all = snapshot({ mode: "auto" });
  expect(all.match(/Editar/g)).toHaveLength(2);
  const filtered = snapshot({ filter: "factura 2", mode: "interactive" });
  expect(filtered).toContain("Factura 2");
  expect(filtered).not.toContain("Factura 1");
  expect(filtered.match(/@e\d+/g)).toEqual(["@e3", "@e4"]);
  const body = document.querySelector("tbody");
  body.prepend(body.lastElementChild);
  expect(snapshot({ mode: "auto" })).toBe("Moved to #1: @e3 @e4");
  expect(snapshot({ mode: "auto" })).toBe("");
  let clicked = false;
  body.querySelector("button").onclick = () => {
    clicked = true;
  };
  await m.click({ ref: "e3" });
  expect(clicked).toBe(true);
});

test("ordenar, editar o eliminar filas sin controles también genera cambios", () => {
  const { document, snapshot } = page(
    "<table><tbody><tr><td>Zulu</td></tr><tr><td>Alfa</td></tr><tr><td>Otro</td></tr></tbody></table>",
  );
  const table = document.querySelector("tbody");
  const diff = () => snapshot({ mode: "diff" });
  expect(diff()).toContain("Zulu");
  table.prepend(table.children[1]);
  expect(diff()).toBe("Order changed: | Alfa | → | Zulu |");
  expect(diff()).toBe("");
  table.querySelector("td").textContent = "Nuevo";
  expect(diff()).toBe("table:\n  | Nuevo |");
  table.firstElementChild.remove();
  expect(diff()).toBe("Gone: 1 line of text.");
  expect(diff()).toBe("");
});

test("un cambio de orden con texto repetido no expone campos ni rompe el filtro", () => {
  const { document, snapshot } = page(
    '<main><p>Fila A</p><p>Fila B</p><input aria-label="Fila C" value="privado"><p>Fila A</p><p>Fuera</p></main>',
  );
  const main = document.querySelector("main");
  const diff = () => snapshot({ mode: "diff", filter: "fila" });
  diff();
  main.prepend(main.children[3]);
  expect(diff()).toBe("Order changed: Fila A → Fila B → @e1");
  main.prepend(main.lastElementChild);
  expect(diff()).toBe("");
});

test("la paginación automática continúa en modo interactivo con el mismo formato", () => {
  const { snapshot } = page(
    '<form><input value="dato privado" aria-label="Nombre"><select>' +
      Array.from({ length: 15 }, (_, i) => `<option>Opción ${i}</option>`).join(
        "",
      ) +
      "</select><button>Guardar</button></form>",
  );
  const first = snapshot({ mode: "auto", max: 50 });
  const m = first.match(
    /\n… browser_snapshot\(interactive:true,offset:(\d+)\)$/,
  );
  const tail = snapshot({ mode: "interactive", offset: Number(m[1]) });
  const compact = snapshot({ mode: "interactive" });
  expect(first.slice(0, m.index) + tail).toBe(compact);
  expect(compact).not.toContain("dato privado");
  expect(compact).toContain("15 options");
  expect(snapshot()).toContain("dato privado");
  expect(snapshot({ mode: "auto" })).toBe("");
});

test("Backspace, Delete y la selección se mueven por grafemas y respetan su dirección", async () => {
  const { m, document } = page('<input aria-label="Prueba">');
  const el = document.querySelector("input");
  const press = (key, shift = false) =>
    m.press({ selector: "input", key: { key, shift } });
  await m.fill({ selector: "input", value: "A👩🏽‍💻n\u0303B" });
  await press("ArrowLeft");
  await press("Backspace");
  expect(el.value).toBe("A👩🏽‍💻B");
  await press("ArrowLeft", true);
  expect(el.value.slice(el.selectionStart, el.selectionEnd)).toBe("👩🏽‍💻");
  await press("ArrowRight", true);
  expect(el.selectionStart).toBe(el.selectionEnd);
  await press("ArrowLeft");
  await press("Delete");
  expect(el.value).toBe("AB");
  await press("🧪");
  expect(el.value).toBe("A🧪B");
  await press("Backspace");
  expect(el.value).toBe("AB");
  expect(el.value.isWellFormed()).toBe(true);
});

test("beforeinput puede cancelar fill, escritura y borrado sin provocar input, change ni submit", async () => {
  const { m, document } = page(
    '<form><input value="ok"><button>Enviar</button></form>',
  );
  const el = document.querySelector("input");
  const events = [];
  for (const name of ["beforeinput", "input", "change", "submit"]) {
    document.querySelector("form").addEventListener(name, (e) => {
      events.push(e.type);
      if (name === "beforeinput" || name === "submit") e.preventDefault();
    });
  }
  await expect(
    m.fill({ selector: "input", value: "x", submit: true }),
  ).rejects.toThrow("cancelled");
  el.setSelectionRange(2, 2);
  for (const key of ["X", "Backspace"]) {
    const result = await m.press({ selector: "input", key: { key } });
    expect(result).toContain("cancelled");
  }
  expect(el.value).toBe("ok");
  expect(events).toEqual(["beforeinput", "beforeinput", "beforeinput"]);
});

test("un campo con límite no acepta valores demasiado largos ni oculta la causa", async () => {
  const { m, document } = page('<input maxlength="3" required>');
  const el = document.querySelector("input");
  const events = [];
  for (const type of ["beforeinput", "input", "change"])
    el.addEventListener(type, () => events.push(type));
  expect(await m.click({ selector: "input" })).not.toContain("invalid");
  await m.fill({ selector: "input", value: "abc" });
  expect(events).toEqual(["beforeinput", "input", "change"]);
  await expect(m.fill({ selector: "input", value: "abcd" })).rejects.toThrow(
    "maxlength",
  );
  expect(await m.press({ selector: "input", key: { key: "d" } })).toContain(
    "maxlength",
  );
  expect(el.value).toBe("abc");
  expect(events).toHaveLength(3);
});

test("los desplegables usan la etiqueta, saltan grupos desactivados y notifican cambios", async () => {
  const { m, document, snapshot } = page(
    '<select aria-label="País"><option value="es" label="España">ES</option><optgroup disabled><option value="it">Italia</option></optgroup><option value="pt" label="Portugal">PT</option></select>',
  );
  const el = document.querySelector("select");
  expect(snapshot()).toContain("España");
  await expect(m.fill({ ref: "e1", value: "it" })).rejects.toThrow("disabled");
  await m.press({ ref: "e1", key: { key: "ArrowDown" } });
  expect(el.value).toBe("pt");
  expect(snapshot({ mode: "diff" })).toContain("Portugal");
  expect(await m.fill({ ref: "e1", value: "ESPAÑA" })).toContain("España");
  expect(el.value).toBe("es");
  expect(snapshot({ mode: "auto" })).toContain("España");
  expect(snapshot({ mode: "auto" })).toBe("");
});

test("Tab y Shift+Tab siguen el orden de los componentes y llevan keyup al nuevo foco", async () => {
  const { m, document } = page(
    '<button>Inicio</button><div id="host"></div><div inert><input></div><input disabled><button id="last">Final</button>',
  );
  const root = document.querySelector("#host").attachShadow({ mode: "open" });
  root.innerHTML = '<input id="a"><button id="b">Dentro</button>';
  const tab = (shift = false) =>
    m.press({ key: { key: "Tab", code: "Tab", keyCode: 9, shift } });
  document.querySelector("button").focus();
  let keyup = 0;
  root.querySelector("#a").addEventListener("keyup", () => keyup++);
  await tab();
  expect(root.activeElement?.id).toBe("a");
  expect(keyup).toBe(1);
  await tab();
  expect(root.activeElement?.id).toBe("b");
  await tab();
  expect(document.activeElement.id).toBe("last");
  await tab(true);
  expect(root.activeElement?.id).toBe("b");
});

test("Tab pasa una sola vez por cada grupo de radios y respeta tabindex", async () => {
  const { m, document } = page(
    '<button id="save">Guardar</button><form><input type="radio" name="size"><input checked type="radio" id="large" name="size"></form><button tabindex="2" id="two">Dos</button><button tabindex="1" id="one">Uno</button>',
  );
  const tab = () => m.press({ key: { key: "Tab", code: "Tab", keyCode: 9 } });
  for (const id of ["one", "two", "save", "large", "one"]) {
    await tab();
    expect(document.activeElement.id).toBe(id);
  }
});

test("el traslado de un control en una página grande ocupa una sola referencia", () => {
  const { document, snapshot } = page(
    "<output></output><main>" +
      Array.from(
        { length: 400 },
        (_, i) => `<button>Acción ${i}</button>`,
      ).join("") +
      "</main>",
  );
  const main = document.querySelector("main");
  snapshot();
  main.prepend(main.lastElementChild);
  expect(snapshot({ mode: "diff" })).toBe("Moved to #1: @e400");
  document.querySelector("output").textContent = "Orden guardado";
  main.append(main.firstElementChild);
  const moved = snapshot({ mode: "auto" });
  expect(moved).toContain("Moved to #400: @e400");
  expect(moved).toContain("Orden guardado");
  expect(moved).not.toContain("@e399");
  expect(snapshot({ mode: "diff" })).toBe("");
});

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
