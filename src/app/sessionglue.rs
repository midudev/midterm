//! Guarda la sesión al salir (y cada poco mientras midterm está abierta, por si se cierra de
//! golpe) y la recupera al abrir: ventanas (y su sitio en la pantalla), pestañas, paneles y lo que
//! se veía en cada terminal. El formato y el texto de los terminales están en `crate::restore`.

use super::*;
use crate::restore::{self, BlockState, Frame, NodeState, Restored, Session, TabState, WinState};
use crate::smart::{Kind, SmartPane};
use winit::dpi::LogicalPosition;

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Agents => "agents",
        Kind::Ports => "ports",
        Kind::Procs => "procs",
    }
}

pub(super) fn kind_of(name: &str) -> Option<Kind> {
    match name {
        "agents" => Some(Kind::Agents),
        "ports" => Some(Kind::Ports),
        "procs" => Some(Kind::Procs),
        _ => None,
    }
}

/// Ni se recupera ni se guarda en las medidas del banco de pruebas (cada ejecución tiene que
/// empezar igual; `scripts/bench/lib.sh` siempre fija el tamaño), ni en una segunda midterm
/// (`restore::owned`).
fn enabled() -> bool {
    // Una invocación con --shell abre una sesión independiente de la habitual.
    #[cfg(windows)]
    if crate::pane::windows::SHELL.get().is_some() {
        return false;
    }
    std::env::var_os("MIDTERM_BENCH_SIZE").is_none() && restore::owned()
}

/// Cada cuánto, como mucho, se guarda la sesión con midterm abierta (si ha pasado algo).
const AUTOSAVE_EVERY: Duration = Duration::from_secs(10);

/// Autoguardado: mientras midterm está abierta, la sesión se guarda sola en cuanto pasan
/// `AUTOSAVE_EVERY` desde que ocurrió algo (sin eventos no despierta), para que un cierre de golpe
/// no se lleve las pestañas ni las conversaciones. Solo se vuelve a volcar lo que se ve en los
/// terminales que han escrito algo desde la vez anterior.
#[derive(Default)]
pub(super) struct Autosave {
    /// Cuándo toca guardar; `None` si no ha pasado nada desde la última vez.
    due: Option<Instant>,
    /// Lo que se guardó la última vez de cada terminal.
    shots: HashMap<usize, Shot>,
    /// `session.toml` de la última vez, sin la hora: si sale igual no se reescribe.
    written: String,
    /// Para dar nombres nuevos a los ficheros de los terminales: el arranque y un contador.
    run: u64,
    seq: u64,
    /// El guardado que se está escribiendo en otro hilo y el `written` que dejará.
    writing: Option<(std::thread::JoinHandle<std::io::Result<()>>, String)>,
    /// Este arranque está apuntado como fallido por si se cierra de golpe (ver `restore::begin`).
    on_trial: bool,
}

struct Shot {
    /// `Shared::last_output` cuando se volcó: si no ha cambiado, lo de entonces sigue valiendo.
    output: Option<Instant>,
    resume: bool,
    file: Option<String>,
    blocks: Vec<BlockState>,
}

impl Autosave {
    /// Recoge el guardado que estuviera en marcha; con `wait`, lo espera. false si aún sigue.
    fn settle(&mut self, wait: bool) -> bool {
        let Some((job, text)) = self.writing.take_if(|(job, _)| wait || job.is_finished()) else {
            return self.writing.is_none();
        };
        match job.join().unwrap_or_else(|_| Err(std::io::ErrorKind::Other.into())) {
            Ok(()) => self.written = text,
            Err(e) => {
                eprintln!("midterm: session: {e}");
                // Lo de esta vez puede no haberse escrito: la próxima se vuelca todo otra vez.
                self.shots.clear();
                self.written.clear();
            },
        }
        true
    }

