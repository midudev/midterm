//! Paneles inteligentes: los agentes de todas las pestañas, los servidores web en marcha y tus
//! procesos.
//!
//! Son hojas del árbol de paneles de la pestaña, como un terminal (se dividen, se redimensionan,
//! se mueven con ⌘⌥ + flechas y se cierran con ⌘W), pero no tienen shell: los dibuja midterm con
//! lo que sabe de todos los paneles y del sistema. Este módulo es solo la vista; los datos los
//! prepara la App en cada frame (`Data`) y lo que hay que hacer vuelve como `Intent`.

use std::time::{Duration, Instant};

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::CursorIcon;

use crate::agents::Agent;
use crate::agentstatus::{self, State, Status};
use crate::config::Color;
use crate::draw::{truncate, Ctx};
use crate::font;
use crate::i18n::{self, t, tf, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::ports::Port;
use crate::renderer::{L_DECOR, L_PANE_UI, L_TERM, L_TOP, L_TOP_BADGE, L_UI};

mod procview;
pub use procview::ProcRow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Agents,
    Ports,
    Procs,
}

impl Kind {
    pub fn icon(self) -> Icon {
        match self {
            Kind::Agents => Icon::Bot,
            Kind::Ports => Icon::Globe,
            Kind::Procs => Icon::Activity,
        }
    }

    pub fn title(self) -> &'static str {
        t(match self {
            Kind::Agents => S::SmartAgents,
            Kind::Ports => S::SmartPorts,
            Kind::Procs => S::SmartProcs,
        })
    }
}

/// Un agente, tal como lo ve el panel.
#[derive(Clone)]
pub struct AgentRow {
    pub pane: usize,
    pub status: Status,
    /// Carpeta del panel.
    pub project: String,
    /// De qué va: el título que el agente ha puesto a la pestaña (Claude Code resume lo que le
    /// has pedido), si dice algo.
    pub topic: Option<String>,
    /// Se ve ahora mismo (no hace falta ir).
    pub here: bool,
    /// Es el que tienes delante: el del panel con el foco de la pestaña activa. Con el foco en
    /// un panel sin agente (un terminal), ninguno. Su fila va resaltada.
    pub current: bool,
}

/// Un puerto, con el panel de midterm que lo lanzó (si lo lanzó uno).
pub struct PortRow<'a> {
    pub port: &'a Port,
    pub pane: Option<usize>,
    /// Carpeta del proceso, abreviada (`~/Dev/app`).
    pub project: String,
}

/// Cuánto se ve una fila de la lista de agentes mientras entra o sale de ella (la barra lateral
/// las funde al buscar o filtrar). Al entrar se abre primero su hueco y luego aparece; al salir,
/// al revés: así nunca se pisa con las de al lado.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vis {
    /// De 0 (fuera) a 1 (del todo), al ritmo del reloj.
    pub amount: f32,
    /// Se queda (entra o ya estaba): se puede elegir y pulsar. Las que se van, no.
    pub live: bool,
}

impl Vis {
    pub const FULL: Vis = Vis { amount: 1.0, live: true };

    /// Lo que ocupa su hueco (0–1): crece en la primera mitad del camino.
    pub fn room(self) -> f32 {
        smooth((self.amount / 0.5).clamp(0.0, 1.0))
    }

    /// Su opacidad (0–1): en la segunda mitad, ya con el hueco abierto.
    pub fn alpha(self) -> f32 {
        smooth(((self.amount - 0.45) / 0.55).clamp(0.0, 1.0))
    }
}

/// Curva suave, como en el resto de la app (3x² − 2x³).
fn smooth(x: f32) -> f32 {
    x * x * (3.0 - 2.0 * x)
}

/// Ordena los agentes para el panel: juntos los de cada carpeta, primero las carpetas más
/// usadas en los últimos 7 días (tokens y tareas) y, dentro de cada una, por uso del agente y
/// luego por estado (lo que te necesita arriba). Si empatan en uso, sube la carpeta con el agente
/// que más te necesita. Los que no tienen carpeta van al principio (salen sin cabecera).
pub fn group_agents(rows: &mut [AgentRow], usage: &crate::stats::WeekUsage) {
    if rows.len() < 2 {
        return;
    }
    crate::sort::by_key(rows, |a| (std::cmp::Reverse(usage.agent(&a.project, a.status.agent)), a.status.state.rank()));
    let mut groups: Vec<(String, u8)> = Vec::new();
    for a in rows.iter() {
        let rank = a.status.state.rank();
        match groups.iter_mut().find(|(p, _)| *p == a.project) {
            Some(g) => g.1 = g.1.min(rank),
            None => groups.push((a.project.clone(), rank)),
        }
    }
    crate::sort::by_key(&mut groups, |(p, rank)| (std::cmp::Reverse(usage.project(p)), *rank));
    crate::sort::by_key(rows, |a| (!a.project.is_empty(), groups.iter().position(|(p, _)| *p == a.project)));
}

pub struct Data<'a> {
    pub agents: &'a [AgentRow],
    pub ports: &'a [PortRow<'a>],
    /// Aún no ha llegado la primera lectura de puertos.
    pub ports_loading: bool,
    pub procs: &'a [ProcRow<'a>],
    /// Aún no ha llegado la primera lectura de procesos.
    pub procs_loading: bool,
    /// Lo que se usa de la máquina entera (CPU y memoria).
    pub system: crate::procs::System,
    /// Procesos que se están parando (su fila lo dice hasta que terminan o dejan de escuchar).
    pub stopping: &'a [u32],
    pub now: Instant,
    /// Paso del indicador de trabajo (el mismo que el de las pestañas).
    pub spin: u64,
}

