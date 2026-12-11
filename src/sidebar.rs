//! Barra lateral de agentes: a la izquierda de la ventana y a toda altura (los botones de la
//! ventana quedan arriba, en ella), con los agentes de todas las pestañas agrupados por carpeta.
//! Arriba, el botón de plegarla (que sigue en su sitio, en la barra de pestañas, cuando está
//! plegada) y la cabecera (`header`): sesión y proyecto nuevos, el buscador y los filtros, con el
//! vocabulario de la pantalla de inicio.
//!
//! La lista es la del panel de agentes (`SmartPane::draw_list`); este módulo pone la cabecera,
//! filtra y reparte el teclado y el ratón. Lo que hay que hacer vuelve como `Intent`.
//!
//! Abajo, dos botones cambian de vista: los ficheros del proyecto del panel activo (`tree`, con
//! los datos en `crate::filetree`) y las conversaciones archivadas (`archived`, con los datos en
//! `crate::archive`), que se recuperan o se borran una a una (la papelera de arriba las borra
//! todas: pide un segundo clic).

mod accounts;
mod archived;
mod header;
mod tree;

use crate::agents::Agent;
use crate::usage::Account;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::CursorIcon;

use crate::agentstatus::State;
use crate::archive::Entry;
use crate::config::Color;
use crate::draw::Ctx;
use crate::font::{self, Fonts};
use crate::i18n::{t, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::renderer::{L_PANE_UI, L_TERM, L_TOP, L_UI};
use crate::smart::{self, AgentRow, Kind, SmartPane, Vis};

/// Lo que tarda una fila en entrar o salir de la lista al buscar o filtrar (ver `Vis`).
const FADE: Duration = Duration::from_millis(400);

/// Algo de la lista (una fila, el aviso de que nada coincide) camino de entrar o salir.
#[derive(Clone, Copy)]
struct Fade {
    /// Va hacia dentro (una fila: pasa el filtro y la búsqueda).
    shown: bool,
    /// Cuánto se veía al cambiar de sentido (0–1), y cuándo.
    from: f32,
    since: Instant,
}

impl Fade {
    /// Ya en su sitio, dentro o fuera.
    fn new(shown: bool, now: Instant) -> Fade {
        Fade { shown, from: if shown { 1.0 } else { 0.0 }, since: now }
    }

    /// Hacia dentro (`shown`) o hacia fuera, desde donde esté.
    fn toward(&mut self, shown: bool, now: Instant) {
        if self.shown != shown {
            *self = Fade { shown, from: self.amount(now), since: now };
        }
    }

    /// Cuánto se ve ahora (0–1). Avanza a ritmo fijo, también si cambia de sentido a medio
    /// camino (la curva suave la ponen `Vis::room` y `Vis::alpha`).
    fn amount(&self, now: Instant) -> f32 {
        if crate::anim::off() {
            return if self.shown { 1.0 } else { 0.0 };
        }
        let step = now.saturating_duration_since(self.since).as_secs_f32() / FADE.as_secs_f32();
        if self.shown {
            (self.from + step).min(1.0)
        } else {
            (self.from - step).max(0.0)
        }
    }

    fn settled(&self, now: Instant) -> bool {
        self.amount(now) == if self.shown { 1.0 } else { 0.0 }
    }
}

/// Qué agentes se ven.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    Waiting,
    Working,
}

const FILTERS: [Filter; 3] = [Filter::All, Filter::Waiting, Filter::Working];

