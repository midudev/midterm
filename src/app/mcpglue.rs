//! Las herramientas de midterm para los agentes (ver `crate::mcp`), en la App: qué paneles hay,
//! qué muestra un terminal (sus bloques de comandos) y el navegador (cargar, describir, capturar,
//! consola y JavaScript).
//!
//! Llegan como `UserEvent::Mcp` al hilo principal y se contestan por su `Reply`: al momento o,
//! lo que espera a WebKit, desde su bloque de respuesta.

use std::collections::VecDeque;

use serde_json::{json, Value};

use super::*;
use crate::mcp::{self, secs, Call, Client, CommandMark, Log, Outcome, Reply, TerminalView, TEXT_MAX};
use crate::web::{ConsoleLine, NetLine, NetPending, WebView};

/// Lo más de la salida de cada bloque.
const BLOCK_MAX: usize = 20_000;
/// Presupuesto por defecto para lecturas explícitas. Las acciones usan límites menores en mcp.rs.
const READ_DEFAULT: usize = 6_000;
const LOG_DEFAULT: usize = 3_000;
/// Filas que devuelve `read_pane` de un terminal sin bloques.
const SCREEN_LINES: i32 = 200;

fn budget(args: &Value, default: usize) -> usize {
    args["max_chars"].as_u64().map_or(default, |n| n.clamp(1, TEXT_MAX as u64) as usize)
}

/// Mantén la orden y su estado aunque su salida llene por sí sola el presupuesto.
fn command_block(cmd: &str, status: &str, output: &str, max: usize) -> String {
    let head = format!("$ {}\n[{status}]\n", mcp::clip(cmd, max / 3));
    let room = max.saturating_sub(head.chars().count()).clamp(1, BLOCK_MAX);
    let output = if output.is_empty() { "(no output)".to_string() } else { mcp::tail(output, room) };
    head + &output
}

/// Solo repite la cabecera si cambia el estado. Que el proceso termine no obliga al
/// agente a leer la salida entera por segunda vez.
fn command_update(
    previous: Option<CommandMark>,
    mark: CommandMark,
    cmd: &str,
    status: &str,
    output: &str,
    max: usize,
) -> String {
    if let Some(old) = previous {
        if let Some(added) = old.appended(mark, output) {
            if old.same_status(mark) {
                return mcp::tail(added, max.min(BLOCK_MAX));
            }
            if added.is_empty() {
                return format!("$ {}\n[{status}]", mcp::clip(cmd, max / 3));
            }
            return command_block(cmd, status, added, max);
        }
    }
    command_block(cmd, status, output, max)
}

/// Convierte el valor de `browser_eval` en texto: JSON, con los elementos del DOM como su HTML.
const SERIALIZE_JS: &str = r#"const __midtermSerialize = (v) => {
  if (v === undefined) return 'undefined';
  if (typeof v === 'string') return v;
  const seen = new WeakSet();
  try {
    const s = JSON.stringify(v, (k, x) => {
      if (typeof Element !== 'undefined' && x instanceof Element) {
        const html = x.outerHTML;
        return html.length > 2000 ? html.slice(0, 2000) + '…' : html;
      }
      if (typeof Node !== 'undefined' && x instanceof Node) return x.textContent;
      if (typeof NodeList !== 'undefined' && (x instanceof NodeList || x instanceof HTMLCollection)) return Array.from(x);
      if (x instanceof Error) return x.stack ? `${x.name}: ${x.message}\n${x.stack}` : `${x.name}: ${x.message}`;
      if (typeof x === 'function') return `[function ${x.name || 'anonymous'}]`;
      if (typeof x === 'bigint') return String(x);
      if (x instanceof Map) return Object.fromEntries(x);
      if (x instanceof Set) return Array.from(x);
      if (x && typeof x === 'object') { if (seen.has(x)) return '[circular]'; seen.add(x); }
      return x;
    });
    return s === undefined ? String(v) : s;
  } catch (e) { return String(v); }
};"#;

/// WebKit instala el ayudante una vez por documento (ver `web/macos.rs`).
const PAGE_JS: &str = "window.__midtermPage";

impl App {
    pub(super) fn mcp_call(&mut self, call: Call) {
        if call.cancelled() {
            return;
        }
        let Call { client, tool, args, reply, .. } = call;
        // El panel del agente: el de la shell más cercana entre sus antecesores.
        let caller =
            client.chain.iter().find_map(|pid| self.panes.iter().find(|(_, p)| p.pid() == *pid).map(|(id, _)| *id));
        // Al conectarse, aunque las herramientas estén desactivadas: se pueden activar después.
        if tool == "_pane" {
            return reply.send(Ok(vec![json!({ "pane": caller })]));
        }
        if !self.cfg.agent_tools {
            return reply.send(Err("Agent tools are disabled in Midterm settings.".into()));
        }
        let Some(caller) = caller else {
            return reply.send(Err("This agent is not running inside a midterm pane.".into()));
        };
        let r = match tool.as_str() {
            "list_panes" => Ok(vec![mcp::text(self.mcp_list(caller))]),
            "read_pane" => self.mcp_read(&client, &args),
            "browser_navigate" => self.mcp_navigate(caller, &args),
            "_browser_state" => self.mcp_browser_state(&args),
            "browser_snapshot" | "browser_screenshot" | "browser_console" | "browser_network" | "browser_eval"
            | "browser_click" | "browser_fill" | "browser_press" | "browser_scroll" | "_browser_check"
            | "_browser_look" | "_browser_rect" => match self.mcp_browser(caller, &args) {
                Ok(id) => {
                    self.web_drive(id);
                    return self.mcp_page(id, &client, &tool, &args, reply);
                },
                Err(e) => Err(e),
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
        json!({ "you": caller, "panes": list }).to_string()
    }

    fn mcp_read(&self, client: &Client, args: &Value) -> Outcome {
        let max = budget(args, READ_DEFAULT);
        let id = args["pane"].as_u64().ok_or("Missing `pane` (see list_panes).")? as usize;
        let Some(p) = self.panes.get(&id) else {
            return Err(if self.webs.contains_key(&id) {
                format!("Pane {id} is a browser: use browser_snapshot or browser_screenshot.")
            } else {
                format!("There is no terminal pane {id} (see list_panes).")
            });
        };
        let changes = args["changes"] == true;
        let report = |view, text: &str| {
            let content = client.terminal_text((id, view, max), text, changes);
            Ok(vec![mcp::text(content)])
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
                (None, true) => {
                    format!("(full-screen program: its current screen)\n{}", screen(term.screen_lines() as i32))
                },
                (None, false) => screen(SCREEN_LINES),
            };
            drop(s);
            let view =
                if alt { TerminalView::Screen(lines) } else { TerminalView::Lines(lines.unwrap_or(SCREEN_LINES)) };
            return report(view, &text);
        }
        let want = args["blocks"].as_u64().unwrap_or(3).clamp(1, 30) as usize;
        let mut parts = Vec::new();
        let mut left = max;
        let mut previous = None;
        let mut seen = false;
        for span in blocks::recent_spans(term) {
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
            let output = blocks::span_output(term, &span);
            let mark = CommandMark::new(span.id, &cmd, &status, &output);
            if !seen {
                previous = client.remember_command((id, TerminalView::Commands(want), max), mark, changes);
                seen = true;
            }
            let block = command_update(previous, mark, &cmd, &status, &output, left);
            if !block.is_empty() {
                left = left.saturating_sub(block.chars().count() + 2);
                parts.push(block);
            }
            // Los bloques anteriores al último comando visto ya habían terminado.
            if previous.is_some_and(|p| p.id == span.id) || parts.len() >= want || left < 80 {
                break;
            }
        }
        if !seen {
            let text = screen(SCREEN_LINES);
            drop(s);
            return report(TerminalView::Commands(want), &format!("(no commands yet)\n{text}"));
        }
        drop(s);
        parts.reverse();
        Ok(vec![mcp::text(if parts.is_empty() { "No changes.".into() } else { parts.join("\n\n") })])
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
        // Para que `mcp::run` sepa cuándo ha llegado la página nueva (su marca en el registro de red).
        let view = target.and_then(|id| self.webs.get(&id)?.view.as_ref());
        let mark = view.map_or(0, WebView::network_mark);
        let console = view.map_or(0, WebView::console_mark);
        let url = match args["url"].as_str().map(str::trim).filter(|u| !u.is_empty()) {
            Some(u) => {
                let norm = crate::webpane::normalize(u, &current).ok_or_else(|| format!("Not a URL: {u}"))?;
                let allowed = norm.eq_ignore_ascii_case("about:blank")
                    || norm.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://"))
                    || norm.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://"));
                if !allowed {
                    return Err(format!("Unsupported URL scheme: {norm}"));
                }
                Some(norm)
            },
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
                let id = self.web_insert(ti, url);
                self.redraw();
                id
            },
            (None, None) => return Err("There is no browser in your tab to reload: pass a url.".into()),
        };
        // Aunque su pestaña no se vea, que cargue y pinte (`web_drive`).
        self.web_drive(id);
        let view = self.webs.get(&id).and_then(|w| w.view.as_ref()).ok_or("WebKit could not open the browser.")?;
        let inflight = view.inflight();
        Ok(vec![json!({ "pane": id, "network": mark, "console": console, "inflight": inflight })])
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
        let url = v.and_then(|v| v.url()).unwrap_or_else(|| w.url.clone());
        let mut state = json!({
            "busy": busy,
            "created": v.is_some(),
            "shown": v.is_some_and(|v| v.shown()),
            "url": url,
            "title": v.and_then(|v| v.title()),
            "error": v.and_then(|v| v.error()),
        });
        // Tras una acción (`mcp::run`): los errores y peticiones fallidas que han llegado desde
        // sus marcas.
        if let Some(v) = v {
            state["inflight"] = v.inflight().into();
            if let Some(mark) = args["console"].as_u64() {
                let lines = v.console_lines();
                let errors = since(&lines, v.console_mark(), mark).filter(|l| l.level == "error");
                state["errors"] = errors.take(5).map(|l| mcp::clip(&l.text, 300)).collect::<Vec<_>>().into();
            }
            if let Some(mark) = args["network"].as_u64() {
                let lines = v.network_lines();
                let since = since(&lines, v.network_mark(), mark);
                // Páginas nuevas desde la marca: una carga tan rápida que no se ha visto en curso.
                state["pages"] = since.clone().filter(|l| l.page()).count().into();
                let failed = since.filter(|l| l.failed());
                state["failed"] = failed.take(5).map(|l| net_desc(l, &url)).collect::<Vec<_>>().into();
            }
        }
        Ok(vec![state])
    }

