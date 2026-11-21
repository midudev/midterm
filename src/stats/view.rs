//! La página del uso de los agentes (⇧⌘U): tapa el contenido de la ventana, como el panel de
//! cambios a pantalla completa.
//!
//! Arriba, fija, la cabecera con el periodo (7, 30 o 90 días, o todo) y el agente elegido. Debajo,
//! de lo general a lo concreto: cuatro cifras con su evolución, los tokens de cada día (la
//! entrada hacia arriba y la salida hacia abajo, cada una con su escala), cuándo trabajan los
//! agentes (día de la semana por hora), modelos y agentes (pulsar uno deja solo lo suyo), las
//! tareas que más tokens gastan y, al final, proyectos, herramientas y contexto. Lo que no cabe
//! se desplaza con la rueda o el teclado.

use std::sync::Arc;

use chrono::{Datelike, Local, TimeZone};
use winit::event::{KeyEvent, MouseScrollDelta};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::CursorIcon;

use super::summary::{Family, Period, Summary, Tokens};
use super::{Data, Progress};
use crate::agents::Agent;
use crate::agentstatus::agent_name;
use crate::config::{Color, Theme};
use crate::draw::Ctx;
use crate::font;
use crate::i18n::{t, tf, S};
use crate::layout::Rect;
use crate::icons::Icon;
use crate::renderer::{L_PANE_UI, L_TERM, L_TOP, L_UI};

const UI: u8 = font::UI;
const BOLD: u8 = font::UI | font::BOLD;
const SMALL: u8 = font::UI | font::SMALL;
const HERO: u8 = font::UI | font::HERO;

/// Lo que se puede pulsar o señalar.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Period(Period),
    Agent(Agent),
    Clear,
    Close,
    /// Barra del gráfico por días (posición en `StatsView::bins`).
    Bin(usize),
    /// Casilla del mapa: día de la semana (lunes, 0) y hora.
    Heat(usize, usize),
    /// Fila de las tareas que más gastan.
    Task(usize),
}

impl Hit {
    fn clickable(self) -> bool {
        matches!(self, Hit::Period(_) | Hit::Agent(_) | Hit::Clear | Hit::Close)
    }
}

pub enum Intent {
    None,
    Redraw,
    Close,
    /// Volver a leer los registros.
    Reload,
}

/// Una barra del gráfico: un día o, si no caben, una semana.
#[derive(Clone, Default)]
struct Bin {
    start: u64,
    days: usize,
    tokens: Tokens,
    secs: u64,
    tasks: u32,
}

pub struct StatsView {
    period: Period,
    only: Option<Agent>,
    /// Lo leído (lo comparten las ventanas) y su número de lectura.
    data: Option<Arc<Data>>,
    gen: u64,
    /// El periodo con todos los agentes (para su lista) y, si hay uno elegido, solo con él.
    all: Option<Summary>,
    one: Option<Summary>,
    /// Pestaña y panel con el foco al abrirla: si cambian (se pulsa otra pestaña o un agente de
    /// la barra lateral), la página se quita.
    pub anchor: (usize, Option<usize>),
    /// Siguiente frame mientras se lee (para la cuenta de ficheros).
    pub tick: Option<std::time::Instant>,
    scroll: f32,
    max_scroll: f32,
    page: f32,
    line: f32,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    /// Dónde estaba el ratón al llegar a lo señalado (el detalle sale ahí y no lo sigue).
    mouse: Option<(f32, f32)>,
    bins: Vec<Bin>,
}

impl Default for StatsView {
    fn default() -> Self {
        Self::new()
    }
}

impl StatsView {
    pub fn new() -> StatsView {
        StatsView {
            period: Period::Month,
            only: None,
            data: None,
            gen: 0,
            all: None,
            one: None,
            anchor: (0, None),
            tick: None,
            scroll: 0.0,
            max_scroll: 0.0,
            page: 400.0,
            line: 20.0,
            hits: Vec::new(),
            hover: None,
            mouse: None,
            bins: Vec::new(),
        }
    }

    /// Toma la última lectura si no la tenía.
    pub fn sync(&mut self, gen: u64, data: &Arc<Data>) {
        if gen == self.gen {
            return;
        }
        self.gen = gen;
        // Si el agente elegido ya no aparece, se quita el filtro.
        if self.only.is_some_and(|a| !data.tasks.iter().any(|t| t.agent == a)) {
            self.only = None;
        }
        self.data = Some(data.clone());
        self.summarize();
    }

    fn summarize(&mut self) {
        let Some(data) = &self.data else { return };
        self.all = Some(Summary::new(&data.tasks, self.period, None, data.at));
        self.one = self.only.map(|a| Summary::new(&data.tasks, self.period, Some(a), data.at));
    }

    fn set_period(&mut self, p: Period) -> Intent {
        if p == self.period {
            return Intent::None;
        }
        self.period = p;
        self.summarize();
        Intent::Redraw
    }

    fn set_only(&mut self, a: Option<Agent>) -> Intent {
        self.only = if self.only == a { None } else { a };
        if let Some(data) = &self.data {
            self.one = self.only.map(|a| Summary::new(&data.tasks, self.period, Some(a), data.at));
        }
        Intent::Redraw
    }