impl Filter {
    fn label(self) -> &'static str {
        t(match self {
            Filter::All => S::SideFilterAll,
            Filter::Waiting => S::SideFilterWaiting,
            Filter::Working => S::SideFilterWorking,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Toggle,
    /// La franja de arriba (la de los botones de la ventana): arrastra la ventana.
    Top,
    Search,
    /// Mientras se busca: la tecla esc, que borra lo buscado.
    Clear,
    /// Uno de los filtros (en `FILTERS`).
    Tab(usize),
    NewProject,
    NewSession,
    /// Viendo las archivadas: volver a los agentes.
    Back,
    /// Abajo: las conversaciones archivadas (o, viéndolas, volver a los agentes).
    Archive,
    /// Abajo: los ficheros del proyecto (o, viéndolos, volver a los agentes).
    Files,
    /// Viendo los ficheros: plegar todas las carpetas.
    FoldAll,
    /// Viendo las archivadas: borrarlas todas.
    EmptyArchive,
    Account(Agent),
    AccountDetail,
}

/// Lo que enseña la lista.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Agents,
    Archived,
    Files,
}

/// Lo que la App tiene que hacer tras un evento de la barra.
#[derive(Debug, PartialEq)]
pub enum Intent {
    None,
    Redraw,
    Toggle,
    NewSession,
    NewProject,
    /// Clic en la franja de arriba: mover la ventana (o, con doble clic, ampliarla).
    DragWindow,
    /// Devolver el foco al terminal.
    Unfocus,
    /// Lo que pide la lista (ir a un agente, detenerlo…).
    Smart(smart::Intent),
    /// Se pasa a ver las archivadas (para leerlas otra vez del disco).
    ShowArchive,
    /// Recuperar una conversación archivada.
    Restore(u64),
    /// Borrar una del archivo.
    Forget(u64),
    /// Borrar todo el archivo.
    EmptyArchive,
    /// Leer ficheros del proyecto en otro hilo.
    FilesJob(crate::filetree::Job),
    /// Volver a mirar la carpeta del panel activo y releer ya.
    FilesSync,
    /// Abrir un fichero del árbol (en el visor o con su app), o enseñarlo en el Finder.
    OpenFile(PathBuf),
    RevealFile(PathBuf),
    /// Se ha soltado una fila del árbol fuera de la barra: su ruta, donde haya caído.
    DropFile(PathBuf),
}

/// Lo más estrecha y lo más ancha que se queda la barra al arrastrar su borde, en puntos.
const MIN_W: f32 = 220.0;
const MAX_W: f32 = 560.0;
/// Arrastrando el borde por debajo de `MIN_W`, lo de dentro se va fundiendo hasta desaparecer
/// aquí (justo tras el botón de plegar): soltarlo a partir de ahí la pliega.
const CLOSE_W: f32 = 110.0;

/// Ancho de la barra abierta, en píxeles: el que se le dio arrastrando su borde (`chosen`, en
/// puntos) o, sin él, uno a la medida de la letra.
pub fn width(fonts: &Fonts, scale: f32, chosen: Option<f32>) -> f32 {
    match chosen {
        Some(pt) => (pt * scale).clamp(MIN_W * scale, MAX_W * scale).round(),
        None => (fonts.cell_w * 36.0).clamp(250.0 * scale, 340.0 * scale).round(),
    }
}

/// Cuánto se ve lo de dentro con la barra a `w` píxeles: entero desde `MIN_W`, nada en `CLOSE_W`.
fn presence(w: f32, scale: f32) -> f32 {
    ((w - CLOSE_W * scale) / ((MIN_W - CLOSE_W) * scale)).clamp(0.0, 1.0)
}

/// Ancho y opacidad del contenido tras el borde. Al soltar por debajo del mínimo seguimos
/// con el mismo fundido del arrastre, tanto si se pliega como si vuelve al mínimo.
fn content_layout(visible: f32, scale: f32, sliding: Option<f32>) -> (f32, f32) {
    let min = (MIN_W * scale).round();
    match sliding {
        Some(full) if full > min && full > visible => (full, (visible / full).powi(2)),
        _ if visible < min => (min, presence(visible, scale).powi(2)),
        _ => (visible, 1.0),
    }
}

/// Arrastrando el borde derecho de la barra.
#[derive(Clone, Copy, Debug)]
pub struct Resize {
    /// Dónde se agarró, respecto al borde.
    grab: f32,
    /// El ancho que lleva, en píxeles: sigue al ratón también por debajo de `MIN_W`.
    pub live: f32,
}

/// El botón de plegar y desplegar: justo después de los botones de la ventana (`inset`), del
/// alto de los de la barra de pestañas.
pub fn toggle_rect(fonts: &Fonts, scale: f32, inset: f32) -> Rect {
    let h = crate::draw::bar_height(fonts, scale);
    let margin = (4.0 * scale).round();
    let side = h - 2.0 * margin;
    Rect::new(inset, margin, side, side)
}

/// Abierta al abrir cada ventana, salvo en las medidas del banco de pruebas (cada ejecución
/// tiene que empezar igual). `MIDTERM_SIDEBAR=1` o `0` lo decide.
pub fn open_by_default() -> bool {
    match std::env::var("MIDTERM_SIDEBAR") {
        Ok(v) => v == "1",
        Err(_) => std::env::var_os("MIDTERM_BENCH_SIZE").is_none(),
    }
}

/// El botón de plegar (`open`) o desplegar. `badge`: un punto de color en su esquina, para
/// lo que espera en la barra plegada.
pub fn draw_toggle(ctx: &mut Ctx, r: Rect, open: bool, over: bool, badge: Option<Color>) {
    let theme = ctx.theme;
    let s = ctx.scale;
    let behind = if over { theme.chrome.mix(theme.fg, 0.08) } else { theme.chrome.mix(theme.fg, 0.04) };
    if over {
        ctx.rounded(L_UI, r, (6.0 * s).round(), behind);
    }
    let px = (r.h * 0.56).round();
    let (ix, iy) = ((r.x + (r.w - px) / 2.0).round(), (r.y + (r.h - px) / 2.0).round());
    let icon = if open { Icon::PanelLeftClose } else { Icon::PanelLeftOpen };
    if let Some(g) = ctx.renderer.icon(icon, px as u32) {
        ctx.frame.glyph(L_UI, &g, ix, iy, if over { theme.fg } else { theme.muted });
    }
    if let Some(c) = badge {
        let d = (px * 0.42).round();
        let ring = (1.5 * s).round().max(1.0);
        let (cx, cy) = (ix + px - d * 0.2, iy + d * 0.2);
        let outer = d + 2.0 * ring;
        ctx.rounded(L_UI, Rect::new(cx - outer / 2.0, cy - outer / 2.0, outer, outer), outer / 2.0, behind);
        ctx.rounded(L_UI, Rect::new(cx - d / 2.0, cy - d / 2.0, d, d), d / 2.0, c);
    }
}

pub struct Sidebar {
    pub open: bool,
    /// El ancho que se le dio arrastrando su borde, en puntos (sin él, `width` elige).
    pub chosen: Option<f32>,
    /// Se está arrastrando su borde.
    pub resize: Option<Resize>,
    /// Abriéndose o cerrándose (`rect` es lo que se ve ya): el ancho que tiene abierta. Lo de
    /// dentro va a ese ancho, tras el borde, y se funde, como al estrecharla arrastrando.
    pub sliding: Option<f32>,
    /// El ratón está sobre su borde (se resalta: se puede agarrar).
    pub edge_hover: bool,
    /// Tiene el teclado (se le ha hecho clic o se ha llegado con ⇧⌘A).
    pub focused: bool,
    list: SmartPane,
    query: String,
    /// Lo que se escribe va al buscador.
    searching: bool,
    filter: Filter,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    /// Dónde está la lista (lo de dentro lo atiende ella).
    list_rect: Rect,
    /// Filas que entran o salen al buscar o filtrar, por panel (y las que ya se quedaron).
    fades: Vec<(usize, Fade)>,
    /// El aviso de que nada coincide.
    empty: Fade,
    /// El último frame pilló algo a medio camino: hace falta al menos otro.
    moving: bool,
    /// El ratón está sobre el botón de desplegar (con la barra plegada lo dibuja la App).
    pub toggle_hover: bool,
    view: View,
    archived: archived::List,
    /// Se ha pulsado una vez la papelera: otro clic, sin salir de ella, borra todo.
    armed: bool,
    /// La cuenta con el detalle abierto.
    account: Option<Agent>,
    strip: accounts::Strip,
    tree: tree::Tree,
    /// El fichero abierto en el visor (se resalta en el árbol).
    pub open_file: Option<PathBuf>,
}

impl Default for Sidebar {
    fn default() -> Self {
        Sidebar::new()
    }
}

impl Sidebar {
    pub fn new() -> Sidebar {
        Sidebar {
            open: open_by_default(),
            chosen: None,
            resize: None,
            sliding: None,
            edge_hover: false,
            focused: false,
            list: SmartPane::new(Kind::Agents),
            query: String::new(),
            searching: false,
            filter: Filter::All,
            hits: Vec::new(),
            hover: None,
            list_rect: Rect::default(),
            fades: Vec::new(),
            empty: Fade::new(false, Instant::now()),
            moving: false,
            toggle_hover: false,
            view: View::Agents,
            archived: archived::List::default(),
            armed: false,
            account: None,
            strip: accounts::Strip::default(),
            tree: tree::Tree::default(),
            open_file: None,
        }
    }

