//! La pantalla de inicio dentro de la App (la vista está en `crate::home`): qué paneles la
//! enseñan, repartirle el teclado y el ratón, y abrir el agente cuando se envía el mensaje.
//!
//! La pantalla tapa un terminal normal, con su shell ya arrancada: al enviar, la orden del
//! agente se pega en esa shell (en cuanto está lista para editar la línea) y la pantalla se quita.

use super::*;
use std::path::Path;

use crate::home::{Home, Intent as HomeIntent};

/// Lo más que se espera al primer prompt de la shell para escribirle la orden del agente; luego
/// se escribe igual (la leerá al llegar).
const PROMPT_WAIT: Duration = Duration::from_secs(4);
/// Lo que tarda en fundirse la pantalla de inicio al dejar paso a su terminal (o a su agente).
const HOME_OUT: Duration = Duration::from_millis(220);

/// Tecla privada que `midterm.zsh` ata a `_midterm_nohist_line`: la línea que se acepte a
/// continuación no va al historial de zsh.
const NO_HISTORY_KEY: &[u8] = b"\x1b[7717~";

/// Se entra por la pantalla de inicio, salvo en las medidas del banco de pruebas y con una orden
/// que ejecutar al abrir (`MIDTERM_RUN`), que quieren la shell. `MIDTERM_HOME=1` la fuerza.
pub(super) fn at_start() -> bool {
    let set = |k: &str| std::env::var_os(k).is_some();
    std::env::var("MIDTERM_HOME").map_or(!set("MIDTERM_BENCH_SIZE") && !set("MIDTERM_RUN"), |v| v == "1")
}

/// zsh ya edita la línea (ha llegado `133;B`): el terminal está en modo crudo. Con el prompt
/// recién pintado (`133;A`) aún no, y lo que llegue entonces lo repite el sistema en pantalla y
/// lo corta pasado 1 KB.
fn editing(p: &Pane) -> bool {
    let s = p.shared.lock();
    s.at_prompt && s.input_at.is_some()
}

impl App {
    /// El panel enfocado enseña la pantalla de inicio (y el teclado es suyo).
    pub(super) fn home_focused(&self) -> Option<usize> {
        if self.diff_focused() || self.sidebar.focused {
            return None;
        }
        self.focused_id().filter(|id| self.homes.contains_key(id))
    }

    /// La pantalla de inicio bajo el ratón (las de los paneles que se ven).
    fn home_at(&self, x: f32, y: f32) -> Option<usize> {
        if self.diff_covers() || self.palette.is_some() || self.prefs.is_some() {
            return None;
        }
        self.pane_at(x, y).map(|(id, _)| id).filter(|id| self.homes.contains_key(id))
    }

    /// Tarjeta flotante nueva con la pantalla de inicio, en `cwd` (o en la carpeta actual).
    pub(super) fn new_home_tab(&mut self, cwd: Option<PathBuf>) {
        if self.active_is_home() {
            let id = self.tabs[self.active].focused;
            if let Some(dir) = cwd {
                self.home_cd(id, dir);
            } else {
                self.focus_pane(id);
                self.redraw();
            }
            return;
        }
        let cwd = cwd.or_else(|| self.term_pane().and_then(|p| p.cwd()));
        let dims = self.content_rect().map(|r| self.dims_for(r)).unwrap_or(Dims { cols: 80, rows: 24 });
        let Some(id) = self.spawn_pane(cwd, dims) else { return };
        self.attach_home(id);
        self.insert_auto_card(id);
    }

    /// La pantalla de inicio `home`, recién quitada del panel `id`, se funde sobre la terminal
    /// que había debajo en vez de desaparecer de golpe (sin animaciones, se va sin más).
    pub(super) fn leave_home(&mut self, id: usize, home: Home) {
        let still = self.occluded || self.gfx.is_none() || crate::anim::reduced();
        // Sola en su espacio no tenía tarjeta: la del terminal aparece con ella (`chrome_for`).
        let bare = !self.layout.cards.iter().any(|g| g.id == id);
        self.home_leaving = (!still).then(|| (id, home, Instant::now(), bare));
    }

    /// Cuánto se ve aún la pantalla de inicio que se va (`leave_home`); `None` si ya no.
    pub(super) fn home_leaving_alpha(&self, now: Instant) -> Option<f32> {
        let (_, _, at, _) = self.home_leaving.as_ref()?;
        let k = now.saturating_duration_since(*at).as_secs_f32() / (HOME_OUT.as_secs_f32() * crate::anim::slow());
        (k < 1.0).then(|| 1.0 - crate::anim::ease_in_out(k))
    }