/// Lo que la App tiene que hacer tras un evento del panel.
#[derive(Debug, PartialEq)]
pub enum Intent {
    None,
    Redraw,
    Close,
    /// Ir al panel: su ventana, su pestaña y el foco.
    Go(usize),
    /// Detener lo que hace el agente del panel (Esc, como al pulsarlo en él).
    Interrupt(usize),
    /// Archivar el agente del panel: se apunta su conversación y el panel se cierra.
    Archive(usize),
    /// Sesión nueva (pestaña con la pantalla de inicio) en la carpeta del agente del panel: el
    /// botón de la cabecera de su grupo.
    NewIn(usize),
    Open(String),
    Copy(String),
    /// Parar el proceso (sin preguntar; otra vez mientras se para, a la fuerza).
    Kill(u32),
    /// Parar un proceso del panel de procesos (`true`: matarlo ya, sin esperar).
    StopProc(u32, bool),
    Reload,
    /// Devolver el foco al terminal.
    Unfocus,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Btn {
    Go,
    Interrupt,
    Archive,
    Open,
    Copy,
    Kill,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Close,
    Reload,
    Others,
    Row(usize),
    Button(usize, Btn),
    /// La cabecera de un grupo de agentes (el panel de su primer agente): enseña su botón.
    Group(usize),
    /// Su botón: sesión nueva en esa carpeta.
    GroupNew(usize),
    /// Cabecera del panel de procesos: ordenar por una columna o escribir el filtro.
    Sort(procview::Sort),
    Filter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowKey {
    Pane(usize),
    Port(u32, u16),
    Proc(u32),
}

/// Lo que se puede hacer con cada fila dibujada (para el teclado y el ratón).
#[derive(Clone)]
struct RowAct {
    key: RowKey,
    pane: Option<usize>,
    url: Option<String>,
    /// El agente trabaja: se puede detener.
    working: bool,
    top: f32,
    h: f32,
}

pub struct SmartPane {
    pub kind: Kind,
    selected: Option<RowKey>,
    /// La fila del agente que tienes delante (`AgentRow::current`): de ahí parte el teclado.
    current: Option<RowKey>,
    /// Desplazamiento de la lista, en píxeles.
    scroll: f32,
    /// Hay que asegurarse de que la fila elegida se ve (tras moverse con el teclado).
    reveal: bool,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    /// Puertos que no son web (desplegados).
    show_others: bool,
    procs: procview::ProcView,
    rows: Vec<RowAct>,
    body: Rect,
    content_h: f32,
    /// Color de fondo de la lista cuando no es el del terminal (la barra lateral).
    surface: Option<Color>,
}

impl SmartPane {
    pub fn new(kind: Kind) -> SmartPane {
        SmartPane {
            kind,
            selected: None,
            current: None,
            scroll: 0.0,
            reveal: false,
            hits: Vec::new(),
            hover: None,
            show_others: false,
            procs: Default::default(),
            rows: Vec::new(),
            body: Rect::default(),
            content_h: 0.0,
            surface: None,
        }
    }

    /// Solo la lista de agentes, en `body` y sobre el fondo `bg`, sin la barra del panel ni las
    /// pistas de abajo: la de la barra lateral (`crate::sidebar`). `vis`: cuánto se ve cada
    /// agente de `data` (los que faltan, del todo).
    pub fn draw_list(&mut self, ctx: &mut Ctx, body: Rect, focused: bool, data: &Data, bg: Color, vis: &[Vis]) {
        self.hits.clear();
        self.rows.clear();
        self.body = body;
        self.surface = Some(bg);
        if body.w > 0.0 && body.h > 0.0 {
            self.draw_agents(ctx, focused, data, vis);
        }
    }

    /// Quita la fila elegida (la lista ha cambiado con el buscador o el filtro).
    pub fn reset_selection(&mut self) {
        self.selected = None;
        self.scroll = 0.0;
    }

    /// Olvida la fila elegida con el teclado, sin moverse (se va el foco).
    pub fn clear_selection(&mut self) {
        self.selected = None;
    }

    // ───────────────────────── Teclado y ratón ─────────────────────────

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        if mods.control_key() || mods.alt_key() {
            return Intent::None;
        }
        if self.kind == Kind::Procs {
            if let Some(i) = self.procs_key(ev, mods) {
                return i;
            }
        }
        let ch = match ev.key_without_modifiers().as_ref() {
            Key::Character(c) => c.to_lowercase(),
            _ => String::new(),
        };
        let n = self.rows.len();
        let cur = self.selected.and_then(|k| self.rows.iter().position(|r| r.key == k));
        // Sin fila elegida, ↑ ↓ empiezan por el agente que tienes delante.
        let here = self.current.and_then(|k| self.rows.iter().position(|r| r.key == k));
        let select = |me: &mut SmartPane, i: usize| {
            me.selected = me.rows.get(i).map(|r| r.key);
            me.reveal = true;
            Intent::Redraw
        };
        let row = cur.and_then(|i| self.rows.get(i)).cloned();
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => return Intent::Unfocus,
            Key::Named(NamedKey::ArrowDown) if n > 0 => {
                return select(self, cur.map_or(here.unwrap_or(0), |i| (i + 1).min(n - 1)));
            },
            Key::Named(NamedKey::ArrowUp) if n > 0 => {
                return select(self, cur.map_or(here.unwrap_or(n - 1), |i| i.saturating_sub(1)));
            },
            Key::Named(NamedKey::Home) if n > 0 => return select(self, 0),
            Key::Named(NamedKey::End) if n > 0 => return select(self, n - 1),
            Key::Named(NamedKey::PageDown) if n > 0 => return select(self, cur.map_or(0, |i| (i + 5).min(n - 1))),
            Key::Named(NamedKey::PageUp) if n > 0 => return select(self, cur.map_or(0, |i| i.saturating_sub(5))),
            Key::Named(NamedKey::Enter) => {
                return match (self.kind, row) {
                    (Kind::Agents | Kind::Procs, Some(r)) => r.pane.map_or(Intent::None, Intent::Go),
                    (Kind::Ports, Some(r)) => match (r.url, r.pane) {
                        (Some(u), _) => Intent::Open(u),
                        (None, Some(p)) => Intent::Go(p),
                        _ => Intent::None,
                    },
                    _ => Intent::None,
                };
            },
            _ => {},
        }
        match (self.kind, ch.as_str()) {
            (_, "j") if n > 0 => select(self, cur.map_or(here.unwrap_or(0), |i| (i + 1).min(n - 1))),
            (_, "k") if n > 0 => select(self, cur.map_or(here.unwrap_or(n - 1), |i| i.saturating_sub(1))),
            (_, "g") => row.and_then(|r| r.pane).map_or(Intent::None, Intent::Go),
            (Kind::Agents, "s") => match row {
                Some(RowAct { pane: Some(p), working: true, .. }) => Intent::Interrupt(p),
                _ => Intent::None,
            },
            // Como en el correo.
            (Kind::Agents, "e") => row.and_then(|r| r.pane).map_or(Intent::None, Intent::Archive),
            (Kind::Ports, "o") => row.and_then(|r| r.url).map_or(Intent::None, Intent::Open),
            (Kind::Ports, "c" | "y") => row.and_then(|r| r.url).map_or(Intent::None, Intent::Copy),
            (Kind::Ports, "x") => match row {
                Some(RowAct { key: RowKey::Port(pid, _), .. }) => Intent::Kill(pid),
                _ => Intent::None,
            },
            (Kind::Ports, "a") => {
                self.show_others = !self.show_others;
                Intent::Redraw
            },
            (Kind::Ports, "r") => Intent::Reload,
            _ => Intent::None,
        }
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        // Botones antes que su fila (los dos están en la lista; los botones van detrás).
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h)
    }

    /// Ratón encima: devuelve si hay que repintar y el cursor.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> (bool, CursorIcon) {
        let hit = self.hit_at(x, y);
        let changed = hit != self.hover;
        self.hover = hit;
        let icon = match hit {
            Some(Hit::Row(_)) if self.kind != Kind::Agents => CursorIcon::Default,
            Some(Hit::Group(_)) => CursorIcon::Default,
            Some(Hit::Filter) => CursorIcon::Text,
            Some(_) => CursorIcon::Pointer,
            None => CursorIcon::Default,
        };
        (changed, icon)
    }

    /// El botón de una fila bajo el ratón y qué hace (para su etiqueta).
    pub fn button_tip(&self) -> Option<(Rect, &'static str)> {
        let hover = self.hover?;
        let label = match hover {
            Hit::Button(_, Btn::Go) => S::SmartTipGo,
            Hit::Button(_, Btn::Interrupt) => S::SmartTipStop,
            Hit::Button(_, Btn::Archive) => S::SmartTipArchive,
            Hit::GroupNew(_) => S::SmartTipNewHere,
            _ => return None,
        };
        self.hits.iter().find(|(_, h)| *h == hover).map(|(r, _)| (*r, t(label)))
    }

    /// El ratón se ha ido del panel.
    pub fn leave(&mut self) -> bool {
        self.hover.take().is_some()
    }

    pub fn press(&mut self, x: f32, y: f32) -> Intent {
        let Some(hit) = self.hit_at(x, y) else { return Intent::None };
        let row = |i: usize| self.rows.get(i).cloned();
        match hit {
            Hit::Close => Intent::Close,
            Hit::Reload => Intent::Reload,
            Hit::Others => {
                self.show_others = !self.show_others;
                Intent::Redraw
            },
            Hit::Row(i) => {
                let Some(r) = row(i) else { return Intent::None };
                self.selected = Some(r.key);
                match (self.kind, r.pane) {
                    (Kind::Agents, Some(p)) => Intent::Go(p),
                    _ => Intent::Redraw,
                }
            },
            Hit::Sort(_) | Hit::Filter => self.procs_press(hit),
            Hit::Group(_) => Intent::None,
            Hit::GroupNew(pane) => Intent::NewIn(pane),
            Hit::Button(i, b) => {
                let Some(r) = row(i) else { return Intent::None };
                self.selected = Some(r.key);
                match (b, r.key) {
                    (Btn::Go, _) => r.pane.map_or(Intent::None, Intent::Go),
                    (Btn::Interrupt, _) => r.pane.map_or(Intent::None, Intent::Interrupt),
                    (Btn::Archive, _) => r.pane.map_or(Intent::None, Intent::Archive),
                    (Btn::Open, _) => r.url.map_or(Intent::None, Intent::Open),
                    (Btn::Copy, _) => r.url.map_or(Intent::None, Intent::Copy),
                    (Btn::Kill, RowKey::Port(pid, _)) => Intent::Kill(pid),
                    (Btn::Kill, RowKey::Proc(pid)) => Intent::StopProc(pid, false),
                    (Btn::Kill, _) => Intent::None,
                }
            },
        }
    }

    /// Clic central: en un agente (su fila o sus botones), archivarlo, como al cerrar una pestaña.
    pub fn middle_press(&mut self, x: f32, y: f32) -> Intent {
        let (Some(Hit::Row(i) | Hit::Button(i, _)), Kind::Agents) = (self.hit_at(x, y), self.kind) else {
            return Intent::None;
        };
        self.rows.get(i).and_then(|r| r.pane).map_or(Intent::None, Intent::Archive)
    }

    /// Rueda o trackpad (píxeles). Devuelve si se ha movido.
    pub fn wheel(&mut self, dy: f32) -> bool {
        let max = (self.content_h - self.body.h).max(0.0);
        let new = (self.scroll - dy).clamp(0.0, max);
        let moved = (new - self.scroll).abs() >= 0.5;
        self.scroll = new;
        moved
    }

    // ───────────────────────── Dibujo ─────────────────────────

    pub fn draw(&mut self, ctx: &mut Ctx, rect: Rect, focused: bool, data: &Data) {
        self.hits.clear();
        self.rows.clear();
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let theme = ctx.theme;
        let ch = ctx.fonts.cell_h;
        let bg = Color([theme.bg.0[0], theme.bg.0[1], theme.bg.0[2], 1.0]);
        ctx.rect(L_TERM, rect, bg);

        let bar_h = (ch * 2.2).round();
        let foot_h = if focused && rect.h > bar_h + 10.0 * ch { (ch * 1.8).round() } else { 0.0 };
        self.body = Rect::new(rect.x, rect.y + bar_h, rect.w, rect.h - bar_h - foot_h);
        self.draw_bar(ctx, Rect::new(rect.x, rect.y, rect.w, bar_h), focused, data, bg);
        if foot_h > 0.0 {
            self.draw_footer(ctx, Rect::new(rect.x, rect.y + rect.h - foot_h, rect.w, foot_h), bg);
        }
        match self.kind {
            Kind::Agents => self.draw_agents(ctx, focused, data, &[]),
            Kind::Ports => self.draw_ports(ctx, focused, data),
            Kind::Procs => self.draw_procs(ctx, focused, data, bg),
        }
    }

    fn draw_bar(&mut self, ctx: &mut Ctx, bar: Rect, focused: bool, data: &Data, bg: Color) {
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let line = s.round().max(1.0);
        ctx.rect(L_PANE_UI, bar, bg);
        let edge = if focused { theme.accent.alpha(0.7) } else { theme.border };
        ctx.frame.rect(L_PANE_UI, bar.x, bar.y + bar.h - line, bar.w, line, edge);
        let dim = |c: Color| if focused { c } else { c.mix(bg, 0.25) };

        // Botones a la derecha: cerrar y, en el de puertos, recargar.
        let bs = (bar.h * 0.68).round();
        let by = (bar.y + (bar.h - bs) / 2.0).round();
        let mut bx = bar.x + bar.w - bs - (8.0 * s).round();
        let mut buttons = vec![(Hit::Close, Icon::Close)];
        if self.kind == Kind::Ports {
            buttons.push((Hit::Reload, Icon::Reload));
        }
        for (hit, icon) in buttons {
            let r = Rect::new(bx, by, bs, bs);
            icon_button(
                ctx,
                L_PANE_UI,
                r,
                icon,
                self.hover == Some(hit),
                None,
                if icon == Icon::Close { 0.62 } else { 0.5 },
            );
            self.hits.push((r, hit));
            bx -= bs + (2.0 * s).round();
        }
        let right = bx + bs - (6.0 * s).round();

        let mut x = bar.x + (cw * 1.5).round();
        let icon_px = (ch * 0.95).min(bar.h * 0.6).round() as u32;
        if let Some(g) = ctx.renderer.icon(self.kind.icon(), icon_px) {
            let iy = (bar.y + (bar.h - icon_px as f32) / 2.0).round();
            ctx.frame.glyph(L_PANE_UI, &g, x, iy, dim(theme.accent));
            x += icon_px as f32 + (cw * 0.7).round();
        }
        // Título y resumen, con la fuente del sistema: el resumen, más pequeño y sobre la misma base.
        let (ui, small) = (ctx.fonts.cell(font::UI), ctx.fonts.cell(font::UI | font::SMALL));
        let ty = (bar.y + (bar.h - ui.h) / 2.0).round();
        let sy = ty + (ui.baseline - small.baseline).round();
        x = ctx.text(L_PANE_UI, x, ty, self.kind.title(), dim(theme.fg), font::UI | font::BOLD) + cw * 1.5;

        // Resumen: qué te espera, qué trabaja / cuántos servidores hay.
        let parts: Vec<(String, Color)> = match self.kind {
            Kind::Agents => {
                let count = |f: fn(State) -> bool| data.agents.iter().filter(|a| f(a.status.state)).count();
                let waiting = count(|s| s == State::Waiting);
                let working = count(|s| s == State::Working);
                let mut v = Vec::new();
                if waiting > 0 {
                    v.push((i18n::plural(waiting, S::SmartWaiting1, S::SmartWaitingN), theme.ansi[3]));
                }
                if working > 0 {
                    v.push((i18n::plural(working, S::SmartWorking1, S::SmartWorkingN), theme.muted));
                }
                v
            },
            Kind::Ports => {
                let web = data.ports.iter().filter(|p| p.port.is_web()).count();
                if data.ports_loading {
                    vec![]
                } else {
                    vec![(i18n::plural(web, S::SmartServers1, S::SmartServersN), theme.muted)]
                }
            },
            Kind::Procs => procview::summary(theme, data),
        };
        for (text, color) in parts {
            if right - x < 4.0 * cw {
                break;
            }
            let t = ctx.fit(&text, right - x, font::UI | font::SMALL);
            x = ctx.text(L_PANE_UI, x, sy, &t, dim(color), font::UI | font::SMALL) + cw * 1.5;
        }
    }

    fn draw_footer(&self, ctx: &mut Ctx, r: Rect, bg: Color) {
        let theme = ctx.theme;
        let (cw, s) = (ctx.fonts.cell_w, ctx.scale);
        let line = s.round().max(1.0);
        ctx.rect(L_PANE_UI, r, bg);
        ctx.frame.rect(L_PANE_UI, r.x, r.y, r.w, line, theme.border);
        const HINT: u8 = font::UI | font::SMALL;
        let ty = (r.y + (r.h - ctx.fonts.cell(HINT).h) / 2.0).round();
        let hints: Vec<(&str, &str)> = match self.kind {
            Kind::Agents => vec![
                ("↑↓", t(S::SmartHintSelect)),
                ("⏎", t(S::SmartHintGo)),
                ("s", t(S::SmartHintInterrupt)),
                ("e", t(S::SmartHintArchive)),
                ("esc", t(S::SmartHintBack)),
            ],
            Kind::Ports => vec![
                ("↑↓", t(S::SmartHintSelect)),
                ("⏎", t(S::SmartHintOpen)),
                ("c", t(S::SmartHintCopy)),
                ("x", t(S::SmartHintStop)),
                ("g", t(S::SmartHintGo)),
                ("a", t(S::SmartHintOthers)),
                ("r", t(S::SmartHintReload)),
            ],
            Kind::Procs => vec![
                ("↑↓", t(S::SmartHintSelect)),
                ("⏎", t(S::SmartHintGo)),
                ("⌘⌫", t(S::SmartHintStop)),
                ("⇥", t(S::SmartHintSort)),
                ("esc", t(S::SmartHintBack)),
            ],
        };
        let mut x = r.x + (cw * 1.5).round();
        let end = r.x + r.w - cw;
        for (k, v) in hints {
            let w = ctx.text_width_in(k, HINT) + cw * 0.6 + ctx.text_width_in(v, HINT);
            if x + w > end {
                break;
            }
            let x2 = ctx.text(L_PANE_UI, x, ty, k, theme.fg.alpha(0.85), HINT);
            x = ctx.text(L_PANE_UI, x2 + cw * 0.6, ty, v, theme.muted, HINT) + cw * 2.0;
        }
    }

    /// Coloca el desplazamiento para que se vea la fila elegida y lo limita al contenido.
    fn settle_scroll(&mut self) {
        let max = (self.content_h - self.body.h).max(0.0);
        if std::mem::take(&mut self.reveal) {
            if let Some(r) = self.selected.and_then(|k| self.rows.iter().find(|r| r.key == k)) {
                if r.top < self.scroll {
                    self.scroll = r.top;
                } else if r.top + r.h > self.scroll + self.body.h {
                    self.scroll = r.top + r.h - self.body.h;
                }
            }
        }
        self.scroll = self.scroll.clamp(0.0, max);
    }

    fn draw_agents(&mut self, ctx: &mut Ctx, focused: bool, data: &Data, vis: &[Vis]) {
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let body = self.body;
        if data.agents.is_empty() {
            self.content_h = 0.0;
            center_text(ctx, body, t(S::SmartNoAgents), Some(t(S::SmartNoAgentsDetail)));
            return;
        }
        // Agrupados por carpeta (llegan ya juntos, ver `group_agents`): el nombre de la carpeta
        // en pequeño y debajo sus agentes. Cada fila: el logo, de qué va, cuánto lleva y, al
        // final, la marca del estado; debajo, en pequeño, lo que hace o lo que necesita (si está
        // parado no hay nada que contar y la fila es de una línea).
        let (ui, small) = (ctx.fonts.cell(font::UI), ctx.fonts.cell(font::UI | font::SMALL));
        let pad_v = (ch * 0.35).round();
        let sub_gap = (ch * 0.12).round();
        // La cabecera lleva encima el aire que separa un grupo del anterior; la primera no
        // tiene grupo encima y se queda con el margen justo bajo la barra.
        let head_h = (ch * 2.0).round();
        let head_first = (small.h + ch * 0.95).round();
        let vis = |i: usize| vis.get(i).copied().unwrap_or(Vis::FULL);
        // Cada carpeta se ve tanto como el más visible de sus agentes.
        let mut group: Vec<Vis> = Vec::with_capacity(data.agents.len());
        for run in data.agents.chunk_by(|a, b| a.project == b.project) {
            let at = group.len();
            let most = (at..at + run.len()).map(vis).fold(Vis { amount: 0.0, live: false }, |g, v| Vis {
                amount: g.amount.max(v.amount),
                live: g.live || v.live,
            });
            group.extend(std::iter::repeat_n(most, run.len()));
        }
        // Primero las medidas (para el desplazamiento) y luego el dibujo. Las filas que entran
        // o salen ocupan solo parte de su hueco.
        struct Place {
            top: f32,
            /// Alto de la fila entera y lo que ocupa ahora.
            full: f32,
            h: f32,
            /// Su sitio en `rows`: las que se van no lo tienen (no se pueden elegir).
            slot: Option<usize>,
        }
        // Cada cabecera: dónde va, su alto, la carpeta, cuánto se ve y, si se queda (no se está
        // yendo con el filtro), el panel de su primer agente (su botón abre ahí una sesión).
        let mut headers: Vec<(f32, f32, &str, f32, Option<usize>)> = Vec::new();
        let mut place: Vec<Option<Place>> = Vec::with_capacity(data.agents.len());
        self.current = None;
        let mut top = (ch * 0.3).round();
        // Cuánto se ve la cabecera más visible de las de encima: con una del todo, la siguiente
        // lleva el aire que separa los grupos.
        let mut above = 0.0f32;
        for (i, a) in data.agents.iter().enumerate() {
            let g = group[i];
            if !a.project.is_empty() && (i == 0 || data.agents[i - 1].project != a.project) && g.amount > 0.0 {
                let hh = (head_first + (head_h - head_first) * above) * g.room();
                headers.push((top, hh, a.project.as_str(), g.alpha(), g.live.then_some(a.pane)));
                top += hh;
                above = above.max(g.room());
            }
            let v = vis(i);
            if v.amount <= 0.0 {
                place.push(None);
                continue;
            }
            let sub = if a.status.state == State::Idle { 0.0 } else { sub_gap + small.h };
            let full = ui.h + 2.0 * pad_v + sub;
            let h = full * v.room();
            if a.current && v.live && self.current.is_none() {
                self.current = Some(RowKey::Pane(a.pane));
            }
            let slot = v.live.then(|| {
                self.rows.push(RowAct {
                    key: RowKey::Pane(a.pane),
                    pane: Some(a.pane),
                    url: None,
                    working: a.status.state == State::Working,
                    top,
                    h,
                });
                self.rows.len() - 1
            });
            place.push(Some(Place { top, full, h, slot }));
            top += h;
        }
        self.content_h = top + (ch * 0.4).round();
        self.settle_scroll();

        let theme = ctx.theme;
        let pad = (cw * 1.5).round();
        let inset = (cw * 0.6).round();
        let logo_px = (ch * 1.05).round();
        let text_x0 = body.x + pad + logo_px + (cw * 1.2).round();
        let right_edge = body.x + body.w - pad;
        let bs = (ch * 1.45).round();
        // La marca del estado, como en las pestañas: una insignia en la esquina de arriba a la
        // derecha del logo, del mismo tamaño respecto a él (allí, 8 y 6 px sobre un logo de 14).
        let ring_px = (logo_px * 8.0 / 14.0).round();
        let dot_px = (logo_px * 6.0 / 14.0).round();
        let line = s.round().max(1.0);
        let opaque = self.surface.unwrap_or(Color([theme.bg.0[0], theme.bg.0[1], theme.bg.0[2], 1.0]));
        // Lo pequeño de la primera línea, con la base alineada a la del título.
        let small_dy = (ui.baseline - small.baseline).round();

        for (top, hh, name, alpha, pane) in headers {
            let y = (body.y + top - self.scroll).round();
            if y + hh <= body.y || y >= body.y + body.h || alpha <= 0.0 {
                continue;
            }
            let ty = (y + hh - small.h - ch * 0.35).round();
            // Con el ratón encima, el nombre se aclara y sale a la derecha (en la columna de los
            // botones de las filas) el de abrir una sesión nueva en la carpeta.
            let gb = (ch * 1.25).round();
            let br = Rect::new(right_edge - gb, (ty + small.h / 2.0 - gb / 2.0).round(), gb, gb);
            let over = pane.filter(|&p| matches!(self.hover, Some(Hit::Group(q) | Hit::GroupNew(q)) if q == p));
            let mut name_end = right_edge;
            if let Some(p) = pane {
                let hy = y.max(br.y - (2.0 * s).round());
                self.hits.push((Rect::new(body.x, hy, body.w, y + hh - hy), Hit::Group(p)));
            }
            if let Some(p) = over {
                let drawn = ctx.frame.mark();
                icon_button(ctx, L_TERM, br, Icon::Plus, self.hover == Some(Hit::GroupNew(p)), None, 0.6);
                ctx.frame.fade_since(drawn, alpha);
                self.hits.push((br, Hit::GroupNew(p)));
                name_end = br.x - cw;
            }
            let name = ctx.fit(name, name_end - body.x - pad, font::UI | font::SMALL);
            let c = if over.is_some() { theme.fg.mix(theme.muted, 0.35) } else { theme.muted };
            ctx.text(L_TERM, body.x + pad, ty, &name, c.alpha(alpha), font::UI | font::SMALL);
        }

        for (i, a) in data.agents.iter().enumerate() {
            let Some(Place { top, full, h, slot }) = place[i] else { continue };
            let (here, working) = (a.here, a.status.state == State::Working);
            let y = (body.y + top - self.scroll).round();
            let alpha = vis(i).alpha();
            if y + h <= body.y || y >= body.y + body.h || alpha <= 0.0 {
                continue;
            }
            // Todo lo de la fila se funde de una vez al acabar (ver `Vis`).
            let drawn = ctx.frame.mark();
            let r = Rect::new(body.x, y, body.w, h);
            let selected = self.selected == Some(RowKey::Pane(a.pane));
            let hovered = matches!(self.hover, Some(Hit::Row(j) | Hit::Button(j, _)) if Some(j) == slot);
            // El agente que tienes delante va en relieve (como el filtro elegido de la barra
            // lateral), también sin el foco en la lista; la fila elegida con el teclado, en el
            // color de acento.
            let glow = match (selected, focused, hovered) {
                (true, true, _) => Some((theme.accent, 0.12)),
                (true, false, _) | (_, _, true) => Some((theme.fg, if a.current { 0.11 } else { 0.05 })),
                _ if a.current => Some((theme.fg, 0.07)),
                _ => None,
            };
            // Fondo de la fila, para recortar el hueco de la insignia sobre el logo.
            let row_bg = glow.map_or(opaque, |(c, k)| opaque.mix(c, k));
            let (boxr, radius) = (Rect::new(r.x + inset, y, r.w - 2.0 * inset, full), (6.0 * s).round());
            match glow {
                Some((c, k)) if a.current => {
                    // El borde, algo más marcado que el relleno.
                    let edge = if selected && focused { 0.45 } else { k + if theme.dark { 0.06 } else { 0.1 } };
                    let lip = (0.5 * s).round().max(1.0);
                    ctx.rounded(L_TERM, boxr, radius, opaque.mix(c, edge));
                    let inner = Rect::new(boxr.x + lip, boxr.y + lip, boxr.w - 2.0 * lip, boxr.h - 2.0 * lip);
                    ctx.rounded(L_TERM, inner, radius - lip, row_bg);
                },
                Some((c, k)) => ctx.rounded(L_TERM, boxr, radius, c.alpha(k)),
                None => {},
            }
            if let Some(slot) = slot {
                self.hits.push((r, Hit::Row(slot)));
            }

            let st = &a.status;
            let color = state_color(theme, st.state);
            let line1 = y + pad_v;
            let line2 = line1 + ui.h + sub_gap;
            let mid = line1 + ui.h / 2.0;
            let row_mid = y + full / 2.0;

            // Logo del agente (sin él, un punto: el nombre va junto al título).
            let lx = body.x + pad;
            let ly = (row_mid - logo_px / 2.0).round();
            let has_logo = draw_logo(ctx, st.agent, lx, ly, logo_px as u32, theme.fg);

            // El estado, como en las pestañas: trabajando (anillo que gira), te espera (amarillo)
            // o ha terminado (verde si fue bien, rojo si no). Parado, nada. Sin logo, ocupa su
            // sitio.
            let mark = match st.state {
                State::Working => Some((ring_px, None)),
                State::Waiting | State::Done(_) => Some((dot_px, Some(color))),
                State::Idle => None,
            };
            let (mx, my) = if has_logo {
                ((lx + logo_px - s).round(), (ly + s).round())
            } else {
                ((lx + logo_px / 2.0).round(), row_mid.round())
            };
            match mark {
                Some((size, c)) => {
                    // En la capa de encima (por debajo de la barra del panel): en la suya, el logo
                    // taparía la insignia.
                    if has_logo {
                        // Un hueco del color de la fila la separa del logo.
                        let cut = size + 2.0 * (1.5 * s).round().max(1.0);
                        ctx.rounded(L_DECOR, Rect::new(mx - cut / 2.0, my - cut / 2.0, cut, cut), cut / 2.0, row_bg);
                        if c.is_none() {
                            // El anillo gira sobre un disco oscuro (claro en los temas claros), con
                            // un borde fino, para que no se mezcle con el logo.
                            let disc = if theme.dark { Color::hex("#000000") } else { Color::hex("#ffffff") };
                            let edge = cut + 2.0 * line;
                            let er = Rect::new(mx - edge / 2.0, my - edge / 2.0, edge, edge);
                            ctx.rounded(L_DECOR, er, edge / 2.0, row_bg.mix(theme.fg, 0.16));
                            if let Some(disc) = disc {
                                ctx.rounded(
                                    L_DECOR,
                                    Rect::new(mx - cut / 2.0, my - cut / 2.0, cut, cut),
                                    cut / 2.0,
                                    disc,
                                );
                            }
                        }
                    }
                    match c {
                        None => {
                            let c = if selected || hovered { theme.fg } else { theme.fg.mix(theme.muted, 0.35) };
                            crate::draw::draw_ring_spinner(ctx, L_DECOR, mx, my, size, data.spin, c);
                        },
                        Some(c) => {
                            ctx.rounded(L_DECOR, Rect::new(mx - size / 2.0, my - size / 2.0, size, size), size / 2.0, c)
                        },
                    }
                },
                None if !has_logo => {
                    let d = (ch * 0.4).round();
                    ctx.rounded(L_TERM, Rect::new(mx - d / 2.0, my - d / 2.0, d, d), d / 2.0, theme.muted.alpha(0.6));
                },
                None => {},
            }
            let info_end = right_edge;

            // Botones (con el ratón encima o la fila elegida): archivar (siempre, el de más a la
            // derecha), ir y detener. Ocupan el sitio de cuánto lleva.
            let mut buttons: Vec<(Btn, Icon)> = vec![(Btn::Archive, Icon::Archive)];
            if !here {
                buttons.push((Btn::Go, Icon::ArrowRight));
            }
            if working && st.precise {
                buttons.push((Btn::Interrupt, Icon::Stop));
            }
            let show_buttons = slot.filter(|_| (hovered || (selected && focused)) && !buttons.is_empty());
            let mut text_end = info_end;
            if let Some(slot) = show_buttons {
                let by = (mid - bs / 2.0).round();
                let mut bx = info_end - bs;
                for (b, icon) in buttons {
                    let br = Rect::new(bx, by, bs, bs);
                    let over = self.hover == Some(Hit::Button(slot, b));
                    let tint = (b == Btn::Interrupt).then_some(theme.error);
                    icon_button(ctx, L_TERM, br, icon, over, tint, 0.55);
                    self.hits.push((br, Hit::Button(slot, b)));
                    bx -= bs + (3.0 * s).round();
                }
                text_end = bx + bs - cw;
            }

            // Cuánto lleva trabajando o esperándote o, si ha terminado, cuánto trabajó (si cabe y
            // no están los botones). Parado a la espera del siguiente mensaje no cuenta: ese
            // tiempo no dice nada.
            let took = match st.state {
                State::Working | State::Waiting => st.since.map(|since| data.now.saturating_duration_since(since)),
                State::Done(_) => st.turn,
                State::Idle => None,
            };
            if let (None, Some(took)) = (show_buttons, took) {
                let when = agentstatus::duration(took);
                let tx = (info_end - ctx.text_width_in(&when, font::UI | font::SMALL)).round();
                if tx - text_x0 >= 8.0 * cw {
                    ctx.text(L_TERM, tx, line1 + small_dy, &when, theme.muted, font::UI | font::SMALL);
                    text_end = tx - cw;
                }
            }

            // De qué va (o, si no lo dice, quién es) y, sin logo que lo diga, el nombre del agente.
            let title = a.topic.as_deref().unwrap_or(st.name.as_str());
            let title = ctx.fit(title, (text_end - text_x0).max(cw), font::UI);
            let x = ctx.text(L_TERM, text_x0, line1, &title, theme.fg, font::UI);
            if a.topic.is_some() && !has_logo && text_end - x - cw >= 4.0 * small.w {
                let name = ctx.fit(&st.name, text_end - x - cw, font::UI | font::SMALL);
                ctx.text(L_TERM, x + cw, line1 + small_dy, &name, theme.muted, font::UI | font::SMALL);
            }

            // Debajo: lo que hace si trabaja (la marca ya dice que trabaja); si no, el estado en
            // su color y lo que cuente. Al final, los subagentes.
            if st.state == State::Idle {
                ctx.frame.fade_since(drawn, alpha);
                continue;
            }
            let msg = st.msg.as_deref().and_then(|m| {
                if st.state == State::Waiting {
                    agentstatus::clean_msg(m)
                } else {
                    (!m.is_empty()).then_some(m)
                }
            });
            let state = agentstatus::state_text(st);
            let mut parts: Vec<(String, Color)> = match (st.state, msg) {
                (State::Working, Some(m)) => vec![(m.to_string(), theme.muted)],
                (State::Working, None) => vec![(state.to_string(), theme.muted)],
                (_, Some(m)) => vec![(state.to_string(), color), (format!(" · {m}"), theme.muted)],
                (_, None) => vec![(state.to_string(), color)],
            };
            if st.background > 0 {
                let n = i18n::plural(st.background, S::SmartSubagents1, S::SmartSubagentsN);
                parts.push((format!(" · {n}"), theme.muted));
            }
            let sub_end = right_edge;
            let mut x = text_x0;
            for (text, c) in parts {
                if sub_end - x < 4.0 * small.w {
                    break;
                }
                let text = ctx.fit(&text, sub_end - x, font::UI | font::SMALL);
                x = ctx.text(L_TERM, x, line2, &text, c, font::UI | font::SMALL);
            }
            ctx.frame.fade_since(drawn, alpha);
        }
    }

    fn draw_ports(&mut self, ctx: &mut Ctx, focused: bool, data: &Data) {
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let theme = ctx.theme;
        let body = self.body;
        if data.ports_loading {
            self.content_h = 0.0;
            center_text(ctx, body, t(S::SmartPortsLoading), None);
            return;
        }
        let web: Vec<&PortRow> = data.ports.iter().filter(|p| p.port.is_web()).collect();
        let others: Vec<&PortRow> = data.ports.iter().filter(|p| !p.port.is_web()).collect();
        // Con la fuente del sistema, como en los agentes: el puerto y el título y, debajo y en
        // pequeño, el proceso y su carpeta.
        let (ui, small) = (ctx.fonts.cell(font::UI), ctx.fonts.cell(font::UI | font::SMALL));
        let small_dy = (ui.baseline - small.baseline).round();
        let pad_v = (ch * 0.5).round();
        let sub_gap = (ch * 0.12).round();
        let row_h = (ui.h + 2.0 * pad_v + sub_gap + small.h).round();
        let toggle_h = (2.0 * ch).round();
        let empty_h = if web.is_empty() { (4.0 * ch).round() } else { 0.0 };

        // Medidas: servidores web, el desplegable de los demás y, abierto, sus filas.
        let mut top = (ch * 0.4).round() + empty_h;
        let mut list: Vec<(&PortRow, bool)> = web.iter().map(|p| (*p, true)).collect();
        for p in &web {
            self.rows.push(port_act(p, top, row_h));
            top += row_h;
        }
        let toggle_top = top;
        if !others.is_empty() {
            top += toggle_h;
            if self.show_others {
                for p in &others {
                    self.rows.push(port_act(p, top, row_h));
                    list.push((p, false));
                    top += row_h;
                }
            }
        }
        self.content_h = top + (ch * 0.4).round();
        self.settle_scroll();

        if web.is_empty() {
            let r = Rect::new(body.x, (body.y + ch * 0.4 - self.scroll).round(), body.w, empty_h);
            if r.y + r.h > body.y {
                center_text(ctx, r, t(S::SmartNoServers), None);
            }
        }

        let pad = (cw * 1.5).round();
        // La columna del puerto, lo que mide el más ancho posible: no se mueve al cambiar la lista.
        let num_w = (ctx.text_width_in(":00000", font::UI | font::BOLD) + cw * 1.2).round();
        let bs = (ch * 1.45).round();
        for (i, (p, is_web)) in list.iter().enumerate() {
            let RowAct { top, h, .. } = self.rows[i].clone();
            let y = (body.y + top - self.scroll).round();
            if y + h <= body.y || y >= body.y + body.h {
                continue;
            }
            let r = Rect::new(body.x, y, body.w, h);
            let key = RowKey::Port(p.port.pid, p.port.port);
            let selected = self.selected == Some(key);
            let hovered = matches!(self.hover, Some(Hit::Row(j) | Hit::Button(j, _)) if j == i);
            row_background(ctx, r, selected, hovered, focused);
            self.hits.push((r, Hit::Row(i)));
            let line1 = y + pad_v;
            let line2 = line1 + ui.h + sub_gap;
            let right_edge = r.x + r.w - pad;
            // Mientras se para, la fila se apaga y en lugar de los botones sale «Parando…».
            let stopping = data.stopping.contains(&p.port.pid);
            let fade = if stopping {
                0.5
            } else if *is_web {
                0.0
            } else {
                0.3
            };
            let faded = |c: Color| c.mix(theme.bg, fade);

            // Puerto.
            let num = format!(":{}", p.port.port);
            let num_color = if *is_web && !stopping { theme.accent } else { theme.muted };
            ctx.text(L_TERM, r.x + pad, line1, &num, num_color, font::UI | font::BOLD);
            let tx = r.x + pad + num_w;

            // Botones, centrados en la fila: ir a la pestaña que lo lanzó, abrir, copiar y parar.
            // Ocupan el sitio de lo que va a la derecha de las dos líneas.
            let show_buttons = !stopping && (hovered || (selected && focused));
            let busy_right = show_buttons || stopping;
            let mut right = right_edge;
            if stopping {
                let label = t(S::SmartStopping);
                let lx = (right_edge - ctx.text_width_in(label, font::UI)).round();
                ctx.text(L_TERM, lx, (y + (h - ui.h) / 2.0).round(), label, theme.error, font::UI);
                let size = (ch * 0.62).round();
                let sx = lx - cw * 0.7 - size / 2.0;
                crate::draw::draw_spinner(ctx, L_TERM, sx, y + h / 2.0, size, data.spin, theme.error);
                right = sx - size / 2.0 - cw;
            } else if show_buttons {
                let by = (y + (h - bs) / 2.0).round();
                let mut bx = right_edge;
                let mut buttons: Vec<(Btn, Icon)> = vec![(Btn::Kill, Icon::Trash)];
                if p.port.http.is_some() {
                    buttons.push((Btn::Copy, Icon::Copy));
                    buttons.push((Btn::Open, Icon::ExternalLink));
                }
                if p.pane.is_some() {
                    buttons.push((Btn::Go, Icon::ArrowRight));
                }
                for (b, icon) in buttons {
                    let over = self.hover == Some(Hit::Button(i, b));
                    bx -= bs;
                    let br = Rect::new(bx, by, bs, bs);
                    let tint = (b == Btn::Kill).then_some(theme.error);
                    icon_button(ctx, L_TERM, br, icon, over, tint, 0.55);
                    self.hits.push((br, Hit::Button(i, b)));
                    bx -= (3.0 * s).round();
                }
                right = bx - cw;
            }

            // Línea 1: título de la página (o lo que ejecuta) y, a la derecha, el framework.
            let http = p.port.http.as_ref();
            let tag = http.and_then(|h| {
                h.tech.clone().or_else(|| (h.status != 200 && h.status != 0).then(|| h.status.to_string()))
            });
            let mut l1_right = right;
            if let (Some(tag), false) = (tag.as_ref(), busy_right) {
                let tag = truncate(tag, 16);
                let w = ctx.text_width_in(&tag, font::UI | font::SMALL);
                if tx + w + 8.0 * cw < right {
                    let tag_x = (right - w).round();
                    ctx.text(L_TERM, tag_x, line1 + small_dy, &tag, faded(theme.muted), font::UI | font::SMALL);
                    l1_right = right - w - cw;
                }
            }
            let title = http.and_then(|h| h.title.clone()).unwrap_or_else(|| p.port.command.clone());
            let title = ctx.fit(&title, (l1_right - tx).max(cw), font::UI);
            ctx.text(L_TERM, tx, line1, &title, faded(theme.fg), font::UI);

            // Línea 2: proceso y carpeta; a la derecha (sin botones), si se ve en la red. La pestaña
            // que lo lanzó no se nombra: se va a ella con la flecha.
            let mut l2_right = right;
            if p.port.public && !busy_right {
                let lan = t(S::SmartOnNetwork);
                let w = ctx.text_width_in(lan, font::UI | font::SMALL);
                if tx + w + 10.0 * cw < l2_right {
                    ctx.text(L_TERM, (l2_right - w).round(), line2, lan, faded(theme.ansi[3]), font::UI | font::SMALL);
                    l2_right -= w + cw * 2.0;
                }
            }
            let what = if http.and_then(|h| h.title.as_ref()).is_some() {
                p.port.command.as_str()
            } else {
                p.port.process.as_str()
            };
            let detail = if p.project.is_empty() { what.to_string() } else { format!("{what} · {}", p.project) };
            let detail = ctx.fit(&detail, (l2_right - tx).max(cw), font::UI | font::SMALL);
            ctx.text(L_TERM, tx, line2, &detail, faded(theme.muted), font::UI | font::SMALL);
        }

        // Desplegable de los puertos que no son web.
        if !others.is_empty() {
            let y = (body.y + toggle_top - self.scroll).round();
            if y + toggle_h > body.y && y < body.y + body.h {
                let r = Rect::new(body.x, y, body.w, toggle_h);
                let over = self.hover == Some(Hit::Others);
                if over {
                    ctx.rect(L_TERM, r, theme.fg.alpha(0.04));
                }
                let icon = if self.show_others { Icon::ChevronDown } else { Icon::ChevronRight };
                let px = (ch * 0.8).round() as u32;
                let ty = (y + (toggle_h - ui.h) / 2.0).round();
                if let Some(g) = ctx.renderer.icon(icon, px) {
                    let iy = (y + (toggle_h - px as f32) / 2.0).round();
                    ctx.frame.glyph(L_TERM, &g, r.x + pad, iy, theme.muted);
                }
                let label = i18n::plural(others.len(), S::SmartOthers1, S::SmartOthersN);
                ctx.text(
                    L_TERM,
                    r.x + pad + px as f32 + cw,
                    ty,
                    &label,
                    if over { theme.fg } else { theme.muted },
                    font::UI,
                );
                self.hits.push((r, Hit::Others));
            }
        }
    }
}