    /// Pasa a `view` o, si ya está en ella, vuelve a los agentes (lo buscado se borra: es de la
    /// otra lista).
    fn switch_view(&mut self, view: View) -> Intent {
        self.view = if self.view == view { View::Agents } else { view };
        self.query.clear();
        self.searching = false;
        self.armed = false;
        self.list.reset_selection();
        self.archived.reset();
        self.tree.reset();
        match self.view {
            View::Archived => Intent::ShowArchive,
            View::Files => Intent::FilesSync,
            View::Agents => Intent::Redraw,
        }
    }

    /// Vuelve a los agentes si está viendo las archivadas (ya no queda ninguna).
    pub fn show_agents(&mut self) {
        if self.view == View::Archived {
            self.switch_view(View::Archived);
        }
    }

    // ───────────────────────── Ficheros ─────────────────────────

    /// Está enseñando los ficheros.
    pub fn files_shown(&self) -> bool {
        self.open && self.view == View::Files
    }

    /// ⇧⌘E: a los ficheros o, si ya se ven, de vuelta a los agentes.
    pub fn toggle_files(&mut self) -> Intent {
        self.account = None;
        self.switch_view(View::Files)
    }

    /// El árbol sigue al panel activo, que está en `cwd` (ver `tree::Tree::sync`). Solo mientras
    /// se ven los ficheros.
    pub fn files_sync(&mut self, cwd: Option<&Path>, force: bool, now: Instant) -> Option<crate::filetree::Job> {
        if !self.files_shown() {
            return None;
        }
        self.tree.sync(cwd, force, now)
    }

    /// Cuándo toca repasar los ficheros que se ven.
    pub fn files_due(&self) -> Option<Instant> {
        self.files_shown().then(|| self.tree.due()).flatten()
    }

    pub fn files_expects(&self, gen: u64) -> bool {
        self.tree.expects(gen)
    }

    /// Lo leído en otro hilo: si hay que repintar y, si se pidió algo mientras, lo siguiente.
    pub fn files_loaded(&mut self, l: crate::filetree::Loaded, now: Instant) -> (bool, Option<crate::filetree::Job>) {
        self.tree.loaded(l, now)
    }

    /// La carpeta del árbol.
    pub fn files_root(&self) -> Option<&Path> {
        self.tree.root()
    }

    fn tree_intent(&mut self, a: tree::Act) -> Intent {
        match a {
            tree::Act::None => Intent::None,
            tree::Act::Redraw => Intent::Redraw,
            tree::Act::Sync => Intent::FilesSync,
            tree::Act::Open(p) => Intent::OpenFile(p),
            tree::Act::Reveal(p) => Intent::RevealFile(p),
            tree::Act::Drop(p) => Intent::DropFile(p),
        }
    }

    /// Se ha pulsado una fila del árbol y no se ha soltado (un clic o el principio de arrastrarla).
    pub fn holding(&self) -> bool {
        self.tree.holding()
    }

    /// Arrastrando una fila del árbol.
    pub fn dragging(&self) -> bool {
        self.tree.dragging()
    }