    fn mcp_page(&self, id: usize, client: &Client, tool: &str, args: &Value, reply: Reply) {
        let Some(w) = self.webs.get(&id) else { return reply.send(Err(format!("Browser pane {id} was closed."))) };
        // `web_drive` la ha creado: sin vista es que no hay WebKit.
        let Some(v) = w.view.as_ref() else {
            return reply.send(Err(format!("Browser pane {id} could not create its page (WebKit is not available).")));
        };
        match tool {
            "browser_console" => {
                let errors = args["errors_only"].as_bool().unwrap_or(false);
                let log = if errors { Log::Errors } else { Log::Console };
                let text = log_read(client, id, log, args, &v.console_lines(), v.console_mark(), |lines| {
                    console_text(lines, errors)
                });
                if args["clear"] == true {
                    v.clear_console();
                }
                reply.send(Ok(vec![mcp::text(text)]));
            },
            "browser_network" => {
                let page = v.url().unwrap_or_else(|| w.url.clone());
                let failed_only = args["failed_only"].as_bool().unwrap_or(false);
                let log = if failed_only { Log::Failed } else { Log::Network };
                let text = log_read(client, id, log, args, &v.network_lines(), v.network_mark(), |lines| {
                    network_text(lines, v.network_pending().values(), &page, failed_only)
                });
                if args["clear"] == true {
                    v.clear_network();
                }
                reply.send(Ok(vec![mcp::text(text)]));
            },
            "browser_screenshot" => {
                // Se ve o está aparcada (`web_drive`): solo falla con la ventana minimizada o la app
                // oculta.
                if !v.drawable() {
                    return reply.send(Err(format!(
                        "Browser pane {id} cannot be drawn right now: midterm's window is minimized or the app is hidden. Use browser_snapshot meanwhile."
                    )));
                }
                // Solo un trozo (`mcp::run` lo pide a la página con `_browser_rect`) o más pequeña:
                // menos píxeles, menos tokens.
                let rect = args["rect"].as_array().and_then(|r| {
                    let v: Vec<f64> = r.iter().filter_map(Value::as_f64).collect();
                    <[f64; 4]>::try_from(v).ok()
                });
                let scale = args["scale"].as_f64().unwrap_or(1.0);
                v.snapshot_area(rect, scale, move |r| reply.screenshot(r));
            },
            "_browser_rect" => {
                let refs = v.refs();
                let mut a = match target(args) {
                    Some(t) => t,
                    None => return reply.send(Err(NEED_TARGET.into())),
                };
                a["start"] = refs.get().into();
                a["attempt"] = args["attempt"].clone();
                v.look(page_body(&format!("M.rect({a})")), move |r| {
                    let r = page_result(r).and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()));
                    if let Ok(v) = &r {
                        advance_refs(&refs, v["n"].as_u64().unwrap_or(0));
                    }
                    reply.send(r.map(|v| vec![json!({"pane":id,"rect":v["rect"],"what":v["what"]})]));
                });
            },
            "browser_eval" => {
                let script = args["script"].as_str().unwrap_or("");
                if script.trim().is_empty() {
                    return reply.send(Err("Missing `script`.".into()));
                }
                let source = script.to_string();
                let max = budget(args, READ_DEFAULT);
                v.eval(eval_bodies(script, max), move |r| reply.send(eval_result(&source, r, max)));
            },
            "browser_click" | "browser_fill" | "browser_press" | "browser_scroll" => {
                let refs = v.refs();
                let call = match action_call(tool, args, refs.get()) {
                    Ok(c) => c,
                    Err(e) => return reply.send(Err(e)),
                };
                // Para que `mcp::run` vea después qué ha pasado: si carga otra página (la página
                // dice si la ha empezado), y los errores y peticiones que lleguen desde ahora.
                let mut meta = json!({
                    "pane": id,
                    "url": v.url().unwrap_or_default(),
                    "console": v.console_mark(),
                    "network": v.network_mark(),
                    "inflight": v.inflight(),
                });
                v.eval(action_body(&call), move |r| {
                    let r = page_result(r).and_then(|t| action_text(&t, &mut meta, &refs));
                    reply.send(r.map(|t| vec![mcp::text(mcp::tail(&t, TEXT_MAX)), meta]))
                });
            },
            "_browser_check" => wait_check(v, id, args, reply),
            // Para `mcp::run`, tras una acción o una carga: lo que ha cambiado desde la última
            // mirada o, en una página nueva, sus controles.
            "_browser_look" => {
                let refs = v.refs();
                let max = args["max"].as_u64().unwrap_or(mcp::LIST_MAX as u64);
                let o = json!({ "mode": "auto", "client": client.id, "max": max, "start": refs.get() });
                v.look(page_body(&format!("JSON.stringify(M.snapshot({o}))")), move |r| {
                    let r = page_result(r).and_then(|t| snapshot_parse(&t, &refs, max as usize));
                    reply.send(r.map(|s| vec![json!({ "text": s.text, "mode": s.mode })]))
                });
            },
            _ => self.mcp_snapshot(w, v, client.id, args, reply),
        }
    }

    fn mcp_snapshot(&self, w: &crate::webpane::WebPane, v: &WebView, client: u64, args: &Value, reply: Reply) {
        let mut head = format!("URL: {}", mcp::clip(&v.url().unwrap_or_else(|| w.url.clone()), 300));
        if let Some(t) = v.title() {
            head.push_str(&format!("\nTitle: {}", mcp::clip(&t, 120)));
        }
        let status_at = head.len();
        if v.loading() {
            head.push_str("\nStill loading.");
        }
        if let Some(e) = v.error() {
            head.push_str(&format!("\nLoad error: {e}"));
        }
        let errors = errors_since_load(v.console_lines().iter());
        if errors > 0 {
            head.push_str(&format!("\nConsole errors: {errors}"));
        }
        let failed = failed_since_load(v.network_lines().iter());
        if failed > 0 {
            head.push_str(&format!("\nFailed requests: {failed}"));
        }
        let mut o = target(args).unwrap_or_else(|| json!({}));
        let max = budget(args, READ_DEFAULT);
        o["max"] = max.into();
        o["offset"] = args["offset"].as_u64().unwrap_or(0).into();
        o["client"] = client.into();
        if args["html"].as_bool().unwrap_or(false) {
            return v.look(page_body(&format!("M.html({o})")), move |r| {
                reply.send(page_result(r).map(|t| vec![mcp::text(format!("{head}\n\n{}", page_clip(&t, max)))]))
            });
        }
        let refs = v.refs();
        o["mode"] = snapshot_mode(args).into();
        if let Some(filter) = args["filter"].as_str() {
            o["filter"] = filter.into();
        }
        o["start"] = refs.get().into();
        v.look(page_body(&format!("JSON.stringify(M.snapshot({o}))")), move |r| {
            let r = page_result(r).and_then(|t| snapshot_parse(&t, &refs, max));
            reply.send(r.map(|s| vec![mcp::text(s.report(&head, status_at))]))
        });
    }
}