    /// Lo que se ve en el terminal `id` y sus bloques: lo de la vez anterior si no ha escrito nada
    /// desde entonces (o si hay un programa a pantalla completa, que tapa lo de debajo); si no, se
    /// vuelca de nuevo, a un fichero nuevo que se apunta en `fresh`.
    fn shot(
        &mut self,
        id: usize,
        p: &Pane,
        resume: bool,
        fresh: &mut Vec<(String, Vec<u8>)>,
    ) -> Option<(String, Vec<BlockState>)> {
        let old = |a: &Autosave| a.shots.get(&id).and_then(|s| Some((s.file.clone()?, s.blocks.clone())));
        let s = p.shared.lock();
        let output = s.last_output;
        if self.shots.get(&id).is_some_and(|c| c.output == output && c.resume == resume) {
            return old(self);
        }
        let Some((screen, blocks)) = restore::snapshot(&s, resume) else { return old(self) };
        drop(s);
        let file = (!screen.is_empty()).then(|| {
            if self.run == 0 {
                self.run = restore::now_secs();
            }
            self.seq += 1;
            let name = format!("{}-{}.ans", self.run, self.seq);
            fresh.push((name.clone(), screen));
            name
        });
        let shot = file.clone().map(|f| (f, blocks.clone()));
        self.shots.insert(id, Shot { output, resume, file, blocks });
        shot
    }
}

/// Cómo se guarda lo que se ve en cada terminal.
enum Shots<'a> {
    /// Al salir: todo, en ficheros `N.ans` de una carpeta nueva (ver `restore::save`).
    Exit(&'a mut Vec<(String, Vec<u8>)>),
    /// Con midterm abierta: ver `Autosave::shot`.
    Live(&'a mut Autosave, &'a mut Vec<(String, Vec<u8>)>),
    /// Nada: solo la forma (para deshacer un cierre, ver `reopenglue`).
    Bare,
}

/// Tamaño y posición para abrir una ventana donde estaba. La posición solo si la franja de arriba
/// (la barra de pestañas) cae en alguna pantalla: si se desconectó la suya, se abre donde diga macOS.
/// Con las pantallas dormidas macOS no lista ninguna: entonces se fía de lo guardado.
pub(super) fn place(
    el: &ActiveEventLoop,
    f: Option<Frame>,
) -> (Option<LogicalSize<f64>>, Option<LogicalPosition<f64>>) {
    let ok = |v: f64| v.is_finite() && v.abs() < 1e6;
    let Some(f) = f.filter(|f| ok(f.x) && ok(f.y) && ok(f.w) && ok(f.h) && f.w >= 100.0 && f.h >= 100.0) else {
        return (None, None);
    };
    let monitors: Vec<_> = el.available_monitors().collect();
    let reachable = monitors.is_empty()
        || monitors.iter().any(|m| {
            let s = m.scale_factor();
            let (p, z) = (m.position().to_logical::<f64>(s), m.size().to_logical::<f64>(s));
            let w = (f.x + f.w).min(p.x + z.width) - f.x.max(p.x);
            let h = (f.y + 40.0).min(p.y + z.height) - f.y.max(p.y);
            w >= 80.0 && h >= 20.0
        });
    (Some(LogicalSize::new(f.w, f.h)), reachable.then(|| LogicalPosition::new(f.x, f.y)))
}

impl App {
    /// La sesión que hay que recuperar al abrir, si toca.
    /// Con `restore_session = false` la sesión no vuelve, pero la barra lateral sí se abre plegada
    /// si así se dejó: devuelve eso aparte (true: plegada).
    pub(super) fn session_to_restore(&mut self) -> (Option<Session>, bool) {
        if self.preserve_saved_session || !enabled() {
            return (None, false);
        }
        let mut aside = None;
        let saved = restore::begin().and_then(|to| {
            aside = to;
            restore::load()
        });
        self.autosave.on_trial = true;
        if let Some(to) = aside {
            self.startup_error = Some(i18n::tf(S::SessionSetAside, &[&crate::diff::tilde(&to)]));
        }
        let saved = match saved {
            Ok(saved) => saved,
            Err(error) => {
                self.preserve_saved_session = true;
                let message = if error.kind() == std::io::ErrorKind::Unsupported {
                    S::SessionIncompatible
                } else {
                    S::SessionUnreadable
                };
                self.startup_error = Some(i18n::t(message).into());
                return (None, false);
            },
        };
        let closed = saved.as_ref().is_some_and(|s| s.sidebar_closed);
        (saved.filter(|_| self.cfg.restore_session), closed)
    }