    /// El ratón se mueve con una fila pulsada. true si hay que repintar.
    pub fn drag_move(&mut self, x: f32, y: f32, scale: f32) -> bool {
        self.tree.drag_move(x, y, scale)
    }

    /// Una fila pulsada que no recibió el soltar: se olvida.
    pub fn cancel_hold(&mut self) {
        self.tree.cancel_press();
    }

    /// Se suelta el botón con una fila pulsada. `inside`: sobre la barra.
    pub fn release(&mut self, inside: bool) -> Intent {
        let a = self.tree.release(inside);
        self.tree_intent(a)
    }

    fn archived_intent(a: archived::Act) -> Intent {
        match a {
            archived::Act::None => Intent::None,
            archived::Act::Redraw => Intent::Redraw,
            archived::Act::Restore(id) => Intent::Restore(id),
            archived::Act::Forget(id) => Intent::Forget(id),
        }
    }

    /// Suelta el teclado (lo buscado se queda, filtrando).
    pub fn blur(&mut self) {
        self.account = None;
        self.focused = false;
        self.searching = false;
        // Sin el teclado, lo resaltado es el agente que tienes delante, no la última fila elegida.
        self.list.clear_selection();
    }

    /// El agente pasa el filtro y la búsqueda (sin distinguir mayúsculas: de qué va, la carpeta,
    /// quién es o lo que está haciendo).
    fn keeps_with(&self, a: &AgentRow, q: &str) -> bool {
        let st = a.status.state;
        let shown = match self.filter {
            Filter::All => true,
            Filter::Waiting => st == State::Waiting,
            Filter::Working => st == State::Working,
        };
        shown
            && (q.is_empty()
                || [
                    a.topic.as_deref(),
                    Some(a.project.as_str()),
                    Some(a.status.name.as_str()),
                    a.status.msg.as_deref(),
                ]
                .into_iter()
                .flatten()
                .any(|s| s.to_lowercase().contains(q)))
    }

    /// Dónde va el cursor del buscador, si es él quien recibe el teclado: tras tantos bytes de
    /// lo buscado (para que parpadee como el del terminal).
    pub fn caret(&self) -> Option<usize> {
        (self.open && self.focused && self.searching).then_some(self.query.len())
    }

    /// Alguna fila está entrando o saliendo (o el último frame la pilló a medio camino): hace
    /// falta otro frame.
    pub fn animating(&self, now: Instant) -> bool {
        self.moving || self.unsettled(now)
    }

    fn unsettled(&self, now: Instant) -> bool {
        !self.empty.settled(now) || self.fades.iter().any(|(_, f)| !f.settled(now))
    }

    /// Cuánto se ve ahora cada agente de `agents`. Los que pasan a cumplir o a dejar de cumplir
    /// el filtro o la búsqueda empiezan a entrar o a salir; los nuevos salen ya en su sitio.
    fn track(&mut self, agents: &[AgentRow], now: Instant) -> Vec<Vis> {
        self.fades.retain(|(pane, _)| agents.iter().any(|a| a.pane == *pane));
        let q = self.query.trim().to_lowercase();
        let mut vis = Vec::with_capacity(agents.len());
        for a in agents {
            let shown = self.keeps_with(a, &q);
            let i = self.fades.iter().position(|(pane, _)| *pane == a.pane).unwrap_or_else(|| {
                self.fades.push((a.pane, Fade::new(shown, now)));
                self.fades.len() - 1
            });
            let f = &mut self.fades[i].1;
            f.toward(shown, now);
            vis.push(Vis { amount: f.amount(now), live: shown });
        }
        vis
    }

    fn changed(&mut self) -> Intent {
        self.list.reset_selection();
        self.archived.reset();
        self.tree.reset();
        // Buscando ficheros: hace falta la lista de todos.
        if self.view == View::Files && !self.query.trim().is_empty() {
            if let Some(job) = self.tree.list_job(Instant::now()) {
                return Intent::FilesJob(job);
            }
        }
        Intent::Redraw
    }

