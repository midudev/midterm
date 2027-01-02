//! Floating Picture-in-Picture viewer for `agent-browser`: appears compactly in a corner without
//! splitting the window, with the same card header as pane cards (move, expand, open externally,
//! or close), can be resized from any edge or corner, and closes automatically once it has no
//! active sessions or the server terminates.
//!
//! Inside it does not render the `agent-browser` panel (tabs, logs, status bar), but rather a
//! custom page, `webpip.html`: only the live browser image at full size, still accepting mouse and
//! keyboard input. Its full panel can be opened externally via the header button.

use std::time::{Duration, Instant};

use winit::window::CursorIcon;

use crate::config::Color;
use crate::draw::{Ctx, TAB_FONT};
use crate::font;
use crate::i18n::{t, tf, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::renderer::L_TOP;
use crate::web::WebView;
use crate::webpane::{short_url, Info};

/// The viewer page (loaded with the `agent-browser` server origin).
pub const VIEWER: &str = include_str!("webpip.html");

/// Corner radius and header height, in points: matches the pane cards (`app::floatglue`).
pub const RADIUS_PT: f32 = 9.0;
const HEADER_PT: f32 = 34.0;
/// Minimum PiP size in logical points.
const MIN_W: f32 = 220.0;
const MIN_H: f32 = 150.0;
/// Minimum margin from the edges of the content area, in points.
const EDGE_PAD: f32 = 8.0;
/// Initial margin from the bottom-right corner, in points.
const DEFAULT_MARGIN: f32 = 16.0;
/// Outer and inner resize grab halo, in points.
const RESIZE_OUTER: f32 = 7.0;
const RESIZE_INNER: f32 = 4.0;
/// Corner zone along each edge for diagonal resizing, in points.
const CORNER_SIZE: f32 = 16.0;

/// Action the App should take after a PiP event.
#[derive(Debug, PartialEq)]
pub enum Intent {
    None,
    Redraw,
    Close,
    Reload,
    ToggleExpand,
    External(String),
    FocusPage,
}

/// A PiP button (header buttons highlight with the card hover fade).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    ToggleExpand,
    External,
    Close,
    Retry,
}

/// Header buttons, from right to left.
pub const BUTTONS: [Hit; 3] = [Hit::Close, Hit::ToggleExpand, Hit::External];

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
    /// Dragging the top bar to move the PiP.
    Move {
        /// Mouse position relative to the top-left corner of the PiP at drag start.
        grab: (f32, f32),
        /// Initial mouse position (pixels), to detect the detach threshold when expanded.
        start: (f32, f32),
        /// Already in free mode (immediate when compact; after threshold if started expanded).
        detached: bool,
    },
    /// Resizing from an edge or corner.
    Resize(ResizeDrag),
}

