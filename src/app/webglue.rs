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

use super::*;
use crate::ports::{Port, Watcher};
use crate::web::{self, host_view, WebView};
use crate::webpane::{Intent as WebIntent, WebPane};
use crate::webpip::{Intent as PipIntent, WebPip};

/// Cada cuánto se miran los puertos de los terminales con algo en marcha.
const AUTO_EVERY: Duration = Duration::from_secs(2);
/// Tiempo sin sesiones activas antes de cerrar automáticamente el PiP de `agent-browser`.
const PIP_IDLE_CLOSE: Duration = Duration::from_secs(5);
/// Tras la última herramienta de un agente, cuánto sigue una página pintando sin verse
/// (`App::web_drive`): lo que tarda un agente entre dos comprobaciones.
const DRIVE_FOR: Duration = Duration::from_secs(120);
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
    /// Terminal y puerto de `agent-browser` cuyo PiP has cerrado a mano.
    pip_dismissed: HashSet<(usize, u16)>,
    /// Sin App Nap mientras un agente usa algún navegador (`App::web_drive`).
    awake: Option<web::Awake>,
}

/// Es una dirección HTTP(S) de esta máquina (un servidor de desarrollo).
fn is_local(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let name = if let Some(inner) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = inner.split_once(']') else { return false };
        if !tail.is_empty()
            && !tail.strip_prefix(':').is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            return false;
        }
        return ipv6 == "::1";
    } else if let Some((h, port)) = authority.rsplit_once(':') {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        h
    } else {
        authority
    };
    let lower = name.to_ascii_lowercase();
    matches!(lower.as_str(), "localhost" | "127.0.0.1" | "0.0.0.0") || lower.ends_with(".localhost")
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
    /// foco: desde el panel de puertos o el banco. Sin navegador integrado, en el del sistema.
    pub(super) fn web_open(&mut self, url: &str) {
        // Sin navegador integrado (Linux), en el del sistema.
        if !web::AVAILABLE {
            if crate::urls::safe_to_open(url) {
                platform::open(url);
            }
            return;
        }
        if self.tabs.get(self.active).is_none() {
            return;
        }
        let id = match self.web_in_tab(self.active) {
            Some(id) => {
                self.web_navigate(id, url);
                id
            },
            None => self.web_insert(self.active, url.to_string()),
        };
        self.focus_pane(id);
        self.redraw();
    }

    /// Un navegador nuevo en la pestaña `ti`, como columna a la derecha de todo (la mitad del ancho).
    pub(super) fn web_insert(&mut self, ti: usize, url: String) -> usize {
        self.ensure_web_notify();
        let id = self.next_id;
        self.next_id += 1;
        self.webs.insert(id, WebPane::new(url));
        // La vista se crea ya (cuesta 30–60 ms): dentro de la transición que abre el panel, el
        // primer frame se retrasaría eso y el panel aparecería ya a media altura de la curva.
        if ti == self.active && !self.web_create(id) {
            self.toast(i18n::t(S::WebNoWebKit));
        }
        let tab = &mut self.tabs[ti];
        let old = std::mem::replace(&mut tab.root.tree, Node::leaf(usize::MAX));
        tab.root.tree = Node::Split { horizontal: true, ratio: 0.5, a: Box::new(old), b: Box::new(Node::leaf(id)) };
        self.structure_changed();
        id
    }

    /// Crea la vista de la página `id` y empieza a cargarla, si aún no la tiene (`web_sync` la
    /// crea al enseñarla si no). false si WebKit no está.
    fn web_create(&mut self, id: usize) -> bool {
        match self.webs.get(&id) {
            None => return true,
            Some(w) if w.view.is_some() || w.failed => return !w.failed,
            Some(_) => self.ensure_web_notify(),
        }
        let Some(w) = self.webs.get_mut(&id) else { return true };
        w.view = WebView::new(id, web::DEFAULT_BG);
        match &w.view {
            Some(v) => v.load(&w.url),
            None => w.failed = true,
        }
        !w.failed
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

    /// Se ha cerrado el panel `id`.
    pub(super) fn web_closed(&mut self, id: usize) {
        if let Some(w) = self.webs.remove(&id) {
            self.web_bury(id, w);
        }
        self.web_pip_close_owner(id);
    }

    /// La página del panel `id`, que se cierra: si se va con una transición (`bury`), se va con
    /// su tarjeta en vez de desaparecer de golpe; si no, se suelta (y se quita de la ventana).
    pub(super) fn web_bury(&mut self, id: usize, w: WebPane) {
        if let Some(d) = self.dying.iter_mut().find(|d| d.id == id) {
            d.web = Some(w);
        }
    }

    /// Cierra cualquier PiP perteneciente al panel terminal `owner`.
    pub(super) fn web_pip_close_owner(&mut self, owner: usize) {
        self.web_pips.retain(|_, pip| pip.owner != owner);
    }

    /// El PiP visible en la pestaña activa de la ventana actual, si hay alguno.
    fn active_pip_id(&self) -> Option<usize> {
        let tab = self.tabs.get(self.active)?;
        self.web_pips.iter().find(|(_, p)| tab.root.contains(p.owner)).map(|(id, _)| *id)
    }

    /// Área de contenido de la ventana actual (sin barra de pestañas ni barra lateral).
    fn pip_area(&self) -> Option<Rect> {
        let g = self.gfx.as_ref()?;
        let size = g.window.inner_size();
        let bar_h = self.layout.bar.as_ref().map(|b| b.height).unwrap_or(0.0);
        let side_w = self.sidebar_width();
        Some(Rect::new(side_w, bar_h, (size.width as f32 - side_w).max(0.0), (size.height as f32 - bar_h).max(0.0)))
    }

    pub(super) fn web_pip_unfocus(&mut self) {
        let mut changed = false;
        for pip in self.web_pips.values_mut() {
            if pip.focused {
                pip.focused = false;
                if let Some(v) = &pip.view {
                    v.unfocus();
                }
                changed = true;
            }
        }
        if changed {
            self.redraw();
        }
    }

    // ───────────────────────── La página, encima de la ventana ─────────────────────────

    /// Tras pintar la ventana actual: cada página de sus paneles en su sitio (o escondida), creadas
    /// la primera vez que se ven, y el foco del teclado en la del panel enfocado. `above`: los
    /// marcos (en píxeles) de lo que flota, de abajo arriba, tal como se han pintado.
    /// `above`: los flotantes, de abajo arriba (cada página se recorta los de encima de ella);
    /// `left_above`: los del espacio que se deja, para sus páginas mientras se van.
    pub(super) fn web_sync(&mut self, above: &[(usize, [f32; 4])], left_above: &[(usize, [f32; 4])]) {
        if self.webs.is_empty() && self.web_pips.is_empty() && !self.dying.iter().any(|d| d.web.is_some()) {
            return;
        }
        // No se puede pintar encima de una vista nativa: con algo que tapa la ventana, se esconden.
        let covered =
            self.palette.is_some() || self.prefs.is_some() || self.remote.card.is_some() || self.diff_covers();
        let visible: Vec<usize> = self
            .layout
            .panes
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| self.webs.contains_key(id) && !self.layout.folded.contains(id))
            .collect();
        // Cambiando de espacio, las del que se deja siguen en su sitio mientras se apagan
        // (`SpaceAnim::shift`).
        let leaving: Vec<usize> = match self.space_anim.as_ref().filter(|_| !covered) {
            Some(sa) => self.webs.keys().filter(|id| sa.left(**id) && !visible.contains(id)).copied().collect(),
            None => Vec::new(),
        };
        let active_pip = if covered { None } else { self.active_pip_id() };
        let pip_focused = active_pip.and_then(|id| self.web_pips.get(&id)).is_some_and(|p| p.focused);
        let focus = self.web_focused().filter(|_| !covered && !pip_focused);
        let bg = web::DEFAULT_BG;
        let mut failed = false;
        // Las de una sesión recuperada se crean aquí, la primera vez que se ven.
        if self.webs.values().any(|w| w.view.is_none() && !w.failed) {
            self.ensure_web_notify();
        }
        let Some(g) = self.gfx.as_ref() else { return };
        let Some(host) = host_view(&g.window) else { return };
        let scale = g.scale as f64;
        // Las páginas son vistas de AppKit: tapan todo lo que pinta Metal, también lo que flota
        // encima de ellas. Cada una se recorta los flotantes de más arriba y el PiP (en puntos).
        let pt = |[x, y, w, h]: [f32; 4]| [x, y, w, h].map(|v| v as f64 / scale);
        let hole = |(id, f): &(usize, [f32; 4])| (*id, (pt(*f), floatglue::RADIUS_PT as f64));
        let floats: Vec<(usize, crate::web::Hole)> = above.iter().map(hole).collect();
        let left_floats: Vec<(usize, crate::web::Hole)> = left_above.iter().map(hole).collect();
        let pip_hole = active_pip
            .and_then(|id| self.web_pips.get(&id))
            .map(|p| p.rect)
            .filter(|r| r.w > 0.0 && r.h > 0.0)
            .map(|r| (pt([r.x, r.y, r.w, r.h]), crate::webpip::RADIUS_PT as f64));
        let holes_for = |id: usize, clip: Option<[f64; 4]>| -> Vec<crate::web::Hole> {
            let floats = if leaving.contains(&id) { &left_floats } else { &floats };
            let from = floats.iter().position(|(f, _)| *f == id).map_or(0, |i| i + 1);
            let outside = clip.map(outside_of).unwrap_or_default();
            floats[from..].iter().map(|(_, h)| *h).chain(pip_hole).chain(outside).collect()
        };
        // Y las de los paneles que se cierran (`Dying::web`), mientras se dibujan yéndose. Las que
        // se dibujan sin sitio en la distribución (pasando a píldora, plegándose) también se ven.
        let live = self.webs.iter_mut().map(|(id, w)| (*id, false, w));
        let ghosts = self.dying.iter_mut().filter_map(|d| Some((d.id, true, d.web.as_mut()?)));
        for (id, ghost, w) in live.chain(ghosts) {
            let id = &id;
            let drawn = std::mem::take(&mut w.drawn);
            let going = leaving.contains(id) && w.view.as_ref().is_some_and(|v| v.shown());
            if covered || !(visible.contains(id) || going || drawn) {
                // Solo las de esta ventana (una pestaña puede haberse llevado a otra). Si la usa un
                // agente, sigue pintando fuera de la vista (`WebView::park`).
                if let Some(v) = w.view.as_ref().filter(|v| v.in_host(&host)) {
                    match v.driven().is_some() && !ghost {
                        true => v.park(&host),
                        false => v.hide(),
                    }
                }
                continue;
            }
            if w.view.is_none() && !w.failed && !ghost {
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
                v.place(&host, snap(b, scale));
                // Cambiando de tamaño, que maquete ya al final (`WebView::fix_layout`).
                let resized = |e: &Rect| (e.w - b.w).abs() >= 1.0 || (e.h - b.h).abs() >= 1.0;
                let target =
                    w.clip.and(w.layout_body).filter(resized).map(|e| [e.w, e.h].map(|v| (v as f64).round() / scale));
                v.fix_layout(target);
                // En una transición, la página se recorta a lo que se ve del panel (`motion::jobs`)
                // y se funde con él.
                let clip = w.clip.map(|c| pt([c.x, c.y, c.w, c.h]));
                v.set_holes(&holes_for(*id, clip));
                v.set_alpha(w.alpha);
            }
            if Some(*id) == focus && !w.editing() && !going {
                v.focus();
            } else {
                v.unfocus();
            }
        }
        // PiP de `agent-browser`: se coloca encima de los paneles y de cualquier otro `WebPane`.
        // Lo que asoma alrededor de la imagen de su visor es del color del terminal, como debajo.
        let pip_bg = {
            let [r, g, b, _] = self.theme.bg.0;
            [r, g, b, 1.0]
        };
        for (id, pip) in self.web_pips.iter_mut() {
            if Some(*id) != active_pip {
                if let Some(v) = pip.view.as_ref().filter(|v| v.in_host(&host)) {
                    v.hide();
                }
                continue;
            }
            if pip.view.is_none() && !pip.failed {
                pip.view = WebView::new(*id, pip_bg);
                match &pip.view {
                    Some(_) => pip.load(),
                    None => {
                        pip.failed = true;
                        failed = true;
                    },
                }
            }
            let Some(v) = &pip.view else { continue };
            let b = pip.body;
            if v.error().is_some() || b.w < 1.0 || b.h < 1.0 {
                v.hide();
            } else {
                v.place(&host, snap(b, scale));
            }
            if pip.focused {
                v.focus();
            } else {
                v.unfocus();
            }
        }
        if failed {
            self.toast(i18n::t(S::WebNoWebKit));
        }
    }

    /// Un agente usa el navegador `id` (herramientas MCP): se crea su página si aún no existe y,
    /// durante `DRIVE_FOR`, WebKit la trata como visible aunque no se vea (otra pestaña, plegada,
    /// tapada por el panel de cambios, la ventana detrás de otra app…), así que pinta, anima,
    /// reproduce vídeo y saca capturas. Si no se ve, se aparca fuera de la ventana. Mientras, sin
    /// App Nap: con midterm detrás de otra app, `requestAnimationFrame` bajaría a ~4 fps.
    pub(super) fn web_drive(&mut self, id: usize) {
        if !self.web_create(id) {
            return;
        }
        let host = self.gfx.as_ref().and_then(|g| host_view(&g.window));
        let Some(v) = self.webs.get(&id).and_then(|w| w.view.as_ref()) else { return };
        // Su barra dice que la usa un agente (`webpane::Info::agent`).
        if v.driven().is_none() {
            self.redraw_pane(id);
        }
        v.drive(Instant::now() + DRIVE_FOR);
        if self.web_auto.awake.is_none() {
            self.web_auto.awake = web::Awake::new("An agent is using the browser");
        }
        if !v.shown() && !v.parked() {
            if let Some(host) = &host {
                v.park(host);
            }
        }
    }

    /// Suelta las páginas que ningún agente usa desde hace `DRIVE_FOR` (sin verse, vuelven a
    /// pararse, como una pestaña de fondo). Cuándo volver a mirar.
    pub(super) fn web_drive_wake(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut next: Option<Instant> = None;
        for (id, v) in self.webs.iter().filter_map(|(id, w)| Some((id, w.view.as_ref()?))) {
            match v.driven() {
                Some(t) if t <= now => {
                    v.release();
                    self.redraw_pane(*id);
                },
                Some(t) => next = Some(next.map_or(t, |n| n.min(t))),
                None => {},
            }
        }
        if next.is_none() {
            self.web_auto.awake = None;
        }
        next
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
        if self.web_pips.contains_key(&pane) {
            match ev {
                web::Event::Changed => {
                    if let Some(v) = self.web_pips.get(&pane).and_then(|p| p.view.as_ref()) {
                        v.ack();
                    }
                    self.redraw();
                },
                web::Event::Focused => {
                    for (id, p) in self.web_pips.iter_mut() {
                        p.focused = *id == pane;
                    }
                    self.redraw();
                },
                web::Event::Popup(url) => {
                    if is_local(&url) {
                        if let Some(p) = self.web_pips.get_mut(&pane) {
                            p.url = url.clone();
                            if let Some(v) = &p.view {
                                v.load(&url);
                            }
                        }
                        self.redraw();
                    } else if crate::urls::safe_to_open(&url) {
                        // Solo web: `window.open('smb://…')` o `file:` abrirían otras apps.
                        platform::open(&url);
                    }
                },
                web::Event::PickCancelled | web::Event::Picked(_) => {},
            }
            return;
        }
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
                } else if crate::urls::safe_to_open(&url) {
                    // Solo web: la página decide el esquema (`smb:`, `vscode:`, `file:`…).
                    platform::open(&url);
                }
            },
            web::Event::PickCancelled => {
                if let Some(w) = self.webs.get_mut(&pane) {
                    w.picking = false;
                }
                self.redraw_pane(pane);
            },
            web::Event::Picked(payload) => {
                // Solo si lo has pedido tú (⌘ clic en «Apunta y pide»): el manejador de mensajes lo
                // ve cualquier página y sus marcos, y esto acaba escrito en el agente con Enter.
                let asked = self.webs.get_mut(&pane).is_some_and(|w| std::mem::take(&mut w.picking));
                self.redraw_pane(pane);
                if !asked {
                    return;
                }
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
        if let Some(target) = self.agent_in_active_tab() {
            // Mientras espera una respuesta (un permiso), el Enter del final la daría por ti: el
            // mensaje se queda en la cola y sale cuando acabe el turno.
            if self.pane_waiting(target) {
                let queued = self.queue.push(target, prompt);
                self.toast(i18n::t(if queued { S::WebPickQueued } else { S::QueueFull }));
                self.redraw();
                return;
            }
            match self.prompt_agent(target, &prompt) {
                Ok(()) => {
                    self.focus_pane(target);
                    self.toast(i18n::t(S::WebPickSent));
                    self.redraw();
                    return;
                },
                Err(S::DiffNoAgent) => {},
                Err(why) => return self.toast(i18n::t(why)),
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
                self.close_pane_by_hand(id);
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
            WebIntent::External(u) => {
                if crate::urls::safe_to_open(&u) {
                    platform::open(&u);
                }
            },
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
        if let Some(pip_id) = self.active_pip_id().filter(|id| self.web_pips.get(id).is_some_and(|p| p.focused)) {
            let (alt, ctrl) = (self.mods.alt_key(), self.mods.control_key());
            let key = match ev.key_without_modifiers().as_ref() {
                Key::Character(s) => s.to_lowercase(),
                _ => return false,
            };
            if !alt && !ctrl {
                match key.as_str() {
                    "r" => {
                        if let Some(p) = self.web_pips.get(&pip_id) {
                            p.load();
                        }
                        self.redraw();
                        return true;
                    },
                    "w" => {
                        self.web_pip_dismiss(pip_id);
                        return true;
                    },
                    "=" | "+" | "-" | "0" => {
                        if let Some(v) = self.web_pips.get(&pip_id).and_then(|p| p.view.as_ref()) {
                            let z = match key.as_str() {
                                "0" => 1.0,
                                "-" => v.zoom() - ZOOM_STEP,
                                _ => v.zoom() + ZOOM_STEP,
                            };
                            let z = (z.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1) * 10.0).round() / 10.0;
                            v.set_zoom(z);
                            self.toast(i18n::tf(S::WebZoom, &[&((z * 100.0).round() as i32)]));
                            self.redraw();
                            return true;
                        }
                    },
                    _ => {},
                }
            }
        }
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
        if matches!(ev.logical_key, Key::Named(winit::keyboard::NamedKey::Escape)) {
            if let Some(pip_id) = self.active_pip_id() {
                if self.web_pips.get(&pip_id).is_some_and(|p| p.expanded) {
                    self.web_pip_toggle_expand(pip_id);
                    return true;
                }
            }
        }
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

    // ───────────────────────── PiP de agent-browser ─────────────────────────

    fn web_pip_dismiss(&mut self, id: usize) {
        if let Some(pip) = self.web_pips.remove(&id) {
            self.web_auto.pip_dismissed.insert((pip.owner, pip.port));
            self.redraw();
        }
    }

    /// Amplía o reduce el PiP. Al desexpandirlo, si `agent-browser` ya no está en uso (sin
    /// sesiones o servidor detenido), se cierra automáticamente.
    fn web_pip_toggle_expand(&mut self, id: usize) {
        let should_close = {
            let Some(pip) = self.web_pips.get_mut(&id) else { return };
            pip.toggle_expand();
            !pip.expanded && (pip.server_gone || pip.idle_since.is_some_and(|t| t.elapsed() >= PIP_IDLE_CLOSE))
        };
        if should_close {
            self.web_pips.remove(&id);
        }
        self.redraw();
    }

    fn web_pip_intent(&mut self, id: usize, intent: PipIntent) {
        let Some(pip) = self.web_pips.get_mut(&id) else { return };
        match intent {
            PipIntent::None => return,
            PipIntent::Redraw => {},
            PipIntent::Close => {
                self.web_pip_dismiss(id);
                return;
            },
            PipIntent::Reload => pip.load(),
            PipIntent::ToggleExpand => {
                self.web_pip_toggle_expand(id);
                return;
            },
            PipIntent::External(u) => {
                if crate::urls::safe_to_open(&u) {
                    platform::open(&u);
                }
            },
            PipIntent::FocusPage => {
                pip.focused = true;
            },
        }
        self.redraw();
    }

    pub(super) fn web_pip_interacting(&self) -> bool {
        let Some(id) = self.active_pip_id() else { return false };
        self.web_pips.get(&id).is_some_and(|p| p.interacting())
    }

    pub(super) fn web_pip_contains(&self, x: f32, y: f32) -> bool {
        if self.palette.is_some() || self.prefs.is_some() || self.remote.card.is_some() || self.diff_covers() {
            return false;
        }
        let Some(id) = self.active_pip_id() else { return false };
        let scale = self.gfx.as_ref().map(|g| g.scale).unwrap_or(1.0);
        self.web_pips.get(&id).is_some_and(|p| p.contains_hit(x, y, scale))
    }

    pub(super) fn web_pip_release(&mut self) -> bool {
        let Some(id) = self.active_pip_id() else { return false };
        let released = self.web_pips.get_mut(&id).is_some_and(|p| p.release());
        if released {
            self.redraw();
        }
        released
    }

    pub(super) fn web_pip_leave(&mut self) -> bool {
        let Some(id) = self.active_pip_id() else { return false };
        let Some(pip) = self.web_pips.get_mut(&id) else { return false };
        if pip.interacting() {
            return false;
        }
        pip.leave()
    }

    pub(super) fn web_pip_mouse_move(&mut self, x: f32, y: f32) -> bool {
        if self.palette.is_some() || self.prefs.is_some() || self.remote.card.is_some() || self.diff_covers() {
            return false;
        }
        let Some(id) = self.active_pip_id() else { return false };
        let Some(area) = self.pip_area() else { return false };
        let scale = self.gfx.as_ref().map(|g| g.scale).unwrap_or(1.0);
        let Some(pip) = self.web_pips.get_mut(&id) else { return false };
        let inside = pip.contains_hit(x, y, scale);
        if !inside {
            if pip.leave() {
                self.redraw();
            }
            return false;
        }
        let (changed, icon) = pip.mouse_move(x, y, area, scale);
        let on_page = !pip.interacting()
            && !pip.on_resize_edge()
            && pip.view.as_ref().is_some_and(|v| v.shown())
            && pip.body.contains(x, y);
        if changed {
            self.redraw();
        }
        if !on_page {
            self.set_cursor_icon(icon);
        }
        if self.hovered_block.take().is_some()
            | self.hovered_link.take().is_some()
            | self.hovered_divider.take().is_some()
        {
            self.redraw();
        }
        true
    }

    pub(super) fn web_pip_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        if self.palette.is_some() || self.prefs.is_some() || self.remote.card.is_some() || self.diff_covers() {
            return false;
        }
        let Some(id) = self.active_pip_id() else { return false };
        let (x, y) = self.mouse.pos;
        if state == ElementState::Released {
            let released = self.web_pips.get_mut(&id).is_some_and(|p| p.release());
            if released {
                self.redraw();
                return true;
            }
            return false;
        }
        let Some(area) = self.pip_area() else { return false };
        let scale = self.gfx.as_ref().map(|g| g.scale).unwrap_or(1.0);
        let Some(pip) = self.web_pips.get_mut(&id) else { return false };
        let inside = pip.contains_hit(x, y, scale);
        if !inside {
            return false;
        }
        if button != MouseButton::Left {
            return true;
        }
        let info = pip.info();
        let intent = pip.press(x, y, area, scale, &info);
        self.web_pip_intent(id, intent);
        true
    }

    /// El botón del PiP visible que tiene el ratón encima (se enciende como los de las tarjetas).
    pub(super) fn web_pip_hover(&self) -> Option<crate::webpip::Hit> {
        let id = self.active_pip_id()?;
        self.web_pips.get(&id)?.hovered()
    }

    pub(super) fn web_pip_scroll(&self) -> bool {
        if self.palette.is_some() || self.prefs.is_some() || self.remote.card.is_some() || self.diff_covers() {
            return false;
        }
        let Some(id) = self.active_pip_id() else { return false };
        let (x, y) = self.mouse.pos;
        self.web_pips.get(&id).is_some_and(|p| p.expanded || p.rect.contains(x, y))
    }

    fn web_open_pip(&mut self, owner: usize, pid: u32, port: u16, url: String) {
        self.ensure_web_notify();
        if let Some(pip) = self.web_pips.values_mut().find(|p| p.owner == owner && p.port == port) {
            pip.pid = pid;
            pip.idle_since = None;
            pip.server_gone = false;
            if pip.url != url {
                pip.url = url.clone();
                pip.load();
            }
            self.redraw();
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.web_pips.insert(id, WebPip::new(owner, pid, port, url));
        self.redraw();
    }

    // ───────────────────────── El navegador de `agent-browser`, solo ─────────────────────────
    // Los servidores web no se abren solos: sus direcciones se pulsan en la salida (ver `urls`).

    /// Cuándo volver a mirar los puertos de los terminales con algo en marcha (de todas las
    /// ventanas), por si uno es `agent-browser`. Sin ninguno, no se mira nada.
    pub(super) fn web_auto_wake(&mut self) -> Option<Instant> {
        // Si el terminal dueño de un PiP ya no existe, cerrarlo.
        let before = self.web_pips.len();
        self.web_pips.retain(|_, pip| self.panes.contains_key(&pip.owner));
        if self.web_pips.len() != before {
            self.redraw();
        }
        if self.web_auto.in_flight {
            return None;
        }
        // Sin terminales ocupados no hay temporizador: lo que arranca un servidor escribe en su
        // terminal, y cualquier evento vuelve a pasar por aquí. Con un PiP abierto se sigue
        // comprobando para cerrarlo en cuanto `agent-browser` deje de usarse.
        let now = Instant::now();
        if let Some(last) = self.web_auto.last {
            if now < last + AUTO_EVERY {
                return (self.web_auto.busy || !self.web_pips.is_empty()).then_some(last + AUTO_EVERY);
            }
        }
        self.web_auto.last = Some(now);
        let mut roots = Vec::new();
        for win in self.windows() {
            for tab in win.tabs {
                tab.root.visit_panes(&mut |id| {
                    if let Some(p) = self.panes.get(&id) {
                        if p.has_foreground_process() {
                            roots.push(p.pid());
                        }
                    }
                });
            }
        }
        // Incluir las shells que tienen un PiP abierto aunque ya no haya proceso en primer plano, y
        // el propio servidor: `agent-browser` lo deja colgando de launchd en cuanto termina la
        // orden que lo arrancó, y bajo la shell ya no se encuentra.
        for pip in self.web_pips.values() {
            let shell = self.panes.get(&pip.owner).map(|p| p.pid());
            for pid in shell.into_iter().chain([pip.pid]) {
                if !roots.contains(&pid) {
                    roots.push(pid);
                }
            }
        }
        self.web_auto.busy = !roots.is_empty();
        if roots.is_empty() {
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
        let shells = self.pane_shells();
        let mut agent_live: HashSet<(usize, u16)> = HashSet::new();
        let mut pips_changed = false;

        for port in list.iter().filter(|p| !p.system && wanted(p)) {
            let owner = port.ancestors.iter().find_map(|pid| shells.iter().find(|(s, _)| s == pid).map(|(_, id)| *id));
            // El servidor de un PiP ya abierto, aunque ya no cuelgue de su shell.
            let owner = owner.or_else(|| self.web_pips.values().find(|p| p.pid == port.pid).map(|p| p.owner));
            let Some(owner) = owner else {
                continue;
            };
            if port.is_agent_browser() {
                agent_live.insert((owner, port.port));
                match port.active_sessions {
                    Some(false) => {
                        // Sin sesiones activas: permitir que vuelva a abrirse cuando empiece otra,
                        // y cerrar el PiP abierto tras el margen de inactividad (solo si no está
                        // ampliado; si está ampliado, se cerrará al desexpandirlo).
                        self.web_auto.pip_dismissed.remove(&(owner, port.port));
                        if let Some(pip) = self.web_pips.values_mut().find(|p| p.owner == owner && p.port == port.port)
                        {
                            pip.server_gone = false;
                            let since = *pip.idle_since.get_or_insert_with(Instant::now);
                            if !pip.expanded && !pip.interacting() && since.elapsed() >= PIP_IDLE_CLOSE {
                                let port_num = pip.port;
                                self.web_pips.retain(|_, p| !(p.owner == owner && p.port == port_num));
                                pips_changed = true;
                            }
                        }
                    },
                    _ => {
                        // Con sesiones activas (o servidor sin `/api/sessions`): abrir o mantener PiP.
                        if !self.web_auto.pip_dismissed.contains(&(owner, port.port)) {
                            self.web_open_pip(owner, port.pid, port.port, port.url());
                        }
                    },
                }
            }
        }

        // Si el servidor de un PiP ha dejado de escuchar: cerrarlo al momento si está en PiP; si
        // está ampliado, mantenerlo abierto y cerrarlo en cuanto se desexpanda.
        let before = self.web_pips.len();
        self.web_pips.retain(|_, pip| {
            if agent_live.contains(&(pip.owner, pip.port)) {
                true
            } else if pip.expanded {
                pip.server_gone = true;
                true
            } else {
                false
            }
        });
        self.web_auto.pip_dismissed.retain(|k| agent_live.contains(k));
        if self.web_pips.len() != before {
            pips_changed = true;
        }
        if pips_changed {
            self.redraw();
        }
    }
}

/// Lo que queda fuera de `clip` (x, y, ancho, alto en puntos), como huecos sin redondeo: cuatro
/// bandas que llegan bien lejos, para que tapen toda la página que se salga de él.
/// La caja (en píxeles) en puntos, en píxeles enteros: con medio píxel, WebKit deja la última
/// columna con su color de fondo (una raya junto al relleno mientras se mueve). El ancho y el alto
/// se redondean aparte del sitio, para que moverla no le cambie el tamaño (y no se vuelva a maquetar).
fn snap(b: Rect, scale: f64) -> [f64; 4] {
    [b.x, b.y, b.w, b.h].map(|v| (v as f64).round() / scale)
}

fn outside_of([x, y, w, h]: [f64; 4]) -> Vec<crate::web::Hole> {
    const FAR: f64 = 1.0e5;
    vec![
        ([x - FAR, y - FAR, 2.0 * FAR, FAR], 0.0),
        ([x - FAR, y + h, 2.0 * FAR, FAR], 0.0),
        ([x - FAR, y, FAR, h], 0.0),
        ([x + w, y, FAR, h], 0.0),
    ]
}

/// Guarda la captura PNG del `WKWebView` y la recorta al rectángulo seleccionado (+ margen)
/// usando `sips` nativo de macOS. Devuelve la ruta al PNG temporal.
fn save_cropped_pick(png: &[u8], p: &web::PickPayload) -> Option<PathBuf> {
    use std::io::Write;
    let dir = {
        #[cfg(unix)]
        {
            ffi::proc::user_temp_dir().unwrap_or_else(std::env::temp_dir)
        }
        #[cfg(not(unix))]
        {
            std::env::temp_dir()
        }
    };
    let mut tmp =
        tempfile::Builder::new().prefix("midterm-pick-").suffix(".png").rand_bytes(8).tempfile_in(&dir).ok()?;
    tmp.write_all(png).ok()?;
    tmp.flush().ok()?;
    let (_, path) = tmp.keep().ok()?;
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

#[cfg(feature = "bench")]
impl App {
    /// Banco: una tecla (`t`, `c`, `l`, `escape`…, con `cmd`, `shift`, `alt` o `ctrl` separados
    /// por `+`) como `NSEvent` a la ventana actual, por el mismo camino que una de verdad pero sin
    /// salir del proceso.
    pub(super) fn bench_webkey(&mut self, key: &str, mods: &str) {
        if let Some(g) = self.gfx.as_ref() {
            super::native::send_key(&g.window, key, mods);
        }
    }

    /// Banco: un clic como `NSEvent` en un punto de la ventana actual (lo recibe la página si la
    /// hay ahí, con su gesto de usuario).
    pub(super) fn bench_webclick(&mut self, x: f64, y: f64) {
        if let Some(g) = self.gfx.as_ref() {
            super::native::send_click(&g.window, x, y);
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
        if let Some(visible) = self.gfx.as_ref().and_then(|g| super::native::window_visible(&g.window)) {
            eprintln!("webstate window_visible={visible}");
        }
        for (id, w) in &self.webs {
            let v = w.view.as_ref();
            eprintln!(
                "webstate pane={id} focused={} page_focus={} editing={} shown={} parked={} driven={} url={:?} tabs={} color={:?}",
                focused == Some(*id),
                v.is_some_and(|v| v.focused()),
                w.editing(),
                v.is_some_and(|v| v.shown()),
                v.is_some_and(|v| v.parked()),
                v.is_some_and(|v| v.driven().is_some()),
                v.and_then(|v| v.url()),
                self.tabs.len(),
                v.and_then(|v| v.page_color()),
            );
        }
        for (id, p) in &self.web_pips {
            eprintln!(
                "webstate pip={id} owner={} pid={} port={} expanded={} shown={} url={:?}",
                p.owner,
                p.pid,
                p.port,
                p.expanded,
                p.view.as_ref().is_some_and(|v| v.shown()),
                p.url,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert!(
            is_local("http://localhost:3000/x")
                && is_local("http://127.0.0.1:8000")
                && is_local("http://app.localhost")
                && is_local("http://[::1]/")
                && is_local("http://[::1]:3000/")
        );
        assert!(
            !is_local("https://midu.dev")
                && !is_local("about:blank")
                && !is_local("file://localhost/etc/passwd")
                && !is_local("smb://localhost/share")
                && !is_local("https://localhost:80@evil.example/")
                && !is_local("javascript://localhost/%0aalert(1)")
        );
    }
}
