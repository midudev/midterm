//! Las herramientas de midterm para los agentes (ver `crate::mcp`), en la App: qué paneles hay,
//! qué muestra un terminal (sus bloques de comandos) y el navegador (cargar, describir, capturar,
//! consola y JavaScript).
//!
//! Llegan como `UserEvent::Mcp` al hilo principal y se contestan por su `Reply`: al momento o,
//! lo que espera a WebKit, desde su bloque de respuesta.

use serde_json::{json, Value};

use super::*;
use crate::mcp::{self, Call, Outcome, Reply};
use crate::web::ConsoleLine;

/// Lo más que devuelve una herramienta de texto (caracteres).
const TEXT_MAX: usize = 60_000;
/// Lo más de la salida de cada bloque.
const BLOCK_MAX: usize = 20_000;
/// Lo más del esquema de una página.
const OUTLINE_MAX: usize = 30_000;
/// Filas que devuelve `read_pane` de un terminal sin bloques.
const SCREEN_LINES: i32 = 200;

/// Convierte el valor de `browser_eval` en texto: JSON, con los elementos del DOM como su HTML.
const SERIALIZE_JS: &str = r#"const __midtermSerialize = (v) => {
  if (v === undefined) return 'undefined';
  if (typeof v === 'string') return v;
  const seen = new WeakSet();
  try {
    const s = JSON.stringify(v, (k, x) => {
      if (typeof Element !== 'undefined' && x instanceof Element) return x.outerHTML.length > 2000 ? x.outerHTML.slice(0, 2000) + '…' : x.outerHTML;
      if (typeof Node !== 'undefined' && x instanceof Node) return x.textContent;
      if (typeof NodeList !== 'undefined' && (x instanceof NodeList || x instanceof HTMLCollection)) return Array.from(x);
      if (x instanceof Error) return x.stack ? `${x.name}: ${x.message}\n${x.stack}` : `${x.name}: ${x.message}`;
      if (typeof x === 'function') return `[function ${x.name || 'anonymous'}]`;
      if (typeof x === 'bigint') return String(x);
      if (x instanceof Map) return Object.fromEntries(x);
      if (x instanceof Set) return Array.from(x);
      if (x && typeof x === 'object') { if (seen.has(x)) return '[circular]'; seen.add(x); }
      return x;
    }, 2);
    return s === undefined ? String(v) : s;
  } catch (e) { return String(v); }
};"#;