// ───────────────────────── Acciones en la página ─────────────────────────

/// El cuerpo que llama a `call` de `PAGE_JS` (`M.click({…})`) y devuelve su texto; lo que lance
/// vuelve marcado con `EVAL_THREW`.
fn page_body(call: &str) -> Vec<String> {
    vec![format!(
        "const M = {PAGE_JS};\ntry {{\nreturn String(await {call});\n}} catch (e) {{\nreturn '{EVAL_THREW}' + (e && e.message ? e.message : String(e));\n}}"
    )]
}

/// Como `page_body`, para una acción que puede cargar otra página: devuelve `{text, nav}` en JSON
/// (`M.watch`).
fn action_body(call: &str) -> Vec<String> {
    vec![format!(
        "const M = {PAGE_JS};\nconst seen = M.watch();\ntry {{\nconst text = String(await {call});\nconst n = window.__midtermRefs ? window.__midtermRefs.n : 0;\nreturn JSON.stringify({{ text, n, ...seen() }});\n}} catch (e) {{\nseen();\nreturn '{EVAL_THREW}' + (e && e.message ? e.message : String(e));\n}}"
    )]
}

/// Lo más que avanza el contador de referencias con una respuesta (un esquema da una por control).
const REFS_STEP: u64 = 1_000_000;

/// La siguiente referencia libre, según la página. El número lo pone ella, y el contador sigue en
/// las siguientes: cerca de 2^53 JavaScript ya no distingue un número del siguiente, y en otro
/// sitio la referencia de un botón señalaría a otro. Nunca baja.
fn advance_refs(refs: &std::cell::Cell<u64>, n: u64) {
    refs.set(n.clamp(refs.get(), refs.get().saturating_add(REFS_STEP)));
}

/// El texto de `action_body`; apunta en `meta` si ha empezado a cargar otra página (`nav`: null
/// si la página no lo sabe) y guarda la siguiente referencia libre (la acción puede dar una).
fn action_text(json: &str, meta: &mut Value, refs: &std::cell::Cell<u64>) -> Result<String, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("Bad answer from the page: {e}"))?;
    meta["nav"] = v["nav"].clone();
    if let Some(n) = v["n"].as_u64() {
        advance_refs(refs, n);
    }
    Ok(v["text"].as_str().unwrap_or("").to_string())
}

/// Lo que se enseña de un error de la página, que lo escribe ella.
const ERROR_MAX: usize = 1_000;

/// El texto de una llamada de `page_body`, o lo que ha lanzado.
fn page_result(r: Result<String, String>) -> Result<String, String> {
    let t = r.map_err(|e| mcp::clip(&e, ERROR_MAX))?;
    match t.strip_prefix(EVAL_THREW) {
        Some(e) => Err(mcp::clip(e, ERROR_MAX)),
        None => Ok(t),
    }
}

/// Lo que devuelve la página ya viene recortado a `max` caracteres, con una nota de lo que falta.
/// Pero lo recorta código que se ejecuta en ella, y puede cambiarlo: aquí se le pone el tope.
fn page_clip(t: &str, max: usize) -> String {
    mcp::clip(t, max + 1_000)
}

/// Lo que devuelve `M.snapshot`. Cada conexión recuerda la URL y el título de su última vista.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    text: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    same_page: bool,
    n: u64,
}

impl Snapshot {
    fn report(self, head: &str, status_at: usize) -> String {
        // Los avisos de carga, consola y red siguen siendo relevantes aunque la URL no cambie.
        let diff = self.mode == "diff";
        let head = if diff && self.same_page { head[status_at..].trim_start() } else { head };
        let text = if self.text.is_empty() && diff { "No changes.".into() } else { self.text };
        if head.is_empty() {
            text
        } else {
            format!("{head}\n\n{text}")
        }
    }
}

fn snapshot_parse(json: &str, refs: &std::cell::Cell<u64>, max: usize) -> Result<Snapshot, String> {
    let mut s: Snapshot = serde_json::from_str(json).map_err(|e| format!("Bad outline from the page: {e}"))?;
    s.text = page_clip(&s.text, max);
    advance_refs(refs, s.n);
    Ok(s)
}

/// Qué esquema pide `browser_snapshot`: lo cambiado (`changes`), los controles (`interactive`) o
/// todo.
fn snapshot_mode(args: &Value) -> &'static str {
    if args["changes"].as_bool() == Some(true) {
        "diff"
    } else if args["interactive"].as_bool() == Some(true) {
        "interactive"
    } else {
        "full"
    }
}

/// `@e12`, `e12` o `ref=e12` → `e12`.
fn ref_id(s: &str) -> Option<&str> {
    let t = s.trim();
    let t = t.strip_prefix("[ref=").and_then(|t| t.strip_suffix(']')).or_else(|| t.strip_prefix("ref=")).unwrap_or(t);
    let t = t.strip_prefix('@').unwrap_or(t);
    let n = t.strip_prefix('e')?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then_some(t)
}

/// El elemento de una herramienta, para `PAGE_JS`: `{"ref": "e3"}`, `{"selector": "…"}` o
/// `{"text": "…"}` (por su nombre visible), en ese orden. Se perdona una referencia en `selector`
/// (`@e3`) y un selector en `ref`.
fn target(args: &Value) -> Option<Value> {
    let get = |k: &str| args[k].as_str().map(str::trim).filter(|s| !s.is_empty());
    if let Some(r) = get("ref") {
        return Some(match ref_id(r) {
            Some(id) => json!({ "ref": id }),
            None => json!({ "selector": r }),
        });
    }
    let Some(s) = get("selector") else { return get("text").map(|t| json!({ "text": t })) };
    Some(match s.starts_with('@').then(|| ref_id(s)).flatten() {
        Some(id) => json!({ "ref": id }),
        None => json!({ "selector": s }),
    })
}