fn port_act(p: &PortRow, top: f32, h: f32) -> RowAct {
    RowAct {
        key: RowKey::Port(p.port.pid, p.port.port),
        pane: p.pane,
        url: p.port.http.as_ref().map(|_| p.port.url()),
        working: false,
        top,
        h,
    }
}

fn state_color(theme: &crate::config::Theme, st: State) -> Color {
    match st {
        State::Waiting => theme.ansi[3],
        State::Working => theme.fg,
        State::Done(true) => theme.success,
        State::Done(false) => theme.error,
        State::Idle => theme.muted,
    }
}

fn row_background(ctx: &mut Ctx, r: Rect, selected: bool, hovered: bool, focused: bool) {
    let theme = ctx.theme;
    let line = ctx.scale.round().max(1.0);
    if selected && focused {
        ctx.rect(L_TERM, r, theme.accent.alpha(0.12));
    } else if selected || hovered {
        ctx.rect(L_TERM, r, theme.fg.alpha(0.045));
    }
    let inset = (ctx.fonts.cell_w * 1.5).round();
    ctx.frame.rect(L_TERM, r.x + inset, r.y + r.h - line, r.w - 2.0 * inset, line, theme.border.alpha(0.6));
}

/// Botón cuadrado con un icono. `tint`: color del icono al pasar el ratón (si no, el del texto).
pub(crate) fn icon_button(
    ctx: &mut Ctx,
    layer: usize,
    r: Rect,
    icon: Icon,
    over: bool,
    tint: Option<Color>,
    frac: f32,
) {
    let theme = ctx.theme;
    let s = ctx.scale;
    if over {
        let fill = tint.map_or(theme.fg.alpha(0.09), |c| c.alpha(0.16));
        ctx.rounded(layer, r, (5.0 * s).round(), fill);
    }
    let px = (r.h * frac).round() as u32;
    if let Some(g) = ctx.renderer.icon(icon, px) {
        let ix = (r.x + (r.w - px as f32) / 2.0).round();
        let iy = (r.y + (r.h - px as f32) / 2.0).round();
        let color = match (over, tint) {
            (true, Some(c)) => c,
            (true, None) => theme.fg,
            (false, _) => theme.muted,
        };
        ctx.frame.glyph(layer, &g, ix, iy, color);
    }
}

