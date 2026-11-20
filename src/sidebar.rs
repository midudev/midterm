//! Barra lateral de agentes: a la izquierda de la ventana y a toda altura (los botones de la
//! ventana quedan arriba, en ella), con los agentes de todas las pestañas agrupados por carpeta.
//! Arriba, el botón de plegarla (que sigue en su sitio, en la barra de pestañas, cuando está
//! plegada), un buscador, el filtro, un proyecto nuevo y una sesión nueva.
//!
//! La lista es la del panel de agentes (`SmartPane::draw_list`); este módulo pone la cabecera,
//! filtra y reparte el teclado y el ratón. Lo que hay que hacer vuelve como `Intent`.
//!
//! Abajo, el botón de la caja cambia a las conversaciones archivadas (`archived`, con los datos
//! en `crate::archive`): se recuperan o se borran una a una, y la papelera de arriba las borra
//! todas (pide un segundo clic).

mod archived;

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
use crate::renderer::{L_CURSOR, L_PANE_UI, L_TERM, L_TOP, L_UI};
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
    Filter,
    NewProject,
    NewSession,
    Menu,
    Item(usize),
    /// Abajo: las conversaciones archivadas (o, viéndolas, volver a los agentes).
    Archive,
    /// Viendo las archivadas: borrarlas todas.
    EmptyArchive,
}