    // ───────────────────────── Teclado y ratón ─────────────────────────

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        if mods.super_key() || mods.control_key() {
            return Intent::None;
        }
        let step = |p: Period, d: i32| {
            let i = Period::ALL.iter().position(|x| *x == p).unwrap_or(0) as i32 + d;
            Period::ALL[i.clamp(0, Period::ALL.len() as i32 - 1) as usize]
        };
        match &ev.logical_key {
            // Primero se quita el filtro; con él quitado, se cierra.
            Key::Named(NamedKey::Escape) if self.only.is_some() => self.set_only(None),
            Key::Named(NamedKey::Escape) => Intent::Close,
            Key::Named(NamedKey::ArrowLeft) => self.set_period(step(self.period, -1)),
            Key::Named(NamedKey::ArrowRight) => self.set_period(step(self.period, 1)),
            Key::Named(NamedKey::ArrowUp) => self.scroll_by(-3.0 * self.line),
            Key::Named(NamedKey::ArrowDown) => self.scroll_by(3.0 * self.line),
            Key::Named(NamedKey::PageUp) => self.scroll_by(-0.9 * self.page),
            Key::Named(NamedKey::PageDown) | Key::Named(NamedKey::Space) => self.scroll_by(0.9 * self.page),
            Key::Named(NamedKey::Home) => self.scroll_by(-self.max_scroll - 1.0),
            Key::Named(NamedKey::End) => self.scroll_by(self.max_scroll + 1.0),
            Key::Character(c) => match c.as_str() {
                "1" => self.set_period(Period::Week),
                "2" => self.set_period(Period::Month),
                "3" => self.set_period(Period::Quarter),
                "4" => self.set_period(Period::All),
                "r" => Intent::Reload,
                _ => Intent::None,
            },
            _ => Intent::None,
        }
    }

    fn scroll_by(&mut self, dy: f32) -> Intent {
        let to = (self.scroll + dy).clamp(0.0, self.max_scroll);
        if (to - self.scroll).abs() < 0.5 {
            return Intent::None;
        }
        self.scroll = to;
        Intent::Redraw
    }

    pub fn wheel(&mut self, delta: MouseScrollDelta) -> bool {
        let dy = match delta {
            MouseScrollDelta::LineDelta(_, y) => -y * 3.0 * self.line,
            MouseScrollDelta::PixelDelta(p) => -p.y as f32,
        };
        // Lo que se señalaba se ha movido.
        self.hover = None;
        matches!(self.scroll_by(dy), Intent::Redraw)
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h)
    }

    /// Devuelve si hay que redibujar y el cursor.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> (bool, CursorIcon) {
        let hit = self.hit_at(x, y);
        let changed = hit != self.hover;
        if changed {
            self.mouse = Some((x, y));
        }
        self.hover = hit;
        let icon = if hit.is_some_and(Hit::clickable) { CursorIcon::Pointer } else { CursorIcon::Default };
        (changed, icon)
    }

    pub fn leave(&mut self) -> bool {
        self.mouse = None;
        self.hover.take().is_some()
    }

    pub fn press(&mut self, x: f32, y: f32) -> Intent {
        match self.hit_at(x, y) {
            Some(Hit::Period(p)) => self.set_period(p),
            Some(Hit::Agent(a)) => self.set_only(Some(a)),
            Some(Hit::Clear) => self.set_only(None),
            Some(Hit::Close) => Intent::Close,
            _ => Intent::None,
        }
    }

    // ───────────────────────── Dibujo ─────────────────────────

    /// `loading`: hay una lectura en marcha.
    pub fn draw(&mut self, ctx: &mut Ctx, rect: Rect, spin: u64, loading: Option<&Progress>) {
        self.hits.clear();
        let theme = ctx.theme;
        let bg = Color([theme.bg.0[0], theme.bg.0[1], theme.bg.0[2], 1.0]);
        ctx.rect(L_TERM, rect, bg);
        let m = Metrics::new(ctx, rect);
        self.line = m.u;
        if rect.w < m.cw * 24.0 || rect.h < m.u * 8.0 {
            return;
        }
        let pal = Pal::new(theme, bg);

        // La cabecera, fija; lo demás se desplaza por debajo.
        let head_bottom = self.draw_header(ctx, &m, &pal, rect, loading.is_some().then_some(spin));
        let pen = Pen { top: head_bottom, bottom: rect.y + rect.h };
        self.page = pen.bottom - pen.top;
        if self.scroll > 0.5 {
            ctx.frame.rect(L_PANE_UI, rect.x, head_bottom - m.line, rect.w, m.line, theme.border);
        }
        let top = head_bottom + m.u * 0.6;
        let mut y = top - self.scroll;

        let shown = self.one.as_ref().or(self.all.as_ref());
        match (shown, self.all.as_ref()) {
            (Some(s), Some(all)) if s.tasks > 0 => {
                let mut out = Out { hits: &mut self.hits, bins: &mut self.bins, hover: self.hover };
                y = sections(ctx, &m, &pal, &pen, &mut out, s, all, self.only, y);
                y += m.u * 2.0;
                let sources = self.data.as_ref().map(|d| sources_text(&d.tasks)).unwrap_or_default();
                y = how_counted(ctx, &m, &pal, &pen, &sources, y);
            },
            (Some(_), _) => {
                let cy = (pen.top + pen.bottom) / 2.0 - m.u * 2.0;
                centered(ctx, &pen, &m, cy, t(S::StatsEmpty), theme.fg, UI);
                centered(ctx, &pen, &m, cy + m.u * 1.4, t(S::StatsEmptyDetail), theme.muted, SMALL);
                y = cy + m.u * 3.0;
            },
            _ => {
                let cy = ((pen.top + pen.bottom) / 2.0 - m.u * 2.0).round();
                let d = (m.u * 1.1).round();
                crate::draw::draw_ring_spinner(ctx, L_PANE_UI, m.x0 + m.w / 2.0, cy, d, spin, theme.muted);
                centered(ctx, &pen, &m, cy + m.u * 1.2, t(S::StatsLoading), theme.fg, UI);
                let total = loading.map_or(0, |p| p.total.load(std::sync::atomic::Ordering::Relaxed));
                if let (true, Some(p)) = (total > 0, loading) {
                    let done = p.done.load(std::sync::atomic::Ordering::Relaxed);
                    let text = tf(S::StatsLoadingCount, &[&int(done as u64), &int(total as u64)]);
                    centered(ctx, &pen, &m, cy + m.u * 2.5, &text, theme.muted, SMALL);
                }
                y = cy + m.u * 4.0;
            },
        }
        let content = y + self.scroll - top + m.u * 1.5;
        self.max_scroll = (content - (pen.bottom - top)).max(0.0);
        self.scroll = self.scroll.min(self.max_scroll);

        // El detalle, bajo lo señalado (o encima, si no cabe).
        let target = self.hover.and_then(|h| self.hits.iter().find(|(_, x)| *x == h).map(|(r, _)| (*r, h)));
        if let (Some((r, hit)), Some(mouse), Some(s)) = (target, self.mouse, shown) {
            if let Some(lines) = tooltip(hit, s, &self.bins) {
                draw_tooltip(ctx, &m, &pal, rect, (mouse.0, r.y, r.y + r.h), &lines);
            }
        }
    }

    /// Título, agente elegido, periodo y `esc`. Devuelve dónde acaba.
    /// `loading`: el paso de la rueda, si se está leyendo.
    fn draw_header(&mut self, ctx: &mut Ctx, m: &Metrics, pal: &Pal, rect: Rect, loading: Option<u64>) -> f32 {
        let theme = ctx.theme;
        let h = (m.u * 3.4).round();
        let mid = rect.y + (h * 0.55).round();
        let (x0, right) = (m.x0, m.x0 + m.w);

        // A la derecha, `esc` y el periodo.
        let esc_w = ctx.keys_width("esc");
        let esc_r = right;
        let esc_bg = pal.bg;
        let esc_lit = self.hover == Some(Hit::Close);
        ctx.keys(L_PANE_UI, "esc", esc_r, mid, esc_bg, if esc_lit { theme.fg } else { theme.muted });
        let esc_hit = Rect::new(esc_r - esc_w - m.u * 0.3, mid - m.u * 0.8, esc_w + m.u * 0.6, m.u * 1.6);
        self.hits.push((esc_hit, Hit::Close));

        let seg_h = (m.u * 1.55).round();
        let seg_pad = (m.cw * 1.3).round();
        let labels: Vec<(Period, &str, f32)> = Period::ALL
            .iter()
            .map(|&p| {
                let l = period_label(p);
                (p, l, ctx.text_width_in(l, UI) + 2.0 * seg_pad)
            })
            .collect();
        let seg_w: f32 = labels.iter().map(|l| l.2).sum::<f32>() + 2.0 * m.line * 2.0;
        let seg_x = (esc_r - esc_w - m.cw * 2.5 - seg_w).round();
        let seg = Rect::new(seg_x, (mid - seg_h / 2.0).round(), seg_w.round(), seg_h);
        let narrow = seg_x < x0 + ctx.text_width_in(t(S::StatsTitle), BOLD) + m.cw * 2.0;
        if !narrow {
            ctx.rounded(L_PANE_UI, seg, (m.u * 0.4).round(), pal.sunken);
            let mut x = seg.x + 2.0 * m.line;
            let ty = (mid - m.ui_h / 2.0).round();
            for (p, label, w) in labels {
                let r = Rect::new(x, seg.y + 2.0 * m.line, w, seg.h - 4.0 * m.line);
                let on = p == self.period;
                let over = self.hover == Some(Hit::Period(p));
                if on {
                    ctx.rounded(L_PANE_UI, Rect::new(r.x, r.y + m.line, r.w, r.h), (m.u * 0.32).round(), pal.shadow);
                    ctx.rounded(L_PANE_UI, r, (m.u * 0.32).round(), pal.raised);
                }
                let c = if on || over { theme.fg } else { theme.muted };
                ctx.text(L_PANE_UI, r.x + seg_pad, ty, label, c, UI);
                self.hits.push((r, Hit::Period(p)));
                x += w;
            }
        }

        // A la izquierda, el título y, debajo, las fechas (y el agente elegido).
        let ty = (mid - m.ui_h * 0.95).round();
        let mut tx = ctx.text(L_PANE_UI, x0, ty, t(S::StatsTitle), theme.fg, BOLD);
        if let (Some(spin), true) = (loading, self.data.is_some()) {
            tx += m.cw * 1.2;
            let d = (m.ui_h * 0.6).round();
            crate::draw::draw_ring_spinner(ctx, L_PANE_UI, tx + d / 2.0, ty + m.ui_h / 2.0, d, spin, theme.muted);
        }
        let sy = (mid + m.ui_h * 0.1).round();
        if let Some(s) = self.all.as_ref() {
            let range = format!("{} – {}", date(s.from), t(S::StatsToday));
            let mut x = ctx.text(L_PANE_UI, x0, sy, &range, theme.muted, SMALL);
            if let Some(a) = self.only {
                // Una pastilla con el logo y una ✕ para quitarlo.
                x += m.cw * 1.2;
                let name = tf(S::StatsOnly, &[&agent_name(a)]);
                let logo = (m.small_h * 0.9).round();
                let pw = logo + m.cw * 0.6 + ctx.text_width_in(&name, SMALL) + m.cw * 2.2;
                let pill = Rect::new(x - m.cw * 0.6, sy - m.line * 2.0, pw + m.cw * 1.2, m.small_h + m.line * 4.0);
                let lit = self.hover == Some(Hit::Clear);
                ctx.rounded(L_PANE_UI, pill, pill.h / 2.0, if lit { pal.raised } else { pal.sunken });
                crate::draw::draw_logo(ctx, L_PANE_UI, a, x, sy + (m.small_h - logo) / 2.0, logo, theme.fg, 1.0);
                let nx = ctx.text(L_PANE_UI, x + logo + m.cw * 0.6, sy, &name, theme.fg, SMALL);
                ctx.text(L_PANE_UI, nx + m.cw * 0.8, sy, "✕", if lit { theme.fg } else { theme.muted }, SMALL);
                self.hits.push((pill, Hit::Clear));
            }
        }
        rect.y + h
    }
}