/// Logo del agente en `(x, y)`; false si no hay logo que poner.
pub(crate) fn draw_logo(ctx: &mut Ctx, agent: Option<Agent>, x: f32, y: f32, size: u32, ink: Color) -> bool {
    let Some(agent) = agent else { return false };
    let (a, b) = ctx.renderer.logo(agent, size);
    if a.is_none() && b.is_none() {
        return false;
    }
    if let Some(g) = a {
        ctx.frame.glyph(L_TERM, &g, x, y, ink);
    }
    if let Some(g) = b {
        ctx.frame.glyph(L_TERM, &g, x, y, ctx.theme.fg);
    }
    true
}

pub fn center_text(ctx: &mut Ctx, r: Rect, title: &str, sub: Option<&str>) {
    let theme = ctx.theme;
    let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
    if r.w < cw || r.h < ch {
        return;
    }
    let max = (r.w - 4.0 * cw).max(4.0 * cw).min(r.w);
    // Los textos de ayuda de Agentes y Archivadas no caben en una línea
    // en la barra lateral. Reservar solo las filas que caben entre cabecera y pie.
    let small = font::UI | font::SMALL;
    let offset = (1.6 * ch).round();
    let room = ((r.h - offset) / ch).floor().clamp(0.0, 4.0) as usize;
    let detail = sub.map_or_else(Vec::new, |s| wrap_fit(ctx, s, max, small, room));
    let height = if detail.is_empty() { ch } else { offset + detail.len() as f32 * ch };
    let mut y = (r.y + (r.h - height) / 2.0).round();
    let title = ctx.fit(title, max, font::UI);
    let x = (r.x + (r.w - ctx.text_width_in(&title, font::UI)) / 2.0).round();
    ctx.text(L_TERM, x, y, &title, theme.fg, font::UI);
    y += offset;
    for line in detail {
        let x = (r.x + (r.w - ctx.text_width_in(&line, small)) / 2.0).round();
        ctx.text(L_TERM, x, y, &line, theme.muted, small);
        y += ch;
    }
}

