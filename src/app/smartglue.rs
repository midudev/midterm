//! Los paneles inteligentes (agentes, puertos y procesos) dentro de la App: abrirlos como paneles de la
//! pestaña, prepararles los datos de todas las ventanas, repartirles el teclado y el ratón, y los
//! avisos de los agentes (dentro de la ventana o, con la app detrás, del sistema).

use super::*;
use crate::agentstatus::{self, State};
use crate::ports::{Port, Watcher};
use crate::smart::{self, AgentRow, BarState, Intent, Kind, Notice, PortRow, ProcRow, SmartPane};

/// Cada cuánto se vuelven a leer los puertos mientras se ve su panel.
const PORTS_EVERY: Duration = Duration::from_secs(3);
/// Al parar un servidor se mira cada poco si ya ha soltado el puerto (barato: solo sus
/// descriptores) y, si no termina por las buenas, se mata.
const STOP_POLL: Duration = Duration::from_millis(40);
const STOP_FORCE_AFTER: Duration = Duration::from_secs(2);
const STOP_GIVE_UP: Duration = Duration::from_secs(4);
/// Una lectura que empezó antes de que muriera aún lo trae: se ignora durante este rato.
const STOPPED_FOR: Duration = Duration::from_secs(5);
/// Destello del panel al que se va: se enciende rápido y se apaga despacio.
const FLASH_IN: Duration = Duration::from_millis(90);
const FLASH_OUT: Duration = Duration::from_millis(650);
/// Paso entre frames del destello.
const FLASH_FRAME: Duration = Duration::from_millis(16);

/// Los puertos en escucha: el hilo que los lee y la última lectura.
#[derive(Default)]
pub(super) struct PortsState {
    watcher: Option<Watcher>,
    pub(super) list: Vec<Port>,
    loaded: bool,
    in_flight: bool,
    last: Option<Instant>,
    soon: Option<Instant>,
    /// Servidores que se están parando.
    stopping: Vec<Stopping>,
    /// Los que ya han terminado y cuándo (para no resucitarlos con una lectura vieja).
    stopped: Vec<(u32, Instant)>,
}

struct Stopping {
    pid: u32,
    port: u16,
    name: String,
    since: Instant,
    /// Ya se le ha mandado `SIGKILL`.
    forced: bool,
}

impl App {
    pub(super) fn smart_in_tab(&self, tab: &Tab, kind: Kind) -> Option<usize> {
        tab.root.find_pane(&|id| self.smart.get(&id).is_some_and(|s| s.kind == kind))
    }

    /// El panel de ese tipo en la pestaña que se ve, si está.
    pub(super) fn smart_here(&self, kind: Kind) -> Option<usize> {
        self.tabs.get(self.active).and_then(|t| self.smart_in_tab(t, kind))
    }

    /// El panel del terminal que hace de «actual» con un panel inteligente enfocado: el enfocado
    /// si es un terminal y, si no, el primero de la pestaña (para la carpeta de una pestaña nueva…).
    pub(super) fn term_pane(&self) -> Option<&Pane> {
        if let Some(p) = self.focused_pane() {
            return Some(p);
        }
        let id = self.tabs.get(self.active)?.root.find_pane(&|id| self.panes.contains_key(&id))?;
        self.panes.get(&id)
    }

    /// `midterm --agents --ports`: la ventana se abre ya con esos paneles.
    pub fn start_with_panels(&mut self, panels: Vec<Kind>) {
        self.initial_panels = panels;
    }

    /// Botón de la barra: abre el panel en la pestaña, o lo cierra si ya está.
    pub(super) fn toggle_smart(&mut self, kind: Kind) {
        match self.smart_here(kind) {
            Some(id) => self.close_pane(id),
            None => self.open_smart(kind),
        }
    }

    /// Atajo (como ⌘E): lo abre; si ya está, le da el foco; si ya lo tenía, lo cierra.
    pub(super) fn smart_shortcut(&mut self, kind: Kind) {
        match self.smart_here(kind) {
            Some(id) if self.focused_id() == Some(id) => self.close_pane(id),
            Some(id) => self.focus_pane(id),
            None => self.open_smart(kind),
        }
    }