/// El botón de la barra de pestañas que abre la página, como los de los paneles (puertos,
/// procesos): resaltado mientras está abierta.
pub fn draw_bar_button(ctx: &mut Ctx, r: Rect, open: bool, hover: Option<(f32, f32)>) {
    if r.w <= 0.0 {
        return;
    }
    let theme = ctx.theme;
    let radius = (6.0 * ctx.scale).round();
    let over = hover.is_some_and(|(x, y)| r.contains(x, y));
    if open {
        ctx.rounded(L_UI, r, radius, theme.accent.alpha(0.18));
    } else if over {
        ctx.rounded(L_UI, r, radius, theme.chrome.mix(theme.fg, 0.08));
    }
    let px = (r.h * 0.52).round();
    let color = if open {
        theme.accent
    } else if over {
        theme.fg
    } else {
        theme.muted
    };
    if let Some(g) = ctx.renderer.icon(Icon::Chart, px as u32) {
        ctx.frame.glyph(L_UI, &g, (r.x + (r.w - px) / 2.0).round(), (r.y + (r.h - px) / 2.0).round(), color);
    }
}

// ───────────────────────── Medidas, colores y recorte ─────────────────────────

struct Metrics {
    s: f32,
    line: f32,
    cw: f32,
    u: f32,
    ui_h: f32,
    small_h: f32,
    hero_h: f32,
    x0: f32,
    w: f32,
    /// Separación entre columnas.
    gap: f32,
}

impl Metrics {
    fn new(ctx: &Ctx, rect: Rect) -> Metrics {
        let cw = ctx.fonts.cell_w;
        let ui = ctx.fonts.cell(UI);
        let u = (ui.h * 1.0).round();
        let pad = (cw * 4.0).min(rect.w * 0.05).round();
        let w = (rect.w - 2.0 * pad).min(cw * 150.0).max(1.0).round();
        Metrics {
            s: ctx.scale,
            line: ctx.scale.round().max(1.0),
            cw,
            u,
            ui_h: ui.h,
            small_h: ctx.fonts.cell(SMALL).h,
            hero_h: ctx.fonts.cell(HERO).h,
            x0: (rect.x + (rect.w - w) / 2.0).round(),
            w,
            gap: (cw * 4.0).round(),
        }
    }
}

struct Pal {
    bg: Color,
    /// Las tarjetas de las cifras.
    card: Color,
    sunken: Color,
    raised: Color,
    shadow: Color,
    /// La entrada en los gráficos.
    input: Color,
    /// Fila bajo el ratón.
    lit: Color,
    track: Color,
}

impl Pal {
    fn new(theme: &Theme, bg: Color) -> Pal {
        let d = theme.dark;
        Pal {
            bg,
            card: bg.mix(theme.fg, if d { 0.035 } else { 0.025 }),
            sunken: bg.mix(theme.fg, if d { 0.06 } else { 0.05 }),
            raised: bg.mix(theme.fg, if d { 0.17 } else { 0.0 }),
            shadow: Color([0.0, 0.0, 0.0, if d { 0.25 } else { 0.12 }]),
            input: bg.mix(theme.fg, if d { 0.62 } else { 0.55 }),
            lit: bg.mix(theme.fg, if d { 0.05 } else { 0.04 }),
            track: bg.mix(theme.fg, if d { 0.07 } else { 0.06 }),
        }
    }
}

fn family_color(f: Family, theme: &Theme) -> Color {
    match f {
        Family::Anthropic => Color::rgb(0xD9, 0x77, 0x57),
        Family::OpenAi => Color::rgb(0x3E, 0xB4, 0x9A),
        Family::Google => Color::rgb(0x5B, 0x8D, 0xEF),
        Family::Xai => Color::rgb(0xA3, 0x8B, 0xF0),
        Family::Other => theme.muted,
    }
}

/// Lo que se dibuja bajo la cabecera queda recortado a su franja.
struct Pen {
    top: f32,
    bottom: f32,
}

impl Pen {
    fn rect(&self, ctx: &mut Ctx, r: Rect, c: Color) {
        let (y0, y1) = (r.y.max(self.top), (r.y + r.h).min(self.bottom));
        if y1 > y0 && r.w > 0.0 {
            ctx.frame.rect(L_PANE_UI, r.x, y0, r.w, y1 - y0, c);
        }
    }

    fn rounded(&self, ctx: &mut Ctx, r: Rect, radius: f32, c: Color) {
        if r.y >= self.top && r.y + r.h <= self.bottom {
            ctx.rounded(L_PANE_UI, r, radius, c);
        } else {
            self.rect(ctx, r, c);
        }
    }

    fn text(&self, ctx: &mut Ctx, x: f32, y: f32, s: &str, c: Color, style: u8) -> f32 {
        let h = ctx.fonts.cell(style).h;
        if y >= self.top && y + h <= self.bottom {
            ctx.text(L_PANE_UI, x, y, s, c, style)
        } else if y + h <= self.top || y >= self.bottom {
            x + ctx.text_width_in(s, style)
        } else {
            ctx.text_band(L_PANE_UI, x, y, s, c, style, (self.top, self.bottom), |_| 1.0)
        }
    }

    fn text_right(&self, ctx: &mut Ctx, right: f32, y: f32, s: &str, c: Color, style: u8) {
        let w = ctx.text_width_in(s, style);
        self.text(ctx, right - w, y, s, c, style);
    }

    fn sees(&self, y: f32, h: f32) -> bool {
        y >= self.top && y + h <= self.bottom
    }

    fn logo(&self, ctx: &mut Ctx, a: Agent, x: f32, y: f32, size: f32) {
        if self.sees(y, size) {
            crate::draw::draw_logo(ctx, L_PANE_UI, a, x.round(), y.round(), size, ctx.theme.fg, 1.0);
        }
    }
}

/// Dónde va lo que se puede señalar.
struct Out<'a> {
    hits: &'a mut Vec<(Rect, Hit)>,
    bins: &'a mut Vec<Bin>,
    hover: Option<Hit>,
}

impl Out<'_> {
    fn hit(&mut self, pen: &Pen, r: Rect, h: Hit) {
        let (y0, y1) = (r.y.max(pen.top), (r.y + r.h).min(pen.bottom));
        if y1 > y0 {
            self.hits.push((Rect::new(r.x, y0, r.w, y1 - y0), h));
        }
    }
}

fn centered(ctx: &mut Ctx, pen: &Pen, m: &Metrics, y: f32, s: &str, c: Color, style: u8) {
    let s = ctx.fit(s, m.w, style);
    let w = ctx.text_width_in(&s, style);
    pen.text(ctx, (m.x0 + (m.w - w) / 2.0).round(), y.round(), &s, c, style);
}

/// Título de sección en versalitas, con una raya hasta la nota de la derecha. Devuelve dónde
/// empieza lo de debajo.
#[allow(clippy::too_many_arguments)]
fn heading(ctx: &mut Ctx, m: &Metrics, pen: &Pen, x: f32, w: f32, y: f32, title: &str, note: &str) -> f32 {
    let theme = ctx.theme;
    let title = title.to_uppercase();
    let tw = ctx.text_width_in(&title, SMALL);
    pen.text(ctx, x, y, &title, theme.muted, SMALL);
    let note = ctx.fit(note, (w - tw - m.cw * 6.0).max(0.0), SMALL);
    let nw = if note.is_empty() { 0.0 } else { ctx.text_width_in(&note, SMALL) };
    if nw > 0.0 {
        pen.text_right(ctx, x + w, y, &note, theme.muted, SMALL);
    }
    let (a, b) = (x + tw + m.cw, x + w - nw - if nw > 0.0 { m.cw } else { 0.0 });
    if b - a > m.cw {
        let ly = (y + m.small_h / 2.0).round();
        pen.rect(ctx, Rect::new(a.round(), ly, (b - a).round(), m.line), theme.border);
    }
    y + m.small_h + (m.u * 0.55).round()
}

