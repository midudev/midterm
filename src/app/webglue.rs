//! El navegador dentro de la App (ver `crate::web` y `crate::webpane`): abrir paneles de
//! navegador, poner su página encima de la ventana tras cada frame, repartirles el teclado y el
//! ratón, y abrir solos los servidores web que lanzan los terminales.
//!
//! Lo que sale solo: mientras algún terminal tiene algo en marcha (un `npm run dev`, un agente…),
//! cada `AUTO_EVERY` se miran los puertos de sus procesos (solo los suyos: es barato). Un servidor
//! web nuevo se abre en un navegador a la derecha de su pestaña, sin quitarle el foco al terminal.
//! Si la pestaña ya tiene navegador, se lleva allí (o se recarga, si es el mismo puerto: el
//! servidor se ha reiniciado). Si cierras el navegador de un servidor, ese puerto ya no se vuelve
//! a abrir solo desde ese terminal.

use std::collections::HashSet;

use objc2::rc::Retained;
use objc2_app_kit::NSView;

use super::*;
use crate::ports::{Port, Watcher};
use crate::web::{self, WebView};
use crate::webpane::{Intent as WebIntent, WebPane};

/// Cada cuánto se miran los puertos de los terminales con algo en marcha.
const AUTO_EVERY: Duration = Duration::from_secs(2);
/// Zoom de la página: pasos y límites.
const ZOOM_STEP: f64 = 0.1;
const ZOOM_RANGE: (f64, f64) = (0.3, 3.0);

#[derive(Default)]
pub(super) struct AutoState {
    watcher: Option<Watcher>,
    in_flight: bool,
    last: Option<Instant>,
    /// En la última mirada había terminales con algo en marcha.
    busy: bool,
    /// Servidores ya vistos (proceso y puerto): cada uno se abre una vez.
    seen: HashSet<(u32, u16)>,
    /// Terminal y puerto cuyo navegador has cerrado: no se vuelve a abrir solo.
    dismissed: HashSet<(usize, u16)>,
}

/// La vista de winit de la ventana, donde se ponen las páginas.
fn host_view(window: &Window) -> Option<Retained<NSView>> {
    ffi::appkit::view(window)
}

/// El puerto de una dirección `http(s)://servidor:puerto/…`.
fn url_port(url: &str) -> Option<u16> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    host.rsplit_once(':')?.1.parse().ok()
}

/// Es una dirección de esta máquina (un servidor de desarrollo).
fn is_local(url: &str) -> bool {
    let Some(rest) = url.split_once("://").map(|(_, r)| r) else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let name = host.rsplit_once(':').map_or(host, |(h, _)| h);
    matches!(name, "localhost" | "127.0.0.1" | "0.0.0.0" | "[::1]") || name.ends_with(".localhost")
}

/// Un servidor que merece navegador: contesta con una página (o es HTTPS, o redirige).
fn wanted(p: &Port) -> bool {
    p.is_web() && p.http.as_ref().is_some_and(|h| h.html || h.tls || (300..400).contains(&h.status))
}

impl App {
    /// El panel de navegador enfocado, si lo hay.
    fn web_focused(&self) -> Option<usize> {
        self.focused_id().filter(|id| self.webs.contains_key(id) && !self.diff_focused())
    }

    fn web_in_tab(&self, ti: usize) -> Option<usize> {
        self.tabs.get(ti)?.root.find_pane(&|id| self.webs.contains_key(&id))
    }

    fn ensure_web_notify(&self) {
        let proxy = self.proxy.clone();
        web::set_notify(move |pane, ev| {
            let _ = proxy.send_event(UserEvent::Web(pane, ev));
        });
    }

    /// Abre `url` en el navegador de la pestaña actual (o en uno nuevo a la derecha) y le da el
    /// foco: desde el panel de puertos o el banco.
    pub(super) fn web_open(&mut self, url: &str) {
        if self.tabs.get(self.active).is_none() {
            return;
        }
        let id = match self.web_in_tab(self.active) {
            Some(id) => {
                self.web_navigate(id, url);
                id
            },
            None => self.web_insert(self.active, url.to_string(), None),
        };
        self.focus_pane(id);
        self.redraw();
    }