// ───────────────────────── Botones de la barra ─────────────────────────

/// Estado de los botones de la barra de pestañas.
pub struct BarState {
    /// El panel está abierto en la pestaña que se ve.
    pub agents_open: bool,
    pub ports_open: bool,
    pub procs_open: bool,
    /// Agentes que te esperan (sale el número) y que han terminado sin que lo vieras (un punto).
    pub waiting: usize,
    pub unseen: bool,
    /// Agentes trabajando (el icono se tiñe).
    pub working: bool,
}

/// Dibuja los botones de arriba a la derecha.
pub fn draw_bar_buttons(ctx: &mut Ctx, [agents, ports, procs]: [Rect; 3], st: &BarState, hover: [f32; 3]) {
    let theme = ctx.theme;
    let s = ctx.scale;
    let radius = (6.0 * s).round();
    let buttons = [
        (agents, Kind::Agents, st.agents_open),
        (ports, Kind::Ports, st.ports_open),
        (procs, Kind::Procs, st.procs_open),
    ];
    for ((r, kind, open), over) in buttons.into_iter().zip(hover) {
        if r.w <= 0.0 {
            continue;
        }
        // Fondo del botón (o de la barra): el aro de la insignia lo repite para recortar el icono.
        // Bajo el ratón se enciende con un fundido (`over`, de 0 a 1).
        let bar_bg = theme.chrome.mix(theme.fg, 0.04);
        let behind = if open {
            ctx.rounded(L_UI, r, radius, theme.accent.alpha(0.18));
            bar_bg.mix(theme.accent, 0.18)
        } else if over > 0.0 {
            let lit = theme.chrome.mix(theme.fg, 0.08);
            ctx.rounded(L_UI, r, radius, lit.alpha(over));
            bar_bg.mix(lit, over)
        } else {
            bar_bg
        };
        let px = (r.h * 0.52).round();
        let color = if open {
            theme.accent
        } else if kind == Kind::Agents && st.working {
            theme.fg
        } else {
            theme.muted.mix(theme.fg, over)
        };
        let ix = (r.x + (r.w - px) / 2.0).round();
        let iy = (r.y + (r.h - px) / 2.0).round();
        if let Some(g) = ctx.renderer.icon(kind.icon(), px as u32) {
            ctx.frame.glyph(L_UI, &g, ix, iy, color);
        }
        // Insignia sobre la esquina de arriba a la derecha del icono: número de agentes que te
        // esperan o punto de «ha terminado». Un aro del color de detrás la separa del icono.
        if kind == Kind::Agents && (st.waiting > 0 || st.unseen) {
            let ring = (1.5 * s).round().max(1.0);
            let (cx, cy) = (ix + px, iy);
            if st.waiting > 0 {
                let label = if st.waiting > 9 { "9+".to_string() } else { st.waiting.to_string() };
                let adv = ctx.fonts.cell(font::BADGE).w;
                let glyphs: Vec<_> = label.chars().map(|c| ctx.renderer.glyph(ctx.fonts, c, font::BADGE)).collect();
                // Se centra la tinta, no la celda: en una fuente monoespaciada el «1» no está
                // en medio de su hueco.
                let (mut l, mut rr) = (f32::MAX, f32::MIN);
                for (i, g) in glyphs.iter().enumerate() {
                    if let Some(g) = g {
                        l = l.min(i as f32 * adv + g.left);
                        rr = rr.max(i as f32 * adv + g.left + g.w);
                    }
                }
                if l > rr {
                    (l, rr) = (0.0, glyphs.len() as f32 * adv);
                }
                let ink_w = rr - l;
                // Alto a partir de la tinta de las cifras, para que el número respire igual con
                // cualquier fuente.
                let digit = ctx.renderer.glyph(ctx.fonts, '0', font::BADGE);
                let (ink_top, ink_h) =
                    digit.map_or((ctx.fonts.cell(font::BADGE).baseline, px * 0.35), |g| (g.top, g.h));
                let h = (ink_h * 1.6).round();
                let w = (ink_w + h * 0.75).max(h).round();
                // Centrada en la esquina; la de «9+» puede asomar hasta media separación.
                let x = (cx - w / 2.0).min(r.x + r.w + (2.0 * s).round() - w).round();
                let b = Rect::new(x, (cy - h / 2.0).round(), w, h);
                let halo = Rect::new(b.x - ring, b.y - ring, b.w + 2.0 * ring, b.h + 2.0 * ring);
                ctx.rounded(L_UI, halo, halo.h / 2.0, behind);
                ctx.rounded(L_UI, b, h / 2.0, theme.accent);
                let pen = (b.x + (w - ink_w) / 2.0 - l).round();
                let baseline = (b.y + (h - ink_h) / 2.0 + ink_top).round();
                for (i, g) in glyphs.iter().enumerate() {
                    if let Some(g) = g {
                        ctx.frame.glyph(L_UI, g, pen + i as f32 * adv, baseline, theme.bg);
                    }
                }
            } else {
                let d = (px * 0.34).round();
                let dot = Rect::new((cx - d / 2.0).round(), (cy - d / 2.0).round(), d, d);
                let halo = Rect::new(dot.x - ring, dot.y - ring, d + 2.0 * ring, d + 2.0 * ring);
                ctx.rounded(L_UI, halo, halo.h / 2.0, behind);
                ctx.rounded(L_UI, dot, d / 2.0, theme.success);
            }
        }
    }
}

/// Fuente de los tooltips: la pequeña del sistema (11 pt con el tamaño de letra por defecto),
/// como los de macOS.
pub const TIP_FONT: u8 = font::UI | font::SMALL;

/// Alto de un tooltip, para ponerlo encima de algo (`draw_tooltip` lo pone 6 pt bajo lo que se le
/// da).
pub fn tooltip_height(fonts: &crate::font::Fonts) -> f32 {
    (fonts.cell(TIP_FONT).h * 1.75).round()
}

/// Etiqueta bajo un botón: qué hace y su atajo (con teclas pequeñas, a juego con la letra).
pub fn draw_tooltip(ctx: &mut Ctx, anchor: Rect, label: &str, keys: &str, win_w: f32) {
    let theme = ctx.theme;
    let (cw, s) = (ctx.fonts.cell_w, ctx.scale);
    let pad = (cw * 0.85).round();
    let keys_w = if keys.is_empty() { 0.0 } else { ctx.keys_width_in(keys, font::SMALL) + cw * 0.8 };
    let lc = ctx.fonts.cell(TIP_FONT);
    let w = (ctx.text_width_in(label, TIP_FONT) + keys_w + 2.0 * pad).round();
    let h = tooltip_height(ctx.fonts);
    let x = (anchor.x + anchor.w / 2.0 - w / 2.0).min(win_w - w - 6.0 * s).max(6.0 * s).round();
    let y = (anchor.y + anchor.h + 6.0 * s).round();
    let r = Rect::new(x, y, w, h);
    let bg = if theme.dark { Color::hex("#1f1f1f").unwrap() } else { Color::hex("#171717").unwrap() };
    let fg = if theme.dark { theme.fg } else { Color::hex("#ffffff").unwrap() };
    ctx.rounded(L_TOP, r, (5.0 * s).round(), bg);
    let ty = (y + (h - lc.h) / 2.0).round();
    ctx.text(L_TOP, x + pad, ty, label, fg, TIP_FONT);
    if !keys.is_empty() {
        ctx.keys_in(L_TOP, keys, x + w - pad, y + h / 2.0, bg, fg.alpha(0.75), font::SMALL);
    }
}