// ───────────────────────── Secciones ─────────────────────────

#[allow(clippy::too_many_arguments)]
fn sections(
    ctx: &mut Ctx,
    m: &Metrics,
    pal: &Pal,
    pen: &Pen,
    out: &mut Out,
    s: &Summary,
    all: &Summary,
    only: Option<Agent>,
    mut y: f32,
) -> f32 {
    let (x, w, gap) = (m.x0, m.w, m.gap);
    let section = (m.u * 2.1).round();

    y = kpis(ctx, m, pal, pen, s, y);
    y += section;

    // Tokens por día y cuándo trabajan: lado a lado si caben.
    let two = w >= m.cw * 112.0;
    let left_w = if two { ((w - gap) * 0.58).round() } else { w };
    let y_chart = days_chart(ctx, m, pal, pen, out, s, x, left_w, y);
    let (hx, hy) = if two { (x + left_w + gap, y) } else { (x, y_chart + section) };
    let hw = if two { w - left_w - gap } else { w };
    let y_heat = heatmap(ctx, m, pal, pen, out, s, hx, hw, hy);
    y = y_chart.max(y_heat) + section;

    // Modelos y agentes.
    let half = ((w - gap) / 2.0).round();
    let two = w >= m.cw * 104.0;
    let col_w = if two { half } else { w };
    let y_models = models(ctx, m, pen, s, x, col_w, y);
    let (ax, ay) = if two { (x + half + gap, y) } else { (x, y_models + section) };
    let y_agents = agents(ctx, m, pal, pen, out, all, only, ax, if two { w - half - gap } else { w }, ay);
    y = y_models.max(y_agents) + section;

    y = top_tasks(ctx, m, pal, pen, out, s, x, w, y);
    y += section;

    // Proyectos, herramientas y contexto.
    let three = w >= m.cw * 108.0;
    if three {
        let cw3 = ((w - 2.0 * gap) / 3.0).floor();
        let a = projects(ctx, m, pal, pen, s, x, cw3, y);
        let b = tools(ctx, m, pal, pen, s, x + cw3 + gap, cw3, y);
        let c = context(ctx, m, pen, s, x + 2.0 * (cw3 + gap), w - 2.0 * (cw3 + gap), y);
        y = a.max(b).max(c);
    } else {
        y = projects(ctx, m, pal, pen, s, x, w, y) + section;
        y = tools(ctx, m, pal, pen, s, x, w, y) + section;
        y = context(ctx, m, pen, s, x, w, y);
    }
    y
}

/// Las cuatro cifras, cada una con su evolución por días debajo.
fn kpis(ctx: &mut Ctx, m: &Metrics, pal: &Pal, pen: &Pen, s: &Summary, y: f32) -> f32 {
    let theme = ctx.theme;
    let cols = if m.w >= m.cw * 92.0 { 4 } else { 2 };
    let gap = (m.cw * 1.6).round();
    let tile_w = ((m.w - gap * (cols as f32 - 1.0)) / cols as f32).floor();
    let pad = (m.u * 0.8).round();
    let spark_h = (m.u * 1.3).round();
    let tile_h = (pad * 2.0 + m.small_h + m.hero_h + m.small_h + m.u * 0.5 + spark_h).round();
    let per_turn = s.tokens.output.checked_div(s.turns).map_or(String::new(), |n| tf(S::StatsPerTurn, &[&compact(n)]));
    let peak = if s.peak.0 > 1 {
        tf(S::StatsPeak, &[&s.peak.0])
    } else {
        tf(S::StatsActiveDays, &[&s.active_days(), &s.days.len()])
    };
    let tiles: [(S, String, String, Vec<u64>); 4] = [
        (
            S::StatsInput,
            compact(s.tokens.input_total()),
            tf(S::StatsCacheShare, &[&percent(s.tokens.cache_share())]),
            s.days.iter().map(|d| d.tokens.input_total()).collect(),
        ),
        (S::StatsOutput, compact(s.tokens.output), per_turn, s.days.iter().map(|d| d.tokens.output).collect()),
        (
            S::StatsTasks,
            int(u64::from(s.tasks)),
            tf(S::StatsTurns, &[&int(s.turns)]),
            s.days.iter().map(|d| u64::from(d.tasks)).collect(),
        ),
        (S::StatsTime, duration(s.secs), peak, s.days.iter().map(|d| d.secs).collect()),
    ];
    let rows = 4 / cols;
    for (i, (label, value, sub, series)) in tiles.iter().enumerate() {
        let (c, r) = (i % cols, i / cols);
        let tx = m.x0 + c as f32 * (tile_w + gap);
        let ty = y + r as f32 * (tile_h + gap);
        let tile = Rect::new(tx, ty, if c == cols - 1 { m.x0 + m.w - tx } else { tile_w }, tile_h);
        pen.rounded(ctx, tile, (m.u * 0.55).round(), pal.card);
        let ix = tile.x + pad;
        let iw = tile.w - 2.0 * pad;
        let mut ly = ty + pad;
        let label = ctx.fit(&t(*label).to_uppercase(), iw, SMALL);
        pen.text(ctx, ix, ly, &label, theme.muted, SMALL);
        ly += m.small_h;
        pen.text(ctx, ix - m.s, ly, value, theme.fg, HERO);
        ly += m.hero_h;
        let sub = ctx.fit(sub, iw, SMALL);
        pen.text(ctx, ix, ly, &sub, theme.muted, SMALL);
        ly += m.small_h + m.u * 0.5;
        spark(ctx, m, pen, series, Rect::new(ix, ly, iw, spark_h), pal.input.alpha(0.55));
    }
    y + rows as f32 * tile_h + (rows as f32 - 1.0) * gap
}

/// Barras pequeñas de una serie (agrupada si no cabe), sin ejes.
fn spark(ctx: &mut Ctx, m: &Metrics, pen: &Pen, series: &[u64], r: Rect, c: Color) {
    if series.is_empty() {
        return;
    }
    let max_bars = (r.w / (3.0 * m.line)).floor().max(1.0) as usize;
    let group = series.len().div_ceil(max_bars).max(1);
    let vals: Vec<u64> = series.chunks(group).map(|c| c.iter().sum()).collect();
    let max = vals.iter().copied().max().unwrap_or(0).max(1) as f32;
    let pitch = r.w / vals.len() as f32;
    let bw = (pitch * 0.72).floor().clamp(m.line, (m.u * 0.7).round());
    let base = r.y + r.h;
    pen.rect(ctx, Rect::new(r.x, base - m.line, r.w, m.line), c.alpha(0.35));
    for (i, v) in vals.iter().enumerate() {
        if *v == 0 {
            continue;
        }
        let h = ((*v as f32 / max) * r.h).max(2.0 * m.line).round();
        let bx = (r.x + i as f32 * pitch + (pitch - bw) / 2.0).round();
        pen.rect(ctx, Rect::new(bx, base - h, bw, h), c);
    }
}