    /// La ventana que se usó la última (ver `stamp`) tiene la barra lateral plegada.
    fn front_sidebar_closed(&mut self) -> bool {
        let home = self.cur_id();
        let mut front: Option<(u64, bool)> = None;
        for id in self.window_ids() {
            self.switch_to(id);
            if front.is_none_or(|(s, _)| self.stamp > s) {
                front = Some((self.stamp, !self.sidebar.open));
            }
        }
        if let Some(h) = home {
            self.switch_to(h);
        }
        front.is_some_and(|(_, closed)| closed)
    }

    /// Sitio y tamaño de la ventana actual en pantalla.
    fn window_frame(&self) -> Option<Frame> {
        let g = self.gfx.as_ref()?;
        let s = g.window.scale_factor();
        let pos = g.window.outer_position().ok()?.to_logical::<f64>(s);
        let size = g.window.inner_size().to_logical::<f64>(s);
        let fullscreen = g.window.fullscreen().is_some();
        Some(Frame { x: pos.x, y: pos.y, w: size.width, h: size.height, fullscreen })
    }

    /// Guarda la sesión (al salir). Las ventanas sin pestañas (la última que se ha cerrado) solo
    /// dejan su sitio, para que la próxima se abra ahí.
    pub(super) fn save_session(&mut self) {
        self.session_survived();
        // Sin ninguna ventana no se llegó a arrancar: la sesión guardada se queda como estaba.
        if self.preserve_saved_session || self.gfx.is_none() && self.others.is_empty() || !enabled() {
            return;
        }
        // Los dos escriben en la misma carpeta.
        self.autosave.settle(true);
        let mut screens = Vec::new();
        let session = if self.cfg.restore_session {
            self.collect_session(&mut Shots::Exit(&mut screens))
        } else {
            Session { sidebar_closed: self.front_sidebar_closed(), ..Session::new() }
        };
        if let Err(e) = restore::save(&session, &screens) {
            eprintln!("midterm: session: {e}");
        }
    }

    /// Lo que se ha recuperado no cierra midterm de golpe.
    fn session_survived(&mut self) {
        if std::mem::take(&mut self.autosave.on_trial) {
            restore::survived();
        }
    }

    /// Autoguardado (ver `Autosave`), tras cada tanda de eventos: apunta que ha pasado algo y,
    /// si ya toca, guarda. Devuelve cuándo despertar para guardar.
    pub(super) fn autosave_tick(&mut self) -> Option<Instant> {
        let now = Instant::now();
        match self.autosave.due {
            None => self.autosave.due = Some(now + AUTOSAVE_EVERY),
            Some(t) if now >= t => {
                self.autosave.due = None;
                self.session_survived();
                if self.autosave.settle(false) {
                    self.autosave();
                } else {
                    // La anterior aún se está escribiendo (un disco muy lento): se deja para luego.
                    self.autosave.due = Some(now + AUTOSAVE_EVERY);
                }
            },
            Some(_) => {},
        }
        self.autosave.due
    }

    fn autosave(&mut self) {
        if self.preserve_saved_session
            || !self.cfg.restore_session
            || self.gfx.is_none() && self.others.is_empty()
            || !enabled()
        {
            return;
        }
        let mut auto = std::mem::take(&mut self.autosave);
        let mut fresh = Vec::new();
        let mut session = self.collect_session(&mut Shots::Live(&mut auto, &mut fresh));
        // Los terminales que ya no están.
        let live: std::collections::HashSet<usize> = self.panes.keys().copied().collect();
        auto.shots.retain(|id, _| live.contains(id));
        session.saved = 0;
        let text = toml::to_string(&session).unwrap_or_default();
        if text != auto.written {
            session.saved = restore::now_secs();
            let write = std::thread::Builder::new().name("autosave".into());
            match write.spawn(move || restore::save_live(&session, &fresh)) {
                Ok(job) => auto.writing = Some((job, text)),
                Err(e) => {
                    eprintln!("midterm: session: {e}");
                    auto.shots.clear();
                },
            }
        }
        self.autosave = auto;
    }