    /// Pone el panel en la pestaña: una columna a la derecha de todo o, si ya hay otro panel
    /// inteligente, en su columna, en este orden de arriba abajo: agentes, puertos y procesos.
    fn open_smart(&mut self, kind: Kind) {
        if self.tabs.get(self.active).is_none() {
            return;
        }
        const ORDER: [Kind; 3] = [Kind::Agents, Kind::Ports, Kind::Procs];
        let rank = |k: Kind| ORDER.iter().position(|o| *o == k).unwrap_or(0);
        let open: Vec<(Kind, usize)> =
            ORDER.iter().filter(|k| **k != kind).filter_map(|k| self.smart_here(*k).map(|id| (*k, id))).collect();
        // Debajo del último que va antes que él o, si no hay, encima del primero que va después.
        let other = open
            .iter()
            .rev()
            .find(|(k, _)| rank(*k) < rank(kind))
            .map(|(_, id)| (*id, false))
            .or_else(|| open.iter().find(|(k, _)| rank(*k) > rank(kind)).map(|(_, id)| (*id, true)));
        let id = self.next_id;
        self.next_id += 1;
        self.smart.insert(id, SmartPane::new(kind));
        let (content, gap, cw) =
            (self.layout.content, self.layout.sizes.gap, self.gfx.as_ref().map_or(8.0, |g| g.fonts.cell_w));
        let tab = &mut self.tabs[self.active];
        // Lo has abierto tú: con un panel ampliado se restaura la pestaña para que se vea.
        tab.maximized = None;
        match other {
            Some((o, before)) => {
                tab.root.insert(o, Node::leaf(id), false, before);
            },
            None => {
                // Unas 56 columnas, sin dejar al terminal con menos de 40.
                let total = (content.w - gap).max(1.0);
                let want = (total * 0.34).clamp(46.0 * cw, 64.0 * cw).min(total - 40.0 * cw);
                let ratio = if want > 20.0 * cw { ((total - want) / total).clamp(0.3, 0.85) } else { 0.5 };
                let old = std::mem::replace(&mut tab.root.tree, Node::leaf(usize::MAX));
                tab.root.tree = Node::Split { horizontal: true, ratio, a: Box::new(old), b: Box::new(Node::leaf(id)) };
            },
        }
        tab.focused = id;
        self.structure_changed();
        match kind {
            Kind::Ports => self.request_ports(false),
            Kind::Agents => crate::notify::request_permission(),
            Kind::Procs => self.request_procs(),
        }
    }

    /// Ya no quedan terminales en la pestaña del panel `id` (que se acaba de cerrar): los paneles
    /// inteligentes no se quedan solos, la pestaña se cierra.
    pub(super) fn close_orphan_tab(&mut self) {
        let orphan = self.tabs.iter().position(|t| {
            let mut ids = Vec::new();
            t.root.panes(&mut ids);
            !ids.is_empty() && ids.iter().all(|id| self.smart.contains_key(id) || self.webs.contains_key(id))
        });
        if let Some(ti) = orphan {
            self.close_tab(ti);
        }
    }

    // ───────────────────────── Datos ─────────────────────────

    /// Los agentes de todas las ventanas, agrupados por carpeta y lo que te necesita primero, y si
    /// alguno ha terminado sin que lo vieras.
    pub(super) fn agent_rows(&self) -> (Vec<AgentRow>, bool) {
        let now = Instant::now();
        let mut out = Vec::new();
        let mut unseen = false;
        for win in self.windows() {
            for (ti, tab) in win.tabs.iter().enumerate() {
                tab.root.visit_panes(&mut |id| {
                    let Some(p) = self.panes.get(&id) else { return };
                    if !p.may_have_agent() {
                        return;
                    }
                    let Some(status) = agentstatus::status(&p.shared.lock(), p.agent, now) else { return };
                    if matches!(status.state, State::Done(_)) && tab.activity.is_some() {
                        unseen = true;
                    }
                    let here = win.current && ti == win.active && !tab.root.is_folded(id);
                    let current = here && id == tab.focused;
                    let topic = super::pane_topic(p);
                    out.push(AgentRow { pane: id, status, project: p.cwd_label.clone(), topic, here, current });
                });
            }
        }
        // Con el foco en un panel sin agente (un terminal al lado, el propio panel de agentes),
        // los de la pestaña activa.
        if !out.iter().any(|a| a.current) {
            for a in out.iter_mut().filter(|a| a.here) {
                a.current = true;
            }
        }
        smart::group_agents(&mut out, &self.sidebar_usage);
        (out, unseen)
    }