/// Esquema de texto de lo que se ve en la página: encabezados, texto, enlaces, botones, campos e
/// imágenes, con sangría por las cajas que lo agrupan (navegación, formularios, listas…).
const OUTLINE_JS: &str = r#"(root, max) => {
  const out = []; let size = 0;
  const clip = (s, n) => { s = String(s ?? '').replace(/\s+/g, ' ').trim(); return s.length > n ? s.slice(0, n) + '…' : s; };
  const push = (d, s) => { if (!s || size > max) return; const l = '  '.repeat(d) + s; out.push(l); size += l.length + 1; };
  const label = (el) => clip(el.getAttribute('aria-label') || el.innerText || el.value || el.title || el.getAttribute('alt') || '', 120);
  const visible = (el) => !(el.checkVisibility && !el.checkVisibility({ visibilityProperty: true }));
  const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'HEAD', 'META', 'LINK']);
  const BOX = new Set(['NAV', 'MAIN', 'HEADER', 'FOOTER', 'SECTION', 'ARTICLE', 'ASIDE', 'FORM', 'UL', 'OL', 'TABLE', 'DIALOG', 'FIELDSET']);
  const INLINE = new Set(['B', 'I', 'EM', 'STRONG', 'SPAN', 'CODE', 'SMALL', 'MARK', 'ABBR', 'SUB', 'SUP', 'BR', 'KBD', 'S', 'U', 'TIME', 'Q', 'CITE', 'DEL', 'INS', 'WBR']);
  const flat = (el) => [...el.children].every((c) => INLINE.has(c.tagName) && flat(c));
  const field = (el) => {
    const t = el.tagName === 'INPUT' ? (el.type || 'text') : el.tagName.toLowerCase();
    const parts = [t];
    const name = el.labels && el.labels[0] ? clip(el.labels[0].innerText, 60) : (el.getAttribute('aria-label') || el.name || '');
    if (name) parts.push(`"${name}"`);
    if (el.type === 'checkbox' || el.type === 'radio') parts.push(el.checked ? '(checked)' : '(unchecked)');
    else if (el.tagName === 'SELECT') parts.push(`= "${clip(el.selectedOptions[0]?.text, 80)}"`);
    else if (el.type !== 'password' && el.value) parts.push(`= "${clip(el.value, 80)}"`);
    if (el.placeholder) parts.push(`placeholder "${clip(el.placeholder, 60)}"`);
    if (el.disabled) parts.push('(disabled)');
    return parts.join(' ');
  };
  const walk = (node, d) => {
    if (size > max) return;
    if (node.nodeType === 3) { push(d, clip(node.textContent, 300)); return; }
    if (node.nodeType !== 1) return;
    const el = node, tag = el.tagName.toUpperCase(), role = el.getAttribute('role');
    if (SKIP.has(tag) || el.getAttribute('aria-hidden') === 'true' || !visible(el)) return;
    if (/^H[1-6]$/.test(tag)) return push(d, `heading ${tag[1]}: ${label(el)}`);
    if (tag === 'A' && el.hasAttribute('href')) return push(d, `link "${label(el)}" → ${el.getAttribute('href')}`);
    if (tag === 'BUTTON' || role === 'button') return push(d, `button "${label(el)}"${el.disabled ? ' (disabled)' : ''}`);
    if (tag === 'INPUT' && el.type === 'hidden') return;
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return push(d, field(el));
    if (tag === 'IMG') return push(d, `img "${clip(el.alt, 120)}"`);
    if (tag === 'SVG') { const l = el.getAttribute('aria-label'); if (l) push(d, `svg "${clip(l, 80)}"`); return; }
    if (tag === 'IFRAME') return push(d, `iframe ${el.src}`);
    if (tag === 'TR') return push(d, '| ' + [...el.cells].map((c) => clip(c.innerText, 60)).join(' | ') + ' |');
    if (el.children.length && flat(el) && !el.shadowRoot) return push(d, clip(el.innerText, 300));
    // Una etiqueta con su campo: el nombre ya sale en la línea del campo.
    if (tag === 'LABEL' && el.querySelector('input, select, textarea')) { for (const c of el.children) walk(c, d); return; }
    let dd = d;
    if (BOX.has(tag) || role === 'dialog' || role === 'navigation' || role === 'alert') { push(d, `${role || tag.toLowerCase()}:`); dd = d + 1; }
    for (const c of el.shadowRoot ? el.shadowRoot.childNodes : el.childNodes) walk(c, dd);
  };
  walk(root, 0);
  if (size > max) out.push('… (truncated: pass a selector to see one part)');
  return out.join('\n') || '(nothing visible)';
}"#;

impl App {
    pub(super) fn mcp_call(&mut self, call: Call) {
        let Call { chain, tool, args, reply } = call;
        // El panel del agente: el de la shell más cercana entre sus antecesores.
        let caller =
            chain.iter().find_map(|pid| self.panes.iter().find(|(_, p)| p.pid() == *pid).map(|(id, _)| *id));
        let Some(caller) = caller else {
            return reply.send(Err("This agent is not running inside a midterm pane.".into()));
        };
        let r = match tool.as_str() {
            "list_panes" => Ok(vec![mcp::text(self.mcp_list(caller))]),
            "read_pane" => self.mcp_read(&args),
            "browser_navigate" => self.mcp_navigate(caller, &args),
            "_browser_state" => self.mcp_browser_state(&args),
            "browser_snapshot" | "browser_screenshot" | "browser_console" | "browser_eval" => {
                match self.mcp_browser(caller, &args) {
                    Ok(id) => return self.mcp_page(id, &tool, &args, reply),
                    Err(e) => Err(e),
                }
            },
            _ => Err(format!("Unknown tool: {tool}")),
        };
        reply.send(r);
    }