    /// Un navegador nuevo en la pestaña `ti`, como columna a la derecha de todo (la mitad del ancho).
    pub(super) fn web_insert(&mut self, ti: usize, url: String, auto: Option<(usize, u16)>) -> usize {
        self.ensure_web_notify();
        let id = self.next_id;
        self.next_id += 1;
        self.webs.insert(id, WebPane::new(url, auto));
        let tab = &mut self.tabs[ti];
        let old = std::mem::replace(&mut tab.root, Node::leaf(usize::MAX));
        tab.root = Node::Split { horizontal: true, ratio: 0.5, a: Box::new(old), b: Box::new(Node::leaf(id)) };
        self.structure_changed();
        id
    }

    pub(super) fn web_navigate(&mut self, id: usize, url: &str) {
        let Some(w) = self.webs.get_mut(&id) else { return };
        w.url = url.to_string();
        w.stop_editing();
        if let Some(v) = &w.view {
            v.load(url);
        }
        self.redraw_pane(id);
    }

    /// Se ha cerrado el panel `id`: si era un navegador abierto solo, su servidor ya no se abre más.
    pub(super) fn web_closed(&mut self, id: usize) {
        if let Some(w) = self.webs.remove(&id) {
            if let Some(a) = w.auto {
                self.web_auto.dismissed.insert(a);
            }
        }
    }

    // ───────────────────────── La página, encima de la ventana ─────────────────────────