    /// Los puertos, con el panel de midterm que lanzó cada uno (si lo lanzó uno).
    pub(super) fn port_rows<'a>(&self, list: &'a [Port]) -> Vec<PortRow<'a>> {
        let shells = self.pane_shells();
        let home = config::home_dir();
        list.iter()
            .map(|port| {
                let owner = port.ancestors.iter().find_map(|pid| shells.iter().find(|(s, _)| s == pid));
                let project = port.cwd.as_deref().map_or_else(String::new, |c| procglue::short_path(&home, c));
                PortRow { port, pane: owner.map(|(_, id)| *id), project }
            })
            .collect()
    }

    /// Versión ligera de `bar_state` cuando ni la barra lateral ni el panel de agentes están
    /// visibles: evita clonar textos, construir `Vec<AgentRow>` y ordenarlos en cada frame.
    pub(super) fn bar_state_fast(&self) -> (BarState, bool) {
        let now = Instant::now();
        let mut waiting = 0usize;
        let mut unseen = false;
        let mut working = false;
        let mut any = false;
        for win in self.windows() {
            for tab in win.tabs {
                tab.root.visit_panes(&mut |id| {
                    let Some(p) = self.panes.get(&id) else { return };
                    if !p.may_have_agent() {
                        return;
                    }
                    let Some(status) = agentstatus::status(&p.shared.lock(), p.agent, now) else { return };
                    any = true;
                    match status.state {
                        State::Waiting => waiting += 1,
                        State::Working => working = true,
                        State::Done(_) if tab.activity.is_some() => unseen = true,
                        _ => {},
                    }
                });
            }
        }
        (
            BarState {
                agents_open: self.smart_here(Kind::Agents).is_some(),
                ports_open: self.smart_here(Kind::Ports).is_some(),
                procs_open: self.smart_here(Kind::Procs).is_some(),
                waiting,
                unseen,
                working,
            },
            any,
        )
    }

    pub(super) fn bar_state(&self, agents: &[AgentRow], unseen: bool) -> BarState {
        BarState {
            agents_open: self.smart_here(Kind::Agents).is_some(),
            ports_open: self.smart_here(Kind::Ports).is_some(),
            procs_open: self.smart_here(Kind::Procs).is_some(),
            waiting: agents.iter().filter(|a| a.status.state == State::Waiting).count(),
            unseen,
            working: agents.iter().any(|a| a.status.state == State::Working),
        }
    }

    /// Lo que dibuja un panel inteligente plegado (una pestaña vertical).
    pub(super) fn smart_folded_status(kind: Kind, bar: &BarState) -> Activity {
        if kind != Kind::Agents {
            return Activity::Idle;
        }
        if bar.waiting > 0 {
            Activity::Waiting
        } else if bar.working {
            Activity::Busy
        } else {
            Activity::Idle
        }
    }

    pub(super) fn smart_data<'a>(
        &self,
        agents: &'a [AgentRow],
        ports: &'a [PortRow<'a>],
        procs: &'a [ProcRow<'a>],
        stopping: &'a [u32],
        spin: u64,
    ) -> smart::Data<'a> {
        let (procs_loading, system) = self.procs_info();
        smart::Data {
            agents,
            ports,
            ports_loading: !self.ports.loaded,
            procs,
            procs_loading,
            system,
            stopping,
            now: Instant::now(),
            spin,
        }
    }

    /// Procesos que se están parando desde el panel de puertos o el de procesos (su fila lo
    /// indica en los dos).
    pub(super) fn ports_stopping(&self) -> Vec<u32> {
        self.ports.stopping.iter().map(|s| s.pid).chain(self.procs_stopping()).collect()
    }

    /// Que la siguiente lectura de puertos sea ya (un proceso ha terminado).
    pub(super) fn ports_soon(&mut self) {
        if self.wants_ports() {
            self.ports.soon = Some(Instant::now());
        }
    }

    /// Hay que leer los puertos: se ve su panel (sin tapar ni plegar) en alguna ventana visible.
    pub(super) fn wants_ports(&self) -> bool {
        self.windows().any(|w| {
            !w.occluded
                && !w.diff_covers
                && w.tabs
                    .get(w.active)
                    .is_some_and(|t| self.smart_in_tab(t, Kind::Ports).is_some_and(|id| !t.root.is_folded(id)))
        })
    }

    // ───────────────────────── Puertos ─────────────────────────

    pub(super) fn request_ports(&mut self, rescan: bool) {
        if self.ports.watcher.is_none() {
            let proxy = self.proxy.clone();
            self.ports.watcher = Watcher::spawn(move |list| {
                let _ = proxy.send_event(UserEvent::Ports(list));
            });
        }
        let Some(w) = &self.ports.watcher else { return };
        if rescan {
            w.rescan();
        } else {
            w.scan();
        }
        self.ports.in_flight = true;
    }

    pub(super) fn ports_loaded(&mut self, mut list: Vec<Port>) {
        let now = Instant::now();
        self.ports.stopped.retain(|(_, at)| now.duration_since(*at) < STOPPED_FOR);
        list.retain(|p| !self.ports.stopped.iter().any(|(pid, _)| *pid == p.pid));
        self.ports.list = list;
        self.ports.loaded = true;
        self.ports.in_flight = false;
        self.ports.last = Some(Instant::now());
        self.redraw_all();
    }

    /// Temporizadores de los paneles inteligentes de la ventana actual: lecturas de puertos,
    /// avisos que caducan, duraciones del panel de agentes y la confirmación de «parar».
    pub(super) fn smart_wake(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut wake: Option<Instant> = None;
        let mut at = |t: Instant| wake = Some(wake.map_or(t, |w: Instant| w.min(t)));
        // Antes que la lectura: un servidor que acaba de terminar pide una enseguida.
        if let Some(t) = self.stop_wake(now) {
            at(t);
        }
        if let Some(t) = self.procs_wake(now) {
            at(t);
        }
        if self.wants_ports() && !self.ports.in_flight {
            let due = self.ports.soon.or(self.ports.last.map(|t| t + PORTS_EVERY)).unwrap_or(now);
            if now >= due {
                self.ports.soon = None;
                self.request_ports(false);
            } else {
                at(due);
            }
        }
        // El aviso bajo el ratón espera a que salga.
        let held = if self.mouse.outside { None } else { self.notice_at(self.mouse.pos.0, self.mouse.pos.1) };
        let held = held.map(|(p, _)| p);
        let before = self.notices.len();
        self.notices.retain(|n| n.until > now || Some(n.pane) == held);
        // Mientras alguno entra, se va o cambia de hueco, un frame por paso.
        let moving = self.notices.iter().any(|n| n.animating(now, Some(n.pane) == held));
        if self.notices.len() != before || moving {
            self.redraw_all();
        }
        if moving {
            at(now + FLASH_FRAME);
        }
        // Y si no, hasta que al primero le toque irse.
        let leave = |n: &Notice| n.until.checked_sub(smart::NOTICE_OUT).unwrap_or(n.until);
        if let Some(t) = self.notices.iter().filter(|n| Some(n.pane) != held).map(leave).filter(|t| *t > now).min() {
            at(t);
        }
        if !self.occluded
            && (self.smart_here(Kind::Agents).is_some() || self.sidebar_width() > 0.0)
            && self.panes.values().any(|p| p.may_have_agent())
        {
            // Las duraciones solo cambian cada segundo por debajo de 60 s (`52s`); a partir del
            // minuto (`3m`, `2h`) basta con refrescar cada 30 s, salvo en agentes sin OSC que
            // pasan a reposo tras `QUIET`.
            let fast = self.panes.values().filter(|p| p.may_have_agent()).any(|p| {
                let Some(st) = agentstatus::status(&p.shared.lock(), p.agent, now) else { return false };
                (!st.precise && st.state == State::Working)
                    || st.since.is_some_and(|s| now.saturating_duration_since(s) < Duration::from_secs(60))
            });
            let step = if fast { Duration::from_secs(1) } else { Duration::from_secs(30) };
            let next = self.smart_tick.map_or(now, |t| t + step);
            if now >= next {
                self.smart_tick = Some(now);
                self.redraw();
                at(now + step);
            } else {
                at(next);
            }
        }
        wake
    }

    /// Para el servidor sin preguntar: `SIGTERM` y su fila dice «Parando…» hasta que suelta el
    /// puerto. Pedirlo otra vez mientras tanto lo mata ya.
    fn stop_port(&mut self, pid: u32) {
        if let Some(s) = self.ports.stopping.iter_mut().find(|s| s.pid == pid) {
            if !s.forced {
                s.forced = crate::ports::stop(pid, true);
            }
            return;
        }
        let (port, name) =
            self.ports.list.iter().find(|p| p.pid == pid).map_or((0, String::new()), |p| (p.port, p.process.clone()));
        if !crate::ports::stop(pid, false) {
            self.toast(i18n::tf(S::SmartStopFailed, &[&port]));
            self.ports.soon = Some(Instant::now());
            return;
        }
        self.ports.stopping.push(Stopping { pid, port, name, since: Instant::now(), forced: false });
        self.redraw_all();
    }

    /// Mira si los servidores que se paran ya han terminado: su fila se va en el momento (sin
    /// esperar a la siguiente lectura) y, si se resisten, se matan. Devuelve cuándo volver a mirar.
    fn stop_wake(&mut self, now: Instant) -> Option<Instant> {
        if self.ports.stopping.is_empty() {
            return None;
        }
        let mut done = Vec::new();
        let mut failed = Vec::new();
        self.ports.stopping.retain_mut(|s| {
            if !crate::ports::listens(s.pid) {
                done.push((s.pid, s.port, std::mem::take(&mut s.name)));
                return false;
            }
            let waited = now.duration_since(s.since);
            if waited >= STOP_GIVE_UP {
                failed.push(s.port);
                return false;
            }
            if waited >= STOP_FORCE_AFTER && !s.forced {
                s.forced = crate::ports::stop(s.pid, true);
            }
            true
        });
        for (pid, port, name) in done {
            self.ports.list.retain(|p| p.pid != pid);
            self.ports.stopped.push((pid, now));
            self.toast(i18n::tf(S::SmartStopped, &[&port, &name]));
            self.ports.soon = Some(now);
        }
        for port in failed {
            self.toast(i18n::tf(S::SmartStopFailed, &[&port]));
            self.ports.soon = Some(now);
        }
        // Un frame por vuelta: el indicador de la fila se mueve y la que ha terminado se va.
        self.redraw_all();
        (!self.ports.stopping.is_empty()).then(|| now + STOP_POLL)
    }

    // ───────────────────────── Teclado y ratón ─────────────────────────

    /// Teclas con ⌘ que son de un panel inteligente enfocado (⌘⌫ en el de procesos). true si se
    /// las queda.
    pub(super) fn smart_cmd_key(&mut self, ev: &KeyEvent) -> bool {
        let Some(id) = self.focused_id() else { return false };
        let mods = self.mods;
        let Some(i) = self.smart.get_mut(&id).and_then(|s| s.procs_cmd_key(ev, mods)) else { return false };
        self.smart_intent(id, i);
        true
    }

    /// Teclas sin ⌘ con un panel inteligente enfocado. true si se las queda.
    pub(super) fn smart_key(&mut self, ev: &KeyEvent) -> bool {
        let Some(id) = self.focused_id().filter(|id| self.smart.contains_key(id)) else { return false };
        let mods = self.mods;
        let i = self.smart.get_mut(&id).map_or(Intent::None, |s| s.key(ev, mods));
        self.smart_intent(id, i);
        true
    }

    fn smart_at(&self, x: f32, y: f32) -> Option<usize> {
        self.pane_at(x, y).map(|(id, _)| id).filter(|id| self.smart.contains_key(id))
    }

    /// El aviso bajo `(x, y)` y qué parte de él.
    fn notice_at(&self, x: f32, y: f32) -> Option<(usize, smart::NoticePart)> {
        if !self.focused {
            return None;
        }
        let hit = self.notices_drawn.iter().find(|h| h.contains(x, y))?;
        Some((hit.pane, hit.part(x, y)?))
    }

    /// Clic en un aviso de agente: la X lo quita, Aprobar/Rechazar contestan sin cambiar de foco,
    /// y el resto lleva a su panel. true si era para un aviso.
    pub(super) fn notice_click(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        let Some((pane, part)) = self.notice_at(x, y).filter(|_| state == ElementState::Pressed) else {
            return false;
        };
        if button == MouseButton::Left {
            match part {
                smart::NoticePart::Close => {
                    self.notices.retain(|n| n.pane != pane);
                    self.redraw_all();
                },
                smart::NoticePart::Approve => self.respond_permission(pane, true),
                smart::NoticePart::Reject => self.respond_permission(pane, false),
                smart::NoticePart::Card => self.go_to_pane(pane),
            }
        }
        true
    }

    /// Aprueba (`Enter`) o rechaza (`Esc`) el permiso de un agente en segundo plano sin quitar
    /// el foco de donde está el usuario.
    pub(super) fn respond_permission(&mut self, pane: usize, approve: bool) {
        let name = self.notices.iter().find(|n| n.pane == pane).map(|n| n.name.clone()).unwrap_or_default();
        let bytes = if approve { vec![b'\r'] } else { vec![0x1b] };
        let sent = if let Some(p) = self.panes.get(&pane) {
            p.write(bytes);
            true
        } else {
            false
        };
        self.notices.retain(|n| n.pane != pane);
        crate::notify::clear(pane);
        if sent && !name.is_empty() {
            self.toast(i18n::tf(if approve { S::NoticeApproved } else { S::NoticeRejected }, &[&name]));
        }
        self.redraw_all();
    }

    /// Atajo rápido (`⌥⌘Y` / `⌥⌘N`): responde al primer aviso de permiso pendiente sin mover el foco.
    pub(super) fn respond_top_permission(&mut self, approve: bool) -> bool {
        let Some(pane) = self.notices.iter().find(|n| n.permission).map(|n| n.pane) else {
            return false;
        };
        self.respond_permission(pane, approve);
        true
    }

    /// El ratón entra en un aviso, en sus botones o sale. Mientras está encima no caduca; al salir le
    /// quedan unos segundos para no desaparecer de golpe.
    pub(super) fn hover_notice(&mut self, h: Option<(usize, smart::NoticePart)>) {
        if h == self.notice_hover {
            return;
        }
        if let Some((old, _)) = self.notice_hover.filter(|(p, _)| h.map(|(q, _)| q) != Some(*p)) {
            let min = Instant::now() + smart::NOTICE_GRACE;
            if let Some(n) = self.notices.iter_mut().find(|n| n.pane == old) {
                n.until = n.until.max(min);
            }
        }
        self.notice_hover = h;
        self.redraw();
    }

    /// Botón del ratón sobre un panel inteligente. true si era para él.
    pub(super) fn smart_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        if state != ElementState::Pressed {
            return false;
        }
        let Some(id) = self.smart_at(x, y) else { return false };
        if button != MouseButton::Left {
            return true;
        }
        if self.focused_id() != Some(id) {
            self.focus_pane(id);
        }
        let i = self.smart.get_mut(&id).map_or(Intent::None, |s| s.press(x, y));
        self.smart_intent(id, i);
        self.redraw();
        true
    }

    /// Ratón encima de un aviso o de un panel inteligente. true si era para ellos.
    pub(super) fn smart_mouse_move(&mut self, x: f32, y: f32) -> bool {
        let notice = self.notice_at(x, y);
        self.hover_notice(notice);
        let over = if notice.is_some() { None } else { self.smart_at(x, y) };
        if over != self.smart_hover {
            if let Some(old) = self.smart_hover.and_then(|o| self.smart.get_mut(&o)) {
                if old.leave() {
                    self.redraw();
                }
            }
            self.smart_hover = over;
        }
        if notice.is_some() {
            self.set_cursor_icon(CursorIcon::Pointer);
            return true;
        }
        let Some(id) = over else { return false };
        let Some(sp) = self.smart.get_mut(&id) else { return false };
        let (changed, icon) = sp.mouse_move(x, y);
        if changed {
            self.redraw();
        }
        self.set_cursor_icon(icon);
        if self.hovered_block.take().is_some() | self.hovered_link.take().is_some() {
            self.redraw();
        }
        true
    }

    /// Rueda o trackpad sobre un panel inteligente. true si era para él.
    pub(super) fn smart_scroll(&mut self, delta: MouseScrollDelta) -> bool {
        let (x, y) = self.mouse.pos;
        let Some(id) = self.smart_at(x, y) else { return false };
        let ch = self.gfx.as_ref().map_or(16.0, |g| g.fonts.cell_h);
        let dy = match delta {
            MouseScrollDelta::LineDelta(_, dy) => dy * 3.0 * ch,
            MouseScrollDelta::PixelDelta(p) => p.y as f32,
        };
        if self.smart.get_mut(&id).is_some_and(|s| s.wheel(dy)) {
            self.redraw();
        }
        true
    }

    fn smart_intent(&mut self, id: usize, i: Intent) {
        match i {
            Intent::None => {},
            Intent::Redraw => self.redraw(),
            Intent::Close => self.close_pane(id),
            Intent::Go(pane) => {
                // El foco se va al agente: su fila ya sale resaltada (`AgentRow::current`).
                if let Some(sp) = self.smart.get_mut(&id) {
                    sp.clear_selection();
                }
                self.go_to_pane(pane);
            },
            Intent::Archive(pane) => self.archive_agent(pane),
            // Esc, como al pulsarlo en el panel del agente (Claude Code y Codex paran el turno).
            Intent::Interrupt(pane) => {
                if let Some(p) = self.panes.get(&pane) {
                    p.write(vec![0x1b]);
                }
            },
            // En el navegador de midterm (su barra tiene el botón para abrirlo en el tuyo).
            Intent::Open(url) => self.web_open(&url),
            Intent::Copy(url) => {
                self.clipboard.set(&url);
                self.toast(i18n::tf(S::PathCopied, &[&url]));
            },
            Intent::Kill(pid) => self.stop_port(pid),
            Intent::StopProc(pid, force) => self.stop_proc(pid, force),
            Intent::Reload => self.request_ports(true),
            Intent::Unfocus => {
                let to = layout::neighbor(&self.layout.panes, id, Dir::Left)
                    .filter(|n| self.panes.contains_key(n))
                    .or_else(|| self.layout.panes.iter().map(|(p, _)| *p).find(|p| self.panes.contains_key(p)));
                if let Some(to) = to {
                    self.focus_pane(to);
                }
            },
        }
    }

    // ───────────────────────── Ir a un agente y avisos ─────────────────────────

    /// Trae al frente el panel: su ventana, su pestaña (desplegado) y el foco.
    pub(super) fn go_to_pane(&mut self, pane: usize) {
        // El aviso de una versión nueva no es de ningún panel: lleva a sus notas.
        if smart::is_news_key(pane) {
            return self.open_news(pane);
        }
        if !self.switch_to_pane(pane) {
            return;
        }
        if let Some(ti) = self.tabs.iter().position(|t| t.root.contains(pane)) {
            self.select_tab(ti);
            self.focus_pane(pane);
            self.flash = Some((pane, Instant::now()));
        }
        self.focus_window();
        self.notices.retain(|n| n.pane != pane);
        crate::notify::clear(pane);
        self.redraw_all();
    }

    /// Intensidad del destello ahora (0–1) y su panel, mientras dura.
    pub(super) fn flash_alpha(&self) -> Option<(usize, f32)> {
        let (pane, start) = self.flash.filter(|_| !self.occluded)?;
        let t = start.elapsed();
        let ease = |x: f32| {
            let x = x.clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
        let a = if t < FLASH_IN {
            ease(t.as_secs_f32() / FLASH_IN.as_secs_f32())
        } else {
            1.0 - ease((t - FLASH_IN).as_secs_f32() / FLASH_OUT.as_secs_f32())
        };
        (t < FLASH_IN + FLASH_OUT).then_some((pane, a))
    }

    /// Frames del destello: uno por paso mientras dura y el último para borrarlo.
    pub(super) fn flash_wake(&mut self) -> Option<Instant> {
        self.flash?;
        self.redraw();
        if self.flash_alpha().is_none() {
            self.flash = None;
            return None;
        }
        Some(Instant::now() + FLASH_FRAME)
    }

    /// ⌘J: al agente del último aviso o, si no hay, al que más te necesita y no estás viendo.
    pub(super) fn jump_to_agent(&mut self) {
        let target = self.notices.iter().find(|n| n.news.is_none()).map(|n| n.pane).or_else(|| {
            let (rows, _) = self.agent_rows();
            let pick = |f: &dyn Fn(&AgentRow) -> bool| rows.iter().find(|a| !a.here && f(a)).map(|a| a.pane);
            pick(&|a| a.status.state == State::Waiting).or_else(|| pick(&|a| matches!(a.status.state, State::Done(_))))
        });
        match target {
            Some(p) => self.go_to_pane(p),
            None => self.toast(i18n::t(S::SmartNoAgentWaiting)),
        }
    }

    /// Un agente te necesita (`done: None`) o ha terminado un turno. Si no lo estás viendo, se
    /// avisa: dentro de la ventana con midterm delante y, si no, con un aviso de macOS.
    pub(super) fn agent_event(&mut self, pane: usize, done: Option<(bool, f32)>) {
        if !self.switch_to_pane(pane) {
            return;
        }
        let folded = self.tabs.iter().any(|t| t.root.is_folded(pane));
        if self.focused && self.pane_visible(pane) && !folded {
            return;
        }
        let Some(p) = self.panes.get(&pane) else { return };
        let (st, screen_preview) = {
            let sh = p.shared.lock();
            let st = agentstatus::status(&sh, p.agent, Instant::now());
            let preview = extract_permission_preview(&sh.term);
            (st, preview)
        };
        let Some(st) = st else { return };
        let place = p.cwd_label.clone();
        let title = if place.is_empty() { st.name.clone() } else { format!("{} · {}", st.name, place) };
        let permission = done.is_none() && st.state == State::Waiting && st.kind.as_deref() == Some("permission");
        let detail = if permission {
            screen_preview.or_else(|| st.msg.clone())
        } else {
            None
        };
        let (state, text) = match done {
            Some((ok, secs)) => {
                let d = agentstatus::duration(Duration::from_secs_f32(secs.max(0.0)));
                (State::Done(ok), i18n::tf(if ok { S::SmartDoneIn } else { S::SmartFailedIn }, &[&d]))
            },
            None => {
                let mut text = agentstatus::state_text(&st).to_string();
                if let Some(msg) = &st.msg {
                    if detail.as_deref() != Some(msg.as_str()) {
                        text = format!("{text} · {msg}");
                    }
                }
                (State::Waiting, text)
            },
        };
        let app_active = self.windows().any(|w| w.focused);
        if app_active {
            self.notices.retain(|n| n.pane != pane);
            let born = Instant::now();
            let until = born + if permission { smart::NOTICE_PERM_FOR } else { smart::NOTICE_FOR };
            let notice = Notice {
                pane,
                agent: st.agent,
                name: st.name.clone(),
                place,
                text,
                permission,
                detail,
                state,
                until,
                born,
                slot: None,
                news: None,
            };
            self.notices.insert(0, notice);
            self.notices.truncate(3);
            self.redraw_all();
        } else {
            if self.cfg.agent_notifications {
                crate::notify::send(pane, &title, &text);
            }
            if done.is_none() {
                if let Some(g) = &self.gfx {
                    g.window.request_user_attention(Some(UserAttentionType::Informational));
                }
            }
        }
    }

    /// Lo que se ve en la ventana enfocada ya no necesita aviso.
    pub(super) fn prune_notices(&mut self) {
        if !self.focused {
            return;
        }
        let before = self.notices.len();
        let visible: Vec<usize> =
            self.layout.panes.iter().map(|(id, _)| *id).filter(|id| !self.layout.folded.contains(id)).collect();
        self.notices.retain(|n| !visible.contains(&n.pane));
        if self.notices.len() != before {
            self.redraw_all();
        }
        if let Some(id) = self.focused_id() {
            crate::notify::clear(id);
        }
    }

    /// Prepara los avisos de macOS (una vez, con la app ya creada).
    pub(super) fn init_notifications(&self) {
        let proxy = std::sync::Mutex::new(self.proxy.clone());
        crate::notify::init(move |pane| {
            if let Ok(p) = proxy.lock() {
                let _ = p.send_event(UserEvent::FocusPane(pane));
            }
        });
    }
}