const NEED_TARGET: &str =
    "Pass `ref` (an @eN ref from browser_snapshot), `text` (the element's visible label) or a CSS `selector`.";

/// La llamada a `PAGE_JS` de una acción. `start`: la primera referencia libre, por si la acción da
/// una nueva (a un elemento buscado por texto o selector).
fn action_call(tool: &str, args: &Value, start: u64) -> Result<String, String> {
    let t = target(args);
    let mut a = t.clone().unwrap_or_else(|| json!({}));
    a["start"] = start.into();
    if args["_batch"] == true {
        a["batch"] = true.into();
    }
    if let Some(n) = args["attempt"].as_u64() {
        a["attempt"] = n.into();
    }
    let f = match tool {
        "browser_click" => {
            t.ok_or(NEED_TARGET)?;
            a["double"] = args["double"].as_bool().unwrap_or(false).into();
            "click"
        },
        "browser_fill" => {
            t.ok_or(NEED_TARGET)?;
            // Por texto, solo campos (el de la etiqueta «Email», no un botón que lo diga).
            a["field"] = true.into();
            a["value"] = match &args["value"] {
                v @ (Value::String(_) | Value::Array(_)) => v.clone(),
                Value::Bool(b) => b.to_string().into(),
                Value::Number(n) => n.to_string().into(),
                _ => return Err("Missing `value` (text; true or false for checkboxes, radios and switches).".into()),
            };
            a["clear"] = args["clear"].as_bool().unwrap_or(true).into();
            a["submit"] = args["submit"].as_bool().unwrap_or(false).into();
            "fill"
        },
        "browser_press" => {
            a["key"] = parse_key(args["key"].as_str().unwrap_or(""))?;
            "press"
        },
        _ => {
            let dir = args["direction"].as_str().map(|d| d.trim().to_ascii_lowercase()).filter(|d| !d.is_empty());
            if let Some(d) = &dir {
                if !["up", "down", "top", "bottom"].contains(&d.as_str()) {
                    return Err(format!("`direction` must be up, down, top or bottom, not `{d}`."));
                }
            }
            let y = args["y"].as_f64();
            if t.is_none() && dir.is_none() && y.is_none() {
                return Err(
                    "Pass `direction` (up, down, top or bottom), `y`, or a `ref`/`selector` to scroll into view."
                        .into(),
                );
            }
            a["direction"] = dir.into();
            a["y"] = y.into();
            a["amount"] = args["amount"].as_f64().into();
            "scroll"
        },
    };
    Ok(format!("M.{f}({a})"))
}

/// Una tecla de `browser_press` (`Enter`, `Shift+Tab`, `Meta+a`…) como la quiere `PAGE_JS`.
fn parse_key(spec: &str) -> Result<Value, String> {
    let spec = if spec.trim().is_empty() && !spec.is_empty() { "Space" } else { spec.trim() };
    if spec.is_empty() {
        return Err("Missing `key` (for example Enter, Escape, Tab, ArrowDown or Control+a).".into());
    }
    let (mods, name) = match spec.strip_suffix("++") {
        Some(m) => (m, "+"),
        None if spec == "+" => ("", "+"),
        None => spec.rsplit_once('+').unwrap_or(("", spec)),
    };
    let name = if name.trim().is_empty() { " " } else { name.trim() };
    let (mut shift, mut ctrl, mut alt, mut meta) = (false, false, false, false);
    for m in mods.split('+').map(str::trim).filter(|m| !m.is_empty()) {
        match m.to_ascii_lowercase().as_str() {
            "shift" => shift = true,
            "control" | "ctrl" | "ctl" => ctrl = true,
            "alt" | "option" | "opt" => alt = true,
            "meta" | "cmd" | "command" | "super" | "win" => meta = true,
            _ => return Err(format!("Unknown modifier `{m}` in `{spec}`: use Shift, Control, Alt or Meta.")),
        }
    }
    let (key, code, key_code) = key_names(name, shift).ok_or_else(|| {
        format!("Unknown key `{name}`: use one character or a key name such as Enter, Escape, Tab, Backspace, Delete, Space, ArrowUp, Home, PageDown or F5.")
    })?;
    let mut label: Vec<&str> = Vec::new();
    for (on, m) in [(ctrl, "Control"), (alt, "Alt"), (shift, "Shift"), (meta, "Meta")] {
        if on {
            label.push(m);
        }
    }
    label.push(if key == " " { "Space" } else { &key });
    let label = label.join("+");
    Ok(
        json!({ "key": key, "code": code, "keyCode": key_code, "shift": shift, "ctrl": ctrl, "alt": alt, "meta": meta, "label": label }),
    )
}

/// `key`, `code` y `keyCode` de una tecla por su nombre o su carácter (teclado de EE. UU.).
fn key_names(name: &str, shift: bool) -> Option<(String, String, u32)> {
    const NAMED: &[(&[&str], &str, &str, u32)] = &[
        (&["enter", "return"], "Enter", "Enter", 13),
        (&["tab"], "Tab", "Tab", 9),
        (&["escape", "esc"], "Escape", "Escape", 27),
        (&["backspace"], "Backspace", "Backspace", 8),
        (&["delete", "del"], "Delete", "Delete", 46),
        (&["space", "spacebar", " "], " ", "Space", 32),
        (&["arrowup", "up"], "ArrowUp", "ArrowUp", 38),
        (&["arrowdown", "down"], "ArrowDown", "ArrowDown", 40),
        (&["arrowleft", "left"], "ArrowLeft", "ArrowLeft", 37),
        (&["arrowright", "right"], "ArrowRight", "ArrowRight", 39),
        (&["home"], "Home", "Home", 36),
        (&["end"], "End", "End", 35),
        (&["pageup"], "PageUp", "PageUp", 33),
        (&["pagedown"], "PageDown", "PageDown", 34),
        (&["insert"], "Insert", "Insert", 45),
    ];
    let lower = name.to_ascii_lowercase();
    if let Some((_, key, code, kc)) = NAMED.iter().find(|(names, ..)| names.contains(&lower.as_str())) {
        return Some((key.to_string(), code.to_string(), *kc));
    }
    if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
        return Some((format!("F{n}"), format!("F{n}"), 111 + n));
    }
    let mut chars = name.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    if c.is_ascii_alphabetic() {
        let up = c.to_ascii_uppercase();
        let key = if shift { up } else { c };
        return Some((key.to_string(), format!("Key{up}"), up as u32));
    }
    if c.is_ascii_digit() {
        return Some((c.to_string(), format!("Digit{c}"), c as u32));
    }
    let (code, kc) = match c {
        '-' => ("Minus", 189),
        '=' => ("Equal", 187),
        ',' => ("Comma", 188),
        '.' => ("Period", 190),
        '/' => ("Slash", 191),
        ';' => ("Semicolon", 186),
        '\'' => ("Quote", 222),
        '[' => ("BracketLeft", 219),
        ']' => ("BracketRight", 221),
        '\\' => ("Backslash", 220),
        '`' => ("Backquote", 192),
        _ => ("", 0),
    };
    Some((c.to_string(), code.to_string(), kc))
}

