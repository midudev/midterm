//! Visor flotante (Picture-in-Picture) para `agent-browser`: sale compacto en una esquina sin
//! partir la ventana, tiene una barra superior compacta para moverlo, ampliarlo, abrirlo fuera o
//! cerrarlo, se puede redimensionar desde cualquier borde o esquina, y se cierra solo en cuanto
//! deja de tener sesiones activas o el servidor termina.

use std::time::{Duration, Instant};

use winit::window::CursorIcon;

use crate::config::Color;
use crate::draw::Ctx;
use crate::font;
use crate::i18n::{t, tf, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::renderer::L_TOP;
use crate::web::WebView;
use crate::webpane::{short_url, Info};

/// Tamaño mínimo del PiP en puntos lógicos.
const MIN_W: f32 = 220.0;
const MIN_H: f32 = 150.0;
/// Margen mínimo desde los bordes del área de contenido, en puntos.
const EDGE_PAD: f32 = 8.0;
/// Margen inicial desde la esquina inferior derecha, en puntos.
const DEFAULT_MARGIN: f32 = 16.0;
/// Halo exterior e interior de agarre para redimensionar, en puntos.
const RESIZE_OUTER: f32 = 7.0;
const RESIZE_INNER: f32 = 4.0;
/// Zona de esquina a lo largo de cada borde para agarre diagonal, en puntos.
const CORNER_SIZE: f32 = 16.0;
/// Marco interior entre el borde y el `WKWebView` (deja sitio libre de WebKit para agarrar bordes).
const FRAME_PAD_X: f32 = 3.0;
const FRAME_PAD_BOTTOM: f32 = 4.0;

/// Lo que la App tiene que hacer tras un evento del PiP.
#[derive(Debug, PartialEq)]
pub enum Intent {
    None,
    Redraw,
    Close,
    Reload,
    Stop,
    ToggleExpand,
    External(String),
    FocusPage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Reload,
    ToggleExpand,
    External,
    Close,
    Retry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResizeEdge {
    N,
    S,
    E,
    W,
    NW,
    NE,
    SW,
    SE,
}

impl ResizeEdge {
    fn cursor(self) -> CursorIcon {
        match self {
            ResizeEdge::N | ResizeEdge::S => CursorIcon::NsResize,
            ResizeEdge::E | ResizeEdge::W => CursorIcon::EwResize,
            ResizeEdge::NW | ResizeEdge::SE => CursorIcon::NwseResize,
            ResizeEdge::NE | ResizeEdge::SW => CursorIcon::NeswResize,
        }
    }

    fn has_w(self) -> bool {
        matches!(self, ResizeEdge::W | ResizeEdge::NW | ResizeEdge::SW)
    }

    fn has_e(self) -> bool {
        matches!(self, ResizeEdge::E | ResizeEdge::NE | ResizeEdge::SE)
    }

    fn has_n(self) -> bool {
        matches!(self, ResizeEdge::N | ResizeEdge::NW | ResizeEdge::NE)
    }

    fn has_s(self) -> bool {
        matches!(self, ResizeEdge::S | ResizeEdge::SW | ResizeEdge::SE)
    }
}

#[derive(Clone, Copy, Debug)]
struct ResizeDrag {
    edge: ResizeEdge,
    start_mouse: (f32, f32),
    start_rect: Rect,
}

#[derive(Clone, Copy, Debug)]
enum Interaction {
    /// Arrastrando la barra superior para mover el PiP.
    Move {
        /// Posición del ratón relativa a la esquina superior izquierda del PiP al empezar.
        grab: (f32, f32),
        /// Posición inicial del ratón (píxeles), para detectar umbral al desprender de ampliado.
        start: (f32, f32),
        /// Ya está en modo libre (inmediato en compacto; tras umbral si empezó ampliado).
        detached: bool,
    },
    /// Redimensionando desde un borde o esquina.
    Resize(ResizeDrag),
}

pub struct WebPip {
    /// Panel terminal que lanzó `agent-browser`.
    pub owner: usize,
    /// Proceso del servidor `agent-browser`.
    pub pid: u32,
    /// Puerto TCP en el que escucha.
    pub port: u16,
    /// Dirección del panel (`http://localhost:PORT`).
    pub url: String,
    /// La vista de WebKit. Se crea la primera vez que el PiP se dibuja.
    pub view: Option<WebView>,
    pub failed: bool,
    /// Ampliado (grande y centrado con fondo atenuado) o compacto (flotante, movible y redimensionable).
    pub expanded: bool,
    /// El foco del teclado está dentro de la página del PiP.
    pub focused: bool,
    /// Desde cuándo no tiene sesiones activas (para cerrarlo solo tras un margen).
    pub idle_since: Option<Instant>,
    /// El servidor de `agent-browser` ya dejó de escuchar mientras estaba ampliado: se cerrará al
    /// desexpandirlo.
    pub server_gone: bool,
    /// Posición personalizada: distancia desde la esquina inferior derecha de `area`, en puntos.
    offset: Option<(f32, f32)>,
    /// Tamaño personalizado al redimensionar, en puntos `(ancho, alto)`.
    size: Option<(f32, f32)>,
    /// Interacción de ratón en curso (mover o redimensionar).
    interaction: Option<Interaction>,
    /// Último clic en la barra superior, para ampliar/reducir con doble clic.
    last_bar_click: Option<Instant>,
    /// Último rectángulo total dibujado (píxeles).
    pub rect: Rect,
    /// Área de la barra superior (píxeles).
    bar: Rect,
    /// Área donde va la página (`WKWebView`), en píxeles.
    pub body: Rect,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    hover_bar: bool,
    hover_edge: Option<ResizeEdge>,
}

impl WebPip {
    pub fn new(owner: usize, pid: u32, port: u16, url: String) -> WebPip {
        WebPip {
            owner,
            pid,
            port,
            url,
            view: None,
            failed: false,
            expanded: false,
            focused: false,
            idle_since: None,
            server_gone: false,
            offset: None,
            size: None,
            interaction: None,
            last_bar_click: None,
            rect: Rect::default(),
            bar: Rect::default(),
            body: Rect::default(),
            hits: Vec::new(),
            hover: None,
            hover_bar: false,
            hover_edge: None,
        }
    }

    pub fn info(&self) -> Info {
        let Some(v) = &self.view else {
            return Info { url: Some(self.url.clone()), ..Default::default() };
        };
        Info {
            title: v.title(),
            url: v.url().or_else(|| Some(self.url.clone())),
            loading: v.loading(),
            progress: v.progress(),
            back: v.can_back(),
            forward: v.can_forward(),
            error: v.error(),
        }
    }

    /// Hay un movimiento o redimensionado en curso con el ratón.
    pub fn interacting(&self) -> bool {
        self.interaction.is_some()
    }

    pub fn release(&mut self) -> bool {
        self.interaction.take().is_some()
    }

    pub fn leave(&mut self) -> bool {
        let a = self.hover.take().is_some();
        let b = std::mem::take(&mut self.hover_bar);
        let c = self.hover_edge.take().is_some();
        a || b || c
    }

    pub fn toggle_expand(&mut self) {
        self.expanded = !self.expanded;
        self.interaction = None;
    }

    /// El punto `(x, y)` cae sobre el PiP, su halo de redimensionado o su fondo atenuado.
    pub fn contains_hit(&self, x: f32, y: f32, scale: f32) -> bool {
        self.interacting() || self.expanded || self.rect.contains(x, y) || self.resize_edge_at(x, y, scale).is_some()
    }

    /// El ratón está sobre un borde o esquina redimensionable (fuera del `WKWebView`).
    pub fn on_resize_edge(&self) -> bool {
        self.hover_edge.is_some() || matches!(self.interaction, Some(Interaction::Resize(_)))
    }

    /// Calcula la posición y el tamaño del PiP dentro de `area` (contenido de la ventana sin barra
    /// de pestañas ni barra lateral).
    pub fn frame(&self, area: Rect, scale: f32) -> Rect {
        if area.w <= 0.0 || area.h <= 0.0 {
            return Rect::default();
        }
        if self.expanded {
            let margin = (20.0 * scale).round();
            let max_w = (area.w - 2.0 * margin).max(160.0 * scale).min(area.w);
            let max_h = (area.h - 2.0 * margin).max(120.0 * scale).min(area.h);
            let w = (area.w * 0.84).min(max_w).round();
            let h = (area.h * 0.84).min(max_h).round();
            let x = (area.x + (area.w - w) / 2.0).round();
            let y = (area.y + (area.h - h) / 2.0).round();
            return Rect::new(x, y, w, h);
        }
        let pad = (EDGE_PAD * scale).round();
        let max_w = (area.w - 2.0 * pad).max(120.0 * scale).min(area.w);
        let max_h = (area.h - 2.0 * pad).max(100.0 * scale).min(area.h);
        let min_w = (MIN_W * scale).min(max_w);
        let min_h = (MIN_H * scale).min(max_h);
        let (w, h) = match self.size {
            Some((sw, sh)) => ((sw * scale).clamp(min_w, max_w).round(), (sh * scale).clamp(min_h, max_h).round()),
            None => {
                let margin = (DEFAULT_MARGIN * scale).round();
                let def_max_w = (area.w - 2.0 * margin).max(min_w).min(max_w);
                let def_max_h = (area.h - 2.0 * margin).max(min_h).min(max_h);
                let w = (area.w * 0.34).clamp(320.0 * scale, 480.0 * scale).min(def_max_w).round();
                let h = (w * 0.68).clamp(220.0 * scale, 340.0 * scale).min(def_max_h).round();
                (w, h)
            },
        };
        let default_margin = (DEFAULT_MARGIN * scale).round();
        let (ox, oy) = match self.offset {
            Some((dx, dy)) => (dx * scale, dy * scale),
            None => (default_margin, default_margin),
        };
        let min_x = area.x + pad;
        let min_y = area.y + pad;
        let max_x = (area.x + area.w - w - pad).max(min_x);
        let max_y = (area.y + area.h - h - pad).max(min_y);
        let x = (area.x + area.w - w - ox).clamp(min_x, max_x).round();
        let y = (area.y + area.h - h - oy).clamp(min_y, max_y).round();
        Rect::new(x, y, w, h)
    }

    // ───────────────────────── Ratón ─────────────────────────

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h)
    }

    fn resize_edge_at(&self, x: f32, y: f32, scale: f32) -> Option<ResizeEdge> {
        let r = self.rect;
        if r.w <= 0.0 || r.h <= 0.0 {
            return None;
        }
        let out = (RESIZE_OUTER * scale).round();
        let outer = Rect::new(r.x - out, r.y - out, r.w + 2.0 * out, r.h + 2.0 * out);
        if !outer.contains(x, y) {
            return None;
        }
        let inn = (RESIZE_INNER * scale).round();
        let near_w = x <= r.x + inn;
        let near_e = x >= r.x + r.w - inn;
        let near_n = y <= r.y + inn;
        let near_s = y >= r.y + r.h - inn;
        if !near_w && !near_e && !near_n && !near_s {
            return None;
        }
        let corner = (CORNER_SIZE * scale).round().min(r.w * 0.25).min(r.h * 0.25);
        let on_w = near_w || x <= r.x + corner;
        let on_e = near_e || x >= r.x + r.w - corner;
        let on_n = near_n || y <= r.y + corner;
        let on_s = near_s || y >= r.y + r.h - corner;
        match (on_n, on_s, on_w, on_e) {
            (true, false, true, false) => Some(ResizeEdge::NW),
            (true, false, false, true) => Some(ResizeEdge::NE),
            (false, true, true, false) => Some(ResizeEdge::SW),
            (false, true, false, true) => Some(ResizeEdge::SE),
            (true, false, false, false) => Some(ResizeEdge::N),
            (false, true, false, false) => Some(ResizeEdge::S),
            (false, false, true, false) => Some(ResizeEdge::W),
            (false, false, false, true) => Some(ResizeEdge::E),
            _ => None,
        }
    }

    fn apply_move(&mut self, x: f32, y: f32, grab: (f32, f32), area: Rect, scale: f32) {
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let pad = (EDGE_PAD * scale).round();
        let w = self.rect.w;
        let h = self.rect.h;
        let min_x = area.x + pad;
        let min_y = area.y + pad;
        let max_x = (area.x + area.w - w - pad).max(min_x);
        let max_y = (area.y + area.h - h - pad).max(min_y);
        let nx = (x - grab.0).clamp(min_x, max_x);
        let ny = (y - grab.1).clamp(min_y, max_y);
        self.offset = Some(((area.x + area.w - w - nx) / scale, (area.y + area.h - h - ny) / scale));
        self.rect = self.frame(area, scale);
    }

    fn apply_resize(&mut self, pos: (f32, f32), drag: ResizeDrag, area: Rect, scale: f32) {
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let dx = pos.0 - drag.start_mouse.0;
        let dy = pos.1 - drag.start_mouse.1;
        let pad = (EDGE_PAD * scale).round();
        let min_x = area.x + pad;
        let min_y = area.y + pad;
        let max_x = (area.x + area.w - pad).max(min_x);
        let max_y = (area.y + area.h - pad).max(min_y);
        let min_w = (MIN_W * scale).round().min(max_x - min_x);
        let min_h = (MIN_H * scale).round().min(max_y - min_y);

        let start_rect = drag.start_rect;
        let mut left = start_rect.x;
        let mut right = start_rect.x + start_rect.w;
        let mut top = start_rect.y;
        let mut bottom = start_rect.y + start_rect.h;

        if drag.edge.has_w() {
            left = (start_rect.x + dx).clamp(min_x, (right - min_w).max(min_x));
        }
        if drag.edge.has_e() {
            right = (start_rect.x + start_rect.w + dx).clamp((left + min_w).min(max_x), max_x);
        }
        if drag.edge.has_n() {
            top = (start_rect.y + dy).clamp(min_y, (bottom - min_h).max(min_y));
        }
        if drag.edge.has_s() {
            bottom = (start_rect.y + start_rect.h + dy).clamp((top + min_h).min(max_y), max_y);
        }

        let new_w = (right - left).max(min_w);
        let new_h = (bottom - top).max(min_h);
        self.size = Some((new_w / scale, new_h / scale));
        self.offset = Some(((area.x + area.w - right) / scale, (area.y + area.h - bottom) / scale));
        self.rect = self.frame(area, scale);
    }

    /// Ratón sobre el PiP (o moviéndolo / redimensionándolo). Devuelve `(repintar, cursor)`.
    pub fn mouse_move(&mut self, x: f32, y: f32, area: Rect, scale: f32) -> (bool, CursorIcon) {
        if let Some(interaction) = self.interaction {
            match interaction {
                Interaction::Move { grab, start, mut detached } => {
                    if !detached {
                        if (x - start.0).hypot(y - start.1) < 5.0 * scale {
                            return (false, CursorIcon::Grabbing);
                        }
                        self.expanded = false;
                        self.size = Some((self.rect.w / scale, self.rect.h / scale));
                        detached = true;
                        self.interaction = Some(Interaction::Move { grab, start, detached });
                    }
                    self.apply_move(x, y, grab, area, scale);
                    return (true, CursorIcon::Grabbing);
                },
                Interaction::Resize(drag) => {
                    self.apply_resize((x, y), drag, area, scale);
                    return (true, drag.edge.cursor());
                },
            }
        }
        let hit = self.hit_at(x, y);
        let edge = if hit.is_none() { self.resize_edge_at(x, y, scale) } else { None };
        let on_bar = hit.is_none() && edge.is_none() && self.bar.contains(x, y);
        let changed = hit != self.hover || edge != self.hover_edge || on_bar != self.hover_bar;
        self.hover = hit;
        self.hover_edge = edge;
        self.hover_bar = on_bar;
        let icon = if hit.is_some() {
            CursorIcon::Pointer
        } else if let Some(edge) = edge {
            edge.cursor()
        } else if on_bar {
            CursorIcon::Grab
        } else {
            CursorIcon::Default
        };
        (changed, icon)
    }

    pub fn press(&mut self, x: f32, y: f32, area: Rect, scale: f32, info: &Info) -> Intent {
        if let Some(hit) = self.hit_at(x, y) {
            return match hit {
                Hit::Reload if info.loading => Intent::Stop,
                Hit::Reload | Hit::Retry => Intent::Reload,
                Hit::ToggleExpand => Intent::ToggleExpand,
                Hit::External => info.url.clone().map_or(Intent::None, Intent::External),
                Hit::Close => Intent::Close,
            };
        }
        if let Some(edge) = self.resize_edge_at(x, y, scale) {
            let start_rect = self.rect;
            if self.expanded {
                self.expanded = false;
                self.size = Some((start_rect.w / scale, start_rect.h / scale));
                self.offset = Some((
                    (area.x + area.w - (start_rect.x + start_rect.w)) / scale,
                    (area.y + area.h - (start_rect.y + start_rect.h)) / scale,
                ));
            }
            self.hover_edge = Some(edge);
            self.interaction = Some(Interaction::Resize(ResizeDrag { edge, start_mouse: (x, y), start_rect }));
            return Intent::Redraw;
        }
        if self.expanded && !self.rect.contains(x, y) {
            return Intent::ToggleExpand;
        }
        if self.bar.contains(x, y) {
            let now = Instant::now();
            let double = self.last_bar_click.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400));
            if double {
                self.last_bar_click = None;
                return Intent::ToggleExpand;
            }
            self.last_bar_click = Some(now);
            let grab = (x - self.rect.x, y - self.rect.y);
            self.interaction = Some(Interaction::Move { grab, start: (x, y), detached: !self.expanded });
            return Intent::Redraw;
        }
        if self.body.contains(x, y) {
            return Intent::FocusPage;
        }
        Intent::None
    }

    // ───────────────────────── Dibujo ─────────────────────────

    pub fn draw(&mut self, ctx: &mut Ctx, area: Rect, info: &Info) {
        self.hits.clear();
        let rect = self.frame(area, ctx.scale);
        self.rect = rect;
        if rect.w <= 0.0 || rect.h <= 0.0 {
            self.bar = Rect::default();
            self.body = Rect::default();
            return;
        }
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let line = s.round().max(1.0);
        let radius = (10.0 * s).round();

        // Fondo atenuado detrás del PiP ampliado para destacar la vista y permitir reducir al pulsar fuera.
        if self.expanded {
            ctx.rect(L_TOP, area, Color([0.0, 0.0, 0.0, 0.38]));
        }

        // Sombra suave alrededor de la tarjeta flotante.
        for (spread, alpha) in [(6.0 * s, 0.14), (2.0 * s, 0.22)] {
            let sp = spread.round();
            let sh = Rect::new(rect.x - sp, rect.y - sp * 0.4 + sp * 0.6, rect.w + 2.0 * sp, rect.h + 2.0 * sp);
            ctx.rounded(L_TOP, sh, radius + sp * 0.5, Color([0.0, 0.0, 0.0, alpha]));
        }

        let active_edge = match self.interaction {
            Some(Interaction::Resize(drag)) => Some(drag.edge),
            _ => self.hover_edge,
        };
        let moving = matches!(self.interaction, Some(Interaction::Move { .. }));
        let border = if self.focused || moving || active_edge.is_some() { theme.accent.alpha(0.75) } else { theme.border };
        let bg = Color([theme.bg.0[0], theme.bg.0[1], theme.bg.0[2], 1.0]);
        let bar_bg = Color([theme.chrome.0[0], theme.chrome.0[1], theme.chrome.0[2], 1.0]);
        ctx.rounded(L_TOP, rect, radius, border);
        let inner = Rect::new(rect.x + line, rect.y + line, (rect.w - 2.0 * line).max(0.0), (rect.h - 2.0 * line).max(0.0));
        ctx.rounded(L_TOP, inner, (radius - line).max(0.0), bg);

        let bar_h = (ch * 1.9).round().min(inner.h);
        let bar = Rect::new(inner.x, inner.y, inner.w, bar_h);
        self.bar = bar;

        let pad_x = (FRAME_PAD_X * s).round();
        let pad_b = (FRAME_PAD_BOTTOM * s).round();
        self.body = Rect::new(
            inner.x + pad_x,
            inner.y + bar_h,
            (inner.w - 2.0 * pad_x).max(0.0),
            (inner.h - bar_h - pad_b).max(0.0),
        );

        // Barra superior compacta del PiP.
        let bar_fill = if moving || self.hover_bar { bar_bg.mix(theme.chrome_hover, 0.45) } else { bar_bg };
        ctx.rounded(L_TOP, bar, (radius - line).max(0.0), bar_fill);
        // Rellena las esquinas inferiores de la barra para que empalme recto con la página.
        if bar.h > radius {
            ctx.rect(L_TOP, Rect::new(bar.x, bar.y + bar.h - radius, bar.w, radius), bar_fill);
        }
        ctx.frame.rect(L_TOP, bar.x, bar.y + bar.h - line, bar.w, line, theme.border);
        if info.loading {
            let p = info.progress.clamp(0.08, 1.0) as f32;
            ctx.frame.rect(L_TOP, bar.x, bar.y + bar.h - 2.0 * line, (bar.w * p).round(), 2.0 * line, theme.accent);
        }

        let bs = (bar.h * 0.72).round();
        let by = (bar.y + (bar.h - bs) / 2.0).round();
        let gap = (2.0 * s).round();

        // Botones a la derecha: siempre cerrar y ampliar/reducir; abrir fuera y recargar si caben.
        let expand_icon = if self.expanded { Icon::Minimize } else { Icon::Maximize };
        let reload_icon = if info.loading { Icon::Close } else { Icon::Reload };
        let mut buttons: Vec<(Hit, Icon, f32, bool)> = vec![
            (Hit::Close, Icon::Close, 0.58, true),
            (Hit::ToggleExpand, expand_icon, 0.50, false),
        ];
        if bar.w >= 185.0 * s {
            buttons.push((Hit::External, Icon::ExternalLink, 0.50, false));
        }
        if bar.w >= 210.0 * s {
            buttons.push((Hit::Reload, reload_icon, if info.loading { 0.54 } else { 0.48 }, false));
        }
        let mut rx = bar.x + bar.w - bs - (6.0 * s).round();
        for (hit, icon, frac, danger) in buttons {
            let r = Rect::new(rx, by, bs, bs);
            draw_button(ctx, r, icon, self.hover == Some(hit), danger, frac);
            self.hits.push((r, hit));
            rx -= bs + gap;
        }

        // Izquierda: tirador discreto (2×3 puntos) para mover + icono del agente + título + puerto.
        let mut lx = bar.x + (7.0 * s).round();
        let grip_color = if moving || self.hover_bar { theme.fg.alpha(0.75) } else { theme.muted.alpha(0.55) };
        lx = draw_grip(ctx, lx, bar, grip_color);

        let icon_px = (bar.h * 0.48).round() as u32;
        if let Some(g) = ctx.renderer.icon(Icon::Bot, icon_px) {
            let iy = (bar.y + (bar.h - icon_px as f32) / 2.0).round();
            ctx.frame.glyph(L_TOP, &g, lx, iy, theme.accent);
            lx += icon_px as f32 + (5.0 * s).round();
        }
        let max_x = (rx + bs - (4.0 * s).round()).max(lx);
        let avail = (max_x - lx).max(0.0);
        if avail > 3.0 * cw {
            let style = font::UI | font::BOLD;
            let small = font::UI | font::SMALL;
            let cell = ctx.fonts.cell(style);
            let ty = (bar.y + (bar.h - cell.h) / 2.0).round();
            let title = info.title.as_deref().filter(|t| !t.is_empty()).unwrap_or("agent-browser");
            let fitted = ctx.fit(title, avail, style);
            let end = ctx.text(L_TOP, lx, ty, &fitted, theme.fg, style);
            let port_tag = format!(":{}", self.port);
            let room = max_x - (end + cw * 0.8);
            if room > ctx.text_width_in(&port_tag, small) {
                let sy = ty + (cell.baseline - ctx.fonts.cell(small).baseline).round();
                ctx.text(L_TOP, end + cw * 0.8, sy, &port_tag, theme.muted, small);
            }
        }

        // Señal discreta de redimensionado en la esquina inferior derecha y realce en el borde activo.
        draw_resize_cues(ctx, rect, active_edge);

        if let Some(err) = &info.error {
            self.draw_error(ctx, info, err);
        }
    }

    fn draw_error(&mut self, ctx: &mut Ctx, info: &Info, err: &str) {
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let body = self.body;
        if body.h < 4.0 * ch || body.w < 10.0 * cw {
            return;
        }
        let max = body.w - 3.0 * cw;
        let center = |ctx: &mut Ctx, y: f32, text: &str, color: Color, style: u8| {
            let t = ctx.fit(text, max, style);
            let w = ctx.text_width_in(&t, style);
            ctx.text(L_TOP, (body.x + (body.w - w) / 2.0).round(), y, &t, color, style);
        };
        let y = (body.y + body.h * 0.34).round();
        let url = info.url.as_deref().map(short_url).unwrap_or_default();
        center(ctx, y, &tf(S::WebCantOpen, &[&url]), theme.fg, font::UI | font::BOLD);
        center(ctx, y + (ch * 1.5).round(), err, theme.muted, font::UI | font::SMALL);
        let label = t(S::WebRetry);
        let style = font::UI;
        let w = ctx.text_width_in(label, style) + 2.0 * cw;
        let h = (ch * 1.6).round();
        let r = Rect::new((body.x + (body.w - w) / 2.0).round(), y + (ch * 3.2).round(), w.round(), h);
        let hover = self.hover == Some(Hit::Retry);
        ctx.rounded(L_TOP, r, (6.0 * s).round(), theme.fg.alpha(if hover { 0.14 } else { 0.08 }));
        let cell = ctx.fonts.cell(style);
        ctx.text(L_TOP, r.x + cw, (r.y + (r.h - cell.h) / 2.0).round(), label, theme.fg, style);
        self.hits.push((r, Hit::Retry));
    }
}