/// Extrae una línea corta con el comando o acción que un agente pide aprobar en la pantalla visible.
fn extract_permission_preview(term: &alacritty_terminal::Term<crate::pane::EventProxy>) -> Option<String> {
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line, Point};
    let grid = term.grid();
    let rows = grid.screen_lines();
    let cols = grid.columns();
    let mut lines: Vec<String> = Vec::new();
    for r in 0..rows {
        let mut s = String::new();
        for c in 0..cols {
            let ch = grid[Point::new(Line(r as i32), Column(c))].c;
            s.push(ch);
        }
        let trimmed = s.trim_matches(|c: char| c.is_whitespace() || "│┃║╭╮╰╯┌┐└┘├┤┬┴┼─━═".contains(c)).trim();
        if !trimmed.is_empty() {
            lines.push(trimmed.to_owned());
        }
    }
    pick_permission_line(&lines)
}

fn pick_permission_line(lines: &[String]) -> Option<String> {
    let is_choice = |l: &str| {
        let low = l.to_lowercase();
        low.starts_with("do you want")
            || low.starts_with("allow ")
            || low.starts_with("esc to ")
            || low.starts_with("❯ 1.")
            || low.starts_with("> 1.")
            || low.starts_with("1. yes")
            || low.starts_with("2. yes")
            || low.starts_with("3. no")
            || low.starts_with("yes,")
            || low.starts_with("no,")
    };
    // Si aparece una pregunta de confirmación, miramos las líneas inmediatamente anteriores.
    let anchor = lines.iter().rposition(|l| {
        let low = l.to_lowercase();
        low.starts_with("do you want") || low.starts_with("❯ 1.") || low.starts_with("1. yes")
    });
    let search = match anchor {
        Some(idx) if idx > 0 => &lines[idx.saturating_sub(8)..idx],
        _ => &lines[lines.len().saturating_sub(8)..],
    };
    // Preferimos líneas de herramienta o comando (`Bash(...)`, `Edit(...)`, `$ ...`).
    if let Some(hit) = search.iter().rev().find(|l| {
        !is_choice(l)
            && (l.starts_with("Bash")
                || l.starts_with("Edit")
                || l.starts_with("Write")
                || l.starts_with("Read")
                || l.starts_with("Run")
                || l.starts_with("$ ")
                || l.starts_with("❯ "))
    }) {
        return Some(hit.chars().take(100).collect());
    }
    search.iter().rev().find(|l| !is_choice(l) && l.len() >= 3).map(|l| l.chars().take(100).collect())
}

#[cfg(test)]
mod permission_preview_tests {
    use super::pick_permission_line;

    #[test]
    fn extracts_command_above_confirmation_prompt() {
        let lines: Vec<String> = [
            "Bash command",
            "rm -rf dist && cargo test",
            "Do you want to proceed?",
            "❯ 1. Yes",
            "2. No",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(pick_permission_line(&lines).as_deref(), Some("Bash command"));
    }

    #[test]
    fn falls_back_to_nearest_action_line() {
        let lines: Vec<String> = [
            "npm run build -- --mode prod",
            "Do you want to proceed?",
            "1. Yes",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(pick_permission_line(&lines).as_deref(), Some("npm run build -- --mode prod"));
    }
}