/// Una comprobación de `browser_wait` (las repite `mcp::run`): `{pane, ok, info}`. La dirección y
/// si carga los sabe WebKit; el resto, la página (`M.check`). Si la página está cambiando (el
/// JavaScript no llega), no se cumple aún; un selector inválido es un error.
fn wait_check(v: &WebView, id: usize, args: &Value, reply: Reply) {
    let mut native: Vec<(bool, String)> = Vec::new();
    let gone = args["gone"] == true;
    if let Some(want) = args["url"].as_str().map(str::trim).filter(|u| !u.is_empty()) {
        let now = v.url().unwrap_or_default();
        native.push(url_check(&now, want, gone));
    }
    let idle = args["network_idle"].as_bool().unwrap_or(false);
    if idle && v.loading() {
        native.push((false, "the page is loading".into()));
    }
    let mut js = target(args).unwrap_or_else(|| json!({}));
    if let Some(t) = args["text"].as_str().filter(|t| !t.trim().is_empty()) {
        js["text"] = t.into();
    }
    if idle {
        js["network_idle"] = true.into();
    }
    let answer = move |mut parts: Vec<(bool, String)>, page: Option<(bool, String)>| {
        parts.extend(page);
        let ok = parts.iter().all(|(ok, _)| *ok);
        let info: Vec<String> = parts.into_iter().map(|(_, i)| i).collect();
        vec![json!({ "pane": id, "ok": ok, "info": info.join("; ") })]
    };
    if js.as_object().is_none_or(|o| o.is_empty()) {
        return reply.send(Ok(answer(native, None)));
    }
    js["gone"] = gone.into();
    v.look(page_body(&format!("M.check({js})")), move |r| {
        let page = match r {
            Ok(t) => match t.strip_prefix(EVAL_THREW) {
                Some(e) => return reply.send(Err(e.to_string())),
                None => serde_json::from_str::<Value>(&t).ok(),
            },
            Err(_) => None,
        };
        let page = match page {
            Some(p) => (p["ok"].as_bool().unwrap_or(false), p["info"].as_str().unwrap_or("").to_string()),
            None => (false, "the page is changing (loading or navigating)".into()),
        };
        reply.send(Ok(answer(native, Some(page))));
    });
}

fn url_check(now: &str, want: &str, gone: bool) -> (bool, String) {
    let has = now.contains(want);
    let condition = if has { "contains" } else { "lacks" };
    (has != gone, format!("URL {} {condition} {:?}", mcp::clip(now, 300), mcp::clip(want, 100)))
}

/// Cuerpos para `browser_eval`: primero como expresión (`document.title`) y, si no lo es, como
/// cuerpo de función (con `return`). El valor sale ya en texto (`SERIALIZE_JS`).
///
/// Lo que lanza el script al ejecutarse vuelve como texto marcado con `EVAL_THREW`: así un error
/// de WebKit es siempre de sintaxis (no se ha ejecutado nada) y probar el siguiente cuerpo no
/// repite nada (un clic, un `fetch`).
fn eval_bodies(script: &str, max: usize) -> Vec<String> {
    // Recortar antes de cruzar el proceso de WebKit. Dos unidades UTF-16 por carácter como
    // máximo y uno extra para que eval_result pueda detectar e indicar el recorte exacto.
    let units = 2 * (max + 1);
    let wrap = |inner: &str| {
        format!(
            r#"{SERIALIZE_JS}
let __midtermValue;
try {{
  __midtermValue = await (async () => {{
{inner}
  }})();
}} catch (e) {{
  const msg = e instanceof Error ? `${{e.name}}: ${{e.message}}` : __midtermSerialize(e);
  return '{EVAL_THREW}' + msg.slice(0, {units}).toWellFormed();
}}
return __midtermSerialize(__midtermValue).slice(0, {units}).toWellFormed();"#
        )
    };
    let expr = script.trim().trim_end_matches(';');
    vec![wrap(&format!("return (\n{expr}\n);")), wrap(script)]
}

/// Marca el texto de `browser_eval` que es una excepción del script (ver `eval_bodies`).
const EVAL_THREW: &str = "\u{1}";

/// Lo que devuelve `browser_eval`, con pistas para lo que suele confundir.
fn eval_result(script: &str, r: Result<String, String>, max: usize) -> Outcome {
    let text = r.map_err(|e| match (mcp::clip(&e, max), e.contains("SyntaxError")) {
        (e, true) => format!("{e} (the script is not valid JavaScript)"),
        (e, false) => e,
    })?;
    if let Some(e) = text.strip_prefix(EVAL_THREW) {
        return Err(mcp::clip(e, max));
    }
    let returns = script.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).any(|w| w == "return");
    if text == "undefined" && !returns {
        return Ok(vec![mcp::text("undefined (statements give no value: add `return` to the last one)")]);
    }
    let mut result = mcp::clip(&text, max);
    if result != text {
        result.push_str(" [truncated: narrow script or raise max_chars]");
    }
    Ok(vec![mcp::text(result)])
}

/// Entradas conservadas desde la marca, sin copiar sus cadenas en cada sondeo.
fn since<T>(q: &VecDeque<T>, total: u64, mark: u64) -> std::collections::vec_deque::Iter<'_, T> {
    let start = q.len().saturating_sub(total.saturating_sub(mark) as usize);
    q.range(start..)
}

fn log_read<T>(
    client: &Client,
    pane: usize,
    log: Log,
    args: &Value,
    lines: &VecDeque<T>,
    total: u64,
    render: impl FnOnce(std::collections::vec_deque::Iter<'_, T>) -> String,
) -> String {
    let last = client.previous_read(pane, log, total).filter(|_| args["changes"] == true);
    let missed = last.map_or(0, |m| (total - m).saturating_sub(lines.len() as u64));
    let text = render(since(lines, total, last.unwrap_or(0)));
    let report = if text.is_empty() {
        match (last, log) {
            (Some(_), _) => "No changes.",
            (_, Log::Console) => "No console messages.",
            (_, Log::Errors) => "No console errors.",
            (_, Log::Network) => "No fetch or XMLHttpRequest requests yet.",
            (_, Log::Failed) => "No failed requests.",
        }
        .into()
    } else {
        mcp::tail(&text, budget(args, LOG_DEFAULT))
    };
    if missed > 0 {
        format!("[{missed} earlier entries unavailable]\n{report}")
    } else {
        report
    }
}

/// Errores de consola desde la última carga de página.
fn errors_since_load<'a>(lines: impl DoubleEndedIterator<Item = &'a ConsoleLine>) -> usize {
    lines.rev().take_while(|l| l.level != "page").filter(|l| l.level == "error").count()
}

/// Peticiones fallidas desde la última carga de página.
fn failed_since_load<'a>(lines: impl DoubleEndedIterator<Item = &'a NetLine>) -> usize {
    lines.rev().take_while(|l| !l.page()).filter(|l| l.failed()).count()
}

/// `url` sin el origen de `page` (la dirección de la página) si es del mismo sitio.
fn short_url(url: &str, page: &str) -> String {
    let origin = |u: &str| {
        let (scheme, rest) = u.split_once("://")?;
        let host = rest.split(['/', '?', '#']).next()?;
        Some(format!("{scheme}://{host}"))
    };
    let shown = match origin(page) {
        Some(o) if url.strip_prefix(&o).is_some_and(|p| p.is_empty() || p.starts_with(['/', '?', '#'])) => {
            let p = &url[o.len()..];
            if p.is_empty() {
                "/"
            } else {
                p
            }
        },
        _ => url,
    };
    mcp::clip(shown, 200)
}

/// Una petición en una línea: `POST /api/save → 500 (120 ms)`.
fn net_desc(l: &NetLine, page: &str) -> String {
    net_run(&[l], page)
}