/// Tokens por día: la entrada hacia arriba y la salida hacia abajo, cada una con su escala.
#[allow(clippy::too_many_arguments)]
fn days_chart(ctx: &mut Ctx, m: &Metrics, pal: &Pal, pen: &Pen, out: &mut Out, s: &Summary, x: f32, w: f32, y: f32) -> f32 {
    let theme = ctx.theme;
    let label_w = (m.cw * 8.0).round();
    let plot = Rect::new(x + label_w, 0.0, w - label_w, 0.0);
    // Por semanas si los días no caben a 4 puntos por barra.
    let weekly = s.days.len() as f32 > plot.w / (4.0 * m.s);
    let group = if weekly { 7 } else { 1 };
    let mut bins: Vec<Bin> = Vec::new();
    for chunk in s.days.chunks(group) {
        let mut b = Bin { start: chunk[0].start, days: chunk.len(), ..Bin::default() };
        for d in chunk {
            b.tokens.input += d.tokens.input;
            b.tokens.cached += d.tokens.cached;
            b.tokens.output += d.tokens.output;
            b.tokens.calls += d.tokens.calls;
            b.secs += d.secs;
            b.tasks += d.tasks;
        }
        bins.push(b);
    }
    let title = t(if weekly { S::StatsByWeek } else { S::StatsByDay });
    let note = tf(S::StatsActiveDays, &[&s.active_days(), &s.days.len()]);
    let mut y = heading(ctx, m, pen, x, w, y, title, &note);
    let h_in = (m.u * 4.2).round();
    let h_out = (m.u * 2.2).round();
    let axis = (y + h_in).round();
    let max_in = bins.iter().map(|b| b.tokens.input_total()).max().unwrap_or(0).max(1);
    let max_out = bins.iter().map(|b| b.tokens.output).max().unwrap_or(0).max(1);
    // Las escalas, a la izquierda.
    pen.text(ctx, x, y, &compact(max_in), theme.fg, SMALL);
    pen.text(ctx, x, y + m.small_h, t(S::StatsInputShort), theme.muted, SMALL);
    pen.text(ctx, x, axis + h_out - 2.0 * m.small_h + m.line, &compact(max_out), theme.fg, SMALL);
    pen.text(ctx, x, axis + h_out - m.small_h + m.line, t(S::StatsOutputShort), theme.accent, SMALL);
    let n = bins.len().max(1) as f32;
    let pitch = plot.w / n;
    // Con pocas barras (7 días), no más anchas que esto.
    let bw = (pitch * 0.68).floor().clamp(m.line, (m.u * 1.6).round());
    for (i, b) in bins.iter().enumerate() {
        let cx = plot.x + i as f32 * pitch;
        let bx = (cx + (pitch - bw) / 2.0).round();
        let col = Rect::new(cx.round(), y, pitch.ceil(), h_in + m.line + h_out);
        if out.hover == Some(Hit::Bin(i)) {
            pen.rect(ctx, col, pal.lit);
        }
        out.hit(pen, col, Hit::Bin(i));
        let vin = b.tokens.input_total();
        if vin > 0 {
            let h = ((vin as f32 / max_in as f32) * h_in).max(2.0 * m.line).round();
            pen.rect(ctx, Rect::new(bx, axis - h, bw, h), pal.input);
        }
        if b.tokens.output > 0 {
            let h = ((b.tokens.output as f32 / max_out as f32) * h_out).max(2.0 * m.line).round();
            pen.rect(ctx, Rect::new(bx, axis + m.line, bw, h), theme.accent);
        }
    }
    pen.rect(ctx, Rect::new(plot.x, axis, plot.w, m.line), theme.border);
    y = axis + m.line + h_out + (m.u * 0.35).round();
    // Fechas: bajo cada barra si caben; si no, la primera, la del medio y hoy.
    let each: Vec<String> = bins
        .iter()
        .enumerate()
        .map(|(i, b)| if i + 1 == bins.len() && !weekly { t(S::StatsToday).to_string() } else { short_date(b.start) })
        .collect();
    let widest = each.iter().map(|l| ctx.text_width_in(l, SMALL)).fold(0.0, f32::max);
    if !weekly && widest + m.cw < pitch {
        for (i, label) in each.iter().enumerate() {
            let lw = ctx.text_width_in(label, SMALL);
            pen.text(ctx, (plot.x + i as f32 * pitch + (pitch - lw) / 2.0).round(), y, label, theme.muted, SMALL);
        }
    } else if let (Some(first), Some(last)) = (bins.first(), bins.last()) {
        pen.text(ctx, plot.x, y, &date(first.start), theme.muted, SMALL);
        let today = if weekly { date(last.start) } else { t(S::StatsToday).to_string() };
        pen.text_right(ctx, plot.x + plot.w, y, &today, theme.muted, SMALL);
        if bins.len() >= 5 {
            let mid = &bins[bins.len() / 2];
            let label = date(mid.start);
            let lw = ctx.text_width_in(&label, SMALL);
            let mx = plot.x + (bins.len() / 2) as f32 * pitch + (pitch - lw) / 2.0;
            pen.text(ctx, mx.round(), y, &label, theme.muted, SMALL);
        }
    }
    *out.bins = bins;
    y + m.small_h
}

/// Día de la semana por hora: el tiempo de agente de cada casilla.
#[allow(clippy::too_many_arguments)]
fn heatmap(ctx: &mut Ctx, m: &Metrics, pal: &Pal, pen: &Pen, out: &mut Out, s: &Summary, x: f32, w: f32, y: f32) -> f32 {
    let theme = ctx.theme;
    let max = s.heat.iter().flatten().copied().max().unwrap_or(0);
    let note = match busiest_cell(s) {
        Some((d, h)) => tf(S::StatsBusiest, &[&format!("{} {h} h", weekday(d, false))]),
        None => String::new(),
    };
    let mut y = heading(ctx, m, pen, x, w, y, t(S::StatsWhen), &note);
    let label_w = (m.cw * 2.4).round();
    let g = (2.0 * m.s).round().max(1.0);
    let cell_w = ((w - label_w) / 24.0).floor();
    let cell_h = (cell_w - g).min((m.u * 0.82).round()).max(2.0);
    let letters: Vec<char> = t(S::StatsDayLetters).chars().collect();
    for (d, row) in s.heat.iter().enumerate() {
        let ry = y + d as f32 * (cell_h + g);
        let l = letters.get(d).copied().unwrap_or(' ').to_string();
        pen.text(ctx, x, (ry + (cell_h - m.small_h) / 2.0).round(), &l, theme.muted, SMALL);
        for (h, &v) in row.iter().enumerate() {
            let cx = x + label_w + h as f32 * cell_w;
            let r = Rect::new(cx, ry, cell_w - g, cell_h);
            let c = if v == 0 || max == 0 { pal.track } else { heat_color(pal, theme, v as f32 / max as f32) };
            pen.rounded(ctx, r, (2.0 * m.s).round(), c);
            if out.hover == Some(Hit::Heat(d, h)) {
                pen.rect(ctx, Rect::new(r.x, r.y + r.h + m.line, r.w, m.line), theme.fg);
            }
            out.hit(pen, Rect::new(cx, ry, cell_w, cell_h + g), Hit::Heat(d, h));
        }
    }
    y += 7.0 * (cell_h + g) + (m.u * 0.2).round();
    let mut hours_end = 0.0;
    for h in [0, 6, 12, 18] {
        let hx = x + label_w + h as f32 * cell_w;
        hours_end = pen.text(ctx, hx.round(), y, &h.to_string(), theme.muted, SMALL);
    }
    // Leyenda, de menos a más: junto a las horas si cabe y, si no, debajo.
    let sq = (m.small_h * 0.62).round();
    let (less, more) = (t(S::StatsLess), t(S::StatsMore));
    let right = x + label_w + 24.0 * cell_w - g;
    let gap = (m.cw * 0.6).round();
    let legend_w = ctx.text_width_in(less, SMALL) + ctx.text_width_in(more, SMALL) + 2.0 * gap + 4.0 * (sq + g);
    let mut ly = y;
    if right - legend_w < hours_end + m.cw * 1.5 {
        ly += (m.small_h * 1.3).round();
    }
    let mut lx = pen.text(ctx, (right - legend_w).round(), ly, less, theme.muted, SMALL) + gap;
    for k in 0..4 {
        let c = heat_color(pal, theme, (k as f32 + 1.0) / 4.0);
        pen.rounded(ctx, Rect::new(lx, (ly + (m.small_h - sq) / 2.0).round(), sq, sq), m.s, c);
        lx += sq + g;
    }
    pen.text(ctx, lx - g + gap, ly, more, theme.muted, SMALL);
    ly + m.small_h
}

/// De apenas nada (`k` cerca de 0) al color del texto (1).
fn heat_color(pal: &Pal, theme: &Theme, k: f32) -> Color {
    pal.bg.mix(theme.fg, 0.12 + 0.8 * k.clamp(0.0, 1.0))
}

fn busiest_cell(s: &Summary) -> Option<(usize, usize)> {
    let mut best = (0, 0, 0);
    for (d, row) in s.heat.iter().enumerate() {
        for (h, &v) in row.iter().enumerate() {
            if v > best.2 {
                best = (d, h, v);
            }
        }
    }
    (best.2 > 0).then_some((best.0, best.1))
}