    // ───────────────────────── Teclado ─────────────────────────

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        let named = match &ev.logical_key {
            Key::Named(n) => Some(*n),
            _ => None,
        };
        if self.account.is_some() && named == Some(NamedKey::Escape) {
            self.account = None;
            return Intent::Redraw;
        }
        if named == Some(NamedKey::Tab) {
            if let Some(next) = self.strip.next(self.account, mods.shift_key()) {
                self.account = Some(next);
                self.searching = false;
                return Intent::Redraw;
            }
        }
        if self.account.is_some() {
            return Intent::None;
        }
        // ← → cambian de filtro (también buscando: el buscador siempre escribe al final).
        if let (Some(NamedKey::ArrowLeft | NamedKey::ArrowRight), View::Agents) = (named, self.view) {
            let n = FILTERS.len();
            let i = FILTERS.iter().position(|f| *f == self.filter).unwrap_or(0);
            let step = if named == Some(NamedKey::ArrowRight) { 1 } else { n - 1 };
            self.filter = FILTERS[(i + step) % n];
            return self.changed();
        }
        let text_mods = !mods.control_key() && !mods.super_key();
        if self.searching {
            match named {
                Some(NamedKey::Escape) => {
                    if self.query.is_empty() {
                        self.searching = false;
                        return Intent::Redraw;
                    }
                    self.query.clear();
                    return self.changed();
                },
                Some(NamedKey::Backspace) => {
                    if mods.alt_key() || mods.control_key() {
                        let keep = self.query.trim_end().rfind(' ').map_or(0, |i| i + 1);
                        self.query.truncate(keep);
                    } else {
                        self.query.pop();
                    }
                    return self.changed();
                },
                // ↑ ↓ ⏎ siguen moviéndose por la lista.
                Some(
                    NamedKey::ArrowUp
                    | NamedKey::ArrowDown
                    | NamedKey::Enter
                    | NamedKey::PageUp
                    | NamedKey::PageDown
                    | NamedKey::Home
                    | NamedKey::End,
                ) => {},
                _ => {
                    if let Some(s) = ev.text.as_deref().filter(|s| text_mods && !s.chars().any(char::is_control)) {
                        self.query.push_str(s);
                        return self.changed();
                    }
                    return Intent::None;
                },
            }
        }
        if named == Some(NamedKey::Escape) {
            // Viendo las archivadas o los ficheros, se vuelve a los agentes.
            return match self.view {
                View::Agents => Intent::Unfocus,
                v => self.switch_view(v),
            };
        }
        // «/» abre el buscador, como en tantas listas.
        if text_mods && ev.key_without_modifiers().as_ref() == Key::Character("/") {
            self.searching = true;
            return Intent::Redraw;
        }
        if self.view == View::Archived {
            return Self::archived_intent(self.archived.key(ev, mods));
        }
        if self.view == View::Files {
            let a = self.tree.key(ev, mods, self.query.trim());
            return self.tree_intent(a);
        }
        match self.list.key(ev, mods) {
            smart::Intent::Unfocus => Intent::Unfocus,
            i => Intent::Smart(i),
        }
    }

    /// Atajos con ⌘ de la barra enfocada: ⌘⌫ borra la búsqueda (⌘F busca en el panel, y los
    /// agentes, ⇧⌘F). `None`: son de la App.
    pub fn cmd_key(&mut self, ev: &KeyEvent) -> Option<Intent> {
        if ev.logical_key == Key::Named(NamedKey::Backspace) {
            self.query.clear();
            return Some(self.changed());
        }
        None
    }

    /// Abre el buscador de agentes (⇧⌘F).
    pub fn focus_search(&mut self) {
        self.account = None;
        self.searching = true;
    }

    /// Texto (método de entrada, pegado) para el buscador. `None` si no lo está escribiendo.
    pub fn type_text(&mut self, s: &str) -> Option<Intent> {
        if !self.searching {
            return None;
        }
        self.query.extend(s.chars().filter(|c| !c.is_control()));
        Some(self.changed())
    }