    pub(super) fn attach_home(&mut self, id: usize) {
        let cwd = self.panes.get(&id).and_then(|p| p.cwd()).unwrap_or_else(config::home_dir);
        let mut home = Home::new(cwd);
        for (&agent, list) in &self.home_models {
            home.set_models(agent, list.clone());
        }
        for &agent in &self.home_models_fetching {
            home.set_models_loading(agent, true);
        }
        let agent = home.current_agent();
        self.homes.insert(id, home);
        self.home_ensure_models(agent);
        self.tick_sidebar_usage(Instant::now());
    }

    /// Quita las pantallas (y las órdenes pendientes) de los paneles que ya no están.
    pub(super) fn prune_homes(&mut self) {
        let panes = &self.panes;
        self.homes.retain(|id, _| panes.contains_key(id));
        self.home_pending.retain(|id, _| panes.contains_key(id));
    }

    /// La pestaña solo tiene pantallas de inicio: no se guarda en la sesión.
    pub(super) fn home_only_tab(&self, i: usize) -> bool {
        self.tabs.get(i).is_some_and(|t| t.root.find_pane(&|id| !self.homes.contains_key(&id)).is_none())
    }

    // ───────────────────────── Lo que pide la pantalla ─────────────────────────

    pub(super) fn home_intent(&mut self, id: usize, i: HomeIntent) {
        match i {
            HomeIntent::None => {},
            HomeIntent::Redraw => self.redraw(),
            HomeIntent::Launch(cmd) => self.home_launch(id, cmd),
            HomeIntent::Terminal => {
                if let Some(h) = self.homes.remove(&id) {
                    self.leave_home(id, h);
                }
                self.set_cursor_icon(CursorIcon::Default);
                self.blink_epoch = Instant::now();
                self.structure_changed();
            },
            HomeIntent::Attach => self.home_pick(id, false),
            HomeIntent::ChooseFolder => self.home_pick(id, true),
            HomeIntent::Dictate => self.home_dictate(id),
            HomeIntent::FolderMenu => {
                self.tick_sidebar_usage(Instant::now());
                let list = self.home_projects(id);
                if let Some(h) = self.homes.get_mut(&id) {
                    h.set_projects(list);
                }
                self.redraw();
            },
            HomeIntent::LoadModels(agent) => {
                self.home_ensure_models(agent);
                self.redraw();
            },
            HomeIntent::Cd(dir) => self.home_cd(id, dir),
            HomeIntent::Copy(text) => {
                self.clipboard.set(&text);
                self.redraw();
            },
        }
    }