    /// Tras pintar la ventana actual: cada página de sus paneles en su sitio (o escondida), creadas
    /// la primera vez que se ven, y el foco del teclado en la del panel enfocado.
    pub(super) fn web_sync(&mut self) {
        if self.webs.is_empty() {
            return;
        }
        // No se puede pintar encima de una vista nativa: con algo que tapa la ventana, se esconden.
        let covered =
            self.palette.is_some() || self.prefs.is_some() || self.diff_covers() || self.tab_drag.is_some() || self.drag_hint.is_some();
        let visible: Vec<usize> = self
            .layout
            .panes
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| self.webs.contains_key(id) && !self.layout.folded.contains(id))
            .collect();
        let focus = self.web_focused().filter(|_| !covered);
        let bg = self.theme.bg.0;
        let mut failed = false;
        let Some(g) = self.gfx.as_ref() else { return };
        let Some(host) = host_view(&g.window) else { return };
        let scale = g.scale as f64;
        for (id, w) in self.webs.iter_mut() {
            if covered || !visible.contains(id) {
                // Solo las de esta ventana (una pestaña puede haberse llevado a otra).
                if let Some(v) = w.view.as_ref().filter(|v| v.in_host(&host)) {
                    v.hide();
                }
                continue;
            }
            if w.view.is_none() && !w.failed {
                w.view = WebView::new(*id, bg);
                match &w.view {
                    Some(v) => v.load(&w.url),
                    None => {
                        w.failed = true;
                        failed = true;
                    },
                }
            }
            let Some(v) = &w.view else { continue };
            let b = w.body;
            if v.error().is_some() || b.w < 1.0 || b.h < 1.0 {
                v.hide();
            } else {
                let f = [b.x as f64 / scale, b.y as f64 / scale, b.w as f64 / scale, b.h as f64 / scale];
                v.place(&host, f.map(|v| (v * 2.0).round() / 2.0));
            }
            if Some(*id) == focus && !w.editing() {
                v.focus();
            } else {
                v.unfocus();
            }
        }
        if failed {
            self.toast(i18n::t(S::WebNoWebKit));
        }
    }

    /// Hasta dónde llega por la izquierda la página más a la izquierda de las que se ven (para
    /// poner los avisos y los toasts a su lado: debajo de ella no se verían). `None` si no hay o si
    /// empieza demasiado a la izquierda para dejar sitio.
    pub(super) fn web_free_right(&self) -> Option<f32> {
        let w = self.gfx.as_ref()?.window.inner_size().width as f32;
        let left = self
            .layout
            .panes
            .iter()
            .filter(|(id, _)| !self.layout.folded.contains(id))
            .filter(|(id, _)| self.webs.get(id).and_then(|p| p.view.as_ref()).is_some_and(|v| v.shown()))
            .map(|(_, r)| r.x)
            .fold(f32::INFINITY, f32::min);
        (left.is_finite() && left > w * 0.3).then_some(left)
    }

    // ───────────────────────── Eventos de las páginas ─────────────────────────

    pub(super) fn web_event(&mut self, pane: usize, ev: web::Event) {
        match ev {
            web::Event::Changed => {
                if let Some(v) = self.webs.get(&pane).and_then(|w| w.view.as_ref()) {
                    v.ack();
                }
                self.redraw_pane(pane);
            },
            // Un clic en la página: su panel pasa a ser el enfocado.
            web::Event::Focused => {
                if !self.switch_to_pane(pane) {
                    return;
                }
                if self.focused_id() == Some(pane) && !self.diff_focused() {
                    return;
                }
                if let Some(d) = self.active_reader_mut().filter(|d| d.focused) {
                    d.focused = false;
                }
                if let Some(w) = self.webs.get_mut(&pane) {
                    w.stop_editing();
                }
                self.focus_pane(pane);
                self.redraw();
            },
            // `target="_blank"`: lo de esta máquina, en el mismo navegador; lo de fuera, en el tuyo.
            web::Event::Popup(url) => {
                if is_local(&url) {
                    self.switch_to_pane(pane);
                    self.web_navigate(pane, &url);
                } else {
                    clipboard::open(&url);
                }
            },
            web::Event::PickCancelled => {
                if let Some(w) = self.webs.get_mut(&pane) {
                    w.picking = false;
                }
                self.redraw_pane(pane);
            },
            web::Event::Picked(payload) => {
                if let Some(w) = self.webs.get_mut(&pane) {
                    w.picking = false;
                }
                self.redraw_pane(pane);
                let proxy = self.proxy.clone();
                if let Some(v) = self.webs.get(&pane).and_then(|w| w.view.as_ref()) {
                    v.snapshot(move |res| {
                        std::thread::spawn(move || {
                            let shot = res.ok().and_then(|png| save_cropped_pick(&png, &payload));
                            let prompt = web::format_pick_prompt(&payload, shot.as_deref());
                            let _ = proxy.send_event(UserEvent::WebPickReady { pane, prompt });
                        });
                    });
                } else {
                    let prompt = web::format_pick_prompt(&payload, None);
                    self.web_pick_ready(pane, prompt);
                }
            },
        }
    }

    pub(super) fn web_pick_ready(&mut self, web_pane: usize, prompt: String) {
        self.switch_to_pane(web_pane);
        if let Some(target) = self.agent_pane_in_active_tab() {
            if self.send_prompt_to_pane(target, &prompt) {
                self.focus_pane(target);
                self.toast(i18n::t(S::WebPickSent));
                self.redraw();
                return;
            }
        }
        self.toast(i18n::t(S::WebPickNoAgent));
    }

    fn toggle_web_pick(&mut self, id: usize) {
        let Some(w) = self.webs.get_mut(&id) else { return };
        w.picking = !w.picking;
        let picking = w.picking;
        if let Some(v) = &w.view {
            if picking {
                v.focus();
                v.start_picker();
            } else {
                v.stop_picker();
            }
        }
        if picking {
            self.toast(i18n::t(S::WebPickActive));
        }
        self.redraw_pane(id);
    }

    fn web_intent(&mut self, id: usize, i: WebIntent) {
        let Some(w) = self.webs.get_mut(&id) else { return };
        let url = w.url.clone();
        let view = w.view.as_ref();
        match i {
            WebIntent::None => return,
            WebIntent::Redraw => {},
            WebIntent::Close => {
                self.close_pane(id);
                return;
            },
            WebIntent::Back => view.into_iter().for_each(|v| v.back()),
            WebIntent::Forward => view.into_iter().for_each(|v| v.forward()),
            WebIntent::Reload => view.into_iter().for_each(|v| v.reload(&url)),
            WebIntent::Stop => view.into_iter().for_each(|v| v.stop()),
            WebIntent::Navigate(u) => {
                self.web_navigate(id, &u);
                return;
            },
            WebIntent::External(u) => clipboard::open(&u),
            WebIntent::Pick => {
                self.toggle_web_pick(id);
                return;
            },
            WebIntent::Page => {},
        }
        self.redraw();
    }

    // ───────────────────────── Teclado ─────────────────────────

    /// Atajos con ⌘ que son del navegador enfocado: ⌘R recarga, ⌘L escribe la dirección, ⌘.
    /// detiene, ⌘+ ⌘- ⌘0 son el zoom de la página y ⌥⌘I abre el inspector. Escribiendo la
    /// dirección, también ⌘A, ⌘C, ⌘X y ⌘V. true si se la queda.
    pub(super) fn web_cmd_key(&mut self, ev: &KeyEvent) -> bool {
        let Some(id) = self.web_focused() else { return false };
        let (shift, alt, ctrl) = (self.mods.shift_key(), self.mods.alt_key(), self.mods.control_key());
        let key = match ev.key_without_modifiers().as_ref() {
            Key::Character(s) => s.to_lowercase(),
            _ => return false,
        };
        let logical = match ev.logical_key.as_ref() {
            Key::Character(s) => s.to_string(),
            _ => String::new(),
        };
        let editing = self.webs.get(&id).is_some_and(|w| w.editing());
        if editing && !alt && !ctrl {
            let w = self.webs.get_mut(&id).unwrap();
            match key.as_str() {
                "a" => {
                    w.select_all();
                    self.redraw();
                    return true;
                },
                "c" | "x" => {
                    if let Some(t) = w.copy(key == "x") {
                        self.clipboard.set(&t);
                    }
                    self.redraw();
                    return true;
                },
                "v" => {
                    let text = self.clipboard.get();
                    if let Some(w) = self.webs.get_mut(&id) {
                        w.insert(text.trim());
                    }
                    self.redraw();
                    return true;
                },
                _ => {},
            }
        }
        let w = self.webs.get_mut(&id).unwrap();
        let view = w.view.as_ref();
        match key.as_str() {
            "r" if !alt && !ctrl => {
                let url = w.url.clone();
                if let Some(v) = view {
                    v.reload(&url);
                }
            },
            "l" if !shift && !alt && !ctrl => {
                w.edit_address();
                if let Some(v) = &w.view {
                    v.unfocus();
                }
            },
            "." if !alt && !ctrl => view.into_iter().for_each(|v| v.stop()),
            "i" if alt && !ctrl => {
                if !view.is_some_and(|v| v.inspect()) {
                    self.toast(i18n::t(S::WebNoInspector));
                }
            },
            "x" if shift && !alt && !ctrl => {
                self.toggle_web_pick(id);
                return true;
            },
            "=" | "+" | "-" | "0" if !alt && !ctrl => {
                let Some(v) = view else { return true };
                let z = match key.as_str() {
                    "0" => 1.0,
                    "-" => v.zoom() - ZOOM_STEP,
                    _ => v.zoom() + ZOOM_STEP,
                };
                let z = (z.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1) * 10.0).round() / 10.0;
                v.set_zoom(z);
                self.toast(i18n::tf(S::WebZoom, &[&((z * 100.0).round() as i32)]));
            },
            _ if logical == "+" && !alt && !ctrl => {
                if let Some(v) = view {
                    let z = ((v.zoom() + ZOOM_STEP).min(ZOOM_RANGE.1) * 10.0).round() / 10.0;
                    v.set_zoom(z);
                    self.toast(i18n::tf(S::WebZoom, &[&((z * 100.0).round() as i32)]));
                }
            },
            _ => return false,
        }
        self.redraw();
        true
    }

    /// Zoom del navegador enfocado (`delta`: 1 aumenta, -1 reduce, 0 restaura). false si no hay.
    pub(super) fn web_zoom(&mut self, delta: i8) -> bool {
        let Some(id) = self.web_focused() else { return false };
        let Some(v) = self.webs.get(&id).and_then(|w| w.view.as_ref()) else { return true };
        let z = match delta {
            0 => 1.0,
            d if d < 0 => v.zoom() - ZOOM_STEP,
            _ => v.zoom() + ZOOM_STEP,
        };
        let z = (z.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1) * 10.0).round() / 10.0;
        v.set_zoom(z);
        self.toast(i18n::tf(S::WebZoom, &[&((z * 100.0).round() as i32)]));
        self.redraw();
        true
    }

    /// Acciones de edición (`"a"`, `"c"`, `"x"`, `"v"`) cuando la barra de dirección está en edición.
    pub(super) fn web_address_edit(&mut self, cmd: &str) -> bool {
        let Some(id) = self.web_focused() else { return false };
        if !self.webs.get(&id).is_some_and(|w| w.editing()) {
            return false;
        }
        let w = self.webs.get_mut(&id).unwrap();
        match cmd {
            "a" => {
                w.select_all();
            },
            "c" | "x" => {
                if let Some(t) = w.copy(cmd == "x") {
                    self.clipboard.set(&t);
                }
            },
            "v" => {
                let text = self.clipboard.get();
                if let Some(w) = self.webs.get_mut(&id) {
                    w.insert(text.trim());
                }
            },
            _ => return false,
        }
        self.redraw();
        true
    }

    /// Teclas sin ⌘ con un navegador enfocado (llegan aquí cuando la página no tiene el foco:
    /// escribiendo la dirección o con un error). true: son suyas, aunque no hagan nada.
    pub(super) fn web_key(&mut self, ev: &KeyEvent) -> bool {
        let Some(id) = self.web_focused() else { return false };
        let mods = self.mods;
        let i = self.webs.get_mut(&id).map_or(WebIntent::None, |w| w.key(ev, mods));
        self.web_intent(id, i);
        true
    }

    /// Texto escrito (método de entrada) para la dirección. true si era suyo.
    pub(super) fn web_text(&mut self, text: &str) -> bool {
        let Some(id) = self.web_focused() else { return false };
        if self.webs.get_mut(&id).is_some_and(|w| w.insert(text)) {
            self.redraw();
        }
        true
    }

    // ───────────────────────── Ratón ─────────────────────────

    fn web_at(&self, x: f32, y: f32) -> Option<usize> {
        self.pane_at(x, y).map(|(id, _)| id).filter(|id| self.webs.contains_key(id))
    }

    /// Ratón encima de un navegador (la barra; la página recibe el ratón ella misma). true si era
    /// para él: sobre la página no se toca el cursor, que lo pone WebKit.
    pub(super) fn web_mouse_move(&mut self, x: f32, y: f32) -> bool {
        let over = self.web_at(x, y);
        if over != self.web_hover {
            if let Some(old) = self.web_hover.and_then(|o| self.webs.get_mut(&o)) {
                if old.leave() {
                    self.redraw();
                }
            }
            self.web_hover = over;
        }
        let Some(id) = over else { return false };
        let Some(w) = self.webs.get_mut(&id) else { return false };
        let on_page = w.view.as_ref().is_some_and(|v| v.shown()) && w.body.contains(x, y);
        let (changed, icon) = w.mouse_move(x, y);
        if changed {
            self.redraw();
        }
        if !on_page {
            self.set_cursor_icon(icon);
        }
        if self.hovered_block.take().is_some() | self.hovered_link.take().is_some() {
            self.redraw();
        }
        true
    }

    /// Botón del ratón sobre la barra de un navegador. true si era para él.
    pub(super) fn web_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        let Some(id) = self.web_at(x, y) else { return false };
        if state != ElementState::Pressed || button != MouseButton::Left {
            return true;
        }
        if let Some(d) = self.active_reader_mut().filter(|d| d.focused) {
            d.focused = false;
        }
        if self.focused_id() != Some(id) {
            self.focus_pane(id);
        }
        let Some(w) = self.webs.get_mut(&id) else { return true };
        let info = w.info();
        let i = w.press(x, y, &info);
        self.web_intent(id, i);
        self.redraw();
        true
    }

    /// Rueda sobre la barra de un navegador: no hace nada (ni llega al terminal).
    pub(super) fn web_scroll(&self) -> bool {
        let (x, y) = self.mouse.pos;
        self.web_at(x, y).is_some()
    }

    // ───────────────────────── Servidores que se abren solos ─────────────────────────

    /// Cuándo volver a mirar los puertos de los terminales con algo en marcha (de todas las
    /// ventanas). Sin ninguno, no se mira nada.
    pub(super) fn web_auto_wake(&mut self) -> Option<Instant> {
        if !self.cfg.open_servers || self.web_auto.in_flight {
            return None;
        }
        // Sin terminales ocupados no hay temporizador: lo que arranca un servidor escribe en su
        // terminal, y cualquier evento vuelve a pasar por aquí.
        let now = Instant::now();
        if let Some(last) = self.web_auto.last {
            if now < last + AUTO_EVERY {
                return self.web_auto.busy.then_some(last + AUTO_EVERY);
            }
        }
        self.web_auto.last = Some(now);
        let mut roots = Vec::new();
        for win in self.windows() {
            for tab in win.tabs {
                tab.root.visit_panes(&mut |id| {
                    if let Some(p) = self.panes.get(&id) {
                        if !p.foreground_pids().is_empty() {
                            roots.push(p.pid());
                        }
                    }
                });
            }
        }
        self.web_auto.busy = !roots.is_empty();
        if roots.is_empty() {
            self.web_auto.seen.clear();
            return None;
        }
        if self.web_auto.watcher.is_none() {
            let proxy = self.proxy.clone();
            self.web_auto.watcher = Watcher::spawn(move |list| {
                let _ = proxy.send_event(UserEvent::WebPorts(list));
            });
        }
        let Some(w) = &self.web_auto.watcher else { return None };
        w.scan_under(roots);
        self.web_auto.in_flight = true;
        None
    }

    pub(super) fn web_ports_loaded(&mut self, list: Vec<Port>) {
        self.web_auto.in_flight = false;
        self.web_auto.last = Some(Instant::now());
        // Lo que ya no escucha se olvida: si vuelve (otro proceso), es un servidor nuevo.
        self.web_auto.seen.retain(|k| list.iter().any(|p| (p.pid, p.port) == *k));
        let shells = self.pane_shells();
        let home = self.cur_id();
        for port in list.iter().filter(|p| !p.system && wanted(p)) {
            if !self.web_auto.seen.insert((port.pid, port.port)) {
                continue;
            }
            let Some(owner) = port.ancestors.iter().find_map(|pid| shells.iter().find(|(s, _)| s == pid).map(|(_, id)| *id))
            else {
                continue;
            };
            if self.web_auto.dismissed.contains(&(owner, port.port)) {
                continue;
            }
            self.web_open_server(owner, &port.url(), port.port);
        }
        if let Some(h) = home {
            self.switch_to(h);
        }
    }

    /// El terminal `owner` ha lanzado un servidor web en `url`: navegador en su pestaña (sin
    /// quitarle el foco), o el que ya hay allí lo enseña.
    fn web_open_server(&mut self, owner: usize, url: &str, port: u16) {
        if !self.switch_to_pane(owner) {
            return;
        }
        let Some(ti) = self.tabs.iter().position(|t| t.root.contains(owner)) else { return };
        if let Some(id) = self.web_in_tab(ti) {
            let same = self.webs.get(&id).is_some_and(|w| url_port(&w.url) == Some(port));
            if let Some(w) = self.webs.get_mut(&id) {
                w.auto = Some((owner, port));
            }
            if same {
                let w = &self.webs[&id];
                if let Some(v) = &w.view {
                    v.reload(&w.url);
                }
                self.redraw_pane(id);
            } else {
                self.web_navigate(id, url);
            }
            return;
        }
        self.web_insert(ti, url.to_string(), Some((owner, port)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(url_port("http://localhost:5173/about"), Some(5173));
        assert_eq!(url_port("https://midu.dev/"), None);
        assert!(is_local("http://localhost:3000/x") && is_local("http://127.0.0.1:8000") && is_local("http://app.localhost"));
        assert!(!is_local("https://midu.dev") && !is_local("about:blank"));
    }
}

#[cfg(feature = "bench")]
impl App {
    /// Banco: una tecla (`t`, `c`, `l`, `escape`…, con `cmd`, `shift`, `alt` o `ctrl` separados
    /// por `+`) como `NSEvent` a la ventana actual, por el mismo camino que una de verdad pero sin
    /// salir del proceso.
    pub(super) fn bench_webkey(&mut self, key: &str, mods: &str) {
        use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
        use objc2_foundation::{NSPoint, NSString};
        let (code, chars): (u16, &str) = match key {
            "t" => (17, "t"),
            "c" => (8, "c"),
            "l" => (37, "l"),
            "r" => (15, "r"),
            "w" => (13, "w"),
            "escape" => (53, "\u{1b}"),
            _ => return,
        };
        let mut flags = 0usize;
        for m in mods.split('+') {
            flags |= match m {
                "cmd" => 1 << 20,
                "shift" => 1 << 17,
                "alt" => 1 << 19,
                "ctrl" => 1 << 18,
                _ => 0,
            };
        }
        let Some(g) = self.gfx.as_ref() else { return };
        let Some(host) = host_view(&g.window) else { return };
        let Some(window) = host.window() else { return };
        let s = NSString::from_str(chars);
        let ev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags(flags),
            0.0,
            window.windowNumber(),
            None,
            &s,
            &s,
            false,
            code,
        );
        if let Some(ev) = ev {
            window.sendEvent(&ev);
        }
    }

    /// Banco: que las páginas pinten aunque la ventana esté tapada.
    pub(super) fn bench_webvisible(&self) {
        for v in self.webs.values().filter_map(|w| w.view.as_ref()) {
            v.ignore_occlusion();
        }
    }

    /// Banco: el estado del navegador, en stderr.
    pub(super) fn bench_webstate(&self) {
        let focused = self.focused_id();
        if let Some(host) = self.gfx.as_ref().and_then(|g| host_view(&g.window)) {
            let visible = host.window().is_some_and(|w| w.occlusionState().contains(objc2_app_kit::NSWindowOcclusionState::Visible));
            eprintln!("webstate window_visible={visible}");
        }
        for (id, w) in &self.webs {
            let v = w.view.as_ref();
            eprintln!(
                "webstate pane={id} focused={} page_focus={} editing={} shown={} url={:?} tabs={}",
                focused == Some(*id),
                v.is_some_and(|v| v.focused()),
                w.editing(),
                v.is_some_and(|v| v.shown()),
                v.and_then(|v| v.url()),
                self.tabs.len(),
            );
        }
    }
}

