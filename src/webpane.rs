//! The browser pane: the toolbar drawn by midterm (back, forward, reload, address bar, open in
//! system browser, and close) and, below it, the web page, which is a WebKit view (`crate::web`)
//! layered over the window.
//!
//! It is a leaf in the pane tree, just like a terminal or smart pane. This module handles view
//! rendering and address editing; the App positions the page and routes keyboard and mouse input
//! (`app/webglue.rs`).

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::CursorIcon;

use crate::config::Color;
use crate::draw::Ctx;
use crate::font;
use crate::i18n::{t, tf, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::renderer::{L_PANE_UI, L_TERM, L_UI};
use crate::web::WebView;

/// Maximum URL length that can be edited in the address bar.
const ADDRESS_MAX: usize = 16 * 1024;

/// Action the App needs to take after a pane event.
#[derive(Debug, PartialEq)]
pub enum Intent {
    None,
    Redraw,
    Close,
    Back,
    Forward,
    Reload,
    Stop,
    Navigate(String),
    /// Open the URL in the system browser.
    External(String),
    /// Toggle Click-to-Prompt on the page.
    Pick,
    /// Return focus to the page (finished editing the address bar).
    Page,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Back,
    Forward,
    Reload,
    Address,
    Pick,
    External,
    Close,
    Retry,
}

/// The address while being edited.
struct Edit {
    text: String,
    /// Cursor position (in bytes, always on a UTF-8 char boundary).
    cursor: usize,
    /// Select-all state: typing replaces the whole text.
    all: bool,
}

/// Page state needed to draw the toolbar.
#[derive(Default)]
pub struct Info {
    pub title: Option<String>,
    pub url: Option<String>,
    pub loading: bool,
    pub progress: f64,
    pub back: bool,
    pub forward: bool,
    pub error: Option<String>,
    /// Currently driven by an agent.
    pub agent: bool,
}

pub struct WebPane {
    /// Last URL requested from midterm (loaded when the view is created).
    pub url: String,
    /// The WebKit view. Created the first time the pane becomes visible.
    pub view: Option<WebView>,
    /// Creation failed (WebKit unavailable).
    pub failed: bool,
    /// Click-to-Prompt visual picker active on the page.
    pub picking: bool,
    edit: Option<Edit>,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    /// Page rect (below the toolbar), in pixels.
    pub body: Rect,
    /// During a transition: visible portion of the pane (page is clipped to it) and opacity.
    pub clip: Option<Rect>,
    pub alpha: f32,
    /// During a resizing transition: target pane rect and its page rect (already laid out at this
    /// size via `WebView::fix_layout`).
    pub layout_to: Option<Rect>,
    pub layout_body: Option<Rect>,
    /// Drawn in this frame as a pane (not a collapsed strip): `web_sync` keeps showing it even if
    /// it no longer has a slot in the layout (turning into a pill, collapsing, or closing).
    pub drawn: bool,
}

impl WebPane {
    pub fn new(url: String) -> WebPane {
        WebPane {
            url,
            view: None,
            failed: false,
            picking: false,
            edit: None,
            hits: Vec::new(),
            hover: None,
            body: Rect::default(),
            clip: None,
            alpha: 1.0,
            layout_to: None,
            layout_body: None,
            drawn: false,
        }
    }

    /// Drops the view, keeping its address for the next one.
    pub fn restart(&mut self) {
        if let Some(url) = self.view.take().and_then(|v| v.url()) {
            self.url = url;
        }
        self.failed = false;
        self.picking = false;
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
            agent: v.driven().is_some(),
        }
    }

    /// Label for the vertical tab (when collapsed): page title or shortened URL.
    pub fn label(&self) -> String {
        let info = self.info();
        info.title.or_else(|| info.url.map(|u| short_url(&u))).unwrap_or_else(|| t(S::WebTab).to_string())
    }

    /// Currently editing the address bar (keyboard goes to midterm, not the page).
    pub fn editing(&self) -> bool {
        self.edit.is_some()
    }

    /// Starts editing the address bar with the current URL selected (⌘L or clicking it).
    pub fn edit_address(&mut self) {
        // A page can set its URL to arbitrarily long strings.
        let text = self.info().url.filter(|u| u.len() <= ADDRESS_MAX).unwrap_or_default();
        let cursor = text.len();
        self.edit = Some(Edit { text, cursor, all: true });
    }

    pub fn stop_editing(&mut self) -> bool {
        self.edit.take().is_some()
    }

    // ───────────────────────── Keyboard ─────────────────────────

    /// Non-⌘ keys while the pane is focused and the page does not have focus (editing the address
    /// bar, or showing an error page).
    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        let Some(e) = self.edit.as_mut() else {
            return match &ev.logical_key {
                Key::Named(NamedKey::Enter) if self.view.as_ref().is_some_and(|v| v.error().is_some()) => {
                    Intent::Reload
                },
                _ => Intent::None,
            };
        };
        let alt = mods.alt_key();
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => {
                let current = self.view.as_ref().and_then(|v| v.url()).unwrap_or_else(|| self.url.clone());
                let text = std::mem::take(&mut e.text);
                self.edit = None;
                return match normalize(&text, &current) {
                    Some(url) => Intent::Navigate(url),
                    None => Intent::Page,
                };
            },
            Key::Named(NamedKey::Escape) => {
                self.edit = None;
                return Intent::Page;
            },
            Key::Named(NamedKey::Backspace) => {
                if !e.take_all() && e.cursor > 0 {
                    let from = if alt { word_left(&e.text, e.cursor) } else { prev_char(&e.text, e.cursor) };
                    e.text.replace_range(from..e.cursor, "");
                    e.cursor = from;
                }
            },
            Key::Named(NamedKey::Delete) => {
                if !e.take_all() && e.cursor < e.text.len() {
                    let to = if alt { word_right(&e.text, e.cursor) } else { next_char(&e.text, e.cursor) };
                    e.text.replace_range(e.cursor..to, "");
                }
            },
            Key::Named(NamedKey::ArrowLeft) => {
                e.cursor = if e.all {
                    0
                } else if alt {
                    word_left(&e.text, e.cursor)
                } else {
                    prev_char(&e.text, e.cursor)
                };
                e.all = false;
            },
            Key::Named(NamedKey::ArrowRight) => {
                e.cursor = if e.all {
                    e.text.len()
                } else if alt {
                    word_right(&e.text, e.cursor)
                } else {
                    next_char(&e.text, e.cursor)
                };
                e.all = false;
            },
            Key::Named(NamedKey::Home | NamedKey::ArrowUp) => {
                e.cursor = 0;
                e.all = false;
            },
            Key::Named(NamedKey::End | NamedKey::ArrowDown) => {
                e.cursor = e.text.len();
                e.all = false;
            },
            Key::Named(NamedKey::Space) => e.insert(" "),
            _ if mods.control_key() => {
                let c = match ev.key_without_modifiers().as_ref() {
                    Key::Character(c) => c.to_lowercase(),
                    _ => return Intent::None,
                };
                match c.as_str() {
                    "a" => e.cursor = 0,
                    "e" => e.cursor = e.text.len(),
                    "u" => {
                        e.text.replace_range(..e.cursor, "");
                        e.cursor = 0;
                    },
                    "k" => e.text.truncate(e.cursor),
                    _ => return Intent::None,
                }
                e.all = false;
            },
            _ => return Intent::None,
        }
        Intent::Redraw
    }

    /// Typed text (from IME input) or pasted text. Returns `true` if consumed by the address bar.
    pub fn insert(&mut self, text: &str) -> bool {
        let Some(e) = self.edit.as_mut() else { return false };
        let one: String = text.chars().filter(|c| !c.is_control()).collect();
        e.insert(&one);
        true
    }

    /// ⌘A in the address bar.
    pub fn select_all(&mut self) -> bool {
        let Some(e) = self.edit.as_mut() else { return false };
        e.all = true;
        e.cursor = e.text.len();
        true
    }

    /// What ⌘C copies (or ⌘X cuts) in the address bar: selection or the entire text.
    pub fn copy(&mut self, cut: bool) -> Option<String> {
        let e = self.edit.as_mut()?;
        let text = e.text.clone();
        if cut {
            e.text.clear();
            e.cursor = 0;
            e.all = false;
        }
        Some(text)
    }

    // ───────────────────────── Mouse ─────────────────────────

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h)
    }

    /// Pointer movement over midterm-drawn UI: whether a redraw is needed and the cursor icon.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> (bool, CursorIcon) {
        let hit = self.hit_at(x, y);
        let changed = hit != self.hover;
        self.hover = hit;
        let icon = match hit {
            Some(Hit::Address) => CursorIcon::Text,
            Some(_) => CursorIcon::Pointer,
            None => CursorIcon::Default,
        };
        (changed, icon)
    }

    pub fn leave(&mut self) -> bool {
        self.hover.take().is_some()
    }

    pub fn press(&mut self, x: f32, y: f32, info: &Info) -> Intent {
        let hit = self.hit_at(x, y);
        // Clicking outside the address bar stops editing it.
        if hit != Some(Hit::Address) && self.edit.take().is_some() && hit.is_none() {
            return Intent::Page;
        }
        match hit {
            None => Intent::Page,
            Some(Hit::Back) if info.back => Intent::Back,
            Some(Hit::Forward) if info.forward => Intent::Forward,
            Some(Hit::Back | Hit::Forward) => Intent::None,
            Some(Hit::Reload) if info.loading => Intent::Stop,
            Some(Hit::Reload | Hit::Retry) => Intent::Reload,
            Some(Hit::Address) => {
                if self.edit.is_none() {
                    self.edit_address();
                }
                Intent::Redraw
            },
            Some(Hit::Pick) => Intent::Pick,
            Some(Hit::External) => info.url.clone().map_or(Intent::None, Intent::External),
            Some(Hit::Close) => Intent::Close,
        }
    }

    // ───────────────────────── Drawing ─────────────────────────

    /// Toolbar height.
    pub fn bar_height(ctx_cell_h: f32) -> f32 {
        (ctx_cell_h * 2.2).round()
    }

    /// Draws the toolbar and, when there is no page to show (an error), the error notice.
    pub fn draw(&mut self, ctx: &mut Ctx, rect: Rect, focused: bool, info: &Info) {
        self.hits.clear();
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let bg = Color([theme.bg.0[0], theme.bg.0[1], theme.bg.0[2], 1.0]);
        ctx.rect(L_TERM, rect, bg);
        let bar_h = Self::bar_height(ch).min(rect.h);
        let bar = Rect::new(rect.x, rect.y, rect.w, bar_h);
        self.body = Rect::new(rect.x, rect.y + bar_h, rect.w, (rect.h - bar_h).max(0.0));
        self.layout_body = self.layout_to.map(|r| Rect::new(r.x, r.y + bar_h.min(r.h), r.w, (r.h - bar_h).max(0.0)));
        // Behind the page, fill with its background color (or default black while loading) out to
        // the visible edge of the pane: while shrinking (`motion::jobs`) the page is already at
        // its final size and leaves a gap, and on open `WKWebView` is transparent until first paint.
        if info.error.is_none() {
            let c =
                self.view.as_ref().filter(|v| v.shown()).and_then(|v| v.page_color()).unwrap_or(crate::web::DEFAULT_BG);
            let b = self.body;
            let (right, bottom) = self.clip.map_or((0.0, 0.0), |c| (c.x + c.w, c.y + c.h));
            let fill = Rect::new(b.x, b.y, b.w.max(right - b.x), b.h.max(bottom - b.y));
            ctx.rect(L_TERM, fill, Color(c));
        }

        // The toolbar, with a bottom edge colored by focus (matching smart panes).
        let line = s.round().max(1.0);
        ctx.rect(L_PANE_UI, bar, bg);
        let edge = if focused { theme.accent.alpha(0.7) } else { theme.border };
        ctx.frame.rect(L_PANE_UI, bar.x, bar.y + bar.h - line, bar.w, line, edge);
        if info.loading {
            let p = info.progress.clamp(0.08, 1.0) as f32;
            ctx.frame.rect(L_UI, bar.x, bar.y + bar.h - 2.0 * line, (bar.w * p).round(), 2.0 * line, theme.accent);
        }

        let bs = (bar.h * 0.68).round();
        let by = (bar.y + (bar.h - bs) / 2.0).round();
        let gap = (2.0 * s).round();
        // Left: back, forward, and reload (stop while loading).
        let mut x = bar.x + (6.0 * s).round();
        let reload = if info.loading { Icon::Close } else { Icon::Reload };
        for (hit, icon, on) in [
            (Hit::Back, Icon::ArrowLeft, info.back),
            (Hit::Forward, Icon::ArrowRight, info.forward),
            (Hit::Reload, reload, true),
        ] {
            let r = Rect::new(x, by, bs, bs);
            button(ctx, r, icon, on && self.hover == Some(hit), on, if icon == Icon::Close { 0.55 } else { 0.5 });
            self.hits.push((r, hit));
            x += bs + gap;
        }
        // Right: close, open externally, and Click-to-Prompt.
        let mut rx = bar.x + bar.w - bs - (6.0 * s).round();
        for (hit, icon) in [(Hit::Close, Icon::Close), (Hit::External, Icon::ExternalLink), (Hit::Pick, Icon::Bot)] {
            let r = Rect::new(rx, by, bs, bs);
            let active = hit == Hit::Pick && self.picking;
            if active {
                ctx.rounded(L_PANE_UI, r, (5.0 * s).round(), theme.accent.alpha(0.24));
            }
            button(
                ctx,
                r,
                icon,
                self.hover == Some(hit) || active,
                true,
                if icon == Icon::Close { 0.62 } else { 0.52 },
            );
            self.hits.push((r, hit));
            rx -= bs + gap;
        }

        // Address field.
        let mut field_right = rx + bs - gap - (4.0 * s).round();
        let field_left = x + (4.0 * s).round();
        if info.agent {
            field_right = self.draw_agent(ctx, bar, field_left, field_right);
        }
        let field = Rect::new(field_left, by, field_right - field_left, bs);
        if field.w > 4.0 * cw {
            self.draw_address(ctx, field, focused, info);
            self.hits.push((field, Hit::Address));
        }

        if let Some(err) = &info.error {
            self.draw_error(ctx, info, err);
        }
    }

    /// An agent is driving the page: an accent dot and, if space permits next to the address, its
    /// label. Anchored to `right`; returns the right boundary left for the address field.
    fn draw_agent(&self, ctx: &mut Ctx, bar: Rect, left: f32, right: f32) -> f32 {
        let theme = ctx.theme;
        let (cw, s) = (ctx.fonts.cell_w, ctx.scale);
        let small = font::UI | font::SMALL;
        let (dot, gap) = ((6.0 * s).round(), (6.0 * s).round());
        let label = t(S::WebAgentActive);
        let text = ctx.text_width_in(label, small).ceil() + gap;
        // The address takes priority: without room for a few characters, show only the dot.
        let text = if right - left - dot - text - 2.0 * gap >= 16.0 * cw { text } else { 0.0 };
        let x = (right - text - dot - gap).round();
        let y = (bar.y + (bar.h - dot) / 2.0).round();
        ctx.rounded(L_PANE_UI, Rect::new(x, y, dot, dot), dot / 2.0, theme.accent);
        if text > 0.0 {
            let ty = (bar.y + (bar.h - ctx.fonts.cell(small).h) / 2.0).round();
            ctx.text(L_PANE_UI, x + dot + gap, ty, label, theme.muted, small);
        }
        x - gap
    }

    fn draw_address(&mut self, ctx: &mut Ctx, field: Rect, focused: bool, info: &Info) {
        let theme = ctx.theme;
        let (cw, s) = (ctx.fonts.cell_w, ctx.scale);
        let editing = self.edit.is_some();
        let fill = if editing {
            theme.fg.alpha(0.1)
        } else if self.hover == Some(Hit::Address) {
            theme.fg.alpha(0.08)
        } else {
            theme.fg.alpha(0.05)
        };
        ctx.rounded(L_PANE_UI, field, (6.0 * s).round(), fill);
        if editing {
            let r = (6.0 * s).round();
            let ring = theme.accent.alpha(0.8);
            // One-pixel border: four thin rects (rounded rects have no stroke).
            let l = s.round().max(1.0);
            ctx.frame.rect(L_PANE_UI, field.x + r, field.y, field.w - 2.0 * r, l, ring);
            ctx.frame.rect(L_PANE_UI, field.x + r, field.y + field.h - l, field.w - 2.0 * r, l, ring);
            ctx.frame.rect(L_PANE_UI, field.x, field.y + r, l, field.h - 2.0 * r, ring);
            ctx.frame.rect(L_PANE_UI, field.x + field.w - l, field.y + r, l, field.h - 2.0 * r, ring);
        }
        let style = font::UI;
        let small = font::UI | font::SMALL;
        let cell = ctx.fonts.cell(style);
        let ty = (field.y + (field.h - cell.h) / 2.0).round();
        let pad = (cw * 0.9).round();
        let (left, right) = (field.x + pad, field.x + field.w - pad);
        let avail = (right - left).max(0.0);
        let dim = |c: Color| if focused { c } else { c.mix(theme.bg, 0.2) };

        if let Some(e) = &self.edit {
            if e.text.is_empty() {
                let hint = ctx.fit(t(S::WebAddress), avail, style);
                ctx.text(L_PANE_UI, left, ty, &hint, theme.muted, style);
                draw_caret(ctx, left, field);
                return;
            }
            // Visible slice around the cursor: trimmed from the left until the cursor fits.
            let caret_room = 2.0 * s;
            let start = ctx.tail_start(&e.text[..e.cursor], avail - caret_room, style);
            let shown = ctx.fit(&e.text[start..], avail, style);
            if e.all {
                let w = ctx.text_width_in(&shown, style).min(avail);
                let sel = Rect::new(left - 1.0, ty, w + 2.0, cell.h);
                ctx.rect(L_PANE_UI, sel, theme.accent.alpha(0.35));
            }
            ctx.text(L_PANE_UI, left, ty, &shown, theme.fg, style);
            if !e.all {
                let cx = left + ctx.text_width_in(&e.text[start..e.cursor], style);
                draw_caret(ctx, cx.min(right), field);
            }
            return;
        }

        // Not editing: shortened URL and, if it fits, the page title in muted text.
        let url = info.url.as_deref().map(short_url).unwrap_or_default();
        let url = ctx.fit(&url, avail, style);
        let mut x = ctx.text(L_PANE_UI, left, ty, &url, dim(theme.fg), style);
        if let Some(title) = info.title.as_deref().filter(|t| !t.is_empty()) {
            x += cw * 1.2;
            let room = right - x;
            if room > 6.0 * cw {
                let sy = ty + (cell.baseline - ctx.fonts.cell(small).baseline).round();
                let t = ctx.fit(title, room, small);
                ctx.text(L_PANE_UI, x, sy, &t, dim(theme.muted), small);
            }
        }
    }

    /// The page failed to load: show a centered message with a retry button.
    fn draw_error(&mut self, ctx: &mut Ctx, info: &Info, err: &str) {
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let body = self.body;
        if body.h < 4.0 * ch || body.w < 12.0 * cw {
            return;
        }
        let max = body.w - 4.0 * cw;
        let center = |ctx: &mut Ctx, y: f32, text: &str, color: Color, style: u8| {
            let t = ctx.fit(text, max, style);
            let w = ctx.text_width_in(&t, style);
            ctx.text(L_PANE_UI, (body.x + (body.w - w) / 2.0).round(), y, &t, color, style);
        };
        let y = (body.y + body.h * 0.38).round();
        let url = info.url.as_deref().map(short_url).unwrap_or_default();
        center(ctx, y, &tf(S::WebCantOpen, &[&url]), theme.fg, font::UI | font::BOLD);
        center(ctx, y + (ch * 1.6).round(), err, theme.muted, font::UI | font::SMALL);
        // Retry.
        let label = t(S::WebRetry);
        let style = font::UI;
        let w = ctx.text_width_in(label, style) + 2.0 * cw;
        let h = (ch * 1.7).round();
        let r = Rect::new((body.x + (body.w - w) / 2.0).round(), y + (ch * 3.4).round(), w.round(), h);
        let hover = self.hover == Some(Hit::Retry);
        ctx.rounded(L_PANE_UI, r, (6.0 * s).round(), theme.fg.alpha(if hover { 0.14 } else { 0.08 }));
        let cell = ctx.fonts.cell(style);
        ctx.text(L_PANE_UI, r.x + cw, (r.y + (r.h - cell.h) / 2.0).round(), label, theme.fg, style);
        self.hits.push((r, Hit::Retry));
    }
}