    /// El panel está a la vista: en la pestaña activa de su ventana y sin plegar.
    fn mcp_on_screen(&self, id: usize) -> bool {
        self.windows().any(|w| w.tabs.get(w.active).is_some_and(|t| t.root.contains(id) && !t.root.is_folded(id)))
    }

    // ───────────────────────── Terminales ─────────────────────────

    fn mcp_list(&self, caller: usize) -> String {
        let mut list = Vec::new();
        for (wi, w) in self.windows().enumerate() {
            for (ti, tab) in w.tabs.iter().enumerate() {
                let mut ids = Vec::new();
                tab.root.panes(&mut ids);
                for id in ids {
                    let mut v = json!({ "pane": id, "window": wi + 1, "tab": ti + 1 });
                    if let Some(p) = self.panes.get(&id) {
                        v["kind"] = if self.homes.contains_key(&id) { "start screen" } else { "terminal" }.into();
                        v["title"] = pane_label(p).into();
                        if let Some(cwd) = p.cwd() {
                            v["cwd"] = cwd.display().to_string().into();
                        }
                        if let Some(cmd) = p.label_meta().1.and_then(|(_, cmd)| cmd) {
                            v["running"] = cmd.into();
                        }
                        if let Some(a) = p.agent {
                            v["agent"] = format!("{a:?}").into();
                        }
                    } else if let Some(wp) = self.webs.get(&id) {
                        v["kind"] = "browser".into();
                        let view = wp.view.as_ref();
                        v["url"] = view.and_then(|v| v.url()).unwrap_or_else(|| wp.url.clone()).into();
                        if let Some(t) = view.and_then(|v| v.title()) {
                            v["title"] = t.into();
                        }
                    } else {
                        // Paneles inteligentes (agentes, puertos, procesos): nada que leer.
                        continue;
                    }
                    let on_screen = ti == w.active && !tab.root.is_folded(id);
                    v["on_screen"] = on_screen.into();
                    if on_screen && w.focused && tab.focused == id {
                        v["user_focus"] = true.into();
                    }
                    if id == caller {
                        v["you"] = true.into();
                    }
                    list.push(v);
                }
            }
        }
        serde_json::to_string_pretty(&json!({ "you": caller, "panes": list })).unwrap_or_default()
    }

    fn mcp_read(&self, args: &Value) -> Outcome {
        let id = args["pane"].as_u64().ok_or("Missing `pane` (see list_panes).")? as usize;
        let Some(p) = self.panes.get(&id) else {
            return Err(if self.webs.contains_key(&id) {
                format!("Pane {id} is a browser: use browser_snapshot or browser_screenshot.")
            } else {
                format!("There is no terminal pane {id} (see list_panes).")
            });
        };
        let s = p.shared.lock();
        let term = &s.term;
        let alt = term.mode().contains(TermMode::ALT_SCREEN);
        let lines = args["lines"].as_u64().map(|n| n.clamp(1, 3000) as i32);
        // Lo escrito acaba en el cursor (debajo solo hay filas vacías), salvo a pantalla completa.
        let screen = |n: i32| {
            let bottom = if alt { term.bottommost_line().0 } else { term.grid().cursor.point.line.0 };
            let top = (bottom - n + 1).max(term.topmost_line().0);
            blocks::rows_text(term, top, bottom)
        };
        if lines.is_some() || alt || !s.integration {
            let text = match (lines, alt) {
                (Some(n), _) => screen(n),
                (None, true) => format!("(full-screen program: its current screen)\n{}", screen(term.screen_lines() as i32)),
                (None, false) => screen(SCREEN_LINES),
            };
            return Ok(vec![mcp::text(mcp::tail(&text, TEXT_MAX))]);
        }
        let want = args["blocks"].as_u64().unwrap_or(3).clamp(1, 30) as usize;
        let mut parts = Vec::new();
        for span in blocks::spans(term).iter().rev() {
            if parts.len() >= want {
                break;
            }
            if s.restored_banner == Some(span.id) {
                continue;
            }
            let info = s.block(span.id);
            let cmd = info.and_then(|b| b.command.clone()).filter(|c| !c.trim().is_empty());
            // El prompt de ahora, aún sin comando.
            if cmd.is_none() && !info.is_some_and(|b| b.started.is_some()) {
                continue;
            }
            let cmd = cmd.unwrap_or_else(|| blocks::rows_text(term, span.start, span.cmd_end));
            let status = match info {
                Some(b) if b.running() => {
                    format!("running for {}", secs(b.started.map(|t| t.elapsed()).unwrap_or_default()))
                },
                Some(b) => {
                    let exit = b.exit.map_or_else(|| "finished".to_string(), |c| format!("exit {c}"));
                    match b.duration() {
                        Some(d) => format!("{exit} · {}", secs(d)),
                        None => exit,
                    }
                },
                None => "unknown".into(),
            };
            let out = blocks::span_output(term, span);
            let out = if out.is_empty() { "(no output)".to_string() } else { mcp::tail(&out, BLOCK_MAX) };
            parts.push(format!("$ {cmd}\n[{status}]\n{out}"));
        }
        if parts.is_empty() {
            return Ok(vec![mcp::text(format!("(no commands yet)\n{}", screen(SCREEN_LINES)))]);
        }
        parts.reverse();
        Ok(vec![mcp::text(mcp::tail(&parts.join("\n\n"), TEXT_MAX))])
    }