/// Guarda la captura PNG del `WKWebView` y la recorta al rectángulo seleccionado (+ margen)
/// usando `sips` nativo de macOS. Devuelve la ruta al PNG temporal.
fn save_cropped_pick(png: &[u8], p: &web::PickPayload) -> Option<PathBuf> {
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
    let path = std::env::temp_dir().join(format!("midterm-pick-{ts}.png"));
    std::fs::write(&path, png).ok()?;
    let pad = 16.0;
    let x = (p.x - pad).max(0.0).round() as u32;
    let y = (p.y - pad).max(0.0).round() as u32;
    let max_w = (p.viewport_w - x as f64).max(1.0);
    let max_h = (p.viewport_h - y as f64).max(1.0);
    let w = (p.w + 2.0 * pad).clamp(1.0, max_w).round() as u32;
    let h = (p.h + 2.0 * pad).clamp(1.0, max_h).round() as u32;
    if cfg!(target_os = "macos") && w >= 4 && h >= 4 {
        let _ = std::process::Command::new("/usr/bin/sips")
            .args([
                "--cropOffset",
                &y.to_string(),
                &x.to_string(),
                "--cropToHeightWidth",
                &h.to_string(),
                &w.to_string(),
            ])
            .arg(&path)
            .output();
    }
    Some(path)
}