/// Columnas de números alineadas a la derecha: `(ancho, cabecera)` de derecha a izquierda.
fn columns(right: f32, widths: &[f32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(widths.len());
    let mut r = right;
    for w in widths {
        out.push(r);
        r -= w;
    }
    out
}

const MODEL_ROWS: usize = 6;

fn models(ctx: &mut Ctx, m: &Metrics, pen: &Pen, s: &Summary, x: f32, w: f32, y: f32) -> f32 {
    let theme = ctx.theme;
    let note = if s.models.len() > 1 { tf(S::StatsModelsN, &[&s.models.len()]) } else { String::new() };
    let mut y = heading(ctx, m, pen, x, w, y, t(S::StatsModels), &note);
    let num = (m.cw * 7.5).round();
    let rights = columns(x + w, &[num, num, num]);
    let heads = [S::StatsColTasks, S::StatsOutputShort, S::StatsInputShort];
    for (r, h) in rights.iter().zip(heads) {
        pen.text_right(ctx, *r, y, t(h), theme.muted, SMALL);
    }
    y += m.small_h + (m.u * 0.3).round();
    let row_h = (m.u * 1.45).round();
    let name_w = (w * 0.3).clamp(m.cw * 10.0, m.cw * 20.0).round();
    let bar_x = x + m.u * 0.9 + name_w;
    let bar_w = (rights[2] - num - m.cw - bar_x).max(m.cw * 4.0);
    let max = s.models.first().map_or(1, |r| r.tokens.total()).max(1);
    let mut rows: Vec<(Option<Family>, String, Tokens, u32)> =
        s.models.iter().take(MODEL_ROWS).map(|r| (Some(r.family), r.name.clone(), r.tokens, r.tasks)).collect();
    if s.models.len() > MODEL_ROWS {
        let mut rest = Tokens::default();
        let mut tasks = 0;
        for r in &s.models[MODEL_ROWS..] {
            rest.input += r.tokens.input;
            rest.cached += r.tokens.cached;
            rest.output += r.tokens.output;
            tasks += r.tasks;
        }
        rows.push((None, tf(S::StatsMoreRows, &[&(s.models.len() - MODEL_ROWS)]), rest, tasks));
    }
    for (fam, name, tok, tasks) in rows {
        let mid = y + row_h / 2.0;
        let ty = (mid - m.ui_h / 2.0).round();
        let c = fam.map_or(theme.muted, |f| family_color(f, theme));
        if fam.is_some() {
            let d = (m.u * 0.42).round();
            pen.rounded(ctx, Rect::new(x, (mid - d / 2.0).round(), d, d), d / 2.0, c);
        }
        let name = ctx.fit(&name, name_w - m.cw, UI);
        pen.text(ctx, x + m.u * 0.9, ty, &name, if fam.is_some() { theme.fg } else { theme.muted }, UI);
        let bh = (m.u * 0.42).round();
        let bw = (bar_w * tok.total() as f32 / max as f32).max(m.line * 2.0).round();
        pen.rounded(ctx, Rect::new(bar_x, (mid - bh / 2.0).round(), bw, bh), (bh / 2.0).min(bw / 2.0), c.alpha(0.85));
        pen.text_right(ctx, rights[2], ty, &tokens_cell(tok.input_total()), theme.fg, UI);
        pen.text_right(ctx, rights[1], ty, &tokens_cell(tok.output), theme.fg, UI);
        pen.text_right(ctx, rights[0], ty, &int(u64::from(tasks)), theme.muted, UI);
        y += row_h;
    }
    y
}

#[allow(clippy::too_many_arguments)]
fn agents(
    ctx: &mut Ctx,
    m: &Metrics,
    pal: &Pal,
    pen: &Pen,
    out: &mut Out,
    s: &Summary,
    only: Option<Agent>,
    x: f32,
    w: f32,
    y: f32,
) -> f32 {
    let theme = ctx.theme;
    let note = if s.agents.len() > 1 && only.is_none() { t(S::StatsFilterHint) } else { "" };
    let mut y = heading(ctx, m, pen, x, w, y, t(S::StatsAgents), note);
    let num = (m.cw * 7.5).round();
    let rights = columns(x + w, &[num, num, num]);
    let heads = [S::StatsColTime, S::StatsOutputShort, S::StatsInputShort];
    for (r, h) in rights.iter().zip(heads) {
        pen.text_right(ctx, *r, y, t(h), theme.muted, SMALL);
    }
    y += m.small_h + (m.u * 0.3).round();
    let row_h = (m.u * 1.45).round();
    let logo = (m.u * 0.9).round();
    let name_w = (w * 0.3).clamp(m.cw * 10.0, m.cw * 20.0).round();
    let bar_x = x + logo + m.cw + name_w;
    let bar_w = (rights[2] - num - m.cw - bar_x).max(m.cw * 4.0);
    let max = s.agents.first().map_or(1, |r| r.tokens.total()).max(1);
    for r in &s.agents {
        let row = Rect::new(x - m.cw * 0.6, y, w + m.cw * 1.2, row_h);
        let picked = only == Some(r.agent);
        let dim = only.is_some() && !picked;
        if picked || out.hover == Some(Hit::Agent(r.agent)) {
            pen.rounded(ctx, row, (m.u * 0.35).round(), if picked { pal.sunken } else { pal.lit });
        }
        out.hit(pen, row, Hit::Agent(r.agent));
        let mid = y + row_h / 2.0;
        let ty = (mid - m.ui_h / 2.0).round();
        pen.logo(ctx, r.agent, x, (mid - logo / 2.0).round(), logo);
        let ink = if dim { theme.muted } else { theme.fg };
        let name = ctx.fit(&agent_name(r.agent), name_w - m.cw, UI);
        pen.text(ctx, x + logo + m.cw, ty, &name, ink, UI);
        let bh = (m.u * 0.42).round();
        let bw = (bar_w * r.tokens.total() as f32 / max as f32).max(m.line * 2.0).round();
        let bc = if picked { theme.accent } else { pal.input.alpha(if dim { 0.4 } else { 1.0 }) };
        pen.rounded(ctx, Rect::new(bar_x, (mid - bh / 2.0).round(), bw, bh), (bh / 2.0).min(bw / 2.0), bc);
        pen.text_right(ctx, rights[2], ty, &tokens_cell(r.tokens.input_total()), ink, UI);
        pen.text_right(ctx, rights[1], ty, &tokens_cell(r.tokens.output), ink, UI);
        pen.text_right(ctx, rights[0], ty, &duration(r.secs), theme.muted, UI);
        y += row_h;
    }
    y
}

const TASK_ROWS: usize = 8;

#[allow(clippy::too_many_arguments)]
fn top_tasks(ctx: &mut Ctx, m: &Metrics, pal: &Pal, pen: &Pen, out: &mut Out, s: &Summary, x: f32, w: f32, y: f32) -> f32 {
    let theme = ctx.theme;
    let mut y = heading(ctx, m, pen, x, w, y, t(S::StatsTopTasks), "");
    let wide = w >= m.cw * 100.0;
    let num = (m.cw * 7.5).round();
    let date_w = (m.cw * 9.0).round();
    let model_w = (m.cw * 14.0).round();
    let proj_w = (m.cw * 16.0).round();
    let mut widths = vec![];
    if wide {
        widths.push(date_w);
    }
    widths.extend([num, num, num]);
    let rights = columns(x + w, &widths);
    let k = usize::from(wide);
    let (r_time, r_out, r_in) = (rights[k], rights[k + 1], rights[k + 2]);
    let mut heads: Vec<(f32, S)> = vec![(r_time, S::StatsColTime), (r_out, S::StatsOutputShort), (r_in, S::StatsInputShort)];
    if wide {
        heads.push((rights[0], S::StatsColWhen));
    }
    let left_of_nums = r_in - num;
    let model_x = left_of_nums - model_w;
    let proj_x = if wide { model_x - proj_w } else { left_of_nums - proj_w };
    if wide {
        pen.text(ctx, model_x, y, t(S::StatsColModel), theme.muted, SMALL);
    }
    for (r, h) in heads {
        pen.text_right(ctx, r, y, t(h), theme.muted, SMALL);
    }
    y += m.small_h + (m.u * 0.3).round();
    let row_h = (m.u * 1.5).round();
    let logo = (m.u * 0.9).round();
    let title_x = x + logo + m.cw;
    let title_w = (proj_x - title_x - m.cw * 1.5).max(m.cw * 6.0);
    for (i, r) in s.top.iter().take(TASK_ROWS).enumerate() {
        let row = Rect::new(x - m.cw * 0.6, y, w + m.cw * 1.2, row_h);
        if out.hover == Some(Hit::Task(i)) {
            pen.rounded(ctx, row, (m.u * 0.35).round(), pal.lit);
        }
        out.hit(pen, row, Hit::Task(i));
        let mid = y + row_h / 2.0;
        let ty = (mid - m.ui_h / 2.0).round();
        pen.logo(ctx, r.agent, x, (mid - logo / 2.0).round(), logo);
        let title = if r.title.is_empty() { t(S::StatsUntitled) } else { r.title.as_str() };
        let title = ctx.fit(title, title_w, UI);
        pen.text(ctx, title_x, ty, &title, if r.title.is_empty() { theme.muted } else { theme.fg }, UI);
        let proj = ctx.fit(&r.project, proj_w - m.cw, UI);
        pen.text(ctx, proj_x, ty, &proj, theme.muted, UI);
        if wide {
            let model = ctx.fit(&r.model, model_w - m.cw, UI);
            pen.text(ctx, model_x, ty, &model, theme.muted, UI);
            pen.text_right(ctx, rights[0], ty, &date(r.start), theme.muted, UI);
        }
        pen.text_right(ctx, r_in, ty, &compact(r.tokens.input_total()), theme.fg, UI);
        pen.text_right(ctx, r_out, ty, &compact(r.tokens.output), theme.fg, UI);
        pen.text_right(ctx, r_time, ty, &duration(r.secs), theme.muted, UI);
        y += row_h;
    }
    y
}

#[allow(clippy::too_many_arguments)]
fn projects(ctx: &mut Ctx, m: &Metrics, pal: &Pal, pen: &Pen, s: &Summary, x: f32, w: f32, y: f32) -> f32 {
    let theme = ctx.theme;
    let note = if s.projects.len() > 1 { tf(S::StatsProjectsN, &[&s.projects.len()]) } else { String::new() };
    let mut y = heading(ctx, m, pen, x, w, y, t(S::StatsProjects), &note);
    let row_h = (m.u * 1.35).round();
    let num = (m.cw * 7.0).round();
    let name_w = (w * 0.45).round();
    let bar_x = x + name_w;
    let bar_w = (w - name_w - num - m.cw).max(m.cw * 2.0);
    let max = s.projects.first().map_or(1, |p| p.tokens.total()).max(1);
    for p in s.projects.iter().take(6) {
        let mid = y + row_h / 2.0;
        let ty = (mid - m.ui_h / 2.0).round();
        let name = ctx.fit(&p.name, name_w - m.cw, UI);
        pen.text(ctx, x, ty, &name, theme.fg, UI);
        let bh = (m.u * 0.32).round();
        let bw = (bar_w * p.tokens.total() as f32 / max as f32).max(m.line * 2.0).round();
        pen.rounded(ctx, Rect::new(bar_x, (mid - bh / 2.0).round(), bw, bh), (bh / 2.0).min(bw / 2.0), pal.input.alpha(0.7));
        pen.text_right(ctx, x + w, ty, &compact(p.tokens.total()), theme.muted, UI);
        y += row_h;
    }
    y
}

/// «mcp__playwright__browser_click» → «playwright · browser_click».
fn tool_label(name: &str) -> String {
    match name.strip_prefix("mcp__") {
        Some(rest) => match rest.split_once("__") {
            Some((server, tool)) => format!("{server} · {tool}"),
            None => rest.to_string(),
        },
        None => name.to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn tools(ctx: &mut Ctx, m: &Metrics, pal: &Pal, pen: &Pen, s: &Summary, x: f32, w: f32, y: f32) -> f32 {
    let theme = ctx.theme;
    let note = tf(S::StatsCalls, &[&int(s.tool_calls)]);
    let mut y = heading(ctx, m, pen, x, w, y, t(S::StatsTools), &note);
    let row_h = (m.u * 1.35).round();
    let num = (m.cw * 7.0).round();
    let max = s.tools.first().map_or(1, |t| t.1).max(1);
    for (name, n) in s.tools.iter().take(6) {
        let mid = y + row_h / 2.0;
        let ty = (mid - m.ui_h / 2.0).round();
        // La barra va detrás del nombre, muy suave.
        let bw = ((w - num) * *n as f32 / max as f32).max(m.line).round();
        pen.rounded(ctx, Rect::new(x - m.cw * 0.5, y + m.line, bw + m.cw * 0.5, row_h - 2.0 * m.line), (m.u * 0.25).round(), pal.track);
        let label = ctx.fit(&tool_label(name), w - num - m.cw, UI);
        pen.text(ctx, x, ty, &label, theme.fg, UI);
        pen.text_right(ctx, x + w, ty, &int(*n), theme.muted, UI);
        y += row_h;
    }
    if s.tool_errors > 0 {
        y += (m.u * 0.3).round();
        pen.text(ctx, x, y, &tf(S::StatsToolsFailed, &[&int(s.tool_errors)]), theme.muted, SMALL);
        y += m.small_h;
    }
    y
}

fn context(ctx: &mut Ctx, m: &Metrics, pen: &Pen, s: &Summary, x: f32, w: f32, y: f32) -> f32 {
    let theme = ctx.theme;
    let mut y = heading(ctx, m, pen, x, w, y, t(S::StatsContext), "");
    let mut facts: Vec<(String, &str)> = Vec::new();
    // Solo lo que dice algo: más de un agente a la vez, compactaciones que hubo…
    let parallel = if s.wall > 0 { s.secs as f64 / s.wall as f64 } else { 0.0 };
    if parallel >= 1.05 {
        facts.push((format!("{}×", dec1(parallel)), t(S::StatsParallel)));
    }
    if s.median_task > 0 {
        facts.push((compact(s.median_task), t(S::StatsMedian)));
    }
    if s.compactions > 0 {
        facts.push((int(s.compactions), t(S::StatsCompactions)));
    }
    if s.subagents > 0 {
        facts.push((int(s.subagents), t(S::StatsSubagents)));
    }
    if s.added + s.removed > 0 {
        facts.push((format!("+{} · −{}", int(s.added), int(s.removed)), t(S::StatsLines)));
    }
    if s.cost >= 0.01 {
        facts.push((money(s.cost), t(S::StatsCost)));
    }
    let row_h = (m.u * 1.35).round();
    for (value, label) in facts {
        let ty = (y + (row_h - m.ui_h) / 2.0).round();
        let vx = pen.text(ctx, x, ty, &value, theme.fg, BOLD);
        let label = ctx.fit(label, (x + w - vx - m.cw).max(0.0), UI);
        pen.text(ctx, vx + m.cw, ty, &label, theme.muted, UI);
        y += row_h;
    }
    y
}

fn how_counted(ctx: &mut Ctx, m: &Metrics, _pal: &Pal, pen: &Pen, sources: &str, y: f32) -> f32 {
    let theme = ctx.theme;
    let mut y = heading(ctx, m, pen, m.x0, m.w, y, t(S::StatsHow), "");
    let text = tf(S::StatsHowText, &[&sources]);
    let width = m.w.min(m.cw * 120.0);
    for line in wrap(ctx, &text, width, SMALL) {
        pen.text(ctx, m.x0, y, &line, theme.muted, SMALL);
        y += (m.small_h * 1.25).round();
    }
    y
}

/// «Claude Code, Codex y Grok CLI»: los agentes de los que hay registros.
fn sources_text(tasks: &[super::Task]) -> String {
    let mut seen: Vec<Agent> = Vec::new();
    for t in tasks {
        if !seen.contains(&t.agent) {
            seen.push(t.agent);
        }
    }
    let names: Vec<String> = seen.into_iter().map(agent_name).collect();
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{}{}{last}", rest.join(", "), t(S::StatsAnd)),
    }
}

/// Parte `text` en líneas que no pasan de `width`.
fn wrap(ctx: &Ctx, text: &str, width: f32, style: u8) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let next = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
        if !cur.is_empty() && ctx.text_width_in(&next, style) > width {
            lines.push(std::mem::take(&mut cur));
            cur = word.to_string();
        } else {
            cur = next;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

// ───────────────────────── Detalle al señalar ─────────────────────────

fn tooltip(hit: Hit, s: &Summary, bins: &[Bin]) -> Option<Vec<(String, bool)>> {
    Some(match hit {
        Hit::Bin(i) => {
            let b = bins.get(i)?;
            let title = if b.days > 1 {
                format!("{} – {}", date(b.start), date(b.start + (b.days as u64 - 1) * 86_400 + 3600))
            } else {
                long_date(b.start)
            };
            let mut lines = vec![(title, true)];
            if b.tokens.total() > 0 {
                lines.push((
                    format!(
                        "{} {} · {}",
                        compact(b.tokens.input_total()),
                        t(S::StatsInputShort),
                        tf(S::StatsCacheShare, &[&percent(b.tokens.cache_share())])
                    ),
                    false,
                ));
                lines.push((format!("{} {}", compact(b.tokens.output), t(S::StatsOutputShort)), false));
            }
            if b.secs > 0 || b.tasks > 0 {
                lines.push((
                    format!("{} · {}", tf(S::StatsOfAgent, &[&duration(b.secs)]), tf(S::StatsTasksN, &[&b.tasks])),
                    false,
                ));
            }
            lines
        },
        Hit::Heat(d, h) => {
            let v = s.heat.get(d)?.get(h).copied()?;
            vec![
                (tf(S::StatsHourRange, &[&weekday(d, true), &h, &(h + 1)]), true),
                (tf(S::StatsOfAgent, &[&duration(v)]), false),
            ]
        },
        Hit::Task(i) => {
            let r = s.top.get(i)?;
            let title = if r.title.is_empty() { t(S::StatsUntitled).to_string() } else { r.title.clone() };
            let mut lines = vec![(title, true)];
            let mut meta = vec![agent_name(r.agent), r.project.clone()];
            if !r.model.is_empty() {
                meta.push(r.model.clone());
            }
            lines.push((meta.join(" · "), false));
            lines.push((
                format!(
                    "{} {} · {} · {} {}",
                    compact(r.tokens.input_total()),
                    t(S::StatsInputShort),
                    tf(S::StatsCacheShare, &[&percent(r.tokens.cache_share())]),
                    compact(r.tokens.output),
                    t(S::StatsOutputShort)
                ),
                false,
            ));
            lines.push((
                format!("{} · {} · {}", tf(S::StatsOfAgent, &[&duration(r.secs)]), tf(S::StatsTurns, &[&r.turns]), long_date(r.start)),
                false,
            ));
            lines
        },
        _ => return None,
    })
}

/// `at`: la x del ratón y el alto de lo señalado (de arriba abajo).
fn draw_tooltip(ctx: &mut Ctx, m: &Metrics, pal: &Pal, area: Rect, at: (f32, f32, f32), lines: &[(String, bool)]) {
    let theme = ctx.theme;
    let pad = (m.u * 0.6).round();
    let max_w = (m.cw * 70.0).min(area.w - 4.0 * pad);
    let lines: Vec<(String, u8, Color)> = lines
        .iter()
        .map(|(l, strong)| {
            let style = if *strong { BOLD } else { SMALL };
            (ctx.fit(l, max_w, style), style, if *strong { theme.fg } else { theme.muted })
        })
        .collect();
    let w = lines.iter().map(|(l, st, _)| ctx.text_width_in(l, *st)).fold(0.0, f32::max) + 2.0 * pad;
    let h: f32 = lines.iter().map(|(_, st, _)| ctx.fonts.cell(*st).h * 1.15).sum::<f32>() + 2.0 * pad;
    let off = (m.u * 0.4).round();
    let x = (at.0 - w / 2.0).min(area.x + area.w - pad - w);
    let mut y = at.2 + off;
    if y + h > area.y + area.h - pad {
        y = at.1 - off - h;
    }
    let r = Rect::new(x.max(area.x + pad).round(), y.max(area.y + pad).round(), w.round(), h.round());
    let radius = (m.u * 0.45).round();
    ctx.rounded(L_TOP, Rect::new(r.x, r.y + 2.0 * m.s, r.w, r.h), radius, Color([0.0, 0.0, 0.0, 0.2]));
    ctx.rounded(L_TOP, r, radius, pal.bg.mix(theme.fg, 0.2));
    let inner = Rect::new(r.x + m.line, r.y + m.line, r.w - 2.0 * m.line, r.h - 2.0 * m.line);
    ctx.rounded(L_TOP, inner, radius - m.line, pal.bg.mix(theme.fg, if theme.dark { 0.07 } else { 0.0 }));
    let mut ty = r.y + pad;
    for (l, st, c) in lines {
        ctx.text(L_TOP, r.x + pad, ty, &l, c, st);
        ty += (ctx.fonts.cell(st).h * 1.15).round();
    }
}

// ───────────────────────── Números y fechas ─────────────────────────

fn period_label(p: Period) -> &'static str {
    t(match p {
        Period::Week => S::StatsWeek,
        Period::Month => S::StatsMonth,
        Period::Quarter => S::StatsQuarter,
        Period::All => S::StatsAll,
    })
}

/// Con separador de miles: «12.345» o «12,345».
fn int(n: u64) -> String {
    let digits = n.to_string();
    let sep = t(S::StatsThousands);
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push_str(sep);
        }
        out.push(c);
    }
    out
}