    // ───────────────────────── Navegador ─────────────────────────

    /// El navegador de la pestaña del panel `caller`, si tiene.
    fn mcp_browser_in_tab(&self, caller: usize) -> Option<usize> {
        self.windows().find_map(|w| {
            let tab = w.tabs.iter().find(|t| t.root.contains(caller))?;
            tab.root.find_pane(&|id| self.webs.contains_key(&id))
        })
    }

    /// El navegador de la herramienta: el de `pane`, el de la pestaña del agente o el único.
    fn mcp_browser(&self, caller: usize, args: &Value) -> Result<usize, String> {
        if let Some(id) = args.get("pane").and_then(Value::as_u64) {
            let id = id as usize;
            return match self.webs.contains_key(&id) {
                true => Ok(id),
                false => Err(format!("Pane {id} is not a browser (see list_panes).")),
            };
        }
        if let Some(id) = self.mcp_browser_in_tab(caller) {
            return Ok(id);
        }
        match self.webs.len() {
            0 => Err("No browser is open in midterm. Call browser_navigate with a url to open one beside you.".into()),
            1 => Ok(*self.webs.keys().next().unwrap()),
            _ => Err("Several browsers are open and none is in your tab: pass `pane` (see list_panes).".into()),
        }
    }

    /// Empieza a cargar (o recarga) y devuelve el panel; `mcp::run` espera a que termine.
    fn mcp_navigate(&mut self, caller: usize, args: &Value) -> Outcome {
        let target = match args.get("pane") {
            Some(_) => Some(self.mcp_browser(caller, args)?),
            None => self.mcp_browser_in_tab(caller),
        };
        let current = target.and_then(|id| self.webs.get(&id)).map(|w| w.url.clone()).unwrap_or_default();
        let url = match args["url"].as_str().map(str::trim).filter(|u| !u.is_empty()) {
            Some(u) => Some(crate::webpane::normalize(u, &current).ok_or_else(|| format!("Not a URL: {u}"))?),
            None => None,
        };
        let id = match (target, url) {
            (Some(id), Some(url)) => {
                self.web_navigate(id, &url);
                id
            },
            (Some(id), None) => {
                if let Some(w) = self.webs.get(&id) {
                    if let Some(v) = &w.view {
                        v.reload(&w.url);
                    }
                }
                id
            },
            // Sin navegador en su pestaña: uno nuevo a su derecha, sin quitarle el foco a nadie.
            (None, Some(url)) => {
                if !self.switch_to_pane(caller) {
                    return Err("Your pane is not in any window.".into());
                }
                let Some(ti) = self.tabs.iter().position(|t| t.root.contains(caller)) else {
                    return Err("Your pane is not in any tab.".into());
                };
                let id = self.web_insert(ti, url, None);
                self.redraw();
                id
            },
            (None, None) => return Err("There is no browser in your tab to reload: pass a url.".into()),
        };
        Ok(vec![json!({ "pane": id })])
    }