// ───────────────────────── Avisos dentro de la ventana ─────────────────────────

/// Parte interactiva de un aviso de agente bajo el ratón.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticePart {
    Card,
    Close,
    Approve,
    Reject,
    Always,
}

/// Un aviso de un agente que no se ve (arriba a la derecha, bajo los botones).
pub struct Notice {
    pub pane: usize,
    pub agent: Option<Agent>,
    /// Quién avisa ("Codex") y desde dónde (la carpeta; puede ir vacía).
    pub name: String,
    pub place: String,
    pub text: String,
    /// Si es un aviso de permiso que se puede aprobar/rechazar desde la propia tarjeta.
    pub permission: bool,
    /// Comando, ruta u opciones concretas de la decisión (si los hay).
    pub detail: Option<String>,
    /// `true` si `detail` es un comando o ruta (fuente monoespaciada); `false` si son opciones o texto (fuente UI).
    pub detail_mono: bool,
    pub state: State,
    pub until: Instant,
    /// Cuándo ha salido: de ahí cuenta su entrada.
    pub born: Instant,
    /// Última salida del terminal ya leída para este aviso (se refresca cuando el TUI termina de pintar).
    pub synced: Option<Instant>,
    /// Hueco de la pila: de qué `y` viene, a cuál va y desde cuándo. Lo lleva `draw_notices`
    /// para que, al irse o llegar otro aviso, los demás se deslicen a su sitio.
    pub slot: Option<(f32, f32, Instant)>,
    /// Si es el aviso de que el agente se ha actualizado: lo que trae la versión nueva. No es de
    /// ningún panel (`pane` es `news_key`) y pulsarlo abre las notas.
    pub news: Option<crate::updates::Updated>,
    /// La respuesta OSC 52 pertenece al aviso. Caduca con él, incluso si otra tarjeta lo desplaza.
    pub clipboard: Option<(usize, crate::clipboard::Reply)>,
}

/// Clave de los avisos de versión nueva de cada agente en el sitio del panel: no choca con los
/// de verdad, que se cuentan desde 1.
pub fn news_key(agent: Agent) -> usize {
    usize::MAX / 2 + agent as usize
}

/// Clave de los avisos de permiso del portapapeles (OSC 52): no choca con paneles ni novedades.
pub fn clipboard_key(pane: usize) -> usize {
    usize::MAX / 4 + pane
}

pub fn is_news_key(pane: usize) -> bool {
    Agent::ALL.iter().any(|&a| news_key(a) == pane)
}

/// Dónde ha caído un aviso: la tarjeta (lleva al agente), su X (lo quita) y los botones de permiso.
pub struct NoticeHit {
    pub card: Rect,
    pub close: Rect,
    pub approve: Option<Rect>,
    pub reject: Option<Rect>,
    pub always: Option<Rect>,
    pub pane: usize,
    pub born: Instant,
}

impl NoticeHit {
    /// La X asoma por la esquina de la tarjeta: también es el aviso.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.card.contains(x, y) || self.close.contains(x, y)
    }

    pub fn part(&self, x: f32, y: f32) -> Option<NoticePart> {
        if self.close.contains(x, y) {
            Some(NoticePart::Close)
        } else if self.approve.is_some_and(|r| r.contains(x, y)) {
            Some(NoticePart::Approve)
        } else if self.reject.is_some_and(|r| r.contains(x, y)) {
            Some(NoticePart::Reject)
        } else if self.always.is_some_and(|r| r.contains(x, y)) {
            Some(NoticePart::Always)
        } else if self.card.contains(x, y) {
            Some(NoticePart::Card)
        } else {
            None
        }
    }
}

/// Cuánto se queda un aviso en pantalla.
pub const NOTICE_FOR: Duration = Duration::from_secs(8);

/// Un aviso de permiso se queda más tiempo para dar margen a aprobarlo desde la tarjeta.
pub const NOTICE_PERM_FOR: Duration = Duration::from_secs(25);

/// El de una versión nueva, también: hay que leerlo.
pub const NOTICE_NEWS_FOR: Duration = Duration::from_secs(30);

/// Líneas de novedades que caben en el aviso de una versión nueva.
const NEWS_LINES: usize = 4;

/// Con el ratón encima un aviso no caduca; al salir le queda al menos esto.
pub const NOTICE_GRACE: Duration = Duration::from_secs(2);

/// Lo que tarda un aviso en entrar desde el borde, en irse por él y en cambiar de hueco.
const NOTICE_IN: Duration = Duration::from_millis(420);
pub const NOTICE_OUT: Duration = Duration::from_millis(220);
const NOTICE_MOVE: Duration = Duration::from_millis(300);

/// Atajo de los avisos: el primero lo lleva.
const NOTICE_KEYS: &str = "⌘J";

/// Avance (0–1) de `since` a `since + over`. Sin animaciones, de golpe al llegar a `since`.
fn progress(now: Instant, since: Instant, over: Duration) -> f32 {
    if crate::anim::off() {
        return if now >= since { 1.0 } else { 0.0 };
    }
    (now.saturating_duration_since(since).as_secs_f32() / over.as_secs_f32()).clamp(0.0, 1.0)
}

/// Frena al llegar, como un muelle sin rebote.
fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(4)
}

impl Notice {
    pub fn clipboard_pane(&self) -> Option<usize> {
        self.clipboard.as_ref().map(|(pane, _)| *pane)
    }

    /// ¿Se está moviendo? Entra, se va (salvo con el ratón encima: `held`) o cambia de hueco.
    pub fn animating(&self, now: Instant, held: bool) -> bool {
        if crate::anim::off() {
            return false;
        }
        now < self.born + NOTICE_IN
            || (!held && now + NOTICE_OUT >= self.until)
            || self.slot.is_some_and(|(from, to, since)| from != to && now < since + NOTICE_MOVE)
    }

    /// La `y` de ahora camino de `target`, su hueco en la pila.
    fn settle(&mut self, target: f32, now: Instant) -> f32 {
        let at =
            |(from, to, since): (f32, f32, Instant)| from + (to - from) * ease_out(progress(now, since, NOTICE_MOVE));
        match self.slot {
            Some(slot) if slot.1 == target => at(slot),
            // Arranca en este frame: donde estaba (o ya en su sitio sin animaciones, que no
            // piden más frames para llegar).
            Some(slot) => {
                let slot = (at(slot), target, now);
                self.slot = Some(slot);
                at(slot)
            },
            None => {
                self.slot = Some((target, target, now));
                target
            },
        }
    }
}

/// Líneas de una orden que se enseñan junto a Aprobar y Rechazar.
const COMMAND_LINES: usize = 8;