/// Lo que enseña la lista.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Agents,
    Archived,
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
    /// El ratón está sobre su borde (se resalta: se puede agarrar).
    pub edge_hover: bool,
    /// Tiene el teclado (se le ha hecho clic o se ha llegado con ⇧⌘A).
    pub focused: bool,
    list: SmartPane,
    query: String,
    /// Lo que se escribe va al buscador.
    searching: bool,
    filter: Filter,
    /// Menú del filtro abierto, y su opción elegida con el teclado.
    menu: bool,
    menu_sel: usize,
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
        }
    }

    /// Cambia entre los agentes y las archivadas (lo buscado se borra: es de la otra lista).
    fn switch_view(&mut self) -> Intent {
        self.view = if self.view == View::Agents { View::Archived } else { View::Agents };
        self.query.clear();
        self.searching = false;
        self.menu = false;
        self.armed = false;
        self.list.reset_selection();
        self.archived.reset();
        if self.view == View::Archived {
            Intent::ShowArchive
        } else {
            Intent::Redraw
        }
    }

    /// Vuelve a los agentes si está viendo las archivadas (ya no queda ninguna).
    pub fn show_agents(&mut self) {
        if self.view == View::Archived {
            self.switch_view();
        }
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
        self.focused = false;
        self.searching = false;
        self.menu = false;
    }

    /// El agente pasa el filtro y la búsqueda (sin distinguir mayúsculas: de qué va, la carpeta,
    /// quién es o lo que está haciendo).
    pub fn keeps(&self, a: &AgentRow) -> bool {
        let st = a.status.state;
        let shown = match self.filter {
            Filter::All => true,
            Filter::Waiting => st == State::Waiting,
            Filter::Working => st == State::Working,
        };
        let q = self.query.trim().to_lowercase();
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
                .any(|s| s.to_lowercase().contains(&q)))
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
        let mut vis = Vec::with_capacity(agents.len());
        for a in agents {
            let shown = self.keeps(a);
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
        Intent::Redraw
    }

    // ───────────────────────── Teclado ─────────────────────────

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        let named = match &ev.logical_key {
            Key::Named(n) => Some(*n),
            _ => None,
        };
        if self.menu {
            let n = FILTERS.len();
            match named {
                Some(NamedKey::Escape) => self.menu = false,
                Some(NamedKey::ArrowDown) => self.menu_sel = (self.menu_sel + 1) % n,
                Some(NamedKey::ArrowUp) => self.menu_sel = (self.menu_sel + n - 1) % n,
                Some(NamedKey::Enter | NamedKey::Space) => {
                    self.filter = FILTERS[self.menu_sel];
                    self.menu = false;
                    return self.changed();
                },
                _ => return Intent::None,
            }
            return Intent::Redraw;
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
            // Viendo las archivadas, se vuelve a los agentes.
            return if self.view == View::Archived { self.switch_view() } else { Intent::Unfocus };
        }
        // «/» abre el buscador, como en tantas listas.
        if text_mods && ev.key_without_modifiers().as_ref() == Key::Character("/") {
            self.searching = true;
            return Intent::Redraw;
        }
        if self.view == View::Archived {
            return Self::archived_intent(self.archived.key(ev, mods));
        }
        match self.list.key(ev, mods) {
            smart::Intent::Unfocus => Intent::Unfocus,
            i => Intent::Smart(i),
        }
    }

    /// Atajos con ⌘ de la barra enfocada: ⌘F busca y ⌘⌫ borra la búsqueda. `None`: son de la App.
    pub fn cmd_key(&mut self, ev: &KeyEvent) -> Option<Intent> {
        if ev.logical_key == Key::Named(NamedKey::Backspace) {
            self.query.clear();
            return Some(self.changed());
        }
        match ev.key_without_modifiers().as_ref() {
            Key::Character(c) if c.eq_ignore_ascii_case("f") => {
                self.searching = true;
                Some(Intent::Redraw)
            },
            _ => None,
        }
    }

    /// Texto (método de entrada, pegado) para el buscador. true si lo está escribiendo.
    pub fn type_text(&mut self, s: &str) -> bool {
        if !self.searching {
            return false;
        }
        self.query.extend(s.chars().filter(|c| !c.is_control()));
        self.changed();
        true
    }

    // ───────────────────────── Ratón ─────────────────────────

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h)
    }

    pub fn press(&mut self, x: f32, y: f32) -> Intent {
        let hit = self.hit_at(x, y);
        if self.menu {
            self.menu = false;
            return match hit {
                Some(Hit::Item(i)) => {
                    self.filter = FILTERS[i];
                    self.changed()
                },
                _ => Intent::Redraw,
            };
        }
        match hit {
            Some(Hit::Toggle) => Intent::Toggle,
            Some(Hit::Top) => Intent::DragWindow,
            Some(Hit::Search) => {
                self.focused = true;
                self.searching = true;
                Intent::Redraw
            },
            Some(Hit::Filter) => {
                self.focused = true;
                self.menu = true;
                self.menu_sel = FILTERS.iter().position(|f| *f == self.filter).unwrap_or(0);
                Intent::Redraw
            },
            Some(Hit::NewProject) => Intent::NewProject,
            Some(Hit::NewSession) => Intent::NewSession,
            Some(Hit::Menu | Hit::Item(_)) => Intent::None,
            Some(Hit::Archive) => {
                self.focused = true;
                self.switch_view()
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
            Some(Hit::Top | Hit::Menu) | None => CursorIcon::Default,
            Some(_) => CursorIcon::Pointer,
        };
        let in_list = hit.is_none() && self.list_rect.contains(x, y);
        if in_list && self.view == View::Archived {
            let (c, i) = self.archived.mouse_move(x, y);
            changed |= c;
            icon = i;
        } else if in_list {
            let (c, i) = self.list.mouse_move(x, y);
            changed |= c;
            icon = i;
        } else {
            changed |= self.list.leave() | self.archived.leave();
        }
        (changed, icon)
    }

    pub fn leave(&mut self) -> bool {
        self.hover.take().is_some()
            | self.list.leave()
            | self.archived.leave()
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
        }
    }

    // ───────────────────────── Dibujo ─────────────────────────

    /// Dibuja la barra en `rect` (desde arriba de la ventana). `inset`: dónde acaban los botones
    /// de la ventana. `data`: con todos los agentes; los que no pasan el filtro o la búsqueda se
    /// funden al salir (y al volver). `archived`: las conversaciones archivadas.
    pub fn draw(&mut self, ctx: &mut Ctx, rect: Rect, inset: f32, data: &smart::Data, archived: &[Entry], win_w: f32) {
        self.hits.clear();
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let line = s.round().max(1.0);
        let bg = theme.chrome.mix(theme.fg, 0.04);
        let bg = Color([bg.0[0], bg.0[1], bg.0[2], 1.0]);
        ctx.rect(L_TERM, rect, bg);
        // El borde, que se agarra para cambiar el ancho: resaltado (como un divisor) al pasar por
        // encima o arrastrándolo.
        if self.resize.is_some() || self.edge_hover {
            ctx.frame.rect(L_UI, rect.x + rect.w - 2.0 * line, rect.y, 3.0 * line, rect.h, theme.accent);
        } else {
            ctx.frame.rect(L_UI, rect.x + rect.w - line, rect.y, line, rect.h, theme.border);
        }
        let bar_h = crate::draw::bar_height(ctx.fonts, s);
        if self.view == View::Archived && archived.is_empty() {
            self.armed = false;
        }

        // Arriba: los botones de la ventana (los pone macOS) y el de plegar.
        self.hits.push((Rect::new(rect.x, rect.y, rect.w - line, bar_h), Hit::Top));
        let tr = toggle_rect(ctx.fonts, s, inset);
        draw_toggle(ctx, tr, true, self.hover == Some(Hit::Toggle), None);
        self.hits.push((tr, Hit::Toggle));

        // Cabecera: el buscador y, a la derecha, filtrar, proyecto nuevo y sesión nueva. Viendo
        // las archivadas, solo la papelera (si hay algo que borrar).
        let pad = (cw * 1.0).round();
        let hh = (ch * 1.9).round();
        let hy = (bar_h + ch * 0.55).round();
        let gap = (2.0 * s).round();
        let mut bx = rect.x + rect.w - line - pad - hh;
        let buttons: &[(Hit, Icon)] = match self.view {
            View::Agents => {
                &[(Hit::NewSession, Icon::SquarePen), (Hit::NewProject, Icon::FolderPlus), (Hit::Filter, Icon::Filter)]
            },
            View::Archived if archived.is_empty() => &[],
            View::Archived => &[(Hit::EmptyArchive, Icon::Trash)],
        };
        for &(hit, icon) in buttons {
            let r = Rect::new(bx, hy, hh, hh);
            let over = self.hover == Some(hit);
            let active = hit == Hit::Filter && (self.filter != Filter::All || self.menu);
            // Pulsada una vez, en rojo: el segundo clic lo borra todo.
            let armed = hit == Hit::EmptyArchive && self.armed;
            if armed {
                ctx.rounded(L_PANE_UI, r, (6.0 * s).round(), theme.error.alpha(0.16));
            } else if over || (active && self.menu) {
                ctx.rounded(L_PANE_UI, r, (6.0 * s).round(), theme.fg.alpha(0.08));
            }
            let px = (hh * 0.55).round();
            if let Some(g) = ctx.renderer.icon(icon, px as u32) {
                let o = ((hh - px) / 2.0).round();
                let color = if armed {
                    theme.error
                } else if active {
                    theme.accent
                } else if over {
                    theme.fg
                } else {
                    theme.muted
                };
                ctx.frame.glyph(L_PANE_UI, &g, r.x + o, r.y + o, color);
            }
            self.hits.push((r, hit));
            bx -= hh + gap;
        }
        let search = Rect::new(rect.x + pad, hy, (bx + hh - (cw * 0.5).round() - (rect.x + pad)).max(hh), hh);
        if self.searching && self.focused {
            ctx.rounded(L_PANE_UI, search, (6.0 * s).round(), theme.fg.alpha(0.07));
        } else if self.hover == Some(Hit::Search) {
            ctx.rounded(L_PANE_UI, search, (6.0 * s).round(), theme.fg.alpha(0.04));
        }
        let ui = ctx.fonts.cell(font::UI);
        let ipx = (hh * 0.5).round();
        let ix = search.x + (cw * 0.5).round();
        if let Some(g) = ctx.renderer.icon(Icon::Search, ipx as u32) {
            ctx.frame.glyph(L_PANE_UI, &g, ix, (hy + (hh - ipx) / 2.0).round(), theme.muted);
        }
        let tx = ix + ipx + (cw * 0.7).round();
        let ty = (hy + (hh - ui.h) / 2.0).round();
        let room = search.x + search.w - tx - cw * 0.5;
        if self.query.is_empty() {
            let ph = if self.view == View::Archived { S::SideSearchArchived } else { S::SideSearch };
            let ph = ctx.fit(t(ph), room, font::UI);
            ctx.text(L_PANE_UI, tx, ty, &ph, theme.muted, font::UI);
        } else {
            let q = ctx.fit_tail(&self.query, room, font::UI);
            ctx.text(L_PANE_UI, tx, ty, &q, theme.fg, font::UI);
        }
        if self.searching && self.focused {
            // En la capa del cursor del terminal y con su celda: parpadea igual (ver `crate::blink`).
            let shown = ctx.fit_tail(&self.query, room, font::UI);
            let cx = (tx + ctx.text_width_in(&shown, font::UI)).round();
            let caret_h = (ui.h * 1.05).round();
            let cy = (hy + (hh - caret_h) / 2.0).round();
            ctx.frame.rect(L_CURSOR, cx, cy, line, caret_h, theme.fg);
            ctx.frame.cursor_cell = Some([cx, cy, line, caret_h]);
        }
        self.hits.push((search, Hit::Search));

        // La lista, entre la cabecera y el pie.
        let top = (hy + hh + ch * 0.35).round();
        let fh = (ch * 2.6).round();
        let foot = Rect::new(rect.x, (rect.y + rect.h - fh).max(top), rect.w - line, fh);
        let body = Rect::new(rect.x, top, rect.w - line, (foot.y - top).max(0.0));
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
        }

        // Abajo, tapando lo que se salga de la lista: la caja de las archivadas, con cuántas hay
        // (encendida mientras se ven), alineada con el buscador.
        ctx.rect(L_PANE_UI, foot, bg);
        ctx.frame.rect(L_PANE_UI, foot.x, foot.y, foot.w, line, theme.border);
        let fb = Rect::new(rect.x + pad, foot.y + ((fh - hh) / 2.0).round(), foot.w - 2.0 * pad, hh);
        let on = self.view == View::Archived;
        let over = self.hover == Some(Hit::Archive);
        if on || over {
            ctx.rounded(L_PANE_UI, fb, (6.0 * s).round(), theme.fg.alpha(if on { 0.08 } else { 0.05 }));
        }
        let fix = fb.x + (cw * 0.5).round();
        if let Some(g) = ctx.renderer.icon(Icon::Archive, ipx as u32) {
            let c = if on {
                theme.accent
            } else if over {
                theme.fg
            } else {
                theme.muted
            };
            ctx.frame.glyph(L_PANE_UI, &g, fix, (fb.y + (hh - ipx) / 2.0).round(), c);
        }
        let small = ctx.fonts.cell(font::UI | font::SMALL);
        let count = if archived.is_empty() { String::new() } else { archived.len().to_string() };
        let count_w = ctx.text_width_in(&count, font::UI | font::SMALL);
        let count_x = (fb.x + fb.w - (cw * 0.8).round() - count_w).round();
        let ltx = fix + ipx + (cw * 0.7).round();
        let fty = (fb.y + (hh - ui.h) / 2.0).round();
        let label = ctx.fit(t(S::SideArchived), count_x - cw - ltx, font::UI);
        ctx.text(L_PANE_UI, ltx, fty, &label, if on || over { theme.fg } else { theme.muted }, font::UI);
        if !count.is_empty() {
            let cy = fty + (ui.baseline - small.baseline).round();
            ctx.text(L_PANE_UI, count_x, cy, &count, theme.muted, font::UI | font::SMALL);
        }
        self.hits.push((fb, Hit::Archive));

        if self.menu {
            self.draw_menu(ctx, bg);
        }
        // Qué hace cada botón.
        let tip = match self.hover.filter(|_| !self.menu) {
            Some(Hit::Toggle) => Some((tr, t(S::SideHide), "⇧⌘A")),
            Some(Hit::NewSession) => self.rect_of(Hit::NewSession).map(|r| (r, t(S::SideNewSession), "⇧⌘T")),
            Some(Hit::NewProject) => self.rect_of(Hit::NewProject).map(|r| (r, t(S::SideNewProject), "")),
            Some(Hit::Filter) => self.rect_of(Hit::Filter).map(|r| (r, t(S::SideFilter), "")),
            Some(Hit::EmptyArchive) => {
                let label = if self.armed { S::SideEmptyConfirm } else { S::SideEmptyArchive };
                self.rect_of(Hit::EmptyArchive).map(|r| (r, t(label), ""))
            },
            Some(Hit::Archive) => {
                // Encima del botón: debajo se saldría de la ventana (`draw_tooltip` lo pone a
                // 6 pt bajo lo que se le da).
                let (label, keys) = if on { (S::SideBackToAgents, "esc") } else { (S::SideShowArchived, "") };
                let above = (fb.y - (ch * 1.8).round() - 12.0 * s).round();
                Some((Rect::new(fb.x, above, fb.w, 0.0), t(label), keys))
            },
            None => match self.view {
                View::Agents => self.list.button_tip(),
                View::Archived => self.archived.tip(),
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

    /// El menú del filtro, colgado de su botón.
    fn draw_menu(&mut self, ctx: &mut Ctx, bg: Color) {
        let Some(anchor) = self.rect_of(Hit::Filter) else { return };
        let theme = ctx.theme;
        let s = ctx.scale;
        let u = ctx.fonts.cell(font::UI).h;
        let row_h = (u * 1.7).round();
        let pad = (u * 0.3).round();
        let ip = (u * 0.55).round();
        let check = (u * 0.8).round();
        let text_w = FILTERS.iter().map(|f| ctx.text_width_in(f.label(), font::UI)).fold(0.0, f32::max);
        let w = (2.0 * pad + ip + text_w + ip + check + ip).round();
        let h = 2.0 * pad + FILTERS.len() as f32 * row_h;
        let x = (anchor.x + anchor.w - w).max((6.0 * s).round());
        let r = Rect::new(x, (anchor.y + anchor.h + 4.0 * s).round(), w, h);
        let radius = (u * 0.5).round();
        let line = (s * 0.5).round().max(1.0);
        let shadow = Rect::new(r.x - line, r.y + (2.0 * s).round() - line, r.w + 2.0 * line, r.h + 2.0 * line);
        ctx.rounded(L_TOP, shadow, radius + line, Color([0.0, 0.0, 0.0, if theme.dark { 0.35 } else { 0.12 }]));
        ctx.rounded(L_TOP, r, radius, bg.mix(theme.fg, 0.16));
        let fill = if theme.dark { bg.mix(theme.fg, 0.06) } else { bg.mix(Color([1.0, 1.0, 1.0, 1.0]), 0.7) };
        ctx.rounded(L_TOP, Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 2.0 * line), radius - line, fill);
        self.hits.push((r, Hit::Menu));
        for (i, f) in FILTERS.iter().enumerate() {
            let row = Rect::new(r.x + pad, r.y + pad + i as f32 * row_h, r.w - 2.0 * pad, row_h);
            let hot = match self.hover {
                Some(Hit::Item(j)) => j == i,
                _ => self.menu_sel == i,
            };
            if hot {
                ctx.rounded(L_TOP, row, (u * 0.35).round(), theme.fg.alpha(0.09));
            }
            ctx.text(L_TOP, row.x + ip, (row.y + (row_h - u) / 2.0).round(), f.label(), theme.fg, font::UI);
            if *f == self.filter {
                if let Some(g) = ctx.renderer.icon(Icon::Check, check as u32) {
                    let cy = (row.y + (row_h - check) / 2.0).round();
                    ctx.frame.glyph(L_TOP, &g, row.x + row.w - ip - check, cy, theme.fg);
                }
            }
            self.hits.push((row, Hit::Item(i)));
        }
    }
}