    /// Para `mcp::run`: si la página sigue cargando y cómo ha quedado.
    fn mcp_browser_state(&self, args: &Value) -> Outcome {
        let id = args["pane"].as_u64().unwrap_or(u64::MAX) as usize;
        let Some(w) = self.webs.get(&id) else { return Err(format!("Browser pane {id} was closed.")) };
        let v = w.view.as_ref();
        // Sin vista aún, se crea en el próximo frame si el panel se ve.
        let busy = match v {
            Some(v) => v.loading(),
            None => !w.failed && self.mcp_on_screen(id),
        };
        Ok(vec![json!({
            "busy": busy,
            "created": v.is_some(),
            "shown": v.is_some_and(|v| v.shown()),
            "url": v.and_then(|v| v.url()).unwrap_or_else(|| w.url.clone()),
            "title": v.and_then(|v| v.title()),
            "error": v.and_then(|v| v.error()),
        })])
    }

    fn mcp_page(&self, id: usize, tool: &str, args: &Value, reply: Reply) {
        let Some(w) = self.webs.get(&id) else { return reply.send(Err(format!("Browser pane {id} was closed."))) };
        let Some(v) = w.view.as_ref() else {
            return reply.send(Err(format!(
                "Browser pane {id} has not been on screen yet, so its page is not loaded. Use browser_navigate to open one beside you."
            )));
        };
        match tool {
            "browser_console" => {
                let lines = v.console(args["clear"].as_bool().unwrap_or(false));
                reply.send(Ok(vec![mcp::text(mcp::tail(&console_text(&lines), TEXT_MAX))]));
            },
            "browser_screenshot" => {
                if !v.shown() {
                    return reply.send(Err(format!(
                        "Browser pane {id} is not on screen (another tab is active, it is folded or something covers it), and WebKit only draws visible pages. Use browser_snapshot, or browser_navigate to open a browser beside you."
                    )));
                }
                v.snapshot(move |r| reply.send(r.map(|png| vec![mcp::png(&png)])));
            },
            "browser_eval" => {
                let script = args["script"].as_str().unwrap_or("");
                if script.trim().is_empty() {
                    return reply.send(Err("Missing `script`.".into()));
                }
                let source = script.to_string();
                v.eval(eval_bodies(script), move |r| reply.send(eval_result(&source, r)));
            },
            _ => {
                let mut head = format!("URL: {}", v.url().unwrap_or_else(|| w.url.clone()));
                if let Some(t) = v.title() {
                    head.push_str(&format!("\nTitle: {t}"));
                }
                if v.loading() {
                    head.push_str("\nStill loading.");
                }
                if let Some(e) = v.error() {
                    head.push_str(&format!("\nLoad error: {e}"));
                }
                let errors = errors_since_load(&v.console(false));
                if errors > 0 {
                    head.push_str(&format!("\nConsole: {errors} errors since the page loaded (see browser_console)."));
                }
                let sel = match args["selector"].as_str().filter(|s| !s.trim().is_empty()) {
                    Some(s) => serde_json::to_string(s).unwrap_or_default(),
                    None => "null".into(),
                };
                let body = if args["html"].as_bool().unwrap_or(false) {
                    format!(
                        "const el = {sel} === null ? document.documentElement : document.querySelector({sel});\n\
                         return el ? el.outerHTML : `No element matches ${{{sel}}}.`;"
                    )
                } else {
                    format!(
                        "const el = {sel} === null ? document.body : document.querySelector({sel});\n\
                         if (!el) return {sel} === null ? '(empty page)' : `No element matches ${{{sel}}}.`;\n\
                         return ({OUTLINE_JS})(el, {OUTLINE_MAX});"
                    )
                };
                v.eval(vec![body], move |r| {
                    reply.send(r.map(|t| vec![mcp::text(format!("{head}\n\n{}", mcp::tail(&t, TEXT_MAX)))]))
                });
            },
        }
    }
}