/// Un decimal, sin «,0».
fn dec1(v: f64) -> String {
    let s = format!("{v:.1}");
    let s = s.strip_suffix(".0").unwrap_or(&s);
    s.replace('.', t(S::StatsDecimal))
}

/// «11,6 mil M», «59,7 M», «1,2 k» (o «11.6B», «59.7M», «1.2K»).
fn compact(n: u64) -> String {
    let (v, unit) = match n {
        1_000_000_000.. => (n as f64 / 1e9, S::StatsGiga),
        1_000_000.. => (n as f64 / 1e6, S::StatsMega),
        10_000.. => (n as f64 / 1e3, S::StatsK),
        _ => return int(n),
    };
    let num = if v < 100.0 { dec1(v) } else { int(v.round() as u64) };
    format!("{num}{}", t(unit))
}

/// En las tablas, sin tokens es «—» (un agente que no los apunta, una sesión que falló).
fn tokens_cell(n: u64) -> String {
    if n == 0 {
        "—".into()
    } else {
        compact(n)
    }
}

fn percent(share: f64) -> String {
    let p = share * 100.0;
    if p > 99.0 && p < 100.0 {
        dec1((p * 10.0).floor() / 10.0)
    } else {
        format!("{}", p.round() as u64)
    }
}

fn money(usd: f64) -> String {
    let n = int(usd.round() as u64);
    if t(S::StatsDecimal) == "," {
        format!("≈ {n} $")
    } else {
        format!("≈ ${n}")
    }
}