/// Dibuja un tirador de 2×3 puntos en la barra superior y devuelve la x siguiente.
fn draw_grip(ctx: &mut Ctx, x: f32, bar: Rect, color: Color) -> f32 {
    let s = ctx.scale;
    let dot = (1.75 * s).round().max(1.5);
    let step_x = (3.5 * s).round().max(3.0);
    let step_y = (3.5 * s).round().max(3.0);
    let total_h = 2.0 * step_y + dot;
    let y0 = (bar.y + (bar.h - total_h) / 2.0).round();
    for col in 0..2 {
        for row in 0..3 {
            let r = Rect::new(x + col as f32 * step_x, y0 + row as f32 * step_y, dot, dot);
            ctx.rounded(L_TOP, r, dot * 0.5, color);
        }
    }
    x + step_x + dot + (6.0 * s).round()
}

/// Pistas visuales de redimensionado: marca discreta en la esquina inferior derecha en reposo y
/// realce de acento en el borde o esquina bajo el ratón (o en arrastre).
fn draw_resize_cues(ctx: &mut Ctx, rect: Rect, active: Option<ResizeEdge>) {
    let s = ctx.scale;
    let t = (2.0 * s).round().max(2.0);
    let theme = ctx.theme;
    // Alineado con el radio de la tarjeta (10 pt) para no sobresalir de las esquinas redondeadas.
    let inset = (9.0 * s).round();

    // En reposo, una marca discreta en la esquina inferior derecha sugiere que se puede redimensionar.
    if active != Some(ResizeEdge::SE) {
        let len = (10.0 * s).round().min((rect.w - 2.0 * inset).max(0.0) * 0.35).min((rect.h - 2.0 * inset).max(0.0) * 0.35);
        if len >= 4.0 * s {
            let c = theme.muted.alpha(0.45);
            let rx = rect.x + rect.w - t;
            let by = rect.y + rect.h - t;
            ctx.rounded(L_TOP, Rect::new(rect.x + rect.w - inset - len, by, len, t), t * 0.5, c);
            ctx.rounded(L_TOP, Rect::new(rx, rect.y + rect.h - inset - len, t, len), t * 0.5, c);
        }
    }

    let Some(edge) = active else { return };
    let accent = theme.accent.alpha(0.9);
    let corner_len = (16.0 * s).round().min((rect.w - 2.0 * inset).max(0.0) * 0.4).min((rect.h - 2.0 * inset).max(0.0) * 0.4);
    match edge {
        ResizeEdge::N => {
            ctx.rounded(L_TOP, Rect::new(rect.x + inset, rect.y, (rect.w - 2.0 * inset).max(0.0), t), t * 0.5, accent);
        },
        ResizeEdge::S => {
            ctx.rounded(L_TOP, Rect::new(rect.x + inset, rect.y + rect.h - t, (rect.w - 2.0 * inset).max(0.0), t), t * 0.5, accent);
        },
        ResizeEdge::W => {
            ctx.rounded(L_TOP, Rect::new(rect.x, rect.y + inset, t, (rect.h - 2.0 * inset).max(0.0)), t * 0.5, accent);
        },
        ResizeEdge::E => {
            ctx.rounded(L_TOP, Rect::new(rect.x + rect.w - t, rect.y + inset, t, (rect.h - 2.0 * inset).max(0.0)), t * 0.5, accent);
        },
        ResizeEdge::NW => {
            ctx.rounded(L_TOP, Rect::new(rect.x + inset, rect.y, corner_len, t), t * 0.5, accent);
            ctx.rounded(L_TOP, Rect::new(rect.x, rect.y + inset, t, corner_len), t * 0.5, accent);
        },
        ResizeEdge::NE => {
            ctx.rounded(L_TOP, Rect::new(rect.x + rect.w - inset - corner_len, rect.y, corner_len, t), t * 0.5, accent);
            ctx.rounded(L_TOP, Rect::new(rect.x + rect.w - t, rect.y + inset, t, corner_len), t * 0.5, accent);
        },
        ResizeEdge::SW => {
            ctx.rounded(L_TOP, Rect::new(rect.x + inset, rect.y + rect.h - t, corner_len, t), t * 0.5, accent);
            ctx.rounded(L_TOP, Rect::new(rect.x, rect.y + rect.h - inset - corner_len, t, corner_len), t * 0.5, accent);
        },
        ResizeEdge::SE => {
            ctx.rounded(L_TOP, Rect::new(rect.x + rect.w - inset - corner_len, rect.y + rect.h - t, corner_len, t), t * 0.5, accent);
            ctx.rounded(L_TOP, Rect::new(rect.x + rect.w - t, rect.y + rect.h - inset - corner_len, t, corner_len), t * 0.5, accent);
        },
    }
}