impl Edit {
    fn insert(&mut self, s: &str) {
        if self.all {
            self.text.clear();
            self.cursor = 0;
            self.all = false;
        }
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
    }

    /// With everything selected, deleting clears the whole field. Returns `true` if handled.
    fn take_all(&mut self) -> bool {
        if !self.all {
            return false;
        }
        self.all = false;
        self.text.clear();
        self.cursor = 0;
        true
    }
}

fn button(ctx: &mut Ctx, r: Rect, icon: Icon, over: bool, enabled: bool, frac: f32) {
    let theme = ctx.theme;
    let s = ctx.scale;
    if over {
        ctx.rounded(L_PANE_UI, r, (5.0 * s).round(), theme.fg.alpha(0.09));
    }
    let px = (r.h * frac).round() as u32;
    if let Some(g) = ctx.renderer.icon(icon, px) {
        let ix = (r.x + (r.w - px as f32) / 2.0).round();
        let iy = (r.y + (r.h - px as f32) / 2.0).round();
        let color = if !enabled {
            theme.muted.alpha(0.4)
        } else if over {
            theme.fg
        } else {
            theme.muted
        };
        ctx.frame.glyph(L_PANE_UI, &g, ix, iy, color);
    }
}

fn draw_caret(ctx: &mut Ctx, x: f32, field: Rect) {
    let s = ctx.scale;
    let h = (field.h * 0.56).round();
    let y = (field.y + (field.h - h) / 2.0).round();
    let theme = ctx.theme;
    ctx.frame.rect(L_PANE_UI, x.round(), y, s.round().max(1.0), h, theme.accent);
}