/// Cuerpos para `browser_eval`: primero como expresión (`document.title`) y, si no lo es, como
/// cuerpo de función (con `return`). El valor sale ya en texto (`SERIALIZE_JS`).
///
/// Lo que lanza el script al ejecutarse vuelve como texto marcado con `EVAL_THREW`: así un error
/// de WebKit es siempre de sintaxis (no se ha ejecutado nada) y probar el siguiente cuerpo no
/// repite nada (un clic, un `fetch`).
fn eval_bodies(script: &str) -> Vec<String> {
    let wrap = |inner: &str| {
        format!(
            "{SERIALIZE_JS}\nlet __midtermValue;\ntry {{\n__midtermValue = await (async () => {{\n{inner}\n}})();\n}} catch (e) {{\nreturn '{EVAL_THREW}' + (e instanceof Error ? `${{e.name}}: ${{e.message}}` : __midtermSerialize(e));\n}}\nreturn __midtermSerialize(__midtermValue);"
        )
    };
    let expr = script.trim().trim_end_matches(';');
    vec![wrap(&format!("return (\n{expr}\n);")), wrap(script)]
}

/// Marca el texto de `browser_eval` que es una excepción del script (ver `eval_bodies`).
const EVAL_THREW: &str = "\u{1}";

/// Lo que devuelve `browser_eval`, con pistas para lo que suele confundir.
fn eval_result(script: &str, r: Result<String, String>) -> Outcome {
    let text = r.map_err(|e| match e.contains("SyntaxError") {
        true => format!("{e} (the script is not valid JavaScript)"),
        false => e,
    })?;
    if let Some(e) = text.strip_prefix(EVAL_THREW) {
        return Err(mcp::tail(e, TEXT_MAX));
    }
    let returns = script.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).any(|w| w == "return");
    if text == "undefined" && !returns {
        return Ok(vec![mcp::text("undefined (statements give no value: add `return` to the last one)")]);
    }
    Ok(vec![mcp::text(mcp::tail(&text, TEXT_MAX))])
}

/// Errores de consola desde la última carga de página.
fn errors_since_load(lines: &[ConsoleLine]) -> usize {
    let start = lines.iter().rposition(|l| l.level == "page").map_or(0, |i| i + 1);
    lines[start..].iter().filter(|l| l.level == "error").count()
}

fn console_text(lines: &[ConsoleLine]) -> String {
    if lines.is_empty() {
        return "No console messages.".into();
    }
    let out: Vec<String> = lines
        .iter()
        .map(|l| {
            let ago = secs(l.at.elapsed());
            match l.level.as_str() {
                "page" => format!("── page loaded {ago} ago: {} ──", l.text),
                level => format!("[{level}, {ago} ago] {}", l.text),
            }
        })
        .collect();
    out.join("\n")
}

fn secs(d: Duration) -> String {
    let s = d.as_secs_f32();
    if s < 10.0 {
        format!("{s:.1} s")
    } else {
        format!("{} s", s.round() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eval_tries_an_expression_then_a_body() {
        let b = eval_bodies("document.title;");
        assert_eq!(b.len(), 2);
        assert!(b[0].contains("return (\ndocument.title\n);"));
        assert!(b[1].contains("\ndocument.title;\n"));
    }

    #[test]
    fn eval_results_and_hints() {
        assert_eq!(eval_result("1", Ok("1".into())).unwrap()[0]["text"], "1");
        let thrown = eval_result("x()", Ok(format!("{EVAL_THREW}ReferenceError: x"))).unwrap_err();
        assert_eq!(thrown, "ReferenceError: x");
        assert!(eval_result("a(); b()", Ok("undefined".into())).unwrap()[0]["text"].as_str().unwrap().contains("return"));
        assert_eq!(eval_result("return f()", Ok("undefined".into())).unwrap()[0]["text"], "undefined");
        assert!(eval_result("foo(", Err("SyntaxError: x".into())).unwrap_err().contains("not valid"));
    }

    #[test]
    fn console_errors_count_from_the_last_load() {
        let l = |level: &str| ConsoleLine { at: Instant::now(), level: level.into(), text: String::new() };
        assert_eq!(errors_since_load(&[l("error"), l("page"), l("log"), l("error")]), 1);
        assert_eq!(errors_since_load(&[l("error"), l("warn")]), 1);
        assert!(console_text(&[l("page"), l("warn")]).contains("[warn,"));
    }
}