    /// Lanza en segundo plano la consulta de modelos del CLI si hace falta (sin duplicar).
    pub(super) fn home_ensure_models(&mut self, agent: crate::agents::Agent) {
        if !crate::models::supports_cli_fetch(agent)
            || self.home_models_fetching.contains(&agent)
            || (self.home_models_fetched.contains(&agent) && crate::models::cache_is_fresh(agent))
        {
            return;
        }
        if crate::models::cache_is_fresh(agent) && !self.home_models.contains_key(&agent) {
            let cached = crate::models::instant_models(agent);
            if !cached.is_empty() {
                self.home_models_fetched.insert(agent);
                self.home_models.insert(agent, cached);
                return;
            }
        }
        self.home_models_fetching.insert(agent);
        for h in self.homes.values_mut() {
            h.set_models_loading(agent, true);
        }
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let list = crate::models::fetch_cli_models(agent).unwrap_or_default();
            let _ = proxy.send_event(UserEvent::HomeModels(agent, list));
        });
    }

    /// Han llegado los modelos de `agent` desde el hilo de fondo.
    pub(super) fn home_models_loaded(&mut self, agent: crate::agents::Agent, list: Vec<crate::models::ModelOption>) {
        self.home_models_fetching.remove(&agent);
        self.home_models_fetched.insert(agent);
        if !list.is_empty() {
            self.home_models.insert(agent, list.clone());
        }
        for h in self.homes.values_mut() {
            h.set_models(agent, list.clone());
        }
        self.redraw();
    }

    /// Escribe la orden del agente en la shell del panel y quita la pantalla. Si la shell aún
    /// no está editando la línea, espera a que lo esté (`home_flush`).
    pub(super) fn home_launch(&mut self, id: usize, cmd: String) {
        if let Some(h) = self.homes.remove(&id) {
            self.record_agent_project(h.cwd());
            self.leave_home(id, h);
        }
        let Some(p) = self.panes.get_mut(&id) else { return };
        // Sin la integración de zsh no llegan las marcas del prompt: se escribe ya.
        let marks = self.cfg.shell_integration && p.shell_name == "zsh";
        // Con las marcas, a todo lo ancho desde ya: así no cambia de ancho al reconocer el agente,
        // y si no arranca vuelve a ser terminal en el prompt (ver `Pane::full_bleed`).
        p.full_bleed = marks;
        let p = &*p;
        // Como un pegado, la orden llega entera de una vez. Tecleada, zsh redibuja y resalta la
        // línea tras cada carácter y un mensaje largo tarda en aparecer (3000 caracteres, ~1 s).
        // zsh entiende el pegado aunque aún no lo haya activado (lo hace justo tras la marca).
        let mode = if marks { TermMode::BRACKETED_PASTE } else { *p.shared.lock().term.mode() };
        // La orden no es del usuario: no va al historial. Con las marcas, la tecla privada se lo
        // dice a zsh; sin ellas, el espacio delante (HIST_IGNORE_SPACE, `ignorespace` de bash).
        // El espacio además la deja fuera del menú de ↑ y de las sugerencias.
        // ⌃U después, por si la shell tuviera algo escrito (o no conociera la tecla).
        let mut bytes = if marks { NO_HISTORY_KEY.to_vec() } else { Vec::new() };
        bytes.push(0x15);
        bytes.extend(input::paste_bytes(&format!(" {cmd}"), mode));
        bytes.push(b'\r');
        // Con las marcas se sabe cuándo empieza: hasta entonces el panel no enseña la shell, y
        // entonces se borra lo que ha pintado (el prompt y la orden). Solo se ve el agente.
        if marks {
            p.shared.lock().veil = Some(Instant::now());
        }
        if !marks || editing(p) {
            p.write(bytes);
        } else {
            self.home_pending.insert(id, (bytes, Instant::now()));
        }
        self.set_cursor_icon(CursorIcon::Default);
        self.blink_epoch = Instant::now();
        self.structure_changed();
    }

    /// La shell del panel ha escrito algo: si esperaba la orden de un agente y ya está editando
    /// la línea (o se ha cansado de esperar), se la escribe.
    pub(super) fn home_flush(&mut self, id: usize) {
        let Some((_, since)) = self.home_pending.get(&id) else { return };
        if since.elapsed() < PROMPT_WAIT && !self.panes.get(&id).is_some_and(editing) {
            return;
        }
        if let (Some((bytes, _)), Some(p)) = (self.home_pending.remove(&id), self.panes.get(&id)) {
            p.write(bytes);
        }
    }

    /// Otra carpeta: la shell de debajo se vuelve a abrir allí (en el mismo sitio de la pestaña),
    /// así el agente arranca en ella sin un `cd` a la vista.
    fn home_cd(&mut self, id: usize, dir: PathBuf) {
        let Some(mut home) = self.homes.remove(&id) else { return };
        let dims = self.panes.get(&id).map_or(Dims { cols: 80, rows: 24 }, |p| p.dims);
        let new = self.next_id;
        self.next_id += 1;
        if !self.spawn_pane_as(new, Some(dir.clone()), dims, None) {
            self.homes.insert(id, home);
            return;
        }
        for tab in &mut self.tabs {
            if tab.root.replace(id, new) && tab.focused == id {
                tab.focused = new;
            }
        }
        self.panes.remove(&id);
        crate::home::remember_folder(&dir);
        home.set_cwd(dir);
        self.homes.insert(new, home);
        self.structure_changed();
        self.redraw();
    }

    /// Apunta que se ha usado un agente en `dir` durante esta sesión (además de guardarlo en `recent`).
    pub(super) fn record_agent_project(&mut self, dir: &Path) {
        if !dir.is_absolute() || dir == config::home_dir() {
            return;
        }
        let now = crate::restore::now_secs();
        self.live_agent_projects
            .entry(dir.to_path_buf())
            .and_modify(|ts| *ts = (*ts).max(now))
            .or_insert(now);
        crate::home::remember_folder(dir);
    }

    /// Actualiza la lista de carpetas en las pantallas de inicio abiertas (por si llegaron los
    /// registros de agentes mientras el menú estaba abierto).
    pub(super) fn refresh_home_projects(&mut self) {
        let ids: Vec<usize> = self.homes.keys().copied().collect();
        for id in ids {
            let list = self.home_projects(id);
            if let Some(h) = self.homes.get_mut(&id) {
                h.set_projects(list);
            }
        }
    }

    /// Carpetas para el menú: la de la pantalla, los 7 últimos proyectos usados en la terminal
    /// con agentes (del más reciente al más antiguo) y la home, para empezar sin proyecto.
    fn home_projects(&self, id: usize) -> Vec<PathBuf> {
        const MAX_PROJECTS: usize = 7;
        let home = config::home_dir();
        let mut out: Vec<PathBuf> = self.homes.get(&id).map(|h| h.cwd().to_path_buf()).into_iter().collect();

        let mut by_dir: HashMap<PathBuf, u64> = HashMap::new();
        for (dir, ts) in &self.sidebar_usage.recent_projects {
            if dir != &home {
                by_dir.entry(dir.clone()).and_modify(|t| *t = (*t).max(*ts)).or_insert(*ts);
            }
        }
        for (dir, ts) in &self.live_agent_projects {
            if dir != &home {
                by_dir.entry(dir.clone()).and_modify(|t| *t = (*t).max(*ts)).or_insert(*ts);
            }
        }
        let mut recent: Vec<(PathBuf, u64)> = by_dir.into_iter().collect();
        crate::sort::by_key(&mut recent, |(p, ts)| (std::cmp::Reverse(*ts), p.clone()));

        let project_count = |list: &[PathBuf]| list.iter().filter(|p| *p != &home).count();
        for (dir, _) in recent {
            if project_count(&out) >= MAX_PROJECTS {
                break;
            }
            if !out.contains(&dir) && dir.is_dir() {
                out.push(dir);
            }
        }
        if project_count(&out) < MAX_PROJECTS {
            for dir in crate::home::recent_folders() {
                if project_count(&out) >= MAX_PROJECTS {
                    break;
                }
                if dir != home && !out.contains(&dir) {
                    out.push(dir);
                }
            }
        }
        if !out.contains(&home) {
            out.push(home);
        }
        out
    }

    /// Diálogo de macOS para elegir ficheros (o una carpeta), empezando en la carpeta de la
    /// pantalla: lo elegido vuelve como `UserEvent::Picked`.
    fn home_pick(&self, id: usize, folder: bool) {
        let dir = self.homes.get(&id).map(|h| h.cwd().to_path_buf());
        self.pick(Some(id), folder, dir.as_deref());
    }

    /// Proyecto nuevo (botón de la barra lateral): elegir su carpeta y abrir allí una sesión.
    pub(super) fn pick_project(&self) {
        self.pick(None, true, None);
    }

    /// Diálogo de macOS para elegir ficheros o una carpeta, para la pantalla de inicio `pane`
    /// (o, sin pantalla, para abrir una sesión en la carpeta). Un `NSOpenPanel` colgado de la
    /// ventana: aparece al momento (con `osascript` tardaba más de 2 s en salir) y no bloquea el
    /// bucle de eventos; lo elegido llega como `UserEvent::Picked`.
    fn pick(&self, pane: Option<usize>, folder: bool, dir: Option<&Path>) {
        use block2::RcBlock;
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSModalResponse, NSModalResponseOK};
        use objc2_foundation::{NSString, NSURL};

        // Los eventos (y la respuesta del diálogo) llegan en el hilo principal.
        let Some(mtm) = MainThreadMarker::new() else { return };
        let ns_window = self.gfx.as_ref().and_then(|g| ffi::appkit::view(&g.window)).and_then(|v| v.window());
        let proxy = self.proxy.clone();
        // Si macOS no puede mostrar el diálogo, no pasa nada (antes cerraba la app de golpe).
        let Some(panel) = ffi::appkit::open_panel(mtm) else { return };
        panel.setCanChooseFiles(!folder);
        panel.setCanChooseDirectories(folder);
        panel.setAllowsMultipleSelection(!folder);
        panel.setCanCreateDirectories(folder);
        if let Some(dir) = dir.and_then(Path::to_str) {
            panel.setDirectoryURL(Some(&NSURL::fileURLWithPath_isDirectory(&NSString::from_str(dir), true)));
        }
        let p = panel.clone();
        let done = RcBlock::new(move |response: NSModalResponse| {
            // Cancelar no hace nada.
            if response != NSModalResponseOK {
                return;
            }
            let paths: Vec<PathBuf> = p.URLs().iter().filter_map(|u| u.path()).map(|s| PathBuf::from(s.to_string())).collect();
            if !paths.is_empty() {
                let _ = proxy.send_event(UserEvent::Picked { pane, folder, paths });
            }
        });
        match ns_window {
            Some(w) => panel.beginSheetModalForWindow_completionHandler(&w, &done),
            None => panel.beginWithCompletionHandler(&done),
        }
    }

    /// Lo elegido en el diálogo: la carpeta de trabajo o ficheros para el mensaje.
    pub(super) fn home_picked(&mut self, id: usize, folder: bool, paths: Vec<PathBuf>) {
        if let Some(g) = &self.gfx {
            g.window.focus_window();
        }
        if folder {
            if let Some(dir) = paths.into_iter().next() {
                self.home_cd(id, dir);
            }
        } else if let Some(h) = self.homes.get_mut(&id) {
            h.add_paths(&paths);
            self.redraw();
        }
    }

    // ───────────────────────── Teclado y ratón ─────────────────────────

    /// Teclas sin ⌘ con la pantalla enfocada. true si se las queda.
    pub(super) fn home_key(&mut self, ev: &KeyEvent) -> bool {
        let Some(id) = self.home_focused() else { return false };
        if self.voice_key(id, ev) {
            return true;
        }
        let mods = self.mods;
        let Some(h) = self.homes.get_mut(&id) else { return false };
        let i = h.key(ev, mods);
        self.home_intent(id, i);
        true
    }

    /// Atajos con ⌘ de la edición del mensaje. true si se ha encargado.
    pub(super) fn home_cmd(&mut self, ev: &KeyEvent) -> bool {
        let Some(id) = self.home_focused() else { return false };
        self.voice_commit(id);
        let mods = self.mods;
        let Some(i) = self.homes.get_mut(&id).and_then(|h| h.cmd_key(ev, mods)) else { return false };
        self.home_intent(id, i);
        true
    }

    /// Texto (método de entrada, dictado, pegado) para la pantalla enfocada. true si era suyo.
    pub(super) fn home_text(&mut self, text: &str) -> bool {
        let Some(id) = self.home_focused() else { return false };
        self.voice_commit(id);
        let Some(h) = self.homes.get_mut(&id) else { return false };
        h.insert(text);
        self.redraw();
        true
    }

    /// Ficheros (pegados o soltados) para la pantalla enfocada. true si era suya.
    pub(super) fn home_paths(&mut self, paths: &[PathBuf]) -> bool {
        let Some(id) = self.home_focused() else { return false };
        self.voice_commit(id);
        let Some(h) = self.homes.get_mut(&id) else { return false };
        h.add_paths(paths);
        self.redraw();
        true
    }

    pub(super) fn home_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        let Some(id) = self.home_at(x, y) else { return false };
        if state == ElementState::Pressed && button == MouseButton::Left {
            if let Some(d) = self.active_reader_mut().filter(|d| d.focused) {
                d.focused = false;
            }
            self.focus_pane(id);
            // Pulsar otra cosa que el micrófono deja lo dictado como está y deja de escuchar.
            if !self.homes.get(&id).is_some_and(|h| h.mic_at(x, y)) {
                self.voice_cancel();
            }
            let i = self.homes.get_mut(&id).map_or(HomeIntent::None, |h| h.press(x, y));
            self.home_intent(id, i);
            self.redraw();
        }
        true
    }

    /// Ratón encima: sus botones se iluminan. true si está sobre una pantalla de inicio.
    pub(super) fn home_mouse_move(&mut self, x: f32, y: f32) -> bool {
        if self.mouse.divider.is_some() || self.mouse.left_down && self.mouse.selecting.is_some() {
            return false;
        }
        let over = self.home_at(x, y);
        let mut redraw = false;
        for (id, h) in self.homes.iter_mut() {
            if Some(*id) != over && h.leave() {
                redraw = true;
            }
        }
        let Some(id) = over else {
            if redraw {
                self.redraw();
            }
            return false;
        };
        let (changed, icon) = self.homes.get_mut(&id).map_or((false, CursorIcon::Default), |h| h.mouse_move(x, y));
        self.set_cursor_icon(icon);
        self.hovered_divider = None;
        if changed || redraw {
            self.redraw();
        }
        true
    }

    /// La rueda sobre una pantalla de inicio desplaza su mensaje (y no el terminal de debajo).
    /// true si estaba sobre una.
    pub(super) fn home_scroll(&mut self, delta: MouseScrollDelta) -> bool {
        let (x, y) = self.mouse.pos;
        let Some(id) = self.home_at(x, y) else { return false };
        if self.homes.get_mut(&id).is_some_and(|h| h.wheel(delta)) {
            self.redraw();
        }
        true
    }
}