/// URL without redundant parts: strips `http://`, `https://`, and a bare trailing slash.
pub fn short_url(url: &str) -> String {
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://")).unwrap_or(url);
    let rest = match rest.split_once('/') {
        Some((host, "")) => host,
        _ => rest,
    };
    rest.to_string()
}

/// Normalizes address-bar input into a URL: `5173` and `:5173` become `localhost`, `/path`
/// resolves against the current host, dotted hostnames become web URLs, and anything else is
/// searched. Returns `None` if empty.
pub fn normalize(input: &str, current: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    if s.contains("://") || s.starts_with("about:") || s.starts_with("data:") {
        return Some(s.to_string());
    }
    if s.chars().all(|c| c.is_ascii_digit()) && s.len() <= 5 {
        return Some(format!("http://localhost:{s}"));
    }
    if let Some(port) = s.strip_prefix(':') {
        return Some(format!("http://localhost:{port}"));
    }
    if s.starts_with('/') {
        return Some(format!("{}{s}", origin(current).unwrap_or("http://localhost")));
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or(s);
    let local = host.starts_with("localhost")
        || host.starts_with("127.")
        || host.starts_with("0.0.0.0")
        || host.starts_with('[')
        || host.ends_with(".local")
        || host.ends_with(".localhost")
        || host.ends_with(".test")
        || host.rsplit_once(':').is_some_and(|(_, p)| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    if !s.contains(' ') && local {
        return Some(format!("http://{s}"));
    }
    if !s.contains(' ') && host.contains('.') {
        return Some(format!("https://{s}"));
    }
    Some(format!("https://duckduckgo.com/?q={}", encode(s)))
}

/// `scheme://host[:port]` prefix of a URL.
fn origin(url: &str) -> Option<&str> {
    let start = url.find("://")? + 3;
    let end = url[start..].find(['/', '?', '#']).map_or(url.len(), |i| start + i);
    Some(&url[..end])
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn prev_char(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map_or(0, |(j, _)| j)
}

fn next_char(s: &str, i: usize) -> usize {
    s[i..].chars().next().map_or(i, |c| i + c.len_utf8())
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn word_left(s: &str, mut i: usize) -> usize {
    while i > 0 && !s[..i].chars().next_back().is_some_and(is_word) {
        i = prev_char(s, i);
    }
    while i > 0 && s[..i].chars().next_back().is_some_and(is_word) {
        i = prev_char(s, i);
    }
    i
}

fn word_right(s: &str, mut i: usize) -> usize {
    while i < s.len() && !s[i..].chars().next().is_some_and(is_word) {
        i = next_char(s, i);
    }
    while i < s.len() && s[i..].chars().next().is_some_and(is_word) {
        i = next_char(s, i);
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let cur = "http://localhost:5173/about?x=1";
        assert_eq!(normalize("  ", cur), None);
        assert_eq!(normalize("3000", cur).as_deref(), Some("http://localhost:3000"));
        assert_eq!(normalize(":8080", cur).as_deref(), Some("http://localhost:8080"));
        assert_eq!(normalize("/blog", cur).as_deref(), Some("http://localhost:5173/blog"));
        assert_eq!(normalize("/blog", "").as_deref(), Some("http://localhost/blog"));
        assert_eq!(normalize("localhost:4321/es", cur).as_deref(), Some("http://localhost:4321/es"));
        assert_eq!(normalize("127.0.0.1:8000", cur).as_deref(), Some("http://127.0.0.1:8000"));
        assert_eq!(normalize("myapp.test", cur).as_deref(), Some("http://myapp.test"));
        assert_eq!(normalize("midu.dev", cur).as_deref(), Some("https://midu.dev"));
        assert_eq!(normalize("https://midu.dev/x", cur).as_deref(), Some("https://midu.dev/x"));
        assert_eq!(normalize("vite config", cur).as_deref(), Some("https://duckduckgo.com/?q=vite+config"));
        assert_eq!(normalize("café", cur).as_deref(), Some("https://duckduckgo.com/?q=caf%C3%A9"));
    }

    #[test]
    fn short_urls() {
        assert_eq!(short_url("http://localhost:5173/"), "localhost:5173");
        assert_eq!(short_url("http://localhost:5173/about"), "localhost:5173/about");
        assert_eq!(short_url("https://midu.dev"), "midu.dev");
        assert_eq!(short_url("about:blank"), "about:blank");
    }

    #[test]
    fn word_moves() {
        let s = "localhost:5173/blog";
        assert_eq!(word_left(s, s.len()), 15);
        assert_eq!(word_left(s, 15), 10);
        assert_eq!(word_right(s, 0), 9);
        assert_eq!(prev_char("añ", 3), 1);
        assert_eq!(next_char("añ", 1), 3);
    }
}