pub struct WebPip {
    /// Terminal pane that launched `agent-browser`.
    pub owner: usize,
    /// `agent-browser` server process ID.
    pub pid: u32,
    /// TCP port it listens on.
    pub port: u16,
    /// Panel address (`http://localhost:PORT`).
    pub url: String,
    /// The WebKit view. Created the first time the PiP is drawn.
    pub view: Option<WebView>,
    pub failed: bool,
    /// Expanded (large and centered with dimmed backdrop) or compact (floating, movable, and resizable).
    pub expanded: bool,
    /// Keyboard focus is inside the PiP page.
    pub focused: bool,
    /// Since when it has had no active sessions (to auto-close after a grace period).
    pub idle_since: Option<Instant>,
    /// The `agent-browser` server stopped listening while expanded: will close on unexpand.
    pub server_gone: bool,
    /// Custom position: distance from the bottom-right corner of `area`, in points.
    offset: Option<(f32, f32)>,
    /// Custom size after resizing, in points `(width, height)`.
    size: Option<(f32, f32)>,
    /// Ongoing mouse interaction (moving or resizing).
    interaction: Option<Interaction>,
    /// Last click on the top bar, for toggling expand on double click.
    last_bar_click: Option<Instant>,
    /// Last total drawn rectangle (pixels).
    pub rect: Rect,
    /// Top bar area (pixels).
    bar: Rect,
    /// Area where the page (`WKWebView`) sits, in pixels.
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
            agent: false,
        }
    }

    /// Loads the viewer (reloading if already loaded).
    pub fn load(&self) {
        if let Some(v) = &self.view {
            v.load_html(VIEWER, &self.url);
        }
    }

    /// The button currently under the mouse.
    pub fn hovered(&self) -> Option<Hit> {
        self.hover
    }

    /// A mouse move or resize interaction is in progress.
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

    /// Whether `(x, y)` falls on the PiP, its resize halo, or its dimmed backdrop.
    pub fn contains_hit(&self, x: f32, y: f32, scale: f32) -> bool {
        self.interacting() || self.expanded || self.rect.contains(x, y) || self.resize_edge_at(x, y, scale).is_some()
    }

    /// Whether the mouse is over a resizable edge or corner (outside the `WKWebView`).
    pub fn on_resize_edge(&self) -> bool {
        self.hover_edge.is_some() || matches!(self.interaction, Some(Interaction::Resize(_)))
    }

    /// Computes the position and size of the PiP inside `area` (window content excluding tab bar
    /// and sidebar).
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

    // ───────────────────────── Mouse ─────────────────────────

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

    /// Mouse over the PiP (or moving/resizing it). Returns `(needs_redraw, cursor)`.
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
                Hit::Retry => Intent::Reload,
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

    // ───────────────────────── Drawing ─────────────────────────

    /// Draws the PiP in `area`. `glow`: hover intensity of each header button (0 to 1).
    pub fn draw(&mut self, ctx: &mut Ctx, area: Rect, info: &Info, glow: &[(Hit, f32)]) {
        self.hits.clear();
        let rect = self.frame(area, ctx.scale);
        self.rect = rect;
        if rect.w <= 0.0 || rect.h <= 0.0 {
            self.bar = Rect::default();
            self.body = Rect::default();
            return;
        }
        let theme = ctx.theme;
        let s = ctx.scale;
        let line = s.round().max(1.0);
        let radius = (RADIUS_PT * s).round();
        let opaque = |c: Color| Color([c.0[0], c.0[1], c.0[2], 1.0]);

        // Dimmed backdrop behind the expanded PiP to highlight the view and allow collapsing on outside click.
        if self.expanded {
            ctx.rect(L_TOP, area, Color([0.0, 0.0, 0.0, 0.38]));
        }

        // Soft shadow around the floating card.
        for (spread, alpha) in [(6.0 * s, 0.14), (2.0 * s, 0.22)] {
            let sp = spread.round();
            let sh = Rect::new(rect.x - sp, rect.y - sp * 0.4 + sp * 0.6, rect.w + 2.0 * sp, rect.h + 2.0 * sp);
            ctx.rounded(L_TOP, sh, radius + sp * 0.5, Color([0.0, 0.0, 0.0, alpha]));
        }

        // Card chrome (`floatglue::draw_chrome`): border, header, and below it
        // the content area with the terminal background and rounded bottom corners.
        let edge = if self.focused { theme.selected_border() } else { theme.border };
        let head = opaque(theme.chrome.mix(theme.fg, if theme.dark { 0.03 } else { 0.035 }));
        let bg = opaque(theme.bg);
        ctx.rounded(L_TOP, rect, radius, edge);
        let inner =
            Rect::new(rect.x + line, rect.y + line, (rect.w - 2.0 * line).max(0.0), (rect.h - 2.0 * line).max(0.0));
        ctx.rounded(L_TOP, inner, (radius - line).max(0.0), head);
        let hh = (HEADER_PT * s).round().min(rect.h);
        let bar = Rect::new(rect.x, rect.y, rect.w, hh);
        self.bar = bar;
        let body = Rect::new(inner.x, rect.y + hh, inner.w, (rect.h - hh - line).max(0.0));
        if body.h > 0.0 {
            ctx.rounded(L_TOP, body, (radius - line).max(0.0), bg);
            ctx.rect(L_TOP, Rect::new(body.x, body.y, body.w, radius.min(body.h)), bg);
            ctx.rect(L_TOP, Rect::new(body.x, body.y, body.w, line), theme.border.mix(head, 0.5));
        }
        // The page area, beneath the header divider.
        self.body = Rect::new(body.x, body.y + line, body.w, (body.h - line).max(0.0));

        // Right-aligned buttons, matching pane cards: close, expand/collapse, and open externally
        // (the full `agent-browser` panel), if there is room.
        let size = (bar.h - (12.0 * s).round()).max(1.0);
        let gap = (2.0 * s).round();
        let by = (bar.y + (bar.h - size) / 2.0).round();
        let right = bar.x + bar.w - (6.0 * s).round();
        let px = (14.0 * s).round();
        let ix = (bar.x + (10.0 * s).round()).round();
        let mut left = right;
        for (i, hit) in BUTTONS.into_iter().enumerate() {
            let r = Rect::new(right - (i as f32 + 1.0) * size - i as f32 * gap, by, size, size);
            if hit == Hit::External && r.x < ix + px + 48.0 * s {
                break;
            }
            let icon = match hit {
                Hit::ToggleExpand if self.expanded => Icon::Minimize,
                Hit::ToggleExpand => Icon::Maximize,
                Hit::External => Icon::ExternalLink,
                _ => Icon::Close,
            };
            let over = glow.iter().find(|(h, _)| *h == hit).map_or(0.0, |(_, k)| *k);
            draw_button(ctx, r, icon, over, hit == Hit::Close);
            self.hits.push((r, hit));
            left = r.x;
        }
        let left = left - (6.0 * s).round();

        // Left: the `agent-browser` icon and the title of its active page.
        let ink = if self.focused { theme.fg } else { theme.fg.mix(theme.muted, 0.5) };
        let iy = (bar.y + (bar.h - px) / 2.0).round();
        if let Some(g) = ctx.renderer.icon(Icon::Bot, px as u32) {
            ctx.frame.glyph(L_TOP, &g, ix, iy, ink);
        }
        let tx = ix + px + (8.0 * s).round();
        if left > tx {
            let title = info.title.as_deref().map(str::trim).filter(|t| !t.is_empty()).unwrap_or("agent-browser");
            let fitted = ctx.fit(title, left - tx, TAB_FONT);
            let ty = (bar.y + (bar.h - ctx.fonts.cell(TAB_FONT).h) / 2.0).round();
            ctx.text(L_TOP, tx, ty, &fitted, ink, TAB_FONT);
        }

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

/// A header button, matching pane cards: on hover (`over`, 0 to 1) a background fades in
/// (reddish for close) and the icon brightens from muted to lit.
fn draw_button(ctx: &mut Ctx, r: Rect, icon: Icon, over: f32, danger: bool) {
    let theme = ctx.theme;
    let s = ctx.scale;
    if over > 0.0 {
        let bg = if danger { theme.error.alpha(0.18) } else { theme.fg.alpha(0.10) };
        ctx.rounded(L_TOP, r, (5.0 * s).round(), bg.alpha(over));
    }
    let px = (r.h * 0.62).round();
    if let Some(g) = ctx.renderer.icon(icon, px as u32) {
        let lit = if danger { theme.error } else { theme.fg };
        let color = theme.muted.mix(lit, over);
        ctx.frame.glyph(L_TOP, &g, (r.x + (r.w - px) / 2.0).round(), (r.y + (r.h - px) / 2.0).round(), color);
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
        // Centered within the area.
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

        // Grab top-left corner (even slightly outside the border).
        let (sx, sy) = (initial.x - 2.0, initial.y - 2.0);
        assert_eq!(pip.resize_edge_at(sx, sy, 1.0), Some(ResizeEdge::NW));
        assert_eq!(pip.press(sx, sy, area, 1.0, &info), Intent::Redraw);
        assert!(pip.interacting());

        // Grow by dragging up-left.
        let (changed, icon) = pip.mouse_move(sx - 120.0, sy - 80.0, area, 1.0);
        assert!(changed);
        assert_eq!(icon, CursorIcon::NwseResize);
        assert!((pip.rect.w - (initial.w + 120.0)).abs() <= 1.0);
        assert!((pip.rect.h - (initial.h + 80.0)).abs() <= 1.0);
        assert!(((pip.rect.x + pip.rect.w) - orig_right).abs() <= 1.0);
        assert!(((pip.rect.y + pip.rect.h) - orig_bottom).abs() <= 1.0);

        // Shrink below minimum: must clamp to MIN_W×MIN_H without moving the opposite edge.
        pip.mouse_move(sx + 600.0, sy + 600.0, area, 1.0);
        assert!((pip.rect.w - MIN_W).abs() <= 1.0);
        assert!((pip.rect.h - MIN_H).abs() <= 1.0);
        assert!(((pip.rect.x + pip.rect.w) - orig_right).abs() <= 1.0);
        assert!(((pip.rect.y + pip.rect.h) - orig_bottom).abs() <= 1.0);

        assert!(pip.release());
        assert!(!pip.interacting());

        // Preserves custom size across expand and restore.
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

        // Dragging past the left edge keeps the PiP clamped inside `area`.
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

        // Grab right edge while expanded.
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

        // A registered bar button takes priority over the resize edge.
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

        // While expanded, dragging the bar past the threshold detaches and moves it.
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