/// Un sondeo repetido conserva la cantidad, el estado y el intervalo de latencias.
fn net_run(group: &[&NetLine], page: &str) -> String {
    let l = group[0];
    let outcome = match (l.status, l.error.as_str()) {
        (_, e) if !e.is_empty() => format!("failed: {}", mcp::clip(e, 200)),
        (0, _) => "opaque response (no-cors)".into(),
        (s, _) => s.to_string(),
    };
    let xhr = if l.kind == "xhr" { ", xhr" } else { "" };
    let repeats = if group.len() > 1 { format!(" ×{}", group.len()) } else { String::new() };
    let (min, max) = group.iter().fold((l.ms, l.ms), |(min, max), r| (min.min(r.ms), max.max(r.ms)));
    let time = if min == max { min.to_string() } else { format!("{min}–{max}") };
    format!("{} {} → {outcome}{repeats} ({time} ms{xhr})", l.method, short_url(&l.url, page))
}

fn network_text<'a, 'b>(
    done: impl IntoIterator<Item = &'a NetLine>,
    pending: impl ExactSizeIterator<Item = &'b NetPending>,
    page: &str,
    failed_only: bool,
) -> String {
    let mut out = Vec::new();
    // Con `failed_only`, la marca de una página solo si le sigue algo.
    let mut mark = None;
    let done: Vec<_> = done.into_iter().collect();
    for group in done.chunk_by(|a, b| {
        !a.page()
            && a.kind == b.kind
            && a.status == b.status
            && a.method == b.method
            && a.url == b.url
            && a.error == b.error
    }) {
        let l = group[group.len() - 1];
        let ago = secs(l.at.elapsed());
        if l.page() {
            let line = format!("Page -{ago} {}", mcp::clip(&l.url, 200));
            if failed_only {
                mark = Some(line);
            } else {
                out.push(line);
            }
            continue;
        }
        if failed_only && !l.failed() {
            continue;
        }
        out.extend(mark.take());
        out.push(format!("-{ago} {}", net_run(group, page)));
    }
    if !failed_only && pending.len() > 0 {
        out.push(format!("In flight ({}):", pending.len()));
        for p in pending.take(20) {
            out.push(format!("  {} {} (for {})", p.method, short_url(&p.url, page), secs(p.since.elapsed())));
        }
    }
    out.join("\n")
}