    /// La sesión como está ahora: ventanas, pestañas y paneles (lo que se ve en cada terminal,
    /// según `shots`).
    fn collect_session(&mut self, shots: &mut Shots) -> Session {
        let mut session = Session::new();
        let mut wins: Vec<(u64, WinState)> = Vec::new();
        let mut last: Option<(u64, Frame)> = None;
        let home = self.cur_id();
        for id in self.window_ids() {
            self.switch_to(id);
            let frame = self.window_frame();
            if let Some(f) = frame.filter(|_| last.is_none_or(|(s, _)| self.stamp > s)) {
                last = Some((self.stamp, f));
            }
            if self.tabs.is_empty() {
                continue;
            }
            // Las pestañas que aún enseñan la pantalla de inicio no tienen nada que recuperar.
            let keep: Vec<usize> = (0..self.tabs.len()).filter(|&i| !self.home_only_tab(i)).collect();
            if keep.is_empty() {
                continue;
            }
            let active = keep.iter().rposition(|&i| i <= self.active).unwrap_or(0);
            let tabs = keep.iter().map(|&i| self.save_tab(i, shots)).collect();
            let sidebar = self.sidebar.chosen.unwrap_or(0.0);
            let sidebar_closed = !self.sidebar.open;
            wins.push((self.stamp, WinState { frame, zoom: self.zoom, sidebar, sidebar_closed, active, tabs }));
        }
        if let Some(h) = home {
            self.switch_to(h);
        }
        crate::sort::by_key(&mut wins, |(stamp, _)| *stamp);
        session.windows = wins.into_iter().map(|(_, w)| w).collect();
        session.last = last.map(|(_, f)| f);
        session.sidebar_closed = self.front_sidebar_closed();
        session
    }

    /// La forma de la pestaña `ti` (con `only`, la de ese panel solo), sin lo que se ve en los
    /// terminales: eso se toma al soltarlos (ver `reopenglue`).
    pub(super) fn tab_shape(&self, ti: usize, only: Option<usize>) -> TabState {
        match only {
            None => self.save_tab(ti, &mut Shots::Bare),
            Some(id) => {
                let mut nodes = Vec::new();
                self.save_node(&Node::leaf(id), &mut nodes, &mut Vec::new(), &mut Shots::Bare);
                TabState { nodes, ..Default::default() }
            },
        }
    }

    fn save_tab(&self, i: usize, shots: &mut Shots) -> TabState {
        let tab = &self.tabs[i];
        let mut nodes = Vec::new();
        let mut leaves = Vec::new();
        self.save_node(&tab.root, &mut nodes, &mut leaves, shots);
        let mut floats = Vec::new();
        for f in &tab.root.floats {
            let mut one = Vec::new();
            self.save_node(&Node::leaf(f.id), &mut one, &mut leaves, shots);
            floats.push(restore::FloatState {
                node: one.pop().unwrap_or_default(),
                size: [f.size.0, f.size.1],
                offset: [f.offset.0, f.offset.1],
                right: f.anchor.0,
                bottom: f.anchor.1,
                pill: f.pill,
                pinned: f.pinned,
            });
        }
        let at = |id: usize| leaves.iter().position(|l| *l == id);
        TabState { focused: at(tab.focused).unwrap_or(0), maximized: tab.maximized.and_then(at), floats, nodes }
    }