/// Dibuja los avisos apilados desde `top`, pegados a `right`. Devuelve dónde ha caído cada uno.
///
/// Como un aviso de macOS: una tarjeta de cristal que flota (sombra suave que cae hacia abajo,
/// filo de luz arriba) y entra deslizándose desde el borde. Todos con el mismo ancho, como los
/// del sistema. A la izquierda el logo del agente, sin fondo, con el estado en su esquina de
/// arriba a la derecha, como en las pestañas; arriba quién (en negrita) y desde dónde, y en el
/// primero, donde macOS pone la hora, el atajo que lleva a él; debajo, qué ha pasado. La X solo
/// asoma, por la esquina, con el ratón encima. Con la fuente del sistema.
pub fn draw_notices(
    ctx: &mut Ctx,
    notices: &mut [Notice],
    right: f32,
    top: f32,
    hover: Option<(f32, f32)>,
    now: Instant,
) -> Vec<NoticeHit> {
    let theme = ctx.theme;
    let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
    const BODY: u8 = font::UI;
    const HEAD: u8 = font::UI | font::BOLD;
    const SMALL: u8 = font::UI | font::SMALL;
    const BTN_FONT: u8 = font::UI | font::SMALL | font::BOLD;
    let (head_h, body_h, small_h, btn_fh, mono_h) = (
        ctx.fonts.cell(HEAD).h,
        ctx.fonts.cell(BODY).h,
        ctx.fonts.cell(SMALL).h,
        ctx.fonts.cell(BTN_FONT).h,
        ctx.fonts.cell(font::SMALL).h,
    );
    let count = notices.len().min(3);
    let notices = &mut notices[..count];
    let line = s.round().max(1.0);
    let pad = (cw * 1.75).round();
    let pad_y = (ch * 0.8).round();
    let lead = (ch * 0.2).round();
    // Altura base de dos líneas (quién + qué pasa); el logo va a esa escala en todas las tarjetas.
    let rows = head_h + lead + body_h;
    let logo = (rows * 0.9).round();
    let base_h = (2.0 * pad_y + rows).round();
    let dpad_x = (9.0 * s).round();
    let dpad_y = (6.0 * s).round();
    let dlead = (2.0 * s).round();
    let section_gap = (8.0 * s).round();
    let btn_h = (btn_fh + 12.0 * s).round();
    let text_x = pad + logo + (cw * 1.45).round();
    let keys_w = ctx.keys_width_in(NOTICE_KEYS, font::SMALL);
    let app_keys_w = ctx.keys_width_in("⌥⌘Y", font::SMALL);
    let rej_keys_w = ctx.keys_width_in("⌥⌘N", font::SMALL);
    let gap_x = 1.5 * cw;
    let w = (cw * 46.0).min(right - (10.0 * s).round()).round();
    let radius = (base_h * 0.28).round();
    let gap = (10.0 * s).round();
    let black = Color::rgb(0, 0, 0);
    let base = if theme.dark { theme.bg.mix(theme.fg, 0.13) } else { theme.bg.mix(Color::rgb(255, 255, 255), 0.8) };
    // La X: un círculo montado en la esquina de arriba a la izquierda.
    let knob = (ch * 0.5).round() * 2.0;
    let reach = (3.0 * s).round();
    // Lo que recorre al entrar y al irse: hasta sacar la tarjeta y su sombra de la ventana.
    let travel = w + (40.0 * s).round();
    let mut out = Vec::new();
    let mut slot_y = top;
    let mut first_perm = true;
    let bullet_w = ctx.text_width_in("• ", BODY);
    let step = body_h + lead;
    let body_w = (w - pad - text_x).max(4.0 * cw);
    let box_inner_w = (w - 2.0 * pad - 2.0 * dpad_x).max(4.0 * cw);
    for (i, n) in notices.iter_mut().enumerate() {
        // Una versión nueva: sus primeros cambios, con un punto cada uno, y debajo cuántos más
        // hay y el enlace a las notas.
        let news = n.news.as_ref().map(|u| {
            let (lines, more) = news_lines(ctx, &u.notes, body_w - bullet_w, BODY, NEWS_LINES);
            let footer = more > 0 || u.url.is_some();
            (lines, more, footer)
        });
        let body_lines = if news.is_some() {
            Vec::new()
        } else if n.state == State::Waiting {
            wrap_fit(ctx, &n.text, body_w, BODY, 2)
        } else {
            vec![ctx.fit(&n.text, body_w, BODY)]
        };
        let extra_body = if let Some((lines, _, footer)) = &news {
            let r = lines.len().max(1) - 1 + usize::from(*footer);
            r as f32 * step + if *footer { lead } else { 0.0 }
        } else {
            body_lines.len().saturating_sub(1) as f32 * step
        };
        let detail_style = if n.detail_mono { font::SMALL } else { SMALL };
        let detail_lh = if n.detail_mono { mono_h } else { small_h };
        let mut cut = false;
        let detail_lines = n.detail.as_deref().map(str::trim).filter(|d| !d.is_empty()).map(|d| {
            if !n.detail_mono {
                return wrap_fit(ctx, d, box_inner_w, detail_style, 2);
            }
            // Una orden de varias líneas, con sus saltos a la vista.
            let d = d.replace('\n', " ⏎ ");
            let wrap = |max| wrap_code(ctx, &d, box_inner_w, detail_style, max);
            if n.permission {
                let (lines, over) = wrap(COMMAND_LINES);
                if !over {
                    return lines;
                }
                cut = true;
            }
            wrap(2).0
        });
        if detail_lines.is_none() {
            cut = body_lines.last().is_some_and(|l| l.ends_with('…')) && !n.text.trim_end().ends_with('…');
        }
        // Aprobar y Rechazar, solo con la orden entera a la vista: si no cabe, se contesta en el
        // panel (al que lleva un clic en la tarjeta), como en el móvil.
        n.permission &= !cut || n.clipboard.is_some();
        let detail_box_h = detail_lines.as_ref().map_or(0.0, |dl| {
            (2.0 * dpad_y + dl.len() as f32 * detail_lh + dl.len().saturating_sub(1) as f32 * dlead).round()
        });
        let extra_detail = if detail_box_h > 0.0 { section_gap + detail_box_h } else { 0.0 };
        let btn_row_gap = (6.0 * s).round();
        let has_always = n.permission && n.clipboard.is_some();
        let extra_btns =
            if n.permission { section_gap + btn_h + if has_always { btn_row_gap + btn_h } else { 0.0 } } else { 0.0 };
        let h = base_h + extra_body + extra_detail + extra_btns;
        let y = n.settle(slot_y.round(), now).round();
        slot_y += h + gap;
        let home = Rect::new((right - w).round(), y, w, h);
        let home_knob = Rect::new(
            home.x - knob * 0.35 - reach,
            home.y - knob * 0.35 - reach,
            knob + 2.0 * reach,
            knob + 2.0 * reach,
        );
        let over = hover.is_some_and(|(x, y)| home.contains(x, y) || home_knob.contains(x, y));
        // Con el ratón encima no se va (ni caduca: ver `smart_wake`).
        // Sin animaciones no sale por el borde: se quita al caducar.
        let leaving = if over || crate::anim::off() {
            0.0
        } else {
            progress(now, n.until.checked_sub(NOTICE_OUT).unwrap_or(n.until), NOTICE_OUT)
        };
        let dx = (travel * ((1.0 - ease_out(progress(now, n.born, NOTICE_IN))) + leaving.powi(3))).round();
        let r = Rect::new(home.x + dx, home.y, w, h);
        let bg = if over { base.mix(theme.fg, 0.035) } else { base };

        // Sombra difusa que cae hacia abajo, más que hacia los lados, y nunca sube (no pisa el
        // aviso de encima); un filo oscuro la pega a la tarjeta. Capas iguales que se van
        // abriendo: juntas dan un degradado.
        let depth = if theme.dark { 0.045 } else { 0.01 };
        const SHADOW: usize = 12;
        for k in 1..=SHADOW {
            let t = k as f32 / SHADOW as f32;
            let (sx, sy) = ((t * 7.0 * s).round(), (t * 16.0 * s).round());
            let sr = Rect::new(r.x - sx, r.y, r.w + 2.0 * sx, r.h + sy);
            ctx.rounded(L_TOP, sr, radius + sx, black.alpha(depth));
        }
        let outer = Rect::new(r.x - line, r.y - line, r.w + 2.0 * line, r.h + 2.0 * line);
        ctx.rounded(L_TOP, outer, radius + line, black.alpha(if theme.dark { 0.6 } else { 0.1 }));
        // El cristal: con luz por arriba, el filo de arriba brilla más que el resto.
        if theme.dark {
            ctx.rounded(L_TOP, r, radius, bg.mix(theme.fg, 0.24));
            let rim = Rect::new(r.x, r.y + line, r.w, r.h - line);
            ctx.rounded(L_TOP, rim, radius, bg.mix(theme.fg, 0.09));
        } else {
            ctx.rounded(L_TOP, r, radius, Color::rgb(255, 255, 255));
        }
        let inner = Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 2.0 * line);
        ctx.rounded(L_TOP, inner, radius - line, bg);

        // El logo (o el robot si no hay), sin fondo, alineado con el bloque superior de cabecera.
        let (lx, ly) = (r.x + pad, (r.y + (base_h - logo) / 2.0).round());
        let (a, b) = match n.agent {
            Some(agent) => ctx.renderer.logo(agent, logo as u32),
            None => (None, None),
        };
        if a.is_none() && b.is_none() {
            let icon = if n.clipboard.is_some() { Icon::Shield } else { Icon::Bot };
            if let Some(g) = ctx.renderer.icon(icon, logo as u32) {
                ctx.frame.glyph(L_TOP, &g, lx, ly, theme.fg);
            }
        }
        for g in [a, b].into_iter().flatten() {
            ctx.frame.glyph(L_TOP, &g, lx, ly, theme.fg);
        }
        // El estado, como en las pestañas: un punto en la esquina de arriba a la derecha del
        // logo, con un hueco del color de la tarjeta que lo separa de él. En su capa, encima
        // del logo.
        if matches!(n.state, State::Waiting | State::Done(_)) {
            let d = (logo * 0.32).round().max((8.0 * s).round());
            let ring = (2.0 * s).round();
            let inset = (logo * 0.06).round();
            let (cx, cy) = (lx + logo - inset, ly + inset);
            let o = d + 2.0 * ring;
            ctx.rounded(L_TOP_BADGE, Rect::new((cx - o / 2.0).round(), (cy - o / 2.0).round(), o, o), o / 2.0, bg);
            let dot = Rect::new((cx - d / 2.0).round(), (cy - d / 2.0).round(), d, d);
            ctx.rounded(L_TOP_BADGE, dot, d / 2.0, state_color(theme, n.state));
        }

        // Cabecera y pregunta/estado debajo.
        let tx = r.x + text_x;
        let l1 = (r.y + pad_y).round();
        let l2 = l1 + head_h + lead;
        let end = r.x + r.w - pad;

        // Arriba: quién y desde dónde; a la derecha, las teclas del atajo (⌘J) centradas con las mayúsculas.
        let keys = i == 0 && n.news.is_none() && n.clipboard.is_none();
        if keys {
            let head_base = l1 + ctx.fonts.cell(HEAD).baseline;
            let head_cap = ctx.renderer.glyph(ctx.fonts, 'H', HEAD).map_or(head_h * 0.65, |g| g.top);
            ctx.keys_in(L_TOP, NOTICE_KEYS, end, head_base - head_cap / 2.0, bg, theme.muted, font::SMALL);
        }
        let head_end = if keys { end - keys_w - gap_x } else { end };
        let name = ctx.fit(&n.name, head_end - tx, HEAD);
        let x = ctx.text(L_TOP, tx, l1, &name, theme.fg, HEAD);
        if !n.place.is_empty() && x < head_end - cw {
            // Con su propia línea base: la cara normal no mide lo mismo que la negrita.
            let y = l1 + ctx.fonts.cell(HEAD).baseline - ctx.fonts.cell(BODY).baseline;
            let place = ctx.fit(&format!(" · {}", n.place), head_end - x, BODY);
            ctx.text(L_TOP, x, y.round(), &place, theme.muted, BODY);
        }
        // Debajo: la pregunta o lo que ha pasado.
        let color = if n.state == State::Done(false) {
            theme.error
        } else if n.state == State::Waiting {
            theme.fg.mix(theme.muted, 0.1)
        } else {
            theme.fg.mix(theme.muted, 0.2)
        };
        match &news {
            Some((lines, more, footer)) if !lines.is_empty() => {
                let mut y = l2;
                for (first, line) in lines {
                    if *first {
                        ctx.text(L_TOP, tx, y, "•", theme.muted, BODY);
                    }
                    ctx.text(L_TOP, tx + bullet_w, y, line, color, BODY);
                    y += step;
                }
                if *footer {
                    draw_news_footer(ctx, tx, y + lead, *more, n.news.as_ref().is_some_and(|u| u.url.is_some()));
                }
            },
            Some((_, more, true)) => {
                let text = ctx.fit(&n.text, end - tx, BODY);
                ctx.text(L_TOP, tx, l2, &text, color, BODY);
                draw_news_footer(ctx, tx, l2 + step + lead, *more, n.news.as_ref().is_some_and(|u| u.url.is_some()));
            },
            _ => {
                let mut y = l2;
                for bl in &body_lines {
                    ctx.text(L_TOP, tx, y, bl, color, BODY);
                    y += step;
                }
            },
        }

        // Bloque con el comando, ruta u opciones de la decisión + botones Aprobar / Rechazar.
        let mut cy = (r.y + pad_y + rows + extra_body + section_gap).round();
        if let Some(dlines) = &detail_lines {
            let box_r = Rect::new(r.x + pad, cy, r.w - 2.0 * pad, detail_box_h);
            let box_rad = (7.0 * s).round();
            let box_edge = if theme.dark { bg.mix(theme.fg, 0.08) } else { bg.mix(theme.fg, 0.11) };
            let box_bg = if theme.dark { bg.mix(black, 0.38) } else { bg.mix(theme.fg, 0.045) };
            ctx.rounded(L_TOP, box_r, box_rad, box_edge);
            let box_in = Rect::new(box_r.x + line, box_r.y + line, box_r.w - 2.0 * line, box_r.h - 2.0 * line);
            ctx.rounded(L_TOP, box_in, (box_rad - line).max(1.0), box_bg);
            let ink = if n.detail_mono { theme.fg.alpha(0.92) } else { theme.fg.mix(theme.muted, 0.25) };
            let mut dy = box_r.y + dpad_y;
            for dl in dlines {
                ctx.text(L_TOP, box_r.x + dpad_x, dy.round(), dl, ink, detail_style);
                dy += detail_lh + dlead;
            }
            cy += detail_box_h + section_gap;
        }

        let mut approve_rect = None;
        let mut reject_rect = None;
        let mut always_rect = None;
        if n.permission {
            let btn_gap = (8.0 * s).round();
            let btn_w = ((r.w - 2.0 * pad - btn_gap) / 2.0).floor();
            let br = (7.0 * s).round();
            let bpad = (10.0 * s).round();
            let app_r = Rect::new(r.x + pad, cy, btn_w, btn_h);
            let rej_r = Rect::new(r.x + pad + btn_w + btn_gap, cy, btn_w, btn_h);
            let over_app = hover.is_some_and(|(hx, hy)| app_r.contains(hx, hy));
            let over_rej = hover.is_some_and(|(hx, hy)| rej_r.contains(hx, hy));

            // Botón Aprobar (acento con borde sutil y teclas reales a la derecha).
            let app_fill_t = if over_app { 0.28 } else { 0.17 };
            let app_edge_t = if over_app { 0.55 } else { 0.32 };
            let app_surface = bg.mix(theme.accent, app_fill_t);
            ctx.rounded(L_TOP, app_r, br, bg.mix(theme.accent, app_edge_t));
            let app_in = Rect::new(app_r.x + line, app_r.y + line, app_r.w - 2.0 * line, app_r.h - 2.0 * line);
            ctx.rounded(L_TOP, app_in, (br - line).max(1.0), app_surface);
            let app_label = t(S::NoticeApprove);
            let app_ty = app_r.y + ((app_r.h - btn_fh) / 2.0).round();
            let app_fg = if over_app { theme.accent.mix(theme.fg, 0.2) } else { theme.accent };
            if first_perm && app_r.w - 2.0 * bpad - app_keys_w > ctx.text_width_in(app_label, BTN_FONT) + cw * 0.5 {
                ctx.text(L_TOP, app_r.x + bpad, app_ty, app_label, app_fg, BTN_FONT);
                ctx.keys_in(
                    L_TOP,
                    "⌥⌘Y",
                    app_r.x + app_r.w - (8.0 * s).round(),
                    app_r.y + app_r.h / 2.0,
                    app_surface,
                    app_fg.alpha(0.9),
                    font::SMALL,
                );
            } else {
                let lw = ctx.text_width_in(app_label, BTN_FONT);
                ctx.text(L_TOP, app_r.x + ((app_r.w - lw) / 2.0).round(), app_ty, app_label, app_fg, BTN_FONT);
            }

            // Botón Rechazar (neutro con borde sutil; se tiñe de rojo al pasar el ratón).
            let rej_surface = if over_rej {
                bg.mix(theme.error, 0.20)
            } else {
                bg.mix(theme.fg, if theme.dark { 0.065 } else { 0.05 })
            };
            let rej_edge = if over_rej {
                bg.mix(theme.error, 0.45)
            } else {
                bg.mix(theme.fg, if theme.dark { 0.13 } else { 0.12 })
            };
            ctx.rounded(L_TOP, rej_r, br, rej_edge);
            let rej_in = Rect::new(rej_r.x + line, rej_r.y + line, rej_r.w - 2.0 * line, rej_r.h - 2.0 * line);
            ctx.rounded(L_TOP, rej_in, (br - line).max(1.0), rej_surface);
            let rej_label = t(S::NoticeReject);
            let rej_ty = rej_r.y + ((rej_r.h - btn_fh) / 2.0).round();
            let rej_fg = if over_rej { theme.error } else { theme.fg.mix(theme.muted, 0.2) };
            if first_perm && rej_r.w - 2.0 * bpad - rej_keys_w > ctx.text_width_in(rej_label, BTN_FONT) + cw * 0.5 {
                ctx.text(L_TOP, rej_r.x + bpad, rej_ty, rej_label, rej_fg, BTN_FONT);
                ctx.keys_in(
                    L_TOP,
                    "⌥⌘N",
                    rej_r.x + rej_r.w - (8.0 * s).round(),
                    rej_r.y + rej_r.h / 2.0,
                    rej_surface,
                    rej_fg.alpha(0.85),
                    font::SMALL,
                );
            } else {
                let lw = ctx.text_width_in(rej_label, BTN_FONT);
                ctx.text(L_TOP, rej_r.x + ((rej_r.w - lw) / 2.0).round(), rej_ty, rej_label, rej_fg, BTN_FONT);
            }

            approve_rect = Some(app_r);
            reject_rect = Some(rej_r);
            if has_always {
                let alw_r = Rect::new(r.x + pad, cy + btn_h + btn_row_gap, r.w - 2.0 * pad, btn_h);
                let over_alw = hover.is_some_and(|(hx, hy)| alw_r.contains(hx, hy));
                let alw_surface = if over_alw {
                    bg.mix(theme.accent, 0.22)
                } else {
                    bg.mix(theme.fg, if theme.dark { 0.065 } else { 0.05 })
                };
                let alw_edge = if over_alw {
                    bg.mix(theme.accent, 0.45)
                } else {
                    bg.mix(theme.fg, if theme.dark { 0.13 } else { 0.12 })
                };
                ctx.rounded(L_TOP, alw_r, br, alw_edge);
                let alw_in = Rect::new(alw_r.x + line, alw_r.y + line, alw_r.w - 2.0 * line, alw_r.h - 2.0 * line);
                ctx.rounded(L_TOP, alw_in, (br - line).max(1.0), alw_surface);
                let alw_label = ctx.fit(t(S::NoticeAlwaysAllow), alw_r.w - 2.0 * bpad, BTN_FONT);
                let alw_ty = alw_r.y + ((alw_r.h - btn_fh) / 2.0).round();
                let alw_fg = if over_alw { theme.accent } else { theme.fg.mix(theme.muted, 0.15) };
                let lw = ctx.text_width_in(&alw_label, BTN_FONT);
                ctx.text(L_TOP, alw_r.x + ((alw_r.w - lw) / 2.0).round(), alw_ty, &alw_label, alw_fg, BTN_FONT);
                always_rect = Some(alw_r);
            }
            first_perm = false;
        }

        // La X, solo con el ratón encima.
        let cr = Rect::new(home_knob.x + dx, home_knob.y, home_knob.w, home_knob.h);
        if over {
            let over_close = hover.is_some_and(|(x, y)| cr.contains(x, y));
            let c = Rect::new(cr.x + reach, cr.y + reach, knob, knob);
            let ring = Rect::new(c.x - line, c.y - line, c.w + 2.0 * line, c.h + 2.0 * line);
            ctx.rounded(L_TOP, ring, ring.w / 2.0, black.alpha(if theme.dark { 0.55 } else { 0.14 }));
            let lift = if theme.dark { 0.22 } else { 0.0 } + if over_close { 0.1 } else { 0.0 };
            ctx.rounded(L_TOP, c, knob / 2.0, base.mix(theme.fg, lift));
            let px = (knob * 0.55).round();
            if let Some(g) = ctx.renderer.icon(Icon::Close, px as u32) {
                let o = ((knob - px) / 2.0).round();
                let ink = if over_close { theme.fg } else { theme.fg.mix(theme.muted, 0.5) };
                ctx.frame.glyph(L_TOP, &g, c.x + o, c.y + o, ink);
            }
        }
        out.push(NoticeHit {
            card: r,
            close: cr,
            approve: approve_rect,
            reject: reject_rect,
            always: always_rect,
            pane: n.pane,
            born: n.born,
        });
    }
    out
}