fn console_text<'a>(lines: impl IntoIterator<Item = &'a ConsoleLine>, errors_only: bool) -> String {
    let mut out = Vec::new();
    let mut page = None;
    let lines: Vec<_> = lines.into_iter().collect();
    for group in lines.chunk_by(|a, b| a.level != "page" && a.level == b.level && a.text == b.text) {
        let l = &group[group.len() - 1];
        let ago = secs(l.at.elapsed());
        if l.level == "page" {
            let mark = format!("Page -{ago} {}", mcp::clip(&l.text, 200));
            if errors_only {
                page = Some(mark);
            } else {
                out.push(mark);
            }
        } else if !errors_only || l.level == "error" {
            out.extend(page.take());
            let repeats = if group.len() > 1 { format!(" ×{}", group.len()) } else { String::new() };
            out.push(format!("[{}{} -{ago}] {}", l.level, repeats, l.text));
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budgets_keep_the_command_and_the_latest_output() {
        assert_eq!(budget(&json!({}), READ_DEFAULT), READ_DEFAULT);
        assert_eq!(budget(&json!({"max_chars":0}), LOG_DEFAULT), 1);
        assert_eq!(budget(&json!({"max_chars":100_000}), READ_DEFAULT), TEXT_MAX);
        let output = "ejemplo\n".repeat(500) + "falló 😿";
        let part = command_block("bun test", "exit 1", &output, 100);
        assert!(part.starts_with("$ bun test\n[exit 1]"));
        assert!(part.contains("omitted") && part.ends_with("falló 😿"));
        let value = eval_result("data", Ok("hola😺mundo".into()), 5).unwrap();
        assert!(value[0]["text"].as_str().unwrap().starts_with("hola😺… [truncated"));
    }

    #[test]
    fn terminal_deltas_ignore_truncation_but_keep_repeated_errors_and_exit() {
        let client = Client::new(1, vec![]);
        let key = (3, TerminalView::Commands(3), 100);
        let read = |id, status, output: &str| {
            let mark = CommandMark::new(id, "bun dev", status, output);
            let last = client.remember_command(key, mark, true);
            command_update(last, mark, "bun dev", status, output, key.2)
        };
        let mut output = "GET /home 200\n".repeat(800) + "OK";
        assert!(read(1, "running for 1.0 s", &output).contains("omitted"));
        for _ in 0..3 {
            output.push_str("\nGET /pedidos 500");
            assert_eq!(read(1, "running for 12 s", &output), "GET /pedidos 500");
        }
        assert_eq!(read(1, "running for 15 s", &output), "");
        assert_eq!(read(1, "exit 1 · 20 s", &output), "$ bun dev\n[exit 1 · 20 s]");
        assert!(read(2, "running for 1.0 s", &output).contains("omitted"));
        assert!(read(2, "running for 1.0 s", "redibujado").ends_with("\nredibujado"));
        assert_eq!(read(2, "exit 0", "redibujado\n¡Listo!"), "$ bun dev\n[exit 0]\n¡Listo!");
    }

    #[test]
    fn polls_and_actions_do_not_resend_the_entire_page_helper() {
        let check = &page_body("M.check({})")[0];
        let click = &action_body("M.click({})")[0];
        for body in [check, click] {
            assert!(body.contains("__midtermPage"));
            assert!(body.len() < 512);
        }
    }

    #[test]
    fn eval_tries_an_expression_then_a_body() {
        let b = eval_bodies("document.title;", READ_DEFAULT);
        assert_eq!(b.len(), 2);
        assert!(b[0].contains("return (\ndocument.title\n);"));
        assert!(b[1].contains("\ndocument.title;\n"));
    }

    #[test]
    fn eval_results_and_hints() {
        let eval_result = |s: &str, r| super::eval_result(s, r, READ_DEFAULT);
        assert_eq!(eval_result("1", Ok("1".into())).unwrap()[0]["text"], "1");
        let thrown = eval_result("x()", Ok(format!("{EVAL_THREW}ReferenceError: x"))).unwrap_err();
        assert_eq!(thrown, "ReferenceError: x");
        assert!(eval_result("a(); b()", Ok("undefined".into())).unwrap()[0]["text"]
            .as_str()
            .unwrap()
            .contains("return"));
        assert_eq!(eval_result("return f()", Ok("undefined".into())).unwrap()[0]["text"], "undefined");
        assert!(eval_result("foo(", Err("SyntaxError: x".into())).unwrap_err().contains("not valid"));
    }

    #[test]
    fn refs_and_selectors() {
        assert_eq!(ref_id("@e12"), Some("e12"));
        assert_eq!(ref_id(" e3 "), Some("e3"));
        assert_eq!(ref_id("ref=e7"), Some("e7"));
        assert_eq!(ref_id("[ref=e7]"), Some("e7"));
        assert_eq!(ref_id("@e"), None);
        assert_eq!(ref_id("e1x"), None);
        assert_eq!(ref_id("#login"), None);

        assert_eq!(target(&json!({ "ref": "@e4" })), Some(json!({ "ref": "e4" })));
        assert_eq!(target(&json!({ "selector": "#go" })), Some(json!({ "selector": "#go" })));
        // Se perdona el campo equivocado; `ref` gana si vienen los dos.
        assert_eq!(target(&json!({ "selector": "@e9" })), Some(json!({ "ref": "e9" })));
        assert_eq!(target(&json!({ "ref": "button.primary" })), Some(json!({ "selector": "button.primary" })));
        assert_eq!(target(&json!({ "ref": "e1", "selector": "#x" })), Some(json!({ "ref": "e1" })));
        // Un elemento llamado `e5` no es una referencia sin su `@`.
        assert_eq!(target(&json!({ "selector": "e5" })), Some(json!({ "selector": "e5" })));
        assert_eq!(target(&json!({ "selector": " " })), None);
        assert_eq!(target(&json!({ "text": " Sign in " })), Some(json!({ "text": "Sign in" })));
        assert_eq!(target(&json!({ "text": "x", "selector": "#a" })), Some(json!({ "selector": "#a" })));
        assert_eq!(target(&json!({})), None);
    }

    #[test]
    fn action_calls() {
        let call = action_call("browser_click", &json!({ "ref": "@e2", "double": true }), 7).unwrap();
        assert_eq!(call, r#"M.click({"double":true,"ref":"e2","start":7})"#);
        // El número de intento llega a la página (el primero marca desde cuándo esperar).
        assert!(action_call("browser_click", &json!({ "ref": "e2", "attempt": 3 }), 0)
            .unwrap()
            .contains(r#""attempt":3"#));
        assert!(action_call("browser_click", &json!({}), 0).unwrap_err().contains("text"));
        let call = action_call("browser_click", &json!({ "text": "Sign in" }), 0).unwrap();
        assert!(call.contains(r#""text":"Sign in""#));

        let call = action_call("browser_fill", &json!({ "selector": "#q", "value": "hola" }), 0).unwrap();
        assert!(call.starts_with("M.fill(") && call.contains(r#""value":"hola""#) && call.contains(r#""clear":true"#));
        // Por texto, solo campos.
        assert!(action_call("browser_fill", &json!({ "text": "Email", "value": "a" }), 0)
            .unwrap()
            .contains(r#""field":true"#));
        let call = action_call("browser_fill", &json!({ "ref": "e1", "value": true, "submit": true }), 0).unwrap();
        assert!(call.contains(r#""value":"true""#) && call.contains(r#""submit":true"#));
        let call = action_call("browser_fill", &json!({ "ref": "e1", "value": 42, "clear": false }), 0).unwrap();
        assert!(call.contains(r#""value":"42""#) && call.contains(r#""clear":false"#));
        assert!(action_call("browser_fill", &json!({ "ref": "e1" }), 0).unwrap_err().contains("value"));

        let call = action_call("browser_press", &json!({ "key": "Shift+Tab" }), 0).unwrap();
        assert!(call.starts_with("M.press(") && call.contains(r#""label":"Shift+Tab""#));
        assert!(action_call("browser_press", &json!({ "key": "Hyper+x" }), 0).is_err());

        let call = action_call("browser_scroll", &json!({ "direction": "Down", "amount": 300 }), 0).unwrap();
        assert!(call.contains(r#""direction":"down""#) && call.contains(r#""amount":300.0"#));
        assert!(action_call("browser_scroll", &json!({ "ref": "e5" }), 0).is_ok());
        assert!(action_call("browser_scroll", &json!({ "y": 0 }), 0).is_ok());
        assert!(action_call("browser_scroll", &json!({}), 0).is_err());
        assert!(action_call("browser_scroll", &json!({ "direction": "sideways" }), 0)
            .unwrap_err()
            .contains("direction"));
    }

    #[test]
    fn keys() {
        let k = |s: &str| parse_key(s).unwrap();
        let enter = k("Enter");
        assert_eq!(
            (enter["key"].as_str(), enter["code"].as_str(), enter["keyCode"].as_u64()),
            (Some("Enter"), Some("Enter"), Some(13))
        );
        assert_eq!(k("return")["key"], "Enter");
        assert_eq!(k("esc")["key"], "Escape");
        let tab = k("shift+tab");
        assert_eq!(
            (tab["key"].as_str(), tab["shift"].as_bool(), tab["label"].as_str()),
            (Some("Tab"), Some(true), Some("Shift+Tab"))
        );
        let all = k("Cmd+Shift+a");
        assert_eq!(
            (all["key"].as_str(), all["code"].as_str(), all["meta"].as_bool()),
            (Some("A"), Some("KeyA"), Some(true))
        );
        assert_eq!(all["label"], "Shift+Meta+A");
        assert_eq!(k("Control + a")["ctrl"], true);
        assert_eq!((k("a")["key"].as_str(), k("a")["keyCode"].as_u64()), (Some("a"), Some(65)));
        assert_eq!(k("7")["code"], "Digit7");
        assert_eq!(k("Space")["key"], " ");
        assert_eq!(k(" ")["code"], "Space");
        assert_eq!(k("Space")["label"], "Space");
        assert_eq!(k("+")["key"], "+");
        let plus = k("Control++");
        assert_eq!((plus["key"].as_str(), plus["ctrl"].as_bool()), (Some("+"), Some(true)));
        assert_eq!(k("F5")["keyCode"], 116);
        assert_eq!(k("ArrowDown")["keyCode"], 40);
        assert_eq!(k("down")["key"], "ArrowDown");
        assert_eq!(k("ñ")["key"], "ñ");
        assert!(parse_key("").is_err());
        assert!(parse_key("Foo").unwrap_err().contains("Unknown key"));
        assert!(parse_key("Super+Hyper+x").unwrap_err().contains("modifier"));
    }

    #[test]
    fn page_calls_and_results() {
        let body = &page_body("M.click({})")[0];
        assert!(body.starts_with("const M = ") && body.contains("await M.click({})") && body.contains(EVAL_THREW));
        assert_eq!(page_result(Ok("Clicked.".into())), Ok("Clicked.".into()));
        assert_eq!(page_result(Ok(format!("{EVAL_THREW}@e3 is stale"))), Err("@e3 is stale".into()));
        assert_eq!(page_result(Err("WebKit".into())), Err("WebKit".into()));

        let refs = std::cell::Cell::new(10);
        let parsed = snapshot_parse(r#"{"text":"@e11 button \"Go\"","n":11,"mode":"diff"}"#, &refs, 1_000).unwrap();
        assert_eq!(parsed.text, "@e11 button \"Go\"");
        assert_eq!(parsed.mode, "diff");
        assert_eq!(refs.get(), 11);
        // La cuenta no baja (otro esquema de una página nueva, que empezó en la nuestra).
        snapshot_parse(r#"{"text":"","n":3}"#, &refs, 1_000).unwrap();
        assert_eq!(refs.get(), 11);
        assert!(snapshot_parse("not json", &refs, 1_000).is_err());
        // El recorte de la página no es de fiar.
        let long = format!(r#"{{"text":"{}","n":3}}"#, "ñ".repeat(5_000));
        assert_eq!(snapshot_parse(&long, &refs, 1_000).unwrap().text.chars().count(), 2_001);
        // Una página no puede llevarlo a donde JavaScript deja de contar de uno en uno.
        let poisoned = std::cell::Cell::new(10);
        for _ in 0..1000 {
            snapshot_parse(r#"{"text":"","n":9007199254740991}"#, &poisoned, 1_000).unwrap();
        }
        assert!(poisoned.get() < (1 << 53) / 1_000_000, "{}", poisoned.get());
        let mut meta = json!({ "pane": 1 });
        assert_eq!(action_text(r#"{"text":"Clicked.","nav":true,"n":14}"#, &mut meta, &refs).unwrap(), "Clicked.");
        assert_eq!((meta["nav"].as_bool(), refs.get()), (Some(true), 14));
        action_text(r#"{"text":"","n":18446744073709551615}"#, &mut meta, &poisoned).unwrap();
        assert!(poisoned.get() < (1 << 53) / 1_000_000, "{}", poisoned.get());
        action_text(r#"{"text":"Clicked.","nav":null}"#, &mut meta, &refs).unwrap();
        assert!(meta["nav"].is_null());
        assert_eq!(snapshot_mode(&json!({ "interactive": true, "changes": true })), "diff");
        assert_eq!(snapshot_mode(&json!({ "interactive": true })), "interactive");
        assert_eq!(snapshot_mode(&json!({})), "full");
        assert!(action_body("M.click({})")[0].contains("M.watch()"));
        // El JavaScript de la página es una expresión con todas las funciones que se llaman.
        let page = include_str!("mcppage.js");
        assert!(page.trim_end().ends_with("})()"));
        for f in ["snapshot", "html", "click", "fill", "press", "scroll", "check", "watch"] {
            assert!(page.contains(&format!("const {f} = ")), "{f}");
        }
    }

    #[test]
    fn changes_omit_an_unchanged_address_but_keep_status_and_errors() {
        let head = "URL: https://example.org/\nTitle: Example";
        let with_error = format!("{head}\nConsole errors: 2");
        let diff = |same_page| Snapshot { text: String::new(), mode: "diff".into(), same_page, n: 1 };
        assert_eq!(diff(true).report(head, head.len()), "No changes.");
        assert_eq!(diff(true).report(&with_error, head.len()), "Console errors: 2\n\nNo changes.");
        assert!(diff(false).report(head, head.len()).starts_with(head));
        let refs = std::cell::Cell::new(0);
        let changed = snapshot_parse(r#"{"text":"Saved","n":1,"mode":"diff","samePage":true}"#, &refs, 1_000).unwrap();
        assert_eq!(changed.report(head, head.len()), "Saved");
    }

    #[test]
    fn wait_can_confirm_a_redirect_away_from_a_url() {
        assert!(url_check("/login", "login", false).0);
        assert!(!url_check("/login", "login", true).0);
        assert!(url_check("/dashboard", "login", true).0);
        assert!(!url_check("/dashboard", "login", false).0);
    }

    fn net(kind: &str, method: &str, url: &str, status: u16, error: &str) -> NetLine {
        let (kind, method, url, error) = (kind.into(), method.into(), url.into(), error.into());
        NetLine { at: Instant::now(), kind, method, url, status, ms: 12, error }
    }

    #[test]
    fn network_lines() {
        let page = "http://localhost:3000/app";
        assert_eq!(short_url("http://localhost:3000/api/x?y=1", page), "/api/x?y=1");
        assert_eq!(short_url("http://localhost:3000", page), "/");
        assert_eq!(short_url("http://localhost:30001/api", page), "http://localhost:30001/api");
        assert_eq!(short_url("https://cdn.example.com/a.js", page), "https://cdn.example.com/a.js");

        assert_eq!(
            net_desc(&net("fetch", "GET", "http://localhost:3000/api", 200, ""), page),
            "GET /api → 200 (12 ms)"
        );
        assert_eq!(
            net_desc(&net("xhr", "POST", "http://localhost:3000/s", 500, ""), page),
            "POST /s → 500 (12 ms, xhr)"
        );
        assert_eq!(
            net_desc(&net("fetch", "GET", "http://a/b", 0, "Load failed"), page),
            "GET http://a/b → failed: Load failed (12 ms)"
        );
        assert!(net_desc(&net("fetch", "GET", "http://a/b", 0, ""), page).contains("opaque"));

        let lines = [
            net("fetch", "GET", "http://localhost:3000/old", 404, ""),
            net("page", "", "http://localhost:3000/app", 0, ""),
            net("fetch", "GET", "http://localhost:3000/ok", 200, ""),
            net("page", "", "http://localhost:3000/app", 0, ""),
            net("fetch", "POST", "http://localhost:3000/save", 500, ""),
        ];
        assert_eq!(failed_since_load(lines.iter()), 1);
        let all = network_text(&lines, [].iter(), page, false);
        assert_eq!(all.lines().count(), 5);
        assert!(all.contains("Page -") && all.contains("GET /ok → 200"));
        // Solo las fallidas, con la marca de su página (la de la que no falló nada no sale).
        let failed = network_text(&lines, [].iter(), page, true);
        let failed: Vec<&str> = failed.lines().collect();
        assert_eq!(failed.len(), 3);
        assert!(
            failed[0].contains("/old → 404") && failed[1].starts_with("Page -") && failed[2].contains("/save → 500")
        );
        let pending = [NetPending {
            since: Instant::now(),
            kind: "fetch".into(),
            method: "GET".into(),
            url: "http://localhost:3000/slow".into(),
        }];
        assert!(network_text(&[], pending.iter(), page, false).contains("In flight (1):\n  GET /slow"));
        assert!(network_text(&[], pending.iter(), page, true).is_empty());
        let client = Client::new(1, vec![]);
        let empty = |log| {
            log_read(&client, 1, log, &json!({}), &VecDeque::<NetLine>::new(), 0, |lines| {
                network_text(lines, [].iter(), page, log == Log::Failed)
            })
        };
        assert_eq!(empty(Log::Failed), "No failed requests.");
        assert!(empty(Log::Network).starts_with("No fetch"));
    }

    #[test]
    fn console_errors_count_from_the_last_load() {
        let l = |level: &str| ConsoleLine { at: Instant::now(), level: level.into(), text: String::new() };
        assert_eq!(errors_since_load([l("error"), l("page"), l("log"), l("error")].iter()), 1);
        assert_eq!(errors_since_load([l("error"), l("warn")].iter()), 1);
        let logs = [l("page"), l("warn"), l("warn"), l("error")];
        assert!(console_text(&logs, false).contains("[warn ×2"));
        let errors = console_text(&logs, true);
        assert!(errors.contains("Page -") && errors.contains("[error") && !errors.contains("warn"));
        assert!(console_text(&logs[..3], true).is_empty());
    }

    #[test]
    fn since_takes_what_came_after_the_mark() {
        let q: VecDeque<u32> = [5, 6, 7].into_iter().collect();
        assert!(since(&q, 7, 5).copied().eq([6, 7]));
        assert!(since(&q, 7, 7).next().is_none());
        assert!(since(&q, 10, 0).copied().eq([5, 6, 7]));
    }

    #[test]
    fn network_groups_repeated_polls_without_hiding_status_or_duration() {
        let poll = net("fetch", "GET", "/poll", 200, "");
        let mut lines = vec![poll; 50];
        lines[25].ms = 123;
        lines.push(net("fetch", "GET", "/poll", 503, ""));
        lines.push(net("fetch", "GET", "/poll", 200, ""));
        let summary = network_text(&lines, [].iter(), "/", false);
        assert_eq!(summary.lines().count(), 3);
        assert!(summary.contains("GET /poll → 200 ×50 (12–123 ms)"));
        assert!(summary.contains("503"));
        assert!(summary.ends_with("200 (12 ms)"));
    }

    #[test]
    fn log_changes_are_local_to_each_connection_pane_and_filter() {
        let first = Client::new(1, vec![]);
        let second = Client::new(2, vec![]);
        let line = |s: &str| ConsoleLine { at: Instant::now(), level: "log".into(), text: s.into() };
        let mut lines = VecDeque::from([line("old")]);
        let read = |client: &Client, pane, log, lines: &VecDeque<ConsoleLine>, total, changes| {
            log_read(client, pane, log, &json!({"changes":changes}), lines, total, |lines| {
                console_text(lines, log == Log::Errors)
            })
        };
        assert!(read(&first, 1, Log::Console, &lines, 1, false).contains("old"));
        assert_eq!(read(&first, 1, Log::Console, &lines, 1, true), "No changes.");
        assert_eq!(read(&first, 1, Log::Errors, &lines, 1, true), "No console errors.");
        lines.push_back(line("new"));
        let delta = read(&first, 1, Log::Console, &lines, 2, true);
        assert!(delta.contains("new") && !delta.contains("old"));
        assert!(read(&first, 2, Log::Console, &lines, 2, true).contains("old"));
        assert!(read(&second, 1, Log::Console, &lines, 2, true).contains("old"));
        assert!(read(&first, 1, Log::Console, &lines, 9, true).contains("5 earlier entries unavailable"));
        assert!(read(&first, 1, Log::Console, &lines, 2, true).contains("old"));
    }
}