    fn save_node(&self, n: &Node, nodes: &mut Vec<NodeState>, leaves: &mut Vec<usize>, shots: &mut Shots) {
        match n {
            Node::Split { horizontal, ratio, a, b } => {
                nodes.push(NodeState {
                    kind: "split".into(),
                    horizontal: *horizontal,
                    ratio: *ratio,
                    ..Default::default()
                });
                self.save_node(a, nodes, leaves, shots);
                self.save_node(b, nodes, leaves, shots);
            },
            Node::Leaf { id, folded } => {
                leaves.push(*id);
                let mut st = NodeState { kind: "term".into(), folded: *folded, ..Default::default() };
                if let Some(s) = self.smart.get(id) {
                    st.kind = kind_name(s.kind).into();
                } else if let Some(w) = self.webs.get(id) {
                    st.kind = "web".into();
                    st.url = Some(w.view.as_ref().and_then(|v| v.url()).unwrap_or_else(|| w.url.clone()));
                } else if let Some(p) = self.panes.get(id) {
                    st.cwd = p.cwd().map(|c| c.to_string_lossy().into_owned());
                    #[cfg(windows)]
                    {
                        st.profile.clone_from(&p.profile);
                    }
                    st.claude = restore::claude_session(&p.foreground_pids());
                    let resume = st.claude.is_some();
                    let shot = match shots {
                        Shots::Exit(screens) => {
                            let (screen, blocks) = restore::capture(&mut p.shared.lock(), resume);
                            (!screen.is_empty()).then(|| {
                                let name = format!("{}.ans", screens.len());
                                screens.push((name.clone(), screen));
                                (name, blocks)
                            })
                        },
                        Shots::Live(auto, fresh) => auto.shot(*id, p, resume, fresh),
                        Shots::Bare => None,
                    };
                    if let Some((name, blocks)) = shot {
                        st.screen = Some(name);
                        st.blocks = blocks;
                    }
                }
                nodes.push(st);
            },
        }
    }

    /// Abre las ventanas de la sesión, de la más antigua a la que estaba delante (que queda
    /// delante y como actual). La primera ya está abierta, en su sitio (ver `resumed`). Devuelve
    /// false si no ha vuelto ninguna pestaña.
    pub(super) fn restore_windows(&mut self, el: &ActiveEventLoop, s: Session) -> bool {
        let mut any = false;
        for (i, w) in s.windows.iter().enumerate() {
            if i > 0 {
                let (size, pos) = place(el, w.frame);
                if !self.open_bare_window(el, pos, size, w.zoom) {
                    continue;
                }
            }
            self.sidebar.chosen = (w.sidebar > 0.0).then_some(w.sidebar);
            self.sidebar.open = crate::sidebar::open_by_default() && !w.sidebar_closed;
            for t in &w.tabs {
                self.restore_tab(t, s.saved);
            }
            if self.tabs.is_empty() {
                // Una ventana sin nada se suelta en `reap_windows` (la primera, si no vuelve nada
                // en ninguna, se queda para la pestaña nueva de siempre).
                continue;
            }
            any = true;
            self.active = w.active.min(self.tabs.len() - 1);
            self.structure_changed();
            if w.frame.is_some_and(|f| f.fullscreen) {
                if let Some(g) = &self.gfx {
                    g.window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                }
            }
        }
        any
    }

    fn restore_tab(&mut self, t: &TabState, saved: u64) {
        if let Some(tab) = self.build_tab(t, &mut |n| Self::restored(n, saved)) {
            self.tabs.push(tab);
        }
    }