/// Las primeras novedades de una versión en líneas de `width`: cada cambio en dos como mucho
/// (`true` en la primera, que lleva el punto) y `max` en total. Devuelve también cuántos cambios
/// se quedan fuera.
fn news_lines(ctx: &Ctx, notes: &[String], width: f32, style: u8, max: usize) -> (Vec<(bool, String)>, usize) {
    let mut out = Vec::new();
    let mut shown = 0;
    for note in notes {
        if out.len() >= max {
            break;
        }
        let room = (max - out.len()).min(2);
        out.extend(wrap_fit(ctx, note, width, style, room).into_iter().enumerate().map(|(k, l)| (k == 0, l)));
        shown += 1;
    }
    (out, notes.len() - shown)
}

/// `s` partido por palabras en `max` líneas de `width` como mucho; lo que no cabe se recorta
/// con «…» en la última.
pub(crate) fn wrap_fit(ctx: &Ctx, s: &str, width: f32, style: u8, max: usize) -> Vec<String> {
    let s = ctx.shown(s);
    let mut lines = Vec::new();
    let mut rest = s.trim();
    while !rest.is_empty() && lines.len() < max {
        let last = lines.len() + 1 == max;
        let (mut w, mut cut, mut over) = (0.0, None, false);
        for (i, c) in rest.char_indices() {
            if c == ' ' {
                cut = Some(i);
            }
            w += ctx.fonts.advance(c, style);
            if w > width {
                over = true;
                break;
            }
        }
        if !over {
            lines.push(rest.to_string());
            break;
        }
        match cut.filter(|_| !last) {
            Some(i) => {
                lines.push(rest[..i].to_string());
                rest = rest[i..].trim_start();
            },
            None => {
                lines.push(ctx.fit(rest, width, style));
                break;
            },
        }
    }
    lines
}

/// Como `wrap_fit`, pensado para comandos y rutas: prefiere partir por espacios o tras `/` y, si
/// una ruta larga no tiene puntos de corte y aún queda otra línea, parte al llenar el ancho.
/// Devuelve también si no ha cabido entero.
fn wrap_code(ctx: &Ctx, s: &str, width: f32, style: u8, max: usize) -> (Vec<String>, bool) {
    let s = ctx.shown_command(s);
    let mut lines = Vec::new();
    let mut rest = s.trim();
    while !rest.is_empty() && lines.len() < max {
        let last = lines.len() + 1 == max;
        let (mut w, mut cut, mut hard, mut over) = (0.0, None, None, false);
        for (i, c) in rest.char_indices() {
            if c == ' ' {
                cut = Some(i);
            } else if c == '/' && i > 0 {
                cut = Some(i + 1);
            }
            let next_w = w + ctx.fonts.advance(c, style);
            if next_w > width {
                over = true;
                break;
            }
            w = next_w;
            hard = Some(i + c.len_utf8());
        }
        if !over {
            lines.push(rest.to_string());
            break;
        }
        if !last {
            if let Some(i) = cut.filter(|&i| i >= rest.len().min(8)).or(hard) {
                lines.push(rest[..i].trim_end().to_string());
                rest = rest[i..].trim_start();
                continue;
            }
        }
        lines.push(ctx.fit(rest, width, style));
        return (lines, true);
    }
    (lines, false)
}

/// Debajo de las novedades: cuántos cambios más hay y el enlace a las notas, del color de los
/// enlaces para que se vea que se puede pulsar.
fn draw_news_footer(ctx: &mut Ctx, x: f32, y: f32, more: usize, link: bool) {
    let theme = ctx.theme;
    let mut x = x;
    if more > 0 {
        let text = i18n::plural(more, S::NewsMore1, S::NewsMoreN);
        x = ctx.text(L_TOP, x, y, &text, theme.muted, font::UI);
        if link {
            x = ctx.text(L_TOP, x, y, " · ", theme.muted, font::UI);
        }
    }
    if link {
        ctx.text(L_TOP, x, y, t(S::NewsOpen), theme.accent, font::UI);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_with_agent(pane: usize, project: &str, agent: Option<Agent>, state: State) -> AgentRow {
        let status = Status {
            name: "Codex".into(),
            agent,
            state,
            since: None,
            turn: None,
            msg: None,
            kind: None,
            background: 0,
            precise: false,
        };
        AgentRow { pane, status, project: project.into(), topic: None, here: false, current: false }
    }

    fn row(pane: usize, project: &str, state: State) -> AgentRow {
        row_with_agent(pane, project, None, state)
    }

    #[test]
    fn a_row_opens_its_room_before_showing_up() {
        let at = |amount| Vis { amount, live: true };
        assert_eq!((at(0.0).room(), at(0.0).alpha()), (0.0, 0.0));
        assert_eq!((at(1.0).room(), at(1.0).alpha()), (1.0, 1.0));
        // Mientras su hueco crece no se ve; al tenerlo entero apenas asoma (las dos fases se
        // pisan un poco para que no haya una pausa entre ellas).
        assert_eq!(at(0.45).alpha(), 0.0);
        assert_eq!(at(0.5).room(), 1.0);
        assert!(at(0.5).alpha() < 0.03);
    }

    #[test]
    fn middle_click_archives_an_agent() {
        let mut list = SmartPane::new(Kind::Agents);
        let act = |key, pane| RowAct { key, pane, url: None, working: false, top: 0.0, h: 20.0 };
        list.rows = vec![act(RowKey::Pane(7), Some(7)), act(RowKey::Pane(0), None)];
        list.hits = vec![
            (Rect::new(0.0, 0.0, 100.0, 20.0), Hit::Row(0)),
            (Rect::new(80.0, 0.0, 20.0, 20.0), Hit::Button(0, Btn::Go)),
            (Rect::new(0.0, 20.0, 100.0, 20.0), Hit::Row(1)),
        ];
        assert_eq!(list.middle_press(10.0, 10.0), Intent::Archive(7));
        assert_eq!(list.middle_press(90.0, 10.0), Intent::Archive(7));
        assert_eq!(list.middle_press(10.0, 30.0), Intent::None);
        assert_eq!(list.middle_press(10.0, 60.0), Intent::None);
        list.kind = Kind::Ports;
        assert_eq!(list.middle_press(10.0, 10.0), Intent::None);
    }

    #[test]
    fn agents_grouped_by_folder_most_urgent_first() {
        let mut rows = vec![
            row(1, "web", State::Idle),
            row(2, "core", State::Working),
            row(3, "", State::Idle),
            row(4, "web", State::Waiting),
            row(5, "core", State::Done(true)),
        ];
        group_agents(&mut rows, &crate::stats::WeekUsage::default());
        let got: Vec<usize> = rows.iter().map(|a| a.pane).collect();
        assert_eq!(got, [3, 4, 1, 5, 2]);
    }

    #[test]
    fn agents_grouped_by_7_day_usage_then_state() {
        let mut usage = crate::stats::WeekUsage::default();
        usage.projects.insert("web".into(), (50_000, 12));
        usage.projects.insert("core".into(), (10_000, 5));
        usage.agents.entry("web".into()).or_default().insert(Agent::Claude, (50_000, 12));
        usage.agents.entry("core".into()).or_default().insert(Agent::Claude, (8_000, 3));
        usage.agents.entry("core".into()).or_default().insert(Agent::Codex, (2_000, 2));

        let mut rows = vec![
            row_with_agent(1, "core", Some(Agent::Codex), State::Waiting),
            row_with_agent(2, "core", Some(Agent::Claude), State::Idle),
            row_with_agent(3, "web", Some(Agent::Claude), State::Idle),
            row_with_agent(4, "newproj", Some(Agent::Claude), State::Waiting),
            row_with_agent(5, "core", Some(Agent::Claude), State::Working),
            row_with_agent(6, "", Some(Agent::Codex), State::Idle),
        ];
        group_agents(&mut rows, &usage);
        let got: Vec<usize> = rows.iter().map(|a| a.pane).collect();
        // "": 6; "web" (50k): 3; "core" (10k): Claude Working (5), Claude Idle (2), Codex Waiting (1); "newproj" (0): 4.
        assert_eq!(got, [6, 3, 5, 2, 1, 4]);
    }
}