/// «45 s», «12 min», «2,5 h», «330 h».
fn duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        3600..36_000 => format!("{} h", dec1(secs as f64 / 3600.0)),
        _ => format!("{} h", int(secs / 3600)),
    }
}

fn weekday(d: usize, long: bool) -> String {
    let names = t(if long { S::StatsWeekdaysLong } else { S::StatsWeekdays });
    names.split(' ').nth(d).unwrap_or("").to_string()
}

/// «19 nov» o «Nov 19».
fn date(t_: u64) -> String {
    let Some(d) = Local.timestamp_opt(t_ as i64, 0).single() else { return String::new() };
    let month = t(S::StatsMonths).split(' ').nth(d.month0() as usize).unwrap_or("");
    if t(S::StatsMonthFirst) == "1" {
        format!("{month} {}", d.day())
    } else {
        format!("{} {month}", d.day())
    }
}

/// «jue 19» o «Thu 19».
fn short_date(t_: u64) -> String {
    let Some(d) = Local.timestamp_opt(t_ as i64, 0).single() else { return String::new() };
    format!("{} {}", weekday(d.weekday().num_days_from_monday() as usize, false), d.day())
}

/// «jue 19 nov» o «Thu Nov 19».
fn long_date(t_: u64) -> String {
    let Some(d) = Local.timestamp_opt(t_ as i64, 0).single() else { return String::new() };
    format!("{} {}", weekday(d.weekday().num_days_from_monday() as usize, false), date(t_))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_short() {
        // Las pruebas van siempre en inglés.
        assert_eq!(int(1234567), "1,234,567");
        assert_eq!(compact(999), "999");
        assert_eq!(compact(12_345), "12.3K");
        assert_eq!(compact(59_727_485), "59.7M");
        assert_eq!(compact(412_000_000), "412M");
        assert_eq!(compact(11_392_398_652), "11.4B");
        assert_eq!(duration(45), "45 s");
        assert_eq!(duration(90 * 60), "1.5 h");
        assert_eq!(duration(330 * 3600), "330 h");
        assert_eq!(percent(0.984), "98");
        assert_eq!(percent(0.9967), "99.6");
        assert_eq!(tool_label("mcp__playwright__browser_click"), "playwright · browser_click");
    }
}