fn draw_button(ctx: &mut Ctx, r: Rect, icon: Icon, over: bool, danger: bool, frac: f32) {
    let theme = ctx.theme;
    let s = ctx.scale;
    if over {
        let bg = if danger { theme.error.alpha(0.18) } else { theme.fg.alpha(0.10) };
        ctx.rounded(L_TOP, r, (5.0 * s).round(), bg);
    }
    let px = (r.h * frac).round() as u32;
    if let Some(g) = ctx.renderer.icon(icon, px) {
        let ix = (r.x + (r.w - px as f32) / 2.0).round();
        let iy = (r.y + (r.h - px as f32) / 2.0).round();
        let color = if over {
            if danger { theme.error } else { theme.fg }
        } else {
            theme.muted
        };
        ctx.frame.glyph(L_TOP, &g, ix, iy, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_pip(area: Rect) -> WebPip {
        let mut pip = WebPip::new(1, 100, 63433, "http://localhost:63433".into());
        pip.rect = pip.frame(area, 1.0);
        pip.bar = Rect::new(pip.rect.x + 1.0, pip.rect.y + 1.0, pip.rect.w - 2.0, 28.0);
        pip.body = Rect::new(pip.rect.x + 4.0, pip.rect.y + 29.0, pip.rect.w - 8.0, pip.rect.h - 34.0);
        pip
    }

    #[test]
    fn frame_compact_and_expanded() {
        let mut pip = WebPip::new(1, 100, 63433, "http://localhost:63433".into());
        let area = Rect::new(0.0, 40.0, 1200.0, 800.0);
        let compact = pip.frame(area, 1.0);
        assert!(compact.w >= 320.0 && compact.w <= 480.0);
        assert!(compact.h >= 220.0 && compact.h <= 340.0);
        assert!(compact.x + compact.w <= area.x + area.w);
        assert!(compact.y + compact.h <= area.y + area.h);

        pip.toggle_expand();
        assert!(pip.expanded);
        let big = pip.frame(area, 1.0);
        assert!(big.w > compact.w);
        assert!(big.h > compact.h);
        // Centrado dentro del área.
        assert!(((big.x - area.x) - ((area.x + area.w) - (big.x + big.w))).abs() <= 2.0);
    }

    #[test]
    fn resize_nw_grows_and_shrinks_keeping_bottom_right_fixed() {
        let area = Rect::new(0.0, 40.0, 1200.0, 800.0);
        let mut pip = setup_pip(area);
        let info = Info::default();
        let initial = pip.rect;
        let orig_right = initial.x + initial.w;
        let orig_bottom = initial.y + initial.h;

        // Agarrar esquina superior izquierda (incluso ligeramente fuera del borde).
        let (sx, sy) = (initial.x - 2.0, initial.y - 2.0);
        assert_eq!(pip.resize_edge_at(sx, sy, 1.0), Some(ResizeEdge::NW));
        assert_eq!(pip.press(sx, sy, area, 1.0, &info), Intent::Redraw);
        assert!(pip.interacting());

        // Agrandar arrastrando hacia arriba-izquierda.
        let (changed, icon) = pip.mouse_move(sx - 120.0, sy - 80.0, area, 1.0);
        assert!(changed);
        assert_eq!(icon, CursorIcon::NwseResize);
        assert!((pip.rect.w - (initial.w + 120.0)).abs() <= 1.0);
        assert!((pip.rect.h - (initial.h + 80.0)).abs() <= 1.0);
        assert!(((pip.rect.x + pip.rect.w) - orig_right).abs() <= 1.0);
        assert!(((pip.rect.y + pip.rect.h) - orig_bottom).abs() <= 1.0);

        // Encoger por debajo del mínimo: debe sujetarse a MIN_W×MIN_H sin mover el borde opuesto.
        pip.mouse_move(sx + 600.0, sy + 600.0, area, 1.0);
        assert!((pip.rect.w - MIN_W).abs() <= 1.0);
        assert!((pip.rect.h - MIN_H).abs() <= 1.0);
        assert!(((pip.rect.x + pip.rect.w) - orig_right).abs() <= 1.0);
        assert!(((pip.rect.y + pip.rect.h) - orig_bottom).abs() <= 1.0);

        assert!(pip.release());
        assert!(!pip.interacting());

        // Al ampliar y restaurar, conserva el tamaño personalizado.
        let custom = pip.rect;
        pip.toggle_expand();
        let expanded = pip.frame(area, 1.0);
        assert!(expanded.w > custom.w);
        pip.toggle_expand();
        let restored = pip.frame(area, 1.0);
        assert!((restored.w - custom.w).abs() <= 1.0);
        assert!((restored.h - custom.h).abs() <= 1.0);
    }

    #[test]
    fn drag_bar_moves_and_clamps_inside_area() {
        let area = Rect::new(200.0, 40.0, 1000.0, 760.0);
        let mut pip = setup_pip(area);
        let info = Info::default();
        let start_x = pip.bar.x + 40.0;
        let start_y = pip.bar.y + 14.0;

        let (_, hover_icon) = pip.mouse_move(start_x, start_y, area, 1.0);
        assert_eq!(hover_icon, CursorIcon::Grab);

        assert_eq!(pip.press(start_x, start_y, area, 1.0, &info), Intent::Redraw);
        let (changed, drag_icon) = pip.mouse_move(start_x - 300.0, start_y - 250.0, area, 1.0);
        assert!(changed);
        assert_eq!(drag_icon, CursorIcon::Grabbing);
        assert!(pip.rect.x >= area.x + EDGE_PAD - 1.0);
        assert!(pip.rect.y >= area.y + EDGE_PAD - 1.0);

        // Arrastrar fuera del borde izquierdo no deja salir el PiP de `area`.
        pip.mouse_move(-500.0, -500.0, area, 1.0);
        assert!((pip.rect.x - (area.x + EDGE_PAD)).abs() <= 1.0);
        assert!((pip.rect.y - (area.y + EDGE_PAD)).abs() <= 1.0);
    }

    #[test]
    fn resize_from_expanded_detaches_smoothly() {
        let area = Rect::new(0.0, 40.0, 1200.0, 800.0);
        let mut pip = setup_pip(area);
        let info = Info::default();
        pip.toggle_expand();
        pip.rect = pip.frame(area, 1.0);
        let initial = pip.rect;

        // Agarrar borde derecho estando ampliado.
        let (sx, sy) = (initial.x + initial.w + 1.0, initial.y + initial.h / 2.0);
        assert_eq!(pip.resize_edge_at(sx, sy, 1.0), Some(ResizeEdge::E));
        assert_eq!(pip.press(sx, sy, area, 1.0, &info), Intent::Redraw);
        assert!(!pip.expanded);

        pip.mouse_move(sx - 200.0, sy, area, 1.0);
        assert!((pip.rect.w - (initial.w - 200.0)).abs() <= 1.0);
        assert!((pip.rect.x - initial.x).abs() <= 1.0);
    }

    #[test]
    fn all_eight_edges_and_buttons_take_priority() {
        let area = Rect::new(0.0, 40.0, 1200.0, 800.0);
        let mut pip = setup_pip(area);
        let r = pip.rect;
        let mx = r.x + r.w * 0.5;
        let my = r.y + r.h * 0.5;

        assert_eq!(pip.resize_edge_at(mx, r.y - 3.0, 1.0), Some(ResizeEdge::N));
        assert_eq!(pip.resize_edge_at(mx, r.y + r.h + 3.0, 1.0), Some(ResizeEdge::S));
        assert_eq!(pip.resize_edge_at(r.x - 3.0, my, 1.0), Some(ResizeEdge::W));
        assert_eq!(pip.resize_edge_at(r.x + r.w + 3.0, my, 1.0), Some(ResizeEdge::E));
        assert_eq!(pip.resize_edge_at(r.x, r.y, 1.0), Some(ResizeEdge::NW));
        assert_eq!(pip.resize_edge_at(r.x + r.w, r.y, 1.0), Some(ResizeEdge::NE));
        assert_eq!(pip.resize_edge_at(r.x, r.y + r.h, 1.0), Some(ResizeEdge::SW));
        assert_eq!(pip.resize_edge_at(r.x + r.w, r.y + r.h, 1.0), Some(ResizeEdge::SE));
        assert_eq!(pip.resize_edge_at(mx, my, 1.0), None);
        assert!(pip.contains_hit(r.x - 5.0, my, 1.0));
        assert!(!pip.contains_hit(r.x - 20.0, my, 1.0));

        // Un botón registrado en la barra gana sobre el borde de redimensionado.
        let close_btn = Rect::new(r.x + r.w - 24.0, r.y + 4.0, 20.0, 20.0);
        pip.hits.push((close_btn, Hit::Close));
        let info = Info::default();
        assert_eq!(pip.press(close_btn.x + 10.0, close_btn.y + 10.0, area, 1.0, &info), Intent::Close);
    }

    #[test]
    fn double_click_bar_toggles_expand_and_drag_expanded_detaches() {
        let area = Rect::new(0.0, 40.0, 1200.0, 800.0);
        let mut pip = setup_pip(area);
        let info = Info::default();
        let bx = pip.bar.x + 50.0;
        let by = pip.bar.y + 14.0;

        assert_eq!(pip.press(bx, by, area, 1.0, &info), Intent::Redraw);
        assert!(pip.release());
        assert_eq!(pip.press(bx, by, area, 1.0, &info), Intent::ToggleExpand);

        // En ampliado, arrastrar la barra más allá del umbral lo desprende y mueve.
        pip.toggle_expand();
        pip.rect = pip.frame(area, 1.0);
        pip.bar = Rect::new(pip.rect.x + 1.0, pip.rect.y + 1.0, pip.rect.w - 2.0, 28.0);
        let ex = pip.bar.x + 60.0;
        let ey = pip.bar.y + 14.0;
        assert_eq!(pip.press(ex, ey, area, 1.0, &info), Intent::Redraw);
        let (changed, _) = pip.mouse_move(ex + 2.0, ey + 2.0, area, 1.0);
        assert!(!changed);
        assert!(pip.expanded);
        let (changed, icon) = pip.mouse_move(ex + 30.0, ey + 20.0, area, 1.0);
        assert!(changed);
        assert_eq!(icon, CursorIcon::Grabbing);
        assert!(!pip.expanded);
    }
}