    // ───────────────────────── Ratón ─────────────────────────

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h)
    }

    /// Clic en (`x`, `y`); `cmd`: con ⌘ pulsado.
    pub fn press(&mut self, x: f32, y: f32, cmd: bool) -> Intent {
        let hit = self.hit_at(x, y);
        if hit != Some(Hit::AccountDetail) {
            self.account = None;
        }
        match hit {
            // El detalle sale al pasar por encima: el clic solo la trae entera a la vista.
            Some(Hit::Account(a)) => {
                self.strip.show(a);
                self.focused = true;
                self.searching = false;
                Intent::Redraw
            },
            Some(Hit::AccountDetail) => Intent::None,
            Some(Hit::Toggle) => Intent::Toggle,
            Some(Hit::Top) => Intent::DragWindow,
            Some(Hit::Search) => {
                self.focused = true;
                self.searching = true;
                Intent::Redraw
            },
            Some(Hit::Clear) => {
                self.focused = true;
                if self.query.is_empty() {
                    self.searching = false;
                    Intent::Redraw
                } else {
                    self.query.clear();
                    self.changed()
                }
            },
            Some(Hit::Tab(i)) => {
                self.focused = true;
                self.filter = FILTERS[i];
                self.changed()
            },
            Some(Hit::NewProject) => Intent::NewProject,
            Some(Hit::NewSession) => Intent::NewSession,
            Some(Hit::Archive) => {
                self.focused = true;
                self.switch_view(View::Archived)
            },
            Some(Hit::Files) => {
                self.focused = true;
                self.switch_view(View::Files)
            },
            Some(Hit::Back) => {
                self.focused = true;
                let v = self.view;
                self.switch_view(v)
            },
            Some(Hit::FoldAll) => {
                self.focused = true;
                self.tree.fold_all();
                Intent::Redraw
            },
            Some(Hit::EmptyArchive) => {
                self.focused = true;
                if std::mem::take(&mut self.armed) {
                    Intent::EmptyArchive
                } else {
                    self.armed = true;
                    Intent::Redraw
                }
            },
            None if self.list_rect.contains(x, y) && self.view == View::Archived => {
                self.focused = true;
                self.searching = false;
                Self::archived_intent(self.archived.press(x, y))
            },
            None if self.list_rect.contains(x, y) && self.view == View::Files => {
                self.focused = true;
                self.searching = false;
                let a = self.tree.press(x, y, cmd);
                self.tree_intent(a)
            },
            None if self.list_rect.contains(x, y) => {
                self.focused = true;
                self.searching = false;
                match self.list.press(x, y) {
                    smart::Intent::None => Intent::Redraw,
                    i => Intent::Smart(i),
                }
            },
            None => {
                self.focused = true;
                Intent::Redraw
            },
        }
    }

    /// Clic central: en un agente de la lista, archivarlo.
    pub fn middle_press(&mut self, x: f32, y: f32) -> Intent {
        if self.view != View::Agents || self.hit_at(x, y).is_some() || !self.list_rect.contains(x, y) {
            return Intent::None;
        }
        match self.list.middle_press(x, y) {
            smart::Intent::None => Intent::None,
            i => Intent::Smart(i),
        }
    }

    /// Ratón encima: devuelve si hay que repintar y el cursor.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> (bool, CursorIcon) {
        let hit = self.hit_at(x, y);
        let mut changed = hit != self.hover;
        self.hover = hit;
        // La papelera se desarma en cuanto el ratón sale de ella.
        if hit != Some(Hit::EmptyArchive) && std::mem::take(&mut self.armed) {
            changed = true;
        }
        let mut icon = match hit {
            Some(Hit::Search) => CursorIcon::Text,
            Some(Hit::Top | Hit::AccountDetail | Hit::Account(_)) | None => CursorIcon::Default,
            Some(_) => CursorIcon::Pointer,
        };
        let in_list = hit.is_none() && self.list_rect.contains(x, y);
        if in_list && self.view == View::Archived {
            let (c, i) = self.archived.mouse_move(x, y);
            changed |= c;
            icon = i;
        } else if in_list && self.view == View::Files {
            let (c, i) = self.tree.mouse_move(x, y);
            changed |= c;
            icon = i;
        } else if in_list {
            let (c, i) = self.list.mouse_move(x, y);
            changed |= c;
            icon = i;
        } else {
            changed |= self.list.leave() | self.archived.leave() | self.tree.leave();
        }
        (changed, icon)
    }

    pub fn leave(&mut self) -> bool {
        self.hover.take().is_some()
            | self.list.leave()
            | self.archived.leave()
            | self.tree.leave()
            | std::mem::take(&mut self.armed)
            | std::mem::take(&mut self.edge_hover)
    }

    // ───────────────────────── Ancho ─────────────────────────

    /// Agarra el borde, que está en `edge`, con el ratón en `x`.
    pub fn start_resize(&mut self, x: f32, edge: f32) {
        self.leave();
        self.account = None;
        self.resize = Some(Resize { grab: x - edge, live: edge });
    }

    /// El borde agarrado sigue al ratón (`x`) hasta `room`, lo más ancha que cabe; por debajo del
    /// mínimo también, para ir fundiendo lo de dentro. true si ha cambiado el ancho.
    pub fn drag_resize(&mut self, x: f32, scale: f32, room: f32) -> bool {
        let Some(r) = self.resize.as_mut() else { return false };
        let live = (x - r.grab).min((MAX_W * scale).min(room)).max(1.0).round();
        std::mem::replace(&mut r.live, live) != live
    }

    /// Suelta el borde. true si lo de dentro ya se había fundido del todo: hay que plegarla (y al
    /// abrirla vuelve con el ancho de antes). Si no, se queda el nuevo, como poco el mínimo.
    pub fn end_resize(&mut self, scale: f32) -> bool {
        let Some(r) = self.resize.take() else { return false };
        if presence(r.live, scale) == 0.0 {
            return true;
        }
        self.chosen = Some((r.live / scale).max(MIN_W));
        false
    }

    /// Rueda o gesto en (`x`, `y`): sobre la fila de cuentas la desplaza de lado; en el resto,
    /// la lista. true si se ha movido algo.
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> bool {
        if let Some(moved) = self.strip.wheel(x, y, dx, dy) {
            return moved;
        }
        match self.view {
            View::Agents => self.list.wheel(dy),
            View::Archived => self.archived.wheel(dy),
            View::Files => self.tree.wheel(dy),
        }
    }

    // ───────────────────────── Dibujo ─────────────────────────

    /// Dibuja la barra en `rect` (desde arriba de la ventana). `inset`: dónde acaban los botones
    /// de la ventana. `data`: con todos los agentes; los que no pasan el filtro o la búsqueda se
    /// funden al salir (y al volver). `archived`: las conversaciones archivadas.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ctx: &mut Ctx,
        rect: Rect,
        inset: f32,
        data: &smart::Data,
        archived: &[Entry],
        accounts: &[Account],
        win_w: f32,
    ) {
        self.hits.clear();
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let line = s.round().max(1.0);
        // Del mismo fondo que la ventana (negro puro en el tema oscuro), sin nada que la separe.
        let bg = Color([theme.chrome.0[0], theme.chrome.0[1], theme.chrome.0[2], 1.0]);
        ctx.rect(L_TERM, rect, bg);
        // El borde empieza donde se puede agarrar, bajo los controles fijos de la ventana.
        let bar_h = crate::draw::bar_height(ctx.fonts, s);
        let grip = match (self.resize.is_some(), self.edge_hover) {
            (true, _) => Some(crate::draw::Grip::Drag),
            (_, true) => Some(crate::draw::Grip::Hover),
            _ => None,
        };
        if let Some(grip) = grip.filter(|_| rect.h > bar_h) {
            let edge = Rect::new(rect.x + rect.w - line, rect.y + bar_h, line, rect.h - bar_h);
            crate::draw::draw_grip(ctx, edge, grip);
        }
        if self.view == View::Archived && archived.is_empty() {
            self.armed = false;
        }

        // Arriba: los botones de la ventana (los pone macOS) y el de plegar.
        self.hits.push((Rect::new(rect.x, rect.y, rect.w - line, bar_h), Hit::Top));
        let tr = toggle_rect(ctx.fonts, s, inset);
        draw_toggle(ctx, tr, true, self.hover == Some(Hit::Toggle), None);
        self.hits.push((tr, Hit::Toggle));

        // Arrastrando el borde por debajo del mínimo, lo de dentro no se estruja: se queda a su
        // ancho mínimo, se va por la izquierda tras el borde y se funde. Fundido del todo, soltar
        // la pliega. El botón de plegar no se mueve ni se funde: es lo que quedará.
        let (full, alpha) = content_layout(rect.w, s, self.sliding.filter(|_| self.resize.is_none()));
        let rect = Rect::new(rect.x + rect.w - full, rect.y, full, rect.h);
        let inside = ctx.frame.mark();

        // La cabecera (`header`): sesión y proyecto nuevos, el buscador y los filtros.
        let top = self.draw_header(ctx, rect, bar_h + ch * 0.35, data, archived.len(), bg);
        // Medidas del pie (y de la fila de cuentas).
        let pad = (cw * 1.0).round();
        let hh = (ch * 1.7).round();

        // La lista, entre la cabecera y el pie. El pie y la fila de cuentas, del mismo alto.
        let fh = (ch * 2.2).round();
        let foot = Rect::new(rect.x, (rect.y + rect.h - fh).max(top), rect.w - line, fh);
        let row_h = if accounts.is_empty() || foot.y - top < 2.0 * fh { 0.0 } else { fh };
        let account_row = Rect::new(foot.x, foot.y - row_h, foot.w, row_h);
        let body = Rect::new(rect.x, top, rect.w - line, (account_row.y - top).max(0.0));
        self.list_rect = body;
        match self.view {
            View::Agents => {
                let vis = self.track(data.agents, data.now);
                self.list.draw_list(ctx, body, self.focused && !self.searching, data, bg, &vis);
                // Hay agentes, pero ninguno pasa el filtro o la búsqueda: lo dice, fundiéndose con
                // las filas que se van o que vuelven.
                self.empty.toward(!vis.iter().any(|v| v.live), data.now);
                let alpha = Vis { amount: self.empty.amount(data.now), live: false }.alpha();
                if !data.agents.is_empty() && alpha > 0.0 {
                    let drawn = ctx.frame.mark();
                    smart::center_text(ctx, body, t(S::SideNoMatches), None);
                    ctx.frame.fade_since(drawn, alpha);
                }
                self.moving = self.unsettled(data.now);
            },
            View::Archived => {
                self.moving = false;
                let now = crate::restore::now_secs();
                self.archived.draw(ctx, body, self.focused && !self.searching, archived, &self.query, now);
            },
            View::Files => {
                self.moving = false;
                let focused = self.focused && !self.searching;
                self.tree.draw(ctx, body, focused, &self.query, self.open_file.as_deref());
            },
        }

        // Abajo, tapando lo que se salga de la lista: los botones de las otras vistas (los
        // ficheros y las archivadas, con cuántas hay), encendidos mientras se ven, alineados con
        // el buscador.
        ctx.rect(L_PANE_UI, foot, bg);
        ctx.frame.rect(L_PANE_UI, foot.x, foot.y, foot.w, line, theme.border);
        let fb = Rect::new(rect.x + pad, foot.y + ((fh - hh) / 2.0).round(), foot.w - 2.0 * pad, hh);
        let gap = (cw * 0.5).round();
        let half = ((fb.w - gap) / 2.0).floor();
        let files_b = Rect::new(fb.x, fb.y, half, hh);
        let archive_b = Rect::new(fb.x + half + gap, fb.y, fb.x + fb.w - (fb.x + half + gap), hh);
        let count = if archived.is_empty() { String::new() } else { archived.len().to_string() };
        self.foot_button(ctx, files_b, Icon::Folder, t(S::SideFiles), "", Hit::Files, View::Files);
        self.foot_button(ctx, archive_b, Icon::Archive, t(S::SideArchived), &count, Hit::Archive, View::Archived);
        if row_h > 0.0 {
            let open: Vec<Agent> = data.agents.iter().filter_map(|a| a.status.agent).collect();
            self.draw_accounts(ctx, account_row, pad, hh, accounts, &open, bg);
        } else {
            self.account = None;
            self.strip = Default::default();
        }
        ctx.frame.fade_since(inside, alpha);
        self.tree.draw_drag(ctx, bg);
        if self.resize.is_some() || self.tree.dragging() {
            return;
        }

        // Qué hace cada botón.
        let tip = match self.hover {
            Some(Hit::Toggle) => Some((tr, t(S::SideHide), "⇧⌘A")),
            // Sin nombre cuando no cabe: entonces lo dice al pasar el ratón.
            Some(Hit::NewProject) => {
                self.rect_of(Hit::NewProject).filter(|r| r.w < r.h * 1.5).map(|r| (r, t(S::SideNewProject), ""))
            },
            Some(Hit::EmptyArchive) => {
                let label = if self.armed { S::SideEmptyConfirm } else { S::SideEmptyArchive };
                self.rect_of(Hit::EmptyArchive).map(|r| (r, t(label), ""))
            },
            // Encima de los botones de abajo: debajo se saldría de la ventana (`draw_tooltip` lo pone
            // a 6 pt bajo lo que se le da).
            Some(Hit::Archive | Hit::Files) => {
                let (b, view, show, keys) = if self.hover == Some(Hit::Files) {
                    (files_b, View::Files, S::SideShowFiles, "⇧⌘E")
                } else {
                    (archive_b, View::Archived, S::SideShowArchived, "")
                };
                let (label, keys) = if self.view == view { (S::SideBackToAgents, "esc") } else { (show, keys) };
                let above = (b.y - smart::tooltip_height(ctx.fonts) - 12.0 * s).round();
                Some((Rect::new(b.x, above, b.w, 0.0), t(label), keys))
            },
            Some(Hit::FoldAll) => self.rect_of(Hit::FoldAll).map(|r| (r, t(S::SideFoldAll), "")),
            None => match self.view {
                View::Agents => self.list.button_tip(),
                View::Archived => self.archived.tip(),
                View::Files => None,
            }
            .map(|(r, label)| (r, label, "")),
            _ => None,
        };
        if let Some((r, label, keys)) = tip {
            smart::draw_tooltip(ctx, r, label, keys, win_w);
        }
    }

    fn rect_of(&self, hit: Hit) -> Option<Rect> {
        self.hits.iter().find(|(_, h)| *h == hit).map(|(r, _)| *r)
    }

    /// Un botón de abajo: el icono, el nombre y, si hay, una cuenta a la derecha. Encendido
    /// mientras se ve su vista.
    #[allow(clippy::too_many_arguments)]
    fn foot_button(&mut self, ctx: &mut Ctx, b: Rect, icon: Icon, label: &str, count: &str, hit: Hit, view: View) {
        let theme = ctx.theme;
        let (cw, s) = (ctx.fonts.cell_w, ctx.scale);
        let on = self.view == view;
        let over = self.hover == Some(hit);
        if on || over {
            ctx.rounded(L_PANE_UI, b, (6.0 * s).round(), theme.fg.alpha(if on { 0.08 } else { 0.05 }));
        }
        let foot_font = font::UI | font::SMALL;
        let small = ctx.fonts.cell(foot_font);
        let ipx = (small.h * 0.85).round();
        let fix = b.x + (cw * 0.5).round();
        if let Some(g) = ctx.renderer.icon(icon, ipx as u32) {
            let c = if on {
                theme.accent
            } else if over {
                theme.fg
            } else {
                theme.muted
            };
            ctx.frame.glyph(L_PANE_UI, &g, fix, (b.y + (b.h - ipx) / 2.0).round(), c);
        }
        let count_w = ctx.text_width_in(count, foot_font);
        let count_x = (b.x + b.w - (cw * 0.8).round() - count_w).round();
        let ltx = fix + ipx + (cw * 0.7).round();
        let fty = (b.y + (b.h - small.h) / 2.0).round();
        let end = if count.is_empty() { b.x + b.w - (cw * 0.5).round() } else { count_x - cw };
        let label = ctx.fit(label, end - ltx, foot_font);
        ctx.text(L_PANE_UI, ltx, fty, &label, if on || over { theme.fg } else { theme.muted }, foot_font);
        if !count.is_empty() {
            ctx.text(L_PANE_UI, count_x, fty, count, theme.muted, foot_font);
        }
        self.hits.push((b, hit));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releasing_a_narrow_sidebar_preserves_its_fade() {
        let scale = 2.0;
        let min = MIN_W * scale;
        let close = CLOSE_W * scale;
        // Al cerrarse no reaparece lo que ya no se veía al soltar.
        for w in [close, close / 2.0, 1.0] {
            assert_eq!(content_layout(w, scale, Some(close)), (min, 0.0));
        }
        // Al volver al mínimo parte de la misma posición y opacidad.
        let half = (min + close) / 2.0;
        assert_eq!(content_layout(half, scale, None), content_layout(half, scale, Some(min)));
        assert_eq!(content_layout(half, scale, Some(min)), (min, 0.25));
        assert_eq!(content_layout(min, scale, Some(min)), (min, 1.0));
    }

    #[test]
    fn dragging_the_edge_closes_it_only_once_faded() {
        let s = 2.0;
        let mut bar = Sidebar::new();
        // Entre el mínimo y donde se pliega: lo de dentro a medio fundir; al soltar, el mínimo.
        bar.start_resize(600.0, 600.0);
        assert!(bar.drag_resize(330.0, s, 2000.0));
        assert!((presence(330.0, s) - 0.5).abs() < 1e-6);
        assert!(!bar.end_resize(s));
        assert_eq!(bar.chosen, Some(MIN_W));
        // Fundido del todo: se pliega y se queda con el ancho de antes.
        bar.start_resize(600.0, 600.0);
        bar.drag_resize(2.0 * CLOSE_W, s, 2000.0);
        assert!(bar.end_resize(s));
        assert_eq!(bar.chosen, Some(MIN_W));
        // Hacia fuera, hasta lo que cabe (el ancho se guarda en puntos).
        bar.start_resize(605.0, 600.0);
        bar.drag_resize(5000.0, s, 900.0);
        assert_eq!(bar.resize.map(|r| r.live), Some(900.0));
        assert!(!bar.end_resize(s));
        assert_eq!(bar.chosen, Some(450.0));
    }
}