    /// Vuelve a montar una pestaña: el árbol con ids nuevos y cada terminal abierto ya con el
    /// tamaño que tendrá, con lo que da `restored` para su hoja (lo que se veía en él).
    pub(super) fn build_tab(&mut self, t: &TabState, restored: &mut dyn FnMut(&NodeState) -> Restored) -> Option<Tab> {
        let mut leaves = Vec::new();
        let mut root = self.build_node(&mut t.nodes.iter(), &mut leaves)?;
        let mut floats = Vec::new();
        for f in &t.floats {
            if let Some(Node::Leaf { id, .. }) = self.build_node(&mut std::slice::from_ref(&f.node).iter(), &mut leaves)
            {
                floats.push(crate::layout::Float {
                    id,
                    size: (f.size[0].max(1.0), f.size[1].max(1.0)),
                    offset: (f.offset[0].max(0.0), f.offset[1].max(0.0)),
                    anchor: (f.right, f.bottom),
                    pill: f.pill,
                    pinned: f.pinned,
                });
            }
        }
        let mut rects = Vec::new();
        if let Some(content) = self.content_rect() {
            root.layout(content, &self.sizes(), &mut rects, &mut Vec::new());
        }
        let mut terms = 0;
        for &(id, n) in &leaves {
            let ok = match kind_of(&n.kind) {
                // La página no se carga (ni WebKit) hasta que el panel se vea.
                None if n.kind == "web" => {
                    let url = n.url.clone().unwrap_or_else(|| "about:blank".into());
                    self.webs.insert(id, crate::webpane::WebPane::new(url));
                    true
                },
                Some(k) => {
                    self.smart.insert(id, SmartPane::new(k));
                    true
                },
                None => {
                    let dims = rects
                        .iter()
                        .find(|(i, _)| *i == id)
                        .map_or(Dims { cols: 80, rows: 24 }, |(_, r)| self.dims_for(*r));
                    let cwd = n.cwd.as_ref().map(PathBuf::from);
                    #[cfg(windows)]
                    let ok = match n
                        .profile
                        .as_deref()
                        .filter(|s| crate::pane::windows::restorable(s) && crate::pane::windows::resolve(s).is_ok())
                    {
                        Some(shell) => self.spawn_profile(id, cwd, dims, Some(restored(n)), Some(shell.to_owned())),
                        None => self.spawn_pane_as(id, cwd, dims, Some(restored(n))),
                    };
                    #[cfg(unix)]
                    let ok = self.spawn_pane_as(id, cwd, dims, Some(restored(n)));
                    terms += ok as usize;
                    ok
                },
            };
            if !ok {
                if let Some(i) = floats.iter().position(|f: &crate::layout::Float| f.id == id) {
                    floats.remove(i);
                    continue;
                }
                root = root.remove(id)?;
            }
        }
        let mut ids = Vec::new();
        root.panes(&mut ids);
        ids.extend(floats.iter().map(|f| f.id));
        // Sin terminales, los paneles inteligentes no se quedan solos (como `close_orphan_tab`).
        if terms == 0 {
            for id in ids {
                self.smart.remove(&id);
                self.webs.remove(&id);
            }
            return None;
        }
        let focused = leaves.get(t.focused).map(|(id, _)| *id).filter(|id| ids.contains(id)).unwrap_or(ids[0]);
        let maximized = t.maximized.and_then(|i| leaves.get(i)).map(|(id, _)| *id).filter(|id| ids.contains(id));
        Some(Tab::new(crate::layout::Root { tree: root, floats }, focused, maximized))
    }

    /// Un nodo del árbol guardado (en preorden) con ids nuevos; apunta cada hoja en `leaves`.
    fn build_node<'a>(
        &mut self,
        it: &mut std::slice::Iter<'a, NodeState>,
        leaves: &mut Vec<(usize, &'a NodeState)>,
    ) -> Option<Node> {
        let n = it.next()?;
        if n.kind == "split" {
            let a = self.build_node(it, leaves)?;
            let b = self.build_node(it, leaves)?;
            let ratio = if n.ratio.is_finite() { n.ratio.clamp(0.02, 0.98) } else { 0.5 };
            return Some(Node::Split { horizontal: n.horizontal, ratio, a: Box::new(a), b: Box::new(b) });
        }
        // El panel de agentes de sesiones anteriores: ahora están en la barra lateral.
        if n.kind != "term" && n.kind != "web" && kind_of(&n.kind).is_none() || n.kind == "agents" {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        leaves.push((id, n));
        Some(Node::Leaf { id, folded: n.folded })
    }

    /// Lo que recibe el terminal nuevo: lo que se veía, con un aviso tenue debajo de cuándo es, y
    /// la conversación de Claude Code que hay que reanudar (empieza por espacio: no va al historial).
    /// El aviso va en un bloque propio, sin comando: si no, contaría como salida del último.
    fn restored(n: &NodeState, saved: u64) -> Restored {
        let mut screen = n.screen.as_deref().map(restore::read_screen).unwrap_or_default();
        let mut blocks = n.blocks.clone();
        let mut banner = None;
        if !screen.is_empty() {
            let when = restore::local_time(saved, i18n::t(S::SessionDate));
            let text = i18n::tf(S::SessionRestored, &[&when]);
            banner = Some(restore::add_banner(&mut screen, &mut blocks, &text));
        }
        let run = n.claude.as_deref().filter(|id| restore::valid_id(id)).map(|id| format!(" claude --resume {id}"));
        Restored { screen, blocks, run, banner }
    }
}
